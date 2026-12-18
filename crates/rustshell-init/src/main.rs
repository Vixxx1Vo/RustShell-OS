use std::ffi::{CStr, CString};
use std::io;
use std::path::Path;
use std::process::{Child, Command};
use std::thread;
use std::time::Duration;

use rustix::mount::{mount, MountFlags};
use rustix::process::{wait, Pid, WaitOptions};
use rustix::system::sethostname;

fn mount_fs(target: &str, filesystem: &str, data: Option<&str>) -> io::Result<()> {
    std::fs::create_dir_all(target)?;

    let filesystem = CString::new(filesystem)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid filesystem name"))?;
    let data = data
        .map(CString::new)
        .transpose()
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid mount data"))?;

    match mount(
        None::<&CStr>,
        Path::new(target),
        Some(filesystem.as_c_str()),
        MountFlags::empty(),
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
        ("/dev", "devtmpfs", None),
        ("/tmp", "tmpfs", Some("mode=1777,nosuid,nodev")),
    ] {
        if let Err(error) = mount_fs(target, filesystem, data) {
            eprintln!("rustshell-init: cannot mount {target}: {error}");
            if target != "/tmp" {
                return Err(error);
            }
        }
    }

    sethostname(b"rustshell").map_err(io::Error::from)?;
    Ok(())
}

fn choose_shell() -> Option<&'static str> {
    ["/bin/nu", "/bin/ash", "/bin/sh"]
        .into_iter()
        .find(|path| Path::new(path).is_file())
}

fn start_shell(path: &str) -> io::Result<Child> {
    Command::new(path)
        .arg("--login")
        .spawn()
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
