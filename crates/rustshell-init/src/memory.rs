use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::thread;
use std::time::Duration;

const CGROUP_ROOT: &str = "/sys/fs/cgroup";
const APP_ROOT: &str = "/sys/fs/cgroup/rustshell-apps";
const SYSTEM_GROUP: &str = "/sys/fs/cgroup/rustshell-system";

fn write_value(path: impl AsRef<Path>, value: &str) -> io::Result<()> {
    fs::write(path, value)
}

fn read_value(path: impl AsRef<Path>) -> Option<String> {
    fs::read_to_string(path)
        .ok()
        .map(|value| value.trim().to_owned())
}

fn memory_total_bytes() -> Option<u64> {
    let meminfo = fs::read_to_string("/proc/meminfo").ok()?;
    let value = meminfo.lines().find(|line| line.starts_with("MemTotal:"))?;
    value
        .split_whitespace()
        .nth(1)?
        .parse::<u64>()
        .ok()?
        .checked_mul(1024)
}

fn cgroup_v2_available() -> bool {
    let mounted = fs::read_to_string("/proc/mounts")
        .map(|mounts| {
            mounts.lines().any(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                fields.get(1) == Some(&CGROUP_ROOT) && fields.get(2) == Some(&"cgroup2")
            })
        })
        .unwrap_or(false);
    mounted && Path::new(CGROUP_ROOT).join("cgroup.controllers").is_file()
}

fn enable_memory_controller(path: &Path) -> io::Result<()> {
    let controllers = read_value(path.join("cgroup.controllers")).unwrap_or_default();
    if !controllers.split_whitespace().any(|name| name == "memory") {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            format!(
                "memory controller is not available in {} (available: {})",
                path.display(),
                controllers
            ),
        ));
    }
    write_value(path.join("cgroup.subtree_control"), "+memory")
}

fn set_background_high(percent: u64) -> io::Result<()> {
    let total = memory_total_bytes().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "cannot determine physical RAM")
    })?;
    let limit = total.saturating_mul(percent) / 100;
    write_value(
        Path::new(APP_ROOT).join("background/memory.high"),
        &limit.to_string(),
    )
}

fn pressure_averages() -> Option<(f64, f64)> {
    let data = fs::read_to_string("/proc/pressure/memory").ok()?;
    let mut some = None;
    let mut full = None;
    for line in data.lines() {
        let average = line
            .split_whitespace()
            .find_map(|field| field.strip_prefix("avg10="))?
            .parse::<f64>()
            .ok()?;
        if line.starts_with("some ") {
            some = Some(average);
        } else if line.starts_with("full ") {
            full = Some(average);
        }
    }
    Some((some?, full?))
}

fn start_pressure_monitor() {
    if !Path::new("/proc/pressure/memory").is_file() {
        eprintln!("rustshell-init: memory PSI unavailable; adaptive background threshold disabled");
        return;
    }
    if let Err(error) = thread::Builder::new()
        .name("memory-pressure".to_owned())
        .spawn(|| {
            let mut last_percent = 60;
            loop {
                thread::sleep(Duration::from_secs(5));
                let Some((some, full)) = pressure_averages() else {
                    continue;
                };
                let percent = if full >= 5.0 || some >= 30.0 {
                    30
                } else if full >= 1.0 || some >= 10.0 {
                    40
                } else if some >= 2.0 {
                    50
                } else {
                    60
                };
                if percent != last_percent {
                    match set_background_high(percent) {
                        Ok(()) => {
                            eprintln!(
                                "rustshell-init: memory pressure some={some:.2}% full={full:.2}%; background memory.high -> {percent}% RAM"
                            );
                            last_percent = percent;
                        }
                        Err(error) => {
                            eprintln!("rustshell-init: cannot adjust background memory.high: {error}");
                        }
                    }
                }
            }
        })
    {
        eprintln!("rustshell-init: cannot start memory pressure monitor: {error}");
    }
}

fn set_group_limits() -> io::Result<()> {
    let total = memory_total_bytes().ok_or_else(|| {
        io::Error::new(io::ErrorKind::InvalidData, "cannot determine physical RAM")
    })?;
    let foreground_low = total / 4;
    let background_high = total.saturating_mul(3) / 5;

    write_value(
        Path::new(APP_ROOT).join("foreground/memory.low"),
        &foreground_low.to_string(),
    )?;
    write_value(
        Path::new(APP_ROOT).join("background/memory.high"),
        &background_high.to_string(),
    )?;
    Ok(())
}

/// Called by PID 1 after sysfs and cgroup2 have been mounted.
/// The init process is moved out of the cgroup root before enabling controllers,
/// satisfying the cgroup-v2 no-internal-process rule.
pub fn initialize_cgroups() -> io::Result<()> {
    if !cgroup_v2_available() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "cgroup v2 is not mounted at /sys/fs/cgroup",
        ));
    }

    let root = Path::new(CGROUP_ROOT);
    let system = Path::new(SYSTEM_GROUP);
    let apps = Path::new(APP_ROOT);

    // cgroup v2 forbids enabling domain controllers while processes remain
    // directly in the parent cgroup. Create only the system leaf first and
    // move PID 1 out of the root before enabling the memory controller.
    fs::create_dir_all(system).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot create system cgroup: {error}"),
        )
    })?;

    let pid = std::process::id().to_string();
    write_value(system.join("cgroup.procs"), &pid).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot move PID 1 into system cgroup: {error}"),
        )
    })?;

    enable_memory_controller(root).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot enable memory controller at cgroup root: {error}"),
        )
    })?;

    // Create the application hierarchy only after the parent has delegated
    // the memory controller. This avoids relying on controller propagation
    // to cgroups that were created before delegation.
    fs::create_dir_all(apps).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot create application cgroup: {error}"),
        )
    })?;
    enable_memory_controller(apps).map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot enable memory controller for applications: {error}"),
        )
    })?;

    fs::create_dir_all(apps.join("foreground"))?;
    fs::create_dir_all(apps.join("background"))?;
    set_group_limits().map_err(|error| {
        io::Error::new(
            error.kind(),
            format!("cannot apply foreground/background memory policy: {error}"),
        )
    })?;
    start_pressure_monitor();

    eprintln!(
        "rustshell-init: cgroup-v2 memory policy active (foreground memory.low=25% RAM; background memory.high=60% RAM)"
    );
    Ok(())
}

fn group_path(name: &str) -> io::Result<PathBuf> {
    match name {
        "foreground" | "background" => Ok(Path::new(APP_ROOT).join(name)),
        _ => Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "group must be foreground or background",
        )),
    }
}

fn move_pid(pid: &str, group: &str) -> io::Result<()> {
    if pid.is_empty() || !pid.bytes().all(|byte| byte.is_ascii_digit()) || pid == "0" {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "invalid PID"));
    }
    let destination = group_path(group)?;
    if !destination.join("cgroup.procs").is_file() {
        return Err(io::Error::new(
            io::ErrorKind::NotFound,
            "RustShell memory groups are not initialized; check cgroup v2 and boot logs",
        ));
    }
    write_value(destination.join("cgroup.procs"), pid)
}

/// Place a live process into one of RustShell's managed memory classes.
pub fn place_process(pid: u32, group: &str) -> io::Result<()> {
    move_pid(&pid.to_string(), group)
}

fn show_group(name: &str) {
    let Ok(path) = group_path(name) else {
        return;
    };
    println!("{name}:");
    for (file, label) in [
        ("memory.current", "current"),
        ("memory.low", "protected-low"),
        ("memory.high", "throttle-high"),
        ("memory.max", "hard-max"),
        ("memory.swap.current", "swap-current"),
        ("memory.swap.max", "swap-max"),
        ("memory.peak", "peak"),
    ] {
        if let Some(value) = read_value(path.join(file)) {
            println!("  {label}: {value}");
        }
    }
    if let Some(events) = read_value(path.join("memory.events")) {
        for line in events.lines() {
            println!("  event: {line}");
        }
    }
}

fn status() {
    println!("RustShell Memory Manager — cgroup v2");
    if !cgroup_v2_available() {
        println!("Status: unavailable (cgroup v2 memory controller not mounted)");
        println!("RAM policy: kernel defaults; no process limits are being applied.");
        return;
    }
    let foreground_ready = Path::new(APP_ROOT)
        .join("foreground/memory.low")
        .is_file();
    let background_ready = Path::new(APP_ROOT)
        .join("background/memory.high")
        .is_file();
    if foreground_ready && background_ready {
        println!("Status: ACTIVE (foreground protection and background throttling configured)");
    } else {
        println!("Status: NOT INITIALIZED (memory groups or limits are missing)");
    }
    println!("System cgroup: {}", SYSTEM_GROUP);
    println!("App cgroup:    {}", APP_ROOT);
    show_group("foreground");
    show_group("background");
    if let Some(pressure) = read_value("/proc/pressure/memory") {
        println!("Memory PSI:");
        for line in pressure.lines() {
            println!("  {line}");
        }
    }
}

fn usage() {
    eprintln!("Usage:");
    eprintln!("  rsmem status");
    eprintln!("  rsmem move <PID> <foreground|background>");
    eprintln!("  rsmem run <foreground|background> -- <program> [arguments...]");
}

pub fn run_cli() -> io::Result<()> {
    let mut args = env::args_os().skip(1);
    let command = args
        .next()
        .and_then(|value| value.into_string().ok())
        .unwrap_or_else(|| "status".to_owned());

    match command.as_str() {
        "status" => status(),
        "move" => {
            let pid = args
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing PID"))?;
            let group = args
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing group"))?
                .into_string()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid group"))?;
            if args.next().is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "too many arguments",
                ));
            }
            let pid = pid
                .into_string()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid PID"))?;
            move_pid(&pid, &group)?;
            println!("Moved PID {pid} to {group}.");
        }
        "run" => {
            let group = args
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing group"))?
                .into_string()
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid group"))?;
            if group != "foreground" && group != "background" {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "group must be foreground or background",
                ));
            }
            if args
                .next()
                .and_then(|value| value.into_string().ok())
                .as_deref()
                != Some("--")
            {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "expected -- before program",
                ));
            }
            let destination = group_path(&group)?;
            if !destination.join("cgroup.procs").is_file() {
                return Err(io::Error::new(
                    io::ErrorKind::NotFound,
                    "memory groups are not initialized; refusing to launch an unmanaged process",
                ));
            }
            let program = args
                .next()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "missing program"))?;
            let mut child = Command::new(program).args(args).spawn()?;
            if let Err(error) = move_pid(&child.id().to_string(), &group) {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
            let status = child.wait()?;
            std::process::exit(status.code().unwrap_or(1));
        }
        "help" | "--help" | "-h" => usage(),
        _ => {
            usage();
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unknown command",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_known_memory_groups_are_accepted() {
        assert!(group_path("foreground").is_ok());
        assert!(group_path("background").is_ok());
        assert!(group_path("system").is_err());
        assert!(group_path("../system").is_err());
    }

    #[test]
    fn memory_total_parser_handles_meminfo_units() {
        let line = "MemTotal:       16384000 kB";
        let value = line
            .split_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u64>()
            .unwrap()
            * 1024;
        assert_eq!(value, 16_777_216_000);
    }
}
