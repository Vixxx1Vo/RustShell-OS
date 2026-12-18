use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Clone, Copy)]
pub enum Mode {
    Fetch,
    Doctor,
    Memory,
    Ecc,
}

fn read(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_owned())
}

fn command_output(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program).args(args).output().ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).trim().to_owned())
}

fn first_line(value: Option<String>) -> String {
    value
        .unwrap_or_else(|| "unknown".to_owned())
        .lines()
        .next()
        .unwrap_or("unknown")
        .to_owned()
}

fn parse_meminfo_value(line: &str) -> Option<u64> {
    let value = line.split_whitespace().nth(1)?.parse::<u64>().ok()?;
    let unit = line.split_whitespace().nth(2).unwrap_or("B");
    match unit {
        "kB" => value.checked_mul(1024),
        "B" => Some(value),
        _ => None,
    }
}

fn meminfo() -> Vec<(String, u64)> {
    let mut values = Vec::new();
    if let Some(data) = read("/proc/meminfo") {
        for line in data.lines() {
            if let Some((key, value)) = line.split_once(':') {
                if let Some(bytes) = parse_meminfo_value(&format!("{key}: {value}")) {
                    values.push((key.to_owned(), bytes));
                }
            }
        }
    }
    values
}

fn mem_value(items: &[(String, u64)], key: &str) -> u64 {
    items
        .iter()
        .find(|(name, _)| name == key)
        .map(|(_, value)| *value)
        .unwrap_or(0)
}

fn human(bytes: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

fn cpu_model() -> String {
    read("/proc/cpuinfo")
        .and_then(|data| {
            data.lines()
                .find(|line| {
                    line.starts_with("model name")
                        || line.starts_with("Hardware")
                        || line.starts_with("Processor")
                })
                .and_then(|line| {
                    line.split_once(':')
                        .map(|(_, value)| value.trim().to_owned())
                })
        })
        .unwrap_or_else(|| first_line(command_output("uname", &["-m"])))
}

fn cpu_threads() -> usize {
    read("/sys/devices/system/cpu/online")
        .map(|value| {
            value
                .split(',')
                .map(|part| {
                    if let Some((start, end)) = part.split_once('-') {
                        let first = start.parse::<usize>().unwrap_or(0);
                        let last = end.parse::<usize>().unwrap_or(first);
                        last.saturating_sub(first).saturating_add(1)
                    } else {
                        1
                    }
                })
                .sum()
        })
        .unwrap_or_else(|| {
            read("/proc/cpuinfo")
                .map(|data| {
                    data.lines()
                        .filter(|line| line.starts_with("processor"))
                        .count()
                })
                .unwrap_or(0)
        })
}

fn os_release() -> String {
    read("/etc/os-release")
        .and_then(|data| {
            data.lines()
                .find(|line| line.starts_with("PRETTY_NAME="))
                .map(|line| {
                    line.trim_start_matches("PRETTY_NAME=")
                        .trim_matches('"')
                        .to_owned()
                })
        })
        .unwrap_or_else(|| "RustShell-OS".to_owned())
}

fn kernel() -> String {
    first_line(command_output("uname", &["-r"]))
}

fn architecture() -> String {
    first_line(command_output("uname", &["-m"]))
}

fn uptime() -> String {
    read("/proc/uptime")
        .and_then(|data| data.split_whitespace().next().map(str::to_owned))
        .and_then(|value| value.parse::<f64>().ok())
        .map(|seconds| {
            let total = seconds as u64;
            let days = total / 86_400;
            let hours = (total % 86_400) / 3_600;
            let minutes = (total % 3_600) / 60;
            format!("{days}d {hours}h {minutes}m")
        })
        .unwrap_or_else(|| "unknown".to_owned())
}

fn driver_for(path: &Path) -> String {
    let mut current = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    loop {
        if let Ok(target) = fs::canonicalize(current.join("driver")) {
            if let Some(name) = target.file_name() {
                return name.to_string_lossy().into_owned();
            }
        }
        if !current.pop() || current == Path::new("/sys") {
            break;
        }
    }
    "unbound".to_owned()
}

fn cpu_frequency() -> String {
    if let Some(value) = read("/sys/devices/system/cpu/cpufreq/policy0/scaling_cur_freq") {
        if let Ok(khz) = value.parse::<u64>() {
            return format!("{:.0} MHz", khz as f64 / 1000.0);
        }
    }
    read("/proc/cpuinfo")
        .and_then(|data| {
            data.lines()
                .find(|line| line.starts_with("cpu MHz"))
                .and_then(|line| line.split_once(':'))
                .map(|(_, value)| format!("{} MHz", value.trim()))
        })
        .unwrap_or_else(|| "not exposed".to_owned())
}

fn check_cpu_driver() {
    let policy = Path::new("/sys/devices/system/cpu/cpufreq/policy0");
    if !policy.is_dir() {
        println!(
            "[INFO] CPU scaling: no cpufreq policy exposed; CPU execution remains kernel-managed"
        );
        return;
    }
    let driver = read(policy.join("scaling_driver")).unwrap_or_else(|| "unknown".to_owned());
    let governor = read(policy.join("scaling_governor")).unwrap_or_else(|| "unknown".to_owned());
    println!("[ OK ] CPU frequency driver: {driver} (governor: {governor})");
}

fn network_names() -> Vec<String> {
    fs::read_dir("/sys/class/net")
        .map(|entries| {
            entries
                .filter_map(Result::ok)
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .filter(|name| name != "lo")
                .collect()
        })
        .unwrap_or_default()
}

fn pci_class_label(class: &str) -> Option<&'static str> {
    match class.get(0..6)? {
        "0x0300" | "0x0302" | "0x0380" => Some("GPU/display"),
        "0x0200" | "0x0280" => Some("network"),
        "0x0100" | "0x0106" | "0x0108" => Some("storage"),
        "0x0403" => Some("audio"),
        "0x0c03" => Some("USB controller"),
        _ => None,
    }
}

fn pci_vendor_name(vendor: &str) -> &'static str {
    match vendor {
        "0x1002" => "AMD",
        "0x10de" => "NVIDIA",
        "0x8086" => "Intel",
        "0x1022" => "AMD",
        _ => "unknown vendor",
    }
}

fn gpu_devices() -> Vec<String> {
    let mut devices = Vec::new();
    let Ok(entries) = fs::read_dir("/sys/bus/pci/devices") else {
        return devices;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(class) = read(path.join("class")) else {
            continue;
        };
        if !class.starts_with("0x03") {
            continue;
        }
        let vendor = read(path.join("vendor")).unwrap_or_default();
        let device = read(path.join("device")).unwrap_or_default();
        devices.push(format!(
            "{} {}:{} ({})",
            pci_vendor_name(&vendor),
            vendor,
            device,
            driver_for(&path)
        ));
    }
    devices
}

fn memory_pressure() -> String {
    let Some(data) = read("/proc/pressure/memory") else {
        return "PSI unavailable".to_owned();
    };
    let mut some = None;
    let mut full = None;
    for line in data.lines() {
        let average = line
            .split_whitespace()
            .find_map(|field| field.strip_prefix("avg10="))
            .and_then(|value| value.parse::<f64>().ok());
        if line.starts_with("some ") {
            some = average;
        } else if line.starts_with("full ") {
            full = average;
        }
    }
    match (some, full) {
        (Some(some), Some(full)) => format!("some={some:.2}% full={full:.2}% (10s avg)"),
        (Some(some), None) => format!("some={some:.2}% full=n/a"),
        _ => "PSI data unavailable".to_owned(),
    }
}

fn print_memory() {
    let values = meminfo();
    let total = mem_value(&values, "MemTotal");
    let available = mem_value(&values, "MemAvailable");
    let free = mem_value(&values, "MemFree");
    let buffers = mem_value(&values, "Buffers");
    let cached = mem_value(&values, "Cached");
    let swap_total = mem_value(&values, "SwapTotal");
    let swap_free = mem_value(&values, "SwapFree");
    println!(
        "RAM:       {} total | {} available | {} used",
        human(total),
        human(available),
        human(total.saturating_sub(available))
    );
    println!(
        "Breakdown: free {} | buffers {} | cache {}",
        human(free),
        human(buffers),
        human(cached)
    );
    println!(
        "Swap:      {} total | {} used",
        human(swap_total),
        human(swap_total.saturating_sub(swap_free))
    );
    if total > 0 {
        let used_percent = total.saturating_sub(available) as f64 / total as f64 * 100.0;
        println!("Usage:     {used_percent:.1}% (MemAvailable estimate)");
    }
    println!("Pressure:  {}", memory_pressure());
    if let Some(swappiness) = read("/proc/sys/vm/swappiness") {
        println!("Swappiness: {swappiness}");
    }
    println!(
        "zRAM:      {}",
        if Path::new("/sys/block/zram0").exists() {
            "present"
        } else {
            "not detected"
        }
    );
    println!(
        "Policy:    {}",
        if Path::new("/sys/fs/cgroup/rustshell-apps/foreground/memory.low").exists() {
            "cgroup v2 active; foreground protected and background throttled"
        } else {
            "kernel defaults; RustShell cgroup policy unavailable"
        }
    );
}

fn print_ecc() {
    let edac = Path::new("/sys/devices/system/edac/mc");
    if !edac.is_dir() {
        println!("EDAC:      unavailable (no memory-controller interface exposed)");
    } else {
        println!("EDAC:      memory-controller interface detected");
        let mut corrected_total = 0_u64;
        let mut uncorrected_total = 0_u64;
        match fs::read_dir(edac) {
            Ok(controllers) => {
                for controller in controllers.flatten() {
                    let path = controller.path();
                    let name = controller.file_name().to_string_lossy().into_owned();
                    if !name.starts_with("mc") {
                        continue;
                    }
                    println!(
                        "  {name}: {}",
                        read(path.join("mc_name")).unwrap_or_else(|| "controller".to_owned())
                    );
                    let mut controller_ce = None;
                    let mut controller_ue = None;
                    let mut dimm_ce = 0_u64;
                    let mut dimm_ue = 0_u64;
                    if let Ok(files) = fs::read_dir(&path) {
                        for file in files.flatten() {
                            let filename = file.file_name().to_string_lossy().into_owned();
                            if filename == "ce_count" || filename == "ue_count" {
                                if let Some(value) = read(file.path()) {
                                    if let Ok(count) = value.parse::<u64>() {
                                        if filename == "ce_count" {
                                            controller_ce = Some(count);
                                        } else {
                                            controller_ue = Some(count);
                                        }
                                    }
                                    println!("    {filename}: {value}");
                                }
                            }
                        }
                    }
                    if let Ok(dimms) = fs::read_dir(&path) {
                        for dimm in dimms.flatten() {
                            let dimm_path = dimm.path();
                            let dimm_name = dimm.file_name().to_string_lossy().into_owned();
                            if !dimm_name.starts_with("dimm") {
                                continue;
                            }
                            let label = read(dimm_path.join("dimm_label"))
                                .unwrap_or_else(|| dimm_name.clone());
                            let memory_type = read(dimm_path.join("dimm_mem_type"))
                                .unwrap_or_else(|| "type unknown".to_owned());
                            let mode = read(dimm_path.join("dimm_edac_mode"))
                                .unwrap_or_else(|| "ECC mode unknown".to_owned());
                            println!("    DIMM {label}: {memory_type}, {mode}");
                            for (counter, is_corrected) in [
                                ("dimm_ce_count", true),
                                ("dimm_ue_count", false),
                            ] {
                                if let Some(value) = read(dimm_path.join(counter)) {
                                    if let Ok(count) = value.parse::<u64>() {
                                        if is_corrected {
                                            dimm_ce = dimm_ce.saturating_add(count);
                                        } else {
                                            dimm_ue = dimm_ue.saturating_add(count);
                                        }
                                    }
                                    println!("      {counter}: {value}");
                                }
                            }
                        }
                    }
                    // Controller totals include DIMM counters on many EDAC
                    // drivers. Prefer them and use per-DIMM sums only as fallback.
                    corrected_total = corrected_total
                        .saturating_add(controller_ce.unwrap_or(dimm_ce));
                    uncorrected_total = uncorrected_total
                        .saturating_add(controller_ue.unwrap_or(dimm_ue));
                }
            }
            Err(error) => println!("  cannot enumerate EDAC controllers: {error}"),
        }
        println!("ECC corrected errors:   {corrected_total}");
        println!("ECC uncorrected errors: {uncorrected_total}");
        if uncorrected_total > 0 {
            println!("[CRITICAL] Uncorrected ECC errors have been reported.");
        } else if corrected_total > 0 {
            println!("[WARN] Corrected ECC errors have been reported; inspect DIMMs and memory channels.");
        } else {
            println!("[ OK ] No EDAC error counters currently reported.");
        }
    }

    let ras = Path::new("/sys/kernel/debug/ras");
    println!(
        "RAS debugfs: {}",
        if ras.exists() {
            "available"
        } else {
            "not mounted/not exposed"
        }
    );

    if let Some(logs) = command_output("dmesg", &[]) {
        let matches: Vec<&str> = logs
            .lines()
            .filter(|line| {
                let line = line.to_ascii_lowercase();
                line.contains("edac")
                    || line.contains("hardware error")
                    || line.contains("machine check")
                    || line.contains("mce:")
                    || line.contains("ras:")
            })
            .collect();
        println!("RAS log lines: {}", matches.len());
        for line in matches.iter().rev().take(8).rev() {
            println!("  {line}");
        }
    }
    if !edac.is_dir() {
        println!("ECC state:   unknown; missing EDAC telemetry does not prove ECC is disabled.");
    } else {
        println!("ECC state:   controller telemetry available; verify DIMM mode in firmware/BIOS.");
    }
    println!(
        "Note: ECC requires capable DIMMs, CPU memory controller, motherboard and firmware configuration."
    );
}

fn fetch() {
    let values = meminfo();
    let total = mem_value(&values, "MemTotal");
    let available = mem_value(&values, "MemAvailable");
    let gpus = gpu_devices();
    println!();
    println!("RustShell-OS");
    println!("────────────────────────────────────────────");
    println!("OS:       {}", os_release());
    println!("Kernel:   {}", kernel());
    println!("Arch:     {}", architecture());
    println!("CPU:      {}", cpu_model());
    println!("CPU freq: {}", cpu_frequency());
    println!("Threads:  {}", cpu_threads());
    println!(
        "Memory:   {} total / {} available",
        human(total),
        human(available)
    );
    println!("Uptime:   {}", uptime());
    println!(
        "GPU:      {}",
        if gpus.is_empty() {
            "not detected".to_owned()
        } else {
            gpus.join(", ")
        }
    );
    println!(
        "Network:  {}",
        if network_names().is_empty() {
            "no non-loopback interfaces".to_owned()
        } else {
            network_names().join(", ")
        }
    );
    println!(
        "PCI:      {} devices",
        count_entries("/sys/bus/pci/devices")
    );
    println!(
        "USB:      {} entries",
        count_entries("/sys/bus/usb/devices")
    );
    println!(
        "ECC:      {}",
        if Path::new("/sys/devices/system/edac/mc").is_dir() {
            "EDAC telemetry exposed"
        } else {
            "unknown / not exposed"
        }
    );
    println!("────────────────────────────────────────────");
}

fn count_entries(path: &str) -> usize {
    fs::read_dir(path)
        .map(|entries| entries.filter_map(Result::ok).count())
        .unwrap_or(0)
}

fn check_pci_drivers() -> (usize, usize) {
    let mut checked = 0;
    let mut missing = 0;
    let Ok(entries) = fs::read_dir("/sys/bus/pci/devices") else {
        println!("[WARN] PCI: sysfs device tree unavailable");
        return (0, 0);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(class) = read(path.join("class")) else {
            continue;
        };
        let Some(label) = pci_class_label(&class) else {
            continue;
        };
        checked += 1;
        let driver = driver_for(&path);
        if driver == "unbound" {
            missing += 1;
            println!(
                "[WARN] PCI {label}: {} has no bound driver",
                entry.file_name().to_string_lossy()
            );
        } else {
            println!(
                "[ OK ] PCI {label}: {} -> {driver}",
                entry.file_name().to_string_lossy()
            );
        }
    }
    if checked == 0 {
        println!("[INFO] PCI: no supported GPU/network/storage/USB controller functions found");
    }
    (checked, missing)
}

fn check_usb_drivers() -> (usize, usize) {
    let mut checked = 0;
    let mut missing = 0;
    let Ok(entries) = fs::read_dir("/sys/bus/usb/devices") else {
        println!("[WARN] USB: sysfs device tree unavailable");
        return (0, 0);
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.contains(':') || !path.join("bInterfaceClass").exists() {
            continue;
        }
        checked += 1;
        let driver = driver_for(&path);
        if driver == "unbound" {
            missing += 1;
            println!("[WARN] USB interface {name}: no bound driver");
        } else {
            println!("[ OK ] USB interface {name} -> {driver}");
        }
    }
    if checked == 0 {
        println!("[INFO] USB: no USB interfaces enumerated (this can be normal)");
    }
    (checked, missing)
}

fn check_input_devices() -> (usize, usize) {
    let mut checked = 0;
    let mut missing = 0;
    let Ok(entries) = fs::read_dir("/sys/class/input") else {
        println!("[WARN] Input: sysfs input class unavailable");
        return (0, 0);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !(name.starts_with("event") || name.starts_with("mouse")) {
            continue;
        }
        checked += 1;
        let path = entry.path();
        let device_name =
            read(path.join("device/name")).unwrap_or_else(|| "unnamed input".to_owned());
        let driver = driver_for(&path);
        println!("[INFO] Input {name}: {device_name} ({driver})");
        if driver == "unbound" {
            missing += 1;
        }
    }
    if checked == 0 {
        println!("[INFO] Input: no event/mouse devices (headless systems may be normal)");
    }
    (checked, missing)
}

fn check_network() -> (usize, usize) {
    let names = network_names();
    let mut missing = 0;
    for name in &names {
        let base = PathBuf::from("/sys/class/net").join(name);
        let state = read(base.join("operstate")).unwrap_or_else(|| "unknown".to_owned());
        let carrier = read(base.join("carrier")).unwrap_or_else(|| "?".to_owned());
        let driver = fs::canonicalize(base.join("device/driver"))
            .ok()
            .and_then(|path| {
                path.file_name()
                    .map(|value| value.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "virtual/unknown".to_owned());
        if driver == "virtual/unknown" && !base.join("device").exists() {
            println!("[INFO] Network {name}: virtual interface, state={state}");
        } else {
            if driver == "virtual/unknown" {
                missing += 1;
            }
            println!("[INFO] Network {name}: driver={driver}, state={state}, carrier={carrier}");
        }
    }
    if names.is_empty() {
        println!("[WARN] Network: no non-loopback interfaces detected");
    }
    (names.len(), missing)
}

fn check_block_devices() -> (usize, usize) {
    let mut checked = 0;
    let mut missing = 0;
    let Ok(entries) = fs::read_dir("/sys/class/block") else {
        println!("[INFO] Block: sysfs block class unavailable");
        return (0, 0);
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let driver = fs::canonicalize(path.join("device/driver"))
            .ok()
            .and_then(|value| {
                value
                    .file_name()
                    .map(|value| value.to_string_lossy().into_owned())
            });
        if let Some(driver) = driver {
            checked += 1;
            println!("[ OK ] Block {name}: {driver}");
        } else if path.join("device").exists() {
            checked += 1;
            missing += 1;
            println!("[WARN] Block {name}: device has no exposed driver link");
        } else {
            println!("[INFO] Block {name}: virtual/stacked device");
        }
    }
    (checked, missing)
}

fn check_files() -> (usize, usize) {
    let paths = [
        ("/etc/os-release", true),
        ("/etc/passwd", true),
        ("/etc/group", true),
        ("/etc/apk/repositories", true),
        ("/proc/cpuinfo", true),
        ("/proc/meminfo", true),
        ("/proc/mounts", true),
        ("/sys/bus/pci/devices", true),
        ("/sys/class/net", true),
        ("/dev/null", true),
        ("/dev/console", false),
        ("/lib/firmware", false),
        ("/lib/modules", true),
        ("/sbin/rustshell-init", true),
        ("/usr/bin/rsfetch", true),
        ("/usr/bin/rsdoctor", true),
        ("/usr/bin/rsmem", true),
        ("/usr/bin/rsecc", true),
    ];
    let mut checked = 0;
    let mut errors = 0;
    for (path, required) in paths {
        match fs::metadata(path) {
            Ok(metadata) => {
                checked += 1;
                println!(
                    "[ OK ] File: {path} ({})",
                    if metadata.is_dir() {
                        "directory"
                    } else {
                        "present"
                    }
                );
            }
            Err(error) if required => {
                errors += 1;
                println!("[FAIL] File: {path}: {error}");
            }
            Err(error) => println!("[INFO] File: optional {path} unavailable: {error}"),
        }
    }

    let module_index = PathBuf::from("/lib/modules")
        .join(kernel())
        .join("modules.dep");
    match fs::metadata(&module_index) {
        Ok(_) => println!("[ OK ] Kernel module index: {}", module_index.display()),
        Err(error) => {
            errors += 1;
            println!(
                "[FAIL] Kernel module index: {}: {error}",
                module_index.display()
            );
        }
    }

    if let Some(filesystems) = command_output("df", &["-hP"]) {
        println!("[INFO] Filesystem capacity (human-readable):");
        for line in filesystems.lines().take(12) {
            println!("  {line}");
        }
    } else {
        println!("[INFO] Filesystem capacity: df unavailable");
    }
    if let Some(inodes) = command_output("df", &["-iP"]) {
        println!("[INFO] Filesystem inode usage:");
        for line in inodes.lines().take(12) {
            println!("  {line}");
        }
    } else {
        println!("[INFO] Filesystem inode usage: df unavailable");
    }

    for path in [
        "/etc/os-release",
        "/etc/passwd",
        "/etc/group",
        "/proc/cpuinfo",
        "/proc/meminfo",
        "/proc/mounts",
    ] {
        match fs::read(path) {
            Ok(contents) if !contents.is_empty() => {
                println!("[ OK ] Read: {path} ({} bytes)", contents.len());
            }
            Ok(_) => {
                errors += 1;
                println!("[FAIL] Read: {path} is empty");
            }
            Err(error) => {
                errors += 1;
                println!("[FAIL] Read: {path}: {error}");
            }
        }
    }

    if let Some(mounts) = read("/proc/mounts") {
        if let Some(root) = mounts
            .lines()
            .find(|line| line.split_whitespace().nth(1) == Some("/"))
        {
            let fields: Vec<&str> = root.split_whitespace().collect();
            println!(
                "[INFO] Root filesystem: {} mounted from {} ({})",
                fields.get(2).copied().unwrap_or("unknown"),
                fields.get(0).copied().unwrap_or("unknown"),
                fields.get(3).copied().unwrap_or("unknown")
            );
        } else {
            errors += 1;
            println!("[FAIL] Root filesystem mount not found in /proc/mounts");
        }
    }

    println!(
        "[INFO] File integrity: read-only metadata/read checks completed; no repair or destructive fsck run."
    );
    (checked, errors)
}

fn check_logs() -> (usize, usize) {
    let logs = command_output("dmesg", &[]);
    let mut warnings = 0;
    let mut errors = 0;
    if let Some(data) = logs {
        let relevant: Vec<&str> = data
            .lines()
            .filter(|line| {
                let value = line.to_ascii_lowercase();
                value.contains("error")
                    || value.contains("failed")
                    || value.contains("warning")
                    || value.contains("timeout")
                    || value.contains("firmware")
            })
            .collect();
        for line in relevant.iter().rev().take(20).rev() {
            let lower = line.to_ascii_lowercase();
            if lower.contains("error") || lower.contains("failed") || lower.contains("timeout") {
                errors += 1;
                println!("[LOG ERROR] {line}");
            } else {
                warnings += 1;
                println!("[LOG WARN ] {line}");
            }
        }
        if relevant.is_empty() {
            println!("[ OK ] Logs: no warning/error/firmware lines in kernel ring buffer");
        } else {
            println!(
                "[INFO] Logs: showing up to 20 recent relevant kernel lines ({} found)",
                relevant.len()
            );
        }
    } else {
        println!("[INFO] Logs: dmesg unavailable or permission denied");
    }

    if let Some(data) = command_output("logread", &[]) {
        let relevant: Vec<&str> = data
            .lines()
            .filter(|line| {
                let lower = line.to_ascii_lowercase();
                lower.contains("error") || lower.contains("failed") || lower.contains("warning")
            })
            .collect();
        for line in relevant.iter().rev().take(10).rev() {
            println!("[SYSLOG] {line}");
        }
        warnings += relevant.len();
    } else if let Some(data) = command_output(
        "journalctl",
        &["-b", "-p", "warning", "--no-pager", "-n", "20"],
    ) {
        for line in data.lines() {
            println!("[JOURNAL] {line}");
            warnings += 1;
        }
    }
    (warnings, errors)
}

fn doctor() -> bool {
    println!("RustShell-OS Doctor — hardware, drivers, files and logs");
    println!("CPU: {}", cpu_model());
    println!("CPU threads: {}", cpu_threads());
    check_cpu_driver();
    println!(
        "Loaded modules: {}",
        read("/proc/modules")
            .map(|data| data.lines().count())
            .unwrap_or(0)
    );

    let (pci_checked, pci_missing) = check_pci_drivers();
    let (usb_checked, usb_missing) = check_usb_drivers();
    let (input_checked, input_missing) = check_input_devices();
    let (net_checked, net_missing) = check_network();
    let (block_checked, block_missing) = check_block_devices();
    let (files_checked, file_errors) = check_files();
    let (log_warnings, log_errors) = check_logs();
    print_ecc();

    let drivers_checked = pci_checked + usb_checked + input_checked + net_checked + block_checked;
    let drivers_missing = pci_missing + usb_missing + input_missing + net_missing + block_missing;
    println!();
    println!("Diagnostic summary:");
    println!("  Driver/device classes checked: {drivers_checked}");
    println!("  Unbound/unknown driver links:  {drivers_missing}");
    println!("  Critical file checks:         {files_checked}");
    println!("  File errors:                  {file_errors}");
    println!("  Recent log warnings:          {log_warnings}");
    println!("  Recent log errors:            {log_errors}");
    println!(
        "Doctor finished. Virtual devices and hardware without a Linux driver may be expected."
    );
    file_errors == 0 && log_errors == 0
}

pub fn run(mode: Mode) -> bool {
    match mode {
        Mode::Fetch => {
            fetch();
            true
        }
        Mode::Doctor => doctor(),
        Mode::Memory => {
            print_memory();
            true
        }
        Mode::Ecc => {
            print_ecc();
            true
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_meminfo_kilobytes() {
        assert_eq!(parse_meminfo_value("MemTotal: 1024 kB"), Some(1_048_576));
    }

    #[test]
    fn parses_meminfo_bytes() {
        assert_eq!(parse_meminfo_value("MemTotal: 512 B"), Some(512));
    }

    #[test]
    fn rejects_unknown_meminfo_units() {
        assert_eq!(parse_meminfo_value("MemTotal: 512 widgets"), None);
    }

    #[test]
    fn formats_bytes_with_binary_units() {
        assert_eq!(human(1024), "1.0 KiB");
        assert_eq!(human(1024 * 1024), "1.0 MiB");
    }

    #[test]
    fn classifies_relevant_pci_devices() {
        assert_eq!(pci_class_label("0x030000"), Some("GPU/display"));
        assert_eq!(pci_class_label("0x020000"), Some("network"));
        assert_eq!(pci_class_label("0x060400"), None);
    }
}
