mod memory;

use std::ffi::CString;
use std::io;
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

use rustix::mount::{MountFlags, mount};
use rustix::process::{Pid, WaitOptions, wait};
use rustix::system::sethostname;

fn mount_fs(target: &str, filesystem: &str, data: Option<&str>) -> io::Result<()> {
    std::fs::create_dir_all(target)?;

    let data = data
        .map(CString::new)
        .transpose()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid mount data"))?;

    let flags = match filesystem {
        "devtmpfs" => MountFlags::NOSUID,
        "devpts" => MountFlags::NOSUID | MountFlags::NOEXEC,
        "tmpfs" => MountFlags::NOSUID | MountFlags::NODEV,
        _ => MountFlags::empty(),
    };

    match mount(
        "none",
        Path::new(target),
        filesystem,
        flags,
        data.as_deref(),
    ) {
        Ok(()) => Ok(()),
        Err(error) if error == rustix::io::Errno::BUSY => Ok(()),
        Err(error) => Err(io::Error::from(error)),
    }
}

fn prepare_system() -> io::Result<()> {
    for (target, filesystem, data) in [
        ("/proc", "proc", None),
        ("/sys", "sysfs", None),
        ("/sys/fs/cgroup", "cgroup2", None),
        ("/dev", "devtmpfs", None),
        ("/dev/pts", "devpts", Some("mode=0620,ptmxmode=0666")),
        ("/dev/shm", "tmpfs", Some("mode=1777")),
        ("/run", "tmpfs", Some("mode=0755")),
        ("/tmp", "tmpfs", Some("mode=1777,nosuid,nodev")),
    ] {
        if let Err(error) = mount_fs(target, filesystem, data) {
            eprintln!("rustshell-init: cannot mount {target}: {error}");
            if target != "/tmp" && target != "/sys/fs/cgroup" {
                return Err(error);
            }
        }
    }

    if !Path::new("/dev/ptmx").exists() {
        std::os::unix::fs::symlink("pts/ptmx", "/dev/ptmx")?;
    }

    sethostname(b"rustshell").map_err(io::Error::from)?;
    Ok(())
}

fn load_module_for_alias(alias: &str) {
    if alias.is_empty() || alias.contains('\0') {
        return;
    }
    // modprobe resolves modules.alias/modules.dep and loads dependencies.
    match Command::new("modprobe").arg("--").arg(alias).status() {
        Ok(status) if status.success() => eprintln!("rustshell-init: driver loaded for {alias}"),
        Ok(status) => eprintln!("rustshell-init: no driver for {alias} ({status})"),
        Err(error) => eprintln!("rustshell-init: modprobe unavailable for {alias}: {error}"),
    }
}

fn scan_device_bus(path: &str) {
    let entries = match std::fs::read_dir(path) {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("rustshell-init: cannot scan {path}: {error}");
            return;
        }
    };
    for entry in entries.flatten() {
        if let Ok(alias) = std::fs::read_to_string(entry.path().join("modalias")) {
            load_module_for_alias(alias.trim());
        }
    }
}

fn initialize_hardware() {
    if Path::new("/lib/firmware").is_dir() {
        eprintln!("rustshell-init: firmware directory available");
    } else {
        eprintln!("rustshell-init: /lib/firmware missing; firmware-dependent devices may fail");
    }
    scan_device_bus("/sys/bus/pci/devices");
    scan_device_bus("/sys/bus/usb/devices");
    for module in ["usbhid", "hid_generic", "evdev", "psmouse", "atkbd"] {
        let _ = Command::new("modprobe").arg(module).status();
    }
}

fn configure_network() {
    let _ = Command::new("ip")
        .args(["link", "set", "lo", "up"])
        .status();
    let entries = match std::fs::read_dir("/sys/class/net") {
        Ok(entries) => entries,
        Err(error) => {
            eprintln!("rustshell-init: cannot enumerate network interfaces: {error}");
            return;
        }
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name == "lo" || name.is_empty() {
            continue;
        }
        let _ = Command::new("ip")
            .args(["link", "set", "dev", &name, "up"])
            .status();
        let _ = Command::new("udhcpc")
            .args(["-i", &name, "-n", "-q"])
            .status();
    }
}

fn start_uevent_listener() {
    if let Err(error) = thread::Builder::new()
        .name("uevent-listener".to_owned())
        .spawn(listen_for_uevents)
    {
        eprintln!("rustshell-init: cannot start uevent listener: {error}");
    }
}

fn listen_for_uevents() {
    const NETLINK_KOBJECT_UEVENT: libc::c_int = 15;

    let socket = unsafe {
        libc::socket(
            libc::AF_NETLINK,
            libc::SOCK_DGRAM | libc::SOCK_CLOEXEC,
            NETLINK_KOBJECT_UEVENT,
        )
    };

    if socket < 0 {
        eprintln!(
            "rustshell-init: netlink socket failed: {}",
            io::Error::last_os_error()
        );
        return;
    }

    let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
    address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
    address.nl_pid = 0;
    address.nl_groups = 1;

    let bind_result = unsafe {
        libc::bind(
            socket,
            (&address as *const libc::sockaddr_nl).cast(),
            std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
        )
    };

    if bind_result < 0 {
        eprintln!(
            "rustshell-init: netlink bind failed: {}",
            io::Error::last_os_error()
        );
        unsafe { libc::close(socket) };
        return;
    }

    let mut buffer = [0_u8; 8192];
    loop {
        let count = unsafe { libc::recv(socket, buffer.as_mut_ptr().cast(), buffer.len(), 0) };

        if count < 0 {
            let error = io::Error::last_os_error();
            if error.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            eprintln!("rustshell-init: netlink receive failed: {error}");
            thread::sleep(Duration::from_secs(1));
            continue;
        }

        if count == 0 {
            continue;
        }

        let mut action = "unknown";
        let mut device = "unknown";
        for field in buffer[..count as usize].split(|byte| *byte == 0) {
            let Ok(field) = std::str::from_utf8(field) else {
                continue;
            };
            if let Some(value) = field.strip_prefix("ACTION=") {
                action = value;
            } else if let Some(value) = field.strip_prefix("DEVPATH=") {
                device = value;
            }
        }

        eprintln!("rustshell-init: uevent action={action} devpath={device}");
        if action == "add" {
            if let Some(alias) = buffer[..count as usize]
                .split(|byte| *byte == 0)
                .filter_map(|field| std::str::from_utf8(field).ok())
                .find_map(|field| field.strip_prefix("MODALIAS="))
            {
                load_module_for_alias(alias);
                configure_network();
            }
        }
    }
}

fn choose_shell() -> Option<&'static str> {
    ["/bin/nu", "/bin/ash", "/bin/sh"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
}

fn start_shell(path: &str) -> io::Result<Child> {
    let mut command = Command::new(path);
    if path.ends_with("/nu") {
        command.arg("--login");
    } else {
        // BusyBox ash and Alpine /bin/sh use -l for a login shell.
        command.arg("-l");
    }
    let child = command.spawn()?;
    if let Err(error) = memory::place_process(child.id(), "foreground") {
        eprintln!(
            "rustshell-init: interactive shell remains in system cgroup; foreground policy unavailable: {error}"
        );
    }
    Ok(child)
}

fn supervise_shell(path: &str) -> ! {
    loop {
        println!();
        println!("RustShell-Os — minimal Rust-powered Linux");
        println!("Host: rustshell | PID 1: rustshell-init");
        println!("Type 'exit' to restart the login shell.");
        println!();

        match start_shell(path) {
            Ok(child) => {
                let shell_pid = Pid::from_child(&child);

                // PID 1 must reap every child, not only the interactive shell.
                loop {
                    match wait(WaitOptions::empty()) {
                        Ok(Some((pid, _status))) if pid == shell_pid => break,
                        Ok(Some((_pid, _status))) => continue,
                        Ok(None) => continue,
                        Err(error) => {
                            eprintln!("rustshell-init: wait failed: {error}");
                            thread::sleep(Duration::from_secs(1));
                            break;
                        }
                    }
                }

                drop(child);
            }
            Err(error) => {
                eprintln!("rustshell-init: cannot start {path}: {error}");
                thread::sleep(Duration::from_secs(2));
            }
        }
    }
}

fn main() {
    if std::process::id() != 1 {
        eprintln!("rustshell-init must run as PID 1");
        std::process::exit(1);
    }

    if let Err(error) = prepare_system() {
        eprintln!("rustshell-init: system setup failed: {error}");
        loop {
            thread::sleep(Duration::from_secs(3600));
        }
    }

    // The root-level project script is copied into the initramfs by xtask.
    // Run it through the already-required POSIX shell; it uses only printf.
    if let Err(error) = std::fs::create_dir_all("/var/log") {
        eprintln!("rustshell-init: cannot create /var/log for boot message: {error}");
    } else {
        match Command::new("/bin/sh").arg("/boot-message.sh").status() {
            Ok(status) if status.success() => {}
            Ok(status) => eprintln!("rustshell-init: boot message script exited with {status}"),
            Err(error) => eprintln!("rustshell-init: cannot run /boot-message.sh: {error}"),
        }
    }

    if let Err(error) = memory::initialize_cgroups() {
        eprintln!("rustshell-init: memory manager unavailable: {error}");
    }

    initialize_hardware();
    configure_network();
    start_uevent_listener();

    match choose_shell() {
        Some(path) => supervise_shell(path),
        None => {
            eprintln!("rustshell-init: no supported shell found (/bin/nu, /bin/ash, /bin/sh)");
            loop {
                thread::sleep(Duration::from_secs(3600));
            }
        }
    }
}
