use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy)]
pub enum Mode { Fetch, Doctor, Memory, Ecc }

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path).ok().map(|s| s.trim().to_owned())
}
fn exists(path: impl AsRef<Path>) -> bool { path.as_ref().exists() }
fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() { return None; }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}
fn first_line(value: Option<String>) -> String {
    value.unwrap_or_else(|| "unknown".into()).lines().next().unwrap_or("unknown").to_owned()
}
fn bytes(value: &str) -> Option<u64> {
    value.split_whitespace().next()?.parse().ok()
}
fn human(bytes: u64) -> String {
    const U: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut n = bytes as f64;
    let mut i = 0;
    while n >= 1024.0 && i < U.len()-1 { n /= 1024.0; i += 1; }
    format!("{n:.1} {}", U[i])
}
fn meminfo() -> Vec<(String,u64)> {
    let mut out=Vec::new();
    if let Some(data)=read("/proc/meminfo") {
        for line in data.lines() {
            if let Some((k,v))=line.split_once(':') {
                if let Some(n)=bytes(v) { out.push((k.to_owned(),n*1024)); }
            }
        }
    }
    out
}
fn mem_value(items:&[(String,u64)], key:&str)->u64 {
    items.iter().find(|(k,_)| k==key).map(|(_,v)|*v).unwrap_or(0)
}
fn cpu_model()->String {
    read("/proc/cpuinfo").and_then(|s| s.lines().find(|l| l.starts_with("model name") || l.starts_with("Hardware"))
        .and_then(|l| l.split_once(':').map(|(_,v)|v.trim().to_owned())))
        .unwrap_or_else(|| first_line(command_output("uname",&["-m"])))
}
fn os_release()->String {
    read("/etc/os-release").and_then(|s| s.lines().find(|l| l.starts_with("PRETTY_NAME="))
        .map(|l|l.trim_start_matches("PRETTY_NAME=").trim_matches('"').to_owned()))
        .unwrap_or_else(|| "RustShell-OS".into())
}
fn kernel()->String { first_line(command_output("uname",&["-r"])) }
fn uptime()->String {
    read("/proc/uptime").and_then(|s|s.split_whitespace().next().map(str::to_owned))
        .and_then(|s|s.parse::<f64>().ok()).map(|s|format!("{:.0}m",s/60.0)).unwrap_or_else(||"?".into())
}
fn count_entries(path:&str)->usize {
    fs::read_dir(path).map(|x|x.filter_map(Result::ok).count()).unwrap_or(0)
}
fn network_names()->Vec<String> {
    fs::read_dir("/sys/class/net").map(|it|it.filter_map(Result::ok)
        .map(|e|e.file_name().to_string_lossy().into_owned()).filter(|n|n!="lo").collect()).unwrap_or_default()
}
fn driver_for(path:&Path)->String {
    fs::read_link(path.join("driver")).ok().and_then(|p|p.file_name().map(|n|n.to_string_lossy().into_owned()))
        .unwrap_or_else(||"unbound".into())
}
fn memory_pressure() -> String {
    let Some(data) = read("/proc/pressure/memory") else {
        return "PSI unavailable".into();
    };
    let mut some = None;
    let mut full = None;
    for line in data.lines() {
        let avg = line.split_whitespace().find_map(|field| field.strip_prefix("avg10="))
            .and_then(|v| v.parse::<f64>().ok());
        if line.starts_with("some ") { some = avg; }
        if line.starts_with("full ") { full = avg; }
    }
    match (some, full) {
        (Some(s), Some(f)) => format!("PSI some={s:.2}% full={f:.2}%"),
        (Some(s), None) => format!("PSI some={s:.2}% full=n/a"),
        _ => "PSI data unavailable".into(),
    }
}
fn print_memory() {
    let m=meminfo();
    let total=mem_value(&m,"MemTotal"); let avail=mem_value(&m,"MemAvailable");
    let free=mem_value(&m,"MemFree"); let buffers=mem_value(&m,"Buffers");
    let cached=mem_value(&m,"Cached"); let swap_total=mem_value(&m,"SwapTotal");
    let swap_free=mem_value(&m,"SwapFree");
    println!("RAM:       {} total | {} available | {} used",
        human(total),human(avail),human(total.saturating_sub(avail)));
    println!("Breakdown: free {} | buffers {} | cache {}",human(free),human(buffers),human(cached));
    println!("Swap:      {} total | {} used",human(swap_total),human(swap_total.saturating_sub(swap_free)));
    if total>0 {
        let pressure=(total.saturating_sub(avail) as f64/total as f64)*100.0;
        println!("Pressure:  {:.1}% used (kernel MemAvailable estimate)",pressure);
        println!("Pressure:  {}",memory_pressure());
    }
    if let Some(sw)=read("/proc/sys/vm/swappiness") { println!("Swappiness: {sw}"); }
    if exists("/sys/block/zram0") { println!("zRAM:      present"); } else { println!("zRAM:      not detected"); }
    println!("Policy:    adaptive reporting; Linux kernel retains page-cache/reclaim and OOM decisions.");
}
fn print_ecc() {
    let edac="/sys/devices/system/edac/mc";
    if !exists(edac) { println!("EDAC:      unavailable (no EDAC memory-controller interface exposed)"); }
    else {
        println!("EDAC:      interface detected");
        if let Ok(controllers)=fs::read_dir(edac) {
            for c in controllers.flatten() {
                let p=c.path();
                if !p.file_name().unwrap_or_default().to_string_lossy().starts_with("mc") { continue; }
                println!("  {}: {}",c.file_name().to_string_lossy(),read(p.join("mc_name")).unwrap_or_else(||"controller".into()));
                for (file,label) in [("ce_count","corrected"),("ue_count","uncorrected"),("ce_noinfo_count","corrected-no-info"),("ue_noinfo_count","uncorrected-no-info")] {
                    if let Some(v)=read(p.join(file)) { println!("    {label}: {v}"); }
                }
            }
        }
    }
    let ras="/sys/kernel/debug/ras";
    println!("RAS debugfs: {}",if exists(ras) {"available"} else {"not mounted/not exposed"});
    if let Some(v)=read("/sys/devices/system/edac/mc/mc0/ce_count") {
        println!("ECC status: controller reports corrected-error counter = {v}");
    } else { println!("ECC status: unknown; absence of EDAC does NOT prove ECC is disabled or absent."); }
    println!("Note: ECC capability/active mode is platform + BIOS + memory-controller dependent.");
}
fn fetch() {
    let m=meminfo(); let total=mem_value(&m,"MemTotal"); let avail=mem_value(&m,"MemAvailable");
    println!("\x1b[36m      ____  _   _ ____  _   _ ____  _     _     \x1b[0m");
    println!("\x1b[36m     |  _ \\| | | / ___|| | | / ___|| |   | |    \x1b[0m");
    println!("\x1b[36m     | |_) | |_| \\___ \\| |_| \\___ \\| |   | |    \x1b[0m");
    println!("\x1b[36m     |  _ <|  _  |___) |  _  |___) | |___| |___ \x1b[0m");
    println!("\x1b[36m     |_| \\_\\_| |_|____/|_| |_|____/|_____|_____|\x1b[0m");
    println!();
    println!("RustShell-OS  |  System snapshot");
    println!("OS:       {}",os_release());
    println!("Kernel:   {}",kernel());
    println!("Arch:     {}",first_line(command_output("uname",&["-m"])));
    println!("CPU:      {}",cpu_model());
    println!("Memory:   {} total / {} available",human(total),human(avail));
    println!("Uptime:   {}",uptime());
    println!("Network:  {}",if network_names().is_empty() {"no physical interfaces".into()} else {network_names().join(", ")});
    println!("PCI:      {} devices",count_entries("/sys/bus/pci/devices"));
    println!("USB:      {} entries",count_entries("/sys/bus/usb/devices"));
    println!("GPU:      {}",gpu_summary());
    println!("ECC:      {}",if exists("/sys/devices/system/edac/mc") {"EDAC exposed"} else {"not reported"});
}
fn gpu_summary()->String {
    let p=Path::new("/sys/bus/pci/devices");
    let Ok(entries)=fs::read_dir(p) else{return "unknown".into()};
    for e in entries.flatten() {
        let d=e.path();
        if read(d.join("class")).is_some_and(|c|c.starts_with("0x03")) {
            return format!("{} ({})",e.file_name().to_string_lossy(),driver_for(&d));
        }
    }
    "not detected on PCI".into()
}
fn check_driver_class(path:&str,label:&str) {
    let Ok(entries)=fs::read_dir(path) else { println!("[WARN] {label}: {path} unavailable"); return };
    let mut n=0usize; let mut missing=0usize;
    for e in entries.flatten() {
        let p=e.path();
        if p.join("modalias").exists() || p.join("device").exists() {
            n+=1;
            let d=driver_for(&p);
            if d=="unbound" { missing+=1; println!("[WARN] {label}: {} has no bound driver",e.file_name().to_string_lossy()); }
            else { println!("[ OK ] {label}: {} -> {d}",e.file_name().to_string_lossy()); }
        }
    }
    if n==0 { println!("[INFO] {label}: no enumerable devices"); }
    else if missing==0 { println!("[ OK ] {label}: {n} device(s), all bound"); }
}
fn check_input() {
    let p="/sys/class/input";
    let Ok(entries)=fs::read_dir(p) else {println!("[WARN] Input: sysfs unavailable");return};
    let mut found=0;
    for e in entries.flatten() {
        let name=e.file_name().to_string_lossy().into_owned();
        if name.starts_with("event") || name.starts_with("mouse") {
            found+=1;
            let dev=e.path().join("device");
            println!("[INFO] Input: {name} ({})",read(dev.join("name")).unwrap_or_else(||"device".into()));
        }
    }
    if found==0 {println!("[WARN] Input: no event/mouse devices detected (headless systems may be normal)");}
}
fn check_network() {
    let names=network_names();
    if names.is_empty(){println!("[WARN] Network: no non-loopback interfaces");}
    for n in names {
        let base=PathBuf::from("/sys/class/net").join(&n);
        let state=read(base.join("operstate")).unwrap_or_else(||"unknown".into());
        let carrier=read(base.join("carrier")).unwrap_or_else(||"?".into());
        let driver=fs::canonicalize(base.join("device/driver")).ok().and_then(|p|p.file_name().map(|x|x.to_string_lossy().into_owned())).unwrap_or_else(||"virtual/unknown".into());
        println!("[INFO] Network: {n} driver={driver} state={state} carrier={carrier}");
    }
}
fn check_logs() {
    let logs=command_output("dmesg",&["--level=err,warn"]);
    match logs {
        Some(s) if s.is_empty()=>println!("[ OK ] Logs: dmesg reports no warning/error lines"),
        Some(s)=> {
            let lines:Vec<&str>=s.lines().collect();
            println!("[WARN] Logs: {} warning/error line(s) in kernel ring buffer",lines.len());
            for l in lines.iter().rev().take(12).rev(){println!("       {l}");}
        },
        None=>println!("[INFO] Logs: dmesg unavailable or permission denied"),
    }
    if let Some(s)=command_output("logread",&[]) {
        let bad:Vec<&str>=s.lines().filter(|l|{let x=l.to_ascii_lowercase();x.contains("error")||x.contains("failed")||x.contains("warning")}).collect();
        println!("[INFO] Logs: logread {} suspicious line(s)",bad.len());
        for l in bad.iter().rev().take(8).rev(){println!("       {l}");}
    }
}
fn check_files() {
    for p in ["/etc/os-release","/proc/cpuinfo","/proc/meminfo","/proc/mounts","/sys/bus/pci/devices","/sys/class/net","/dev/null","/dev/console"] {
        match fs::metadata(p) {
            Ok(m)=>println!("[ OK ] Files: {p} ({})",if m.is_dir(){"directory"}else if m.is_file(){"file"}else{"device/other"}),
            Err(e)=>println!("[WARN] Files: {p}: {e}"),
        }
    }
    let mut checked=0; let mut unreadable=0;
    for p in ["/etc/os-release","/proc/cpuinfo","/proc/meminfo","/proc/mounts"] {
        let mut f=match fs::File::open(p){Ok(f)=>f,Err(_)=>{unreadable+=1;continue}};
        let mut buf=[0u8;64]; if f.read(&mut buf).is_ok(){checked+=1}else{unreadable+=1;}
    }
    println!("[INFO] Files: {checked} readable critical text sources; {unreadable} unreadable");
    println!("[INFO] Files: no destructive fsck or checksum scan performed; use filesystem-specific offline checks for full integrity.");
}
fn doctor() {
    println!("RustShell-OS Doctor — hardware, drivers, files and logs");
    check_driver_class("/sys/bus/pci/devices","PCI");
    check_driver_class("/sys/bus/usb/devices","USB");
    check_input();
    check_network();
    println!("[INFO] GPU: {}",gpu_summary());
    println!("[INFO] CPU: {}",cpu_model());
    check_files();
    check_logs();
    print_ecc();
    println!("Doctor finished. WARN means investigate; virtual/headless devices can be normal.");
}
pub fn run(mode:Mode) {
    match mode { Mode::Fetch=>fetch(), Mode::Doctor=>doctor(), Mode::Memory=>print_memory(), Mode::Ecc=>print_ecc() }
}
