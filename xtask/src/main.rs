use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const X86_TARGET: &str = "i686-unknown-linux-musl";
const X64_TARGET: &str = "x86_64-unknown-linux-musl";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum ImageArch {
    X86,
    X86_64,
}

impl ImageArch {
    fn parse(value: &str) -> Result<Self, String> {
        match value {
            "x86" | "i686" => Ok(Self::X86),
            "x86_64" | "amd64" => Ok(Self::X86_64),
            _ => Err(format!(
                "unsupported image architecture {value:?}; use x86 or x86_64"
            )),
        }
    }

    fn target(self) -> &'static str {
        match self {
            Self::X86 => X86_TARGET,
            Self::X86_64 => X64_TARGET,
        }
    }

    fn qemu(self) -> &'static str {
        match self {
            Self::X86 => "qemu-system-i386",
            Self::X86_64 => "qemu-system-x86_64",
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::X86 => "x86",
            Self::X86_64 => "x86_64",
        }
    }
}

fn run(program: &str, arguments: &[&OsStr], label: &str) -> Result<(), String> {
    let status = Command::new(program)
        .args(arguments)
        .status()
        .map_err(|error| format!("cannot start {program} for {label}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{label} failed with {status}"))
    }
}

fn run_cargo(arguments: &[&str], label: &str) -> Result<(), String> {
    let cargo = env::var_os("RUSTSHELL_CARGO").unwrap_or_else(|| "cargo".into());
    let status = Command::new(cargo)
        .args(arguments)
        .status()
        .map_err(|error| format!("cannot start cargo for {label}: {error}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("{label} failed with {status}"))
    }
}

fn copy_binary(target: &str, crate_name: &str, destination: &Path) -> Result<(), String> {
    let source = Path::new("target")
        .join(target)
        .join("release")
        .join(crate_name);
    if !source.is_file() {
        return Err(format!(
            "expected build output is missing: {}",
            source.display()
        ));
    }
    if let Some(parent) = destination.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    fs::copy(&source, destination).map_err(|e| {
        format!(
            "cannot copy {} to {}: {e}",
            source.display(),
            destination.display()
        )
    })?;
    Ok(())
}

fn collect_paths(current: &Path, rootfs_dev: &Path, output: &mut Vec<PathBuf>) -> io::Result<()> {
    let mut children = fs::read_dir(current)?
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()?;
    children.sort();
    for child in children {
        if child != rootfs_dev && child.starts_with(rootfs_dev) {
            continue;
        }
        output.push(child.clone());
        let metadata = fs::symlink_metadata(&child)?;
        if metadata.is_dir() && !metadata.file_type().is_symlink() {
            collect_paths(&child, rootfs_dev, output)?;
        }
    }
    Ok(())
}

fn write_newc_entry(
    output: &mut File,
    name: &[u8],
    mode: u32,
    inode: u32,
    links: u32,
    modified: u32,
    data: &[u8],
    device_major: u32,
    device_minor: u32,
) -> io::Result<()> {
    let mut header = String::from("070701");
    let fields = [
        inode,
        mode,
        0, // uid
        0, // gid
        links,
        modified,
        data.len() as u32,
        0, // devmajor
        0, // devminor
        device_major,
        device_minor,
        name.len() as u32 + 1,
        0, // checksum
    ];
    for field in fields {
        header.push_str(&format!("{field:08x}"));
    }
    output.write_all(header.as_bytes())?;
    output.write_all(name)?;
    output.write_all(&[0])?;
    while output.stream_position()? % 4 != 0 {
        output.write_all(&[0])?;
    }
    output.write_all(data)?;
    while output.stream_position()? % 4 != 0 {
        output.write_all(&[0])?;
    }
    Ok(())
}

fn write_tree_entry(root: &Path, path: &Path, output: &mut File, inode: u32) -> io::Result<()> {
    let metadata = fs::symlink_metadata(path)?;
    let relative = path.strip_prefix(root).unwrap_or(path);
    let name = relative.as_os_str().as_bytes();
    let mut data = Vec::new();
    let mode = metadata.mode();
    let mut links = 1;

    if metadata.file_type().is_symlink() {
        data = fs::read_link(path)?.as_os_str().as_bytes().to_vec();
    } else if metadata.is_file() {
        File::open(path)?.read_to_end(&mut data)?;
    } else if metadata.is_dir() {
        links = 2;
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("unsupported special file in rootfs: {}", path.display()),
        ));
    }

    write_newc_entry(
        output,
        name,
        mode,
        inode,
        links,
        metadata.mtime().max(0) as u32,
        &data,
        0,
        0,
    )
}

fn write_initramfs(root: &Path, destination: &Path) -> Result<(), String> {
    let mut paths = Vec::new();
    collect_paths(root, &root.join("dev"), &mut paths)
        .map_err(|e| format!("cannot walk rootfs: {e}"))?;
    let mut output = File::create(destination)
        .map_err(|e| format!("cannot create {}: {e}", destination.display()))?;

    let root_metadata = fs::metadata(root).map_err(|e| e.to_string())?;
    write_newc_entry(
        &mut output,
        b".",
        root_metadata.mode(),
        1,
        2,
        root_metadata.mtime().max(0) as u32,
        &[],
        0,
        0,
    )
    .map_err(|e| e.to_string())?;

    for (index, path) in paths.iter().enumerate() {
        write_tree_entry(root, path, &mut output, index as u32 + 2)
            .map_err(|e| format!("cannot archive {}: {e}", path.display()))?;
    }

    // Linux needs a console device before PID 1 can mount devtmpfs.
    let devices = [
        ("dev/console", 0o020600, 5, 1),
        ("dev/null", 0o020666, 1, 3),
        ("dev/tty", 0o020666, 5, 0),
    ];
    for (index, (name, mode, major, minor)) in devices.iter().enumerate() {
        write_newc_entry(
            &mut output,
            name.as_bytes(),
            *mode,
            paths.len() as u32 + index as u32 + 2,
            1,
            0,
            &[],
            *major,
            *minor,
        )
        .map_err(|e| e.to_string())?;
    }

    write_newc_entry(&mut output, b"TRAILER!!!", 0, 0, 1, 0, &[], 0, 0)
        .map_err(|e| e.to_string())?;
    output.flush().map_err(|e| e.to_string())?;
    Ok(())
}

fn ensure_directory(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

fn build_image(arch: ImageArch, kernel_image: &Path, alpine_archive: &Path, output_iso: &Path) -> Result<(), String> {
    if !alpine_archive.is_file() {
        return Err(format!(
            "Alpine minirootfs archive not found: {}",
            alpine_archive.display()
        ));
    }
    if !kernel_image.is_file() || fs::metadata(kernel_image).map_err(|e| e.to_string())?.len() == 0 {
        return Err(format!("prebuilt Linux kernel image is missing or empty: {}", kernel_image.display()));
    }

    run_cargo(
        &[
            "build",
            "--release",
            "--workspace",
            "--target",
            arch.target(),
        ],
        "cross-compiling RustShell userspace",
    )?;

    let staging = PathBuf::from("target")
        .join("rustshell-image")
        .join(arch.as_str());
    if staging.exists() {
        fs::remove_dir_all(&staging)
            .map_err(|e| format!("cannot clean {}: {e}", staging.display()))?;
    }
    let rootfs = staging.join("rootfs");
    let iso_root = staging.join("iso");
    ensure_directory(&rootfs)?;

    let status = Command::new("tar")
        .arg("-xzf")
        .arg(alpine_archive)
        .arg("-C")
        .arg(&rootfs)
        .status()
        .map_err(|e| format!("cannot start tar to unpack Alpine minirootfs: {e}"))?;
    if !status.success() {
        return Err(format!("Alpine minirootfs extraction failed with {status}"));
    }

    if !rootfs.join("bin/ash").exists() && !rootfs.join("bin/sh").exists() {
        return Err(
            "Alpine rootfs has no /bin/ash or /bin/sh; provide an Alpine minirootfs archive"
                .to_owned(),
        );
    }

    copy_binary(
        arch.target(),
        "rustshell-init",
        &rootfs.join("sbin/rustshell-init"),
    )?;
    copy_binary(
        arch.target(),
        "repo-guard",
        &rootfs.join("usr/bin/repo-guard"),
    )?;
    copy_binary(arch.target(), "run-gui", &rootfs.join("usr/bin/run-gui"))?;

    let branch = env::var("RUSTSHELL_ALPINE_BRANCH").unwrap_or_else(|_| "v3.25".to_owned());
    let repositories = format!(
        "https://dl-cdn.alpinelinux.org/alpine/{branch}/main\nhttps://dl-cdn.alpinelinux.org/alpine/{branch}/community\n"
    );
    ensure_directory(&rootfs.join("etc/apk"))?;
    fs::write(rootfs.join("etc/apk/repositories"), repositories)
        .map_err(|e| format!("cannot write Alpine repositories: {e}"))?;
    fs::write(rootfs.join("etc/hostname"), "rustshell\n")
        .map_err(|e| format!("cannot write hostname: {e}"))?;

    ensure_directory(&rootfs.join("run"))?;
    ensure_directory(&rootfs.join("tmp"))?;
    ensure_directory(&rootfs.join("dev"))?;
    ensure_directory(&rootfs.join("proc"))?;
    ensure_directory(&rootfs.join("sys"))?;

    ensure_directory(&iso_root.join("boot/grub"))?;
    fs::copy(kernel_image, iso_root.join("boot/vmlinuz"))
        .map_err(|e| format!("cannot copy kernel into ISO tree: {e}"))?;
    write_initramfs(&rootfs, &iso_root.join("boot/initramfs.cpio"))?;

    let grub_config = r#"set default=0
set timeout=4
serial --unit=0 --speed=115200
terminal_input console serial
terminal_output console serial

menuentry "RustShell-Os" {
    echo "Booting RustShell-Os..."
    linux /boot/vmlinuz console=tty0 console=ttyS0,115200n8 earlycon=uart,io,0x3f8,115200 rdinit=/sbin/rustshell-init panic=5
    initrd /boot/initramfs.cpio
}
"#;
    fs::write(iso_root.join("boot/grub/grub.cfg"), grub_config)
        .map_err(|e| format!("cannot write GRUB configuration: {e}"))?;

    if let Some(parent) = output_iso.parent() {
        ensure_directory(parent)?;
    }
    let output_arg = output_iso.as_os_str();
    let iso_arg = iso_root.as_os_str();
    run(
        "grub-mkrescue",
        &[OsStr::new("-o"), output_arg, iso_arg],
        "building bootable hybrid ISO with grub-mkrescue",
    )?;
    println!("Created {} ({})", output_iso.display(), arch.as_str());
    Ok(())
}

fn run_qemu(arch: ImageArch, iso: &Path) -> Result<(), String> {
    if !iso.is_file() {
        return Err(format!("ISO not found: {}", iso.display()));
    }
    let status = Command::new(arch.qemu())
        .arg("-m")
        .arg("1024")
        .arg("-cdrom")
        .arg(iso)
        .arg("-boot")
        .arg("d")
        .arg("-display")
        .arg("none")
        .arg("-serial")
        .arg("stdio")
        .arg("-no-reboot")
        .status()
        .map_err(|e| format!("cannot start {}: {e}", arch.qemu()))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("QEMU exited with {status}"))
    }
}

fn run_qemu_smoke(arch: ImageArch, iso: &Path) -> Result<(), String> {
    use std::thread;
    use std::time::{Duration, Instant};

    if !iso.is_file() {
        return Err(format!("ISO not found: {}", iso.display()));
    }
    let log = PathBuf::from("target").join(format!("rustshell-{}-serial.log", arch.as_str()));
    if let Some(parent) = log.parent() {
        ensure_directory(parent)?;
    }
    let log_file = File::create(&log).map_err(|e| format!("cannot create serial log: {e}"))?;
    let mut child = Command::new(arch.qemu())
        .arg("-accel")
        .arg("tcg")
        .arg("-m")
        .arg("1024")
        .arg("-cdrom")
        .arg(iso)
        .arg("-boot")
        .arg("d")
        .arg("-display")
        .arg("none")
        .arg("-serial")
        .arg(format!("file:{}", log.display()))
        .arg("-monitor")
        .arg("none")
        .arg("-no-reboot")
        .spawn()
        .map_err(|e| format!("cannot start {}: {e}", arch.qemu()))?;
    drop(log_file);

    let deadline = Instant::now() + Duration::from_secs(45);
    let mut exited = false;
    while Instant::now() < deadline {
        if let Some(status) = child.try_wait().map_err(|e| e.to_string())? {
            exited = true;
            if !status.success() {
                return Err(format!("QEMU exited early with {status}"));
            }
            break;
        }
        if fs::read_to_string(&log)
            .unwrap_or_default()
            .contains("RustShell-Os")
        {
            let _ = child.kill();
            let _ = child.wait();
            println!("QEMU boot smoke test passed; PID 1 banner detected.");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(250));
    }

    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
    let output = fs::read_to_string(&log).unwrap_or_default();
    if output.contains("RustShell-Os") {
        println!("QEMU boot smoke test passed; PID 1 banner detected.");
        Ok(())
    } else {
        let excerpt: String = output
            .chars()
            .rev()
            .take(6000)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        Err(format!(
            "QEMU did not reach the RustShell PID 1 banner within 45 seconds; serial log: {}\n--- serial output ---\n{}",
            log.display(),
            excerpt
        ))
    }
}

fn print_help() {
    println!("RustShell-Os native task runner");
    println!();
    println!("Commands:");
    println!("  cargo xtask check");
    println!("  cargo xtask test");
    println!("  cargo xtask fmt");
    println!("  cargo xtask image <x86|x86_64> <vmlinuz> <alpine-minirootfs.tar.gz> [output.iso]");
    println!("  cargo xtask qemu <x86|x86_64> <image.iso>");
    println!("  cargo xtask smoke <x86|x86_64> <image.iso>");
    println!();
    println!("Image prerequisites: tar, grub-mkrescue, xorriso, a prebuilt upstream Linux kernel image,");
    println!("and an Alpine minirootfs archive for the selected architecture.");
    println!("Kernel compilation and stable-version tracking are handled by GitHub Actions, not the running OS.");
    println!("Set RUSTSHELL_ALPINE_BRANCH to override the default Alpine branch (v3.25).");
    println!("Set RUSTSHELL_CARGO to use a cross-compilation frontend such as cross.");
    println!("No shell scripts or Makefiles are used by the build system.");
}

fn execute() -> Result<(), String> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "help".to_owned());

    match command.as_str() {
        "check" => {
            if args.next().is_some() {
                return Err("cargo xtask check accepts no extra arguments".to_owned());
            }
            run_cargo(&["check", "--workspace"], "workspace check")
        }
        "test" => {
            if args.next().is_some() {
                return Err("cargo xtask test accepts no extra arguments".to_owned());
            }
            run_cargo(&["test", "--workspace"], "workspace tests")
        }
        "fmt" => {
            if args.next().is_some() {
                return Err("cargo xtask fmt accepts no extra arguments".to_owned());
            }
            run_cargo(&["fmt", "--all", "--", "--check"], "format check")
        }
        "image" => {
            let arch = args
                .next()
                .ok_or_else(|| "missing image architecture".to_owned())?;
            let kernel = args
                .next()
                .ok_or_else(|| "missing prebuilt Linux kernel image (vmlinuz)".to_owned())?;
            let archive = args
                .next()
                .ok_or_else(|| "missing Alpine minirootfs archive".to_owned())?;
            let output = args.next();
            if args.next().is_some() {
                return Err("too many arguments for image command".to_owned());
            }
            let arch = ImageArch::parse(&arch)?;
            let archive = PathBuf::from(archive);
            let output = output.map(PathBuf::from).unwrap_or_else(|| {
                PathBuf::from("target").join(format!("rustshell-{}.iso", arch.as_str()))
            });
            build_image(arch, &PathBuf::from(kernel), &archive, &output)
        }
        "qemu" => {
            let arch = args
                .next()
                .ok_or_else(|| "missing QEMU architecture".to_owned())?;
            let iso = args.next().ok_or_else(|| "missing ISO path".to_owned())?;
            if args.next().is_some() {
                return Err("too many arguments for qemu command".to_owned());
            }
            run_qemu(ImageArch::parse(&arch)?, &PathBuf::from(iso))
        }
        "smoke" => {
            let arch = args
                .next()
                .ok_or_else(|| "missing smoke-test architecture".to_owned())?;
            let iso = args.next().ok_or_else(|| "missing ISO path".to_owned())?;
            if args.next().is_some() {
                return Err("too many arguments for smoke command".to_owned());
            }
            run_qemu_smoke(ImageArch::parse(&arch)?, &PathBuf::from(iso))
        }
        "help" | "--help" | "-h" => {
            if args.next().is_some() {
                return Err("help accepts no extra arguments".to_owned());
            }
            print_help();
            Ok(())
        }
        other => Err(format!("unknown command: {other}")),
    }
}

fn main() -> ExitCode {
    match execute() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}
