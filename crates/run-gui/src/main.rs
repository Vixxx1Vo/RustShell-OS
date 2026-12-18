use std::env;
use std::ffi::OsString;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

fn current_tty() -> io::Result<PathBuf> {
    if unsafe { libc::isatty(libc::STDIN_FILENO) } != 1 {
        return Err(io::Error::new(
            io::ErrorKind::NotConnected,
            "stdin is not a terminal; run this command from the system console",
        ));
    }

    let mut buffer = [0_i8; 256];
    let result = unsafe { libc::ttyname_r(libc::STDIN_FILENO, buffer.as_mut_ptr(), buffer.len()) };
    if result != 0 {
        return Err(io::Error::from_raw_os_error(result));
    }

    let bytes = unsafe { std::ffi::CStr::from_ptr(buffer.as_ptr()) }.to_bytes();
    let path = PathBuf::from(std::ffi::OsStr::from_bytes(bytes));
    let metadata = fs::metadata(&path)?;
    if !metadata.file_type().is_char_device() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "the controlling terminal is not a character device",
        ));
    }
    Ok(path)
}

fn ensure_runtime_dir() -> io::Result<PathBuf> {
    let uid = unsafe { libc::getuid() };
    let path = env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(format!("/run/user/{uid}")));

    fs::create_dir_all(&path)?;
    let metadata = fs::metadata(&path)?;
    if !metadata.is_dir() || metadata.uid() != uid {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("{} must be a directory owned by uid {uid}", path.display()),
        ));
    }
    fs::set_permissions(&path, fs::Permissions::from_mode(0o700))?;
    Ok(path)
}

fn verify_active_vt(tty: &Path) -> io::Result<()> {
    // tty0 exposes the VT that currently owns the physical console.
    // Pseudoterminals and serial consoles do not have this sysfs entry; those
    // are intentionally rejected because this launcher is for DRM/KMS sessions.
    let active = fs::read_to_string("/sys/class/tty/tty0/active")?;
    let active = active.trim();
    let tty_name = tty
        .file_name()
        .and_then(|name| name.to_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "invalid TTY name"))?;

    if tty_name != active {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!(
                "{} is not the active virtual terminal (active: {active})",
                tty.display()
            ),
        ));
    }
    Ok(())
}

fn usage() {
    eprintln!("run-gui — launch one application in a temporary Cage Wayland session");
    eprintln!();
    eprintln!("Usage: run-gui <application> [arguments...]");
    eprintln!("Environment: RUSTSHELL_CAGE may select the Cage executable (default: cage)");
}

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(application) = args.next() else {
        usage();
        return ExitCode::from(2);
    };

    if application == OsString::from("--help") || application == OsString::from("-h") {
        usage();
        return ExitCode::SUCCESS;
    }

    if application == OsString::from("--version") {
        println!("run-gui {}", env!("CARGO_PKG_VERSION"));
        return ExitCode::SUCCESS;
    }

    let application_args: Vec<OsString> = args.collect();
    let tty = match current_tty() {
        Ok(tty) => tty,
        Err(error) => {
            eprintln!("run-gui: cannot identify controlling TTY: {error}");
            return ExitCode::FAILURE;
        }
    };

    if let Err(error) = verify_active_vt(&tty) {
        eprintln!("run-gui: refusing to start graphics: {error}");
        return ExitCode::FAILURE;
    }

    let runtime_dir = match ensure_runtime_dir() {
        Ok(path) => path,
        Err(error) => {
            eprintln!("run-gui: cannot prepare XDG_RUNTIME_DIR: {error}");
            return ExitCode::FAILURE;
        }
    };

    let cage = env::var_os("RUSTSHELL_CAGE").unwrap_or_else(|| OsString::from("cage"));
    eprintln!(
        "run-gui: starting {:?} on active console {}",
        application,
        tty.display()
    );

    // Cage owns the temporary Wayland/DRM session. When it exits, its
    // compositor resources and any Xwayland instance it started are released.
    // No shell is involved: arguments are passed directly as OS strings.
    let status = Command::new(&cage)
        .env("XDG_RUNTIME_DIR", &runtime_dir)
        .arg("--")
        .arg(&application)
        .args(&application_args)
        .status();

    match status {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("run-gui: cannot execute Cage {:?}: {error}", cage);
            ExitCode::FAILURE
        }
    }
}
