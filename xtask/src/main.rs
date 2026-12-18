use std::env;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::os::unix::fs::symlink;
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

fn copy_firmware_tree(source: &Path, destination: &Path) -> Result<(), String> {
    let metadata = fs::symlink_metadata(source)
        .map_err(|error| format!("cannot inspect firmware path {}: {error}", source.display()))?;
    if metadata.file_type().is_symlink() {
        let target = fs::read_link(source).map_err(|error| {
            format!("cannot read firmware symlink {}: {error}", source.display())
        })?;
        if let Some(parent) = destination.parent() {
            ensure_directory(parent)?;
        }
        symlink(target, destination).map_err(|error| {
            format!("cannot copy firmware symlink {}: {error}", source.display())
        })?;
    } else if metadata.is_dir() {
        ensure_directory(destination)?;
        let entries = fs::read_dir(source).map_err(|error| {
            format!(
                "cannot list firmware directory {}: {error}",
                source.display()
            )
        })?;
        for entry in entries {
            let entry = entry.map_err(|error| error.to_string())?;
            copy_firmware_tree(&entry.path(), &destination.join(entry.file_name()))?;
        }
    } else if metadata.is_file() {
        if let Some(parent) = destination.parent() {
            ensure_directory(parent)?;
        }
        fs::copy(source, destination).map_err(|error| {
            format!(
                "cannot copy firmware file {} to {}: {error}",
                source.display(),
                destination.display()
            )
        })?;
    } else {
        return Err(format!("unsupported firmware object: {}", source.display()));
    }
    Ok(())
}

fn install_optional_firmware(rootfs: &Path) -> Result<(), String> {
    let Some(source) = env::var_os("RUSTSHELL_FIRMWARE_DIR") else {
        println!(
            "No external firmware bundle configured; set RUSTSHELL_FIRMWARE_DIR to include one."
        );
        return Ok(());
    };
    let source = PathBuf::from(source);
    if !source.is_dir() {
        return Err(format!(
            "RUSTSHELL_FIRMWARE_DIR is not a directory: {}",
            source.display()
        ));
    }
    let destination = rootfs.join("lib/firmware");
    copy_firmware_tree(&source, &destination)?;
    println!("Installed firmware bundle from {}.", source.display());
    Ok(())
}

fn ensure_directory(path: &Path) -> Result<(), String> {
    fs::create_dir_all(path).map_err(|e| format!("cannot create {}: {e}", path.display()))
}

const KERNEL_RELEASES_URL: &str = "https://www.kernel.org/releases.json";

fn latest_stable_kernel_version() -> Result<String, String> {
    let metadata = Command::new("curl")
        .args(["--fail", "--location", "--retry", "3", KERNEL_RELEASES_URL])
        .output()
        .map_err(|error| format!("cannot start curl to query kernel.org releases: {error}"))?;
    if !metadata.status.success() {
        return Err(format!(
            "kernel.org release metadata request failed with {}",
            metadata.status
        ));
    }
    let document = String::from_utf8(metadata.stdout)
        .map_err(|error| format!("kernel.org returned non-UTF-8 release metadata: {error}"))?;
    let stable = document
        .split_once("\"latest_stable\"")
        .map(|(_, tail)| tail)
        .ok_or_else(|| "kernel.org releases.json has no latest_stable entry".to_owned())?;
    let version_field = stable
        .split_once("\"version\"")
        .map(|(_, tail)| tail)
        .ok_or_else(|| "kernel.org latest_stable entry has no version".to_owned())?;
    let value = version_field
        .split_once(':')
        .map(|(_, tail)| tail.trim_start())
        .ok_or_else(|| "kernel.org latest_stable version is malformed".to_owned())?;
    let version = value
        .strip_prefix('"')
        .and_then(|tail| tail.split_once('"').map(|(version, _)| version))
        .ok_or_else(|| "kernel.org latest_stable version is not a string".to_owned())?
        .to_owned();
    if version.is_empty() || !version.chars().all(|c| c.is_ascii_digit() || c == '.') {
        return Err(format!(
            "kernel.org returned an invalid stable version: {version:?}"
        ));
    }
    Ok(version)
}

fn kernel_source_version(source: &Path) -> Result<String, String> {
    for required in [
        "Makefile",
        "arch/x86/Makefile",
        "scripts/kconfig/Makefile",
        "drivers/nvme/target/Kconfig",
        "drivers/nvme/target/Makefile",
    ] {
        if !source.join(required).is_file() {
            return Err(format!(
                "incomplete Linux source tree: missing kernel/linux/{required}; re-import the full upstream source"
            ));
        }
    }
    let makefile = fs::read_to_string(source.join("Makefile"))
        .map_err(|error| format!("cannot read local Linux Makefile: {error}"))?;
    let mut fields = [None, None, None];
    for line in makefile.lines() {
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let index = match key.trim() {
            "VERSION" => 0,
            "PATCHLEVEL" => 1,
            "SUBLEVEL" => 2,
            _ => continue,
        };
        fields[index] = Some(value.trim().to_owned());
    }
    if fields.iter().any(Option::is_none) {
        return Err(
            "kernel/linux/Makefile is not a complete upstream Linux source tree".to_owned(),
        );
    }
    Ok(fields
        .into_iter()
        .map(Option::unwrap)
        .collect::<Vec<_>>()
        .join("."))
}

fn vendor_kernel_source() -> Result<(), String> {
    let version = latest_stable_kernel_version()?;
    let major = version
        .split('.')
        .next()
        .ok_or_else(|| "invalid kernel version".to_owned())?;
    let archive_name = format!("linux-{version}.tar.xz");
    let archive_url = format!("https://cdn.kernel.org/pub/linux/kernel/v{major}.x/{archive_name}");
    let staging = PathBuf::from("target/kernel-vendor");
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| e.to_string())?;
    }
    ensure_directory(&staging)?;
    let archive = staging.join(&archive_name);
    let status = Command::new("curl")
        .args(["--fail", "--location", "--retry", "3", "--output"])
        .arg(&archive)
        .arg(&archive_url)
        .status()
        .map_err(|e| format!("cannot start curl for Linux {version}: {e}"))?;
    if !status.success() {
        return Err(format!("kernel.org download failed: {status}"));
    }
    let status = Command::new("tar")
        .arg("-xJf")
        .arg(&archive)
        .arg("-C")
        .arg(&staging)
        .status()
        .map_err(|e| format!("cannot start tar: {e}"))?;
    if !status.success() {
        return Err(format!("Linux archive extraction failed: {status}"));
    }
    let extracted = staging.join(format!("linux-{version}"));
    if !extracted.join("Makefile").is_file() || !extracted.join("arch/x86/boot").is_dir() {
        return Err("archive does not contain a complete Linux source tree".to_owned());
    }
    let destination = PathBuf::from("kernel/linux");
    if destination.exists() {
        fs::remove_dir_all(&destination)
            .map_err(|e| format!("cannot replace kernel/linux: {e}"))?;
    }
    fs::rename(&extracted, &destination)
        .map_err(|e| format!("cannot install Linux source: {e}"))?;
    let installed = kernel_source_version(&destination)?;
    if installed != version {
        return Err(format!(
            "version mismatch: expected {version}, found {installed}"
        ));
    }
    println!("Linux {version} is now a normal local directory at kernel/linux.");
    println!("Commit kernel/linux to Git; subsequent builds will not need kernel.org.");
    Ok(())
}

fn check_rust_kernel_toolchain() -> Result<(), String> {
    for (program, argument) in [
        ("rustc", "--version"),
        ("cargo", "--version"),
        ("bindgen", "--version"),
        ("clang", "--version"),
        ("llvm-config", "--version"),
    ] {
        let output = Command::new(program)
            .arg(argument)
            .output()
            .map_err(|error| {
                format!("Rust-for-Linux requires {program}; cannot execute it: {error}")
            })?;
        if !output.status.success() {
            return Err(format!("Rust-for-Linux tool {program} {argument} failed"));
        }
        let version = String::from_utf8_lossy(&output.stdout);
        println!(
            "Rust-for-Linux toolchain: {program}: {}",
            version.lines().next().unwrap_or("version unavailable")
        );
    }

    let sysroot = Command::new("rustc")
        .args(["--print", "sysroot"])
        .output()
        .map_err(|error| format!("cannot query rustc sysroot: {error}"))?;
    if !sysroot.status.success() {
        return Err("rustc --print sysroot failed".to_owned());
    }
    let sysroot = PathBuf::from(String::from_utf8_lossy(&sysroot.stdout).trim());
    let rust_src = sysroot.join("lib/rustlib/src/rust/library/core/Cargo.toml");
    if !rust_src.is_file() {
        return Err(format!(
            "Rust source component is missing at {}; install it with 'rustup component add rust-src'",
            rust_src.display()
        ));
    }
    println!("Rust-for-Linux toolchain: rust-src component found.");
    Ok(())
}

fn check_rust_toolchain() -> Result<(), String> {
    check_rust_kernel_toolchain()?;
    let output = Command::new("rustup")
        .args(["target", "list", "--installed"])
        .output()
        .map_err(|error| format!("cannot query rustup targets: {error}"))?;
    if !output.status.success() {
        return Err("rustup target list --installed failed".to_owned());
    }
    let installed = String::from_utf8_lossy(&output.stdout);
    for target in [X64_TARGET, X86_TARGET] {
        if !installed.lines().any(|line| line.trim() == target) {
            return Err(format!(
                "Rust target {target} is missing; install it with 'rustup target add {target}'"
            ));
        }
        println!("Rust userspace target installed: {target}");
    }
    Ok(())
}

fn build_upstream_kernel(arch: ImageArch) -> Result<PathBuf, String> {
    let source = PathBuf::from("kernel/linux");
    if !source.join("Makefile").is_file() {
        return Err("full Linux source is absent. Run 'cargo xtask vendor-kernel' once, then commit kernel/linux. Image builds never download or initialize kernel sources.".to_owned());
    }
    let version = kernel_source_version(&source)?;
    if let Ok(requested) = env::var("RUSTSHELL_KERNEL_VERSION") {
        if requested != version {
            return Err(format!(
                "requested Linux {requested}, but local kernel/linux contains {version}"
            ));
        }
    }
    let kernel_root = PathBuf::from("target/linux-kernel");
    ensure_directory(&kernel_root)?;
    let build = kernel_root.join(format!("build-{version}-{}", arch.as_str()));
    let arch_name = match arch {
        ImageArch::X86 => "x86",
        ImageArch::X86_64 => "x86_64",
    };
    let config_target = match arch {
        ImageArch::X86 => "i386_defconfig",
        ImageArch::X86_64 => "x86_64_defconfig",
    };
    ensure_directory(&build)?;
    let build = build
        .canonicalize()
        .map_err(|error| format!("cannot resolve kernel build directory: {error}"))?;
    let make = |arguments: &[&OsStr], label: &str| -> Result<(), String> {
        let status = Command::new("make")
            .arg("LLVM=1")
            .arg("-C")
            .arg(&source)
            .arg(format!("O={}", build.display()))
            .arg(format!("ARCH={arch_name}"))
            .args(arguments)
            .status()
            .map_err(|e| format!("cannot start make for {label}: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err(format!("{label} failed with {status}"))
        }
    };
    if !build.join(".config").is_file() {
        make(&[OsStr::new(config_target)], "kernel defconfig")?;
    }
    let mut required = vec![
        "CONFIG_BLK_DEV_INITRD=y",
        "CONFIG_DEVTMPFS=y",
        "CONFIG_DEVTMPFS_MOUNT=y",
        "CONFIG_PROC_FS=y",
        "CONFIG_SYSFS=y",
        "CONFIG_TMPFS=y",
        "CONFIG_UNIX=y",
        "CONFIG_INET=y",
        "CONFIG_PCI=y",
        "CONFIG_USB_SUPPORT=y",
        "CONFIG_USB=y",
        "CONFIG_HID=y",
        "CONFIG_INPUT=y",
        "CONFIG_VT=y",
        "CONFIG_VT_CONSOLE=y",
        "CONFIG_SERIAL_8250=y",
        "CONFIG_SERIAL_8250_CONSOLE=y",
        "CONFIG_MODULES=y",
        "CONFIG_KMOD=y",
        "CONFIG_CGROUPS=y",
        "CONFIG_CGROUP_PIDS=y",
        "CONFIG_CGROUP_CPUACCT=y",
        "CONFIG_CGROUP_FREEZER=y",
        "CONFIG_PSI=y",
        "CONFIG_MEMCG=y",
        "CONFIG_EDAC=y",
        "CONFIG_EDAC_AMD64=y",
        "CONFIG_VIRTIO=y",
        "CONFIG_VIRTIO_PCI=y",
        "CONFIG_VIRTIO_BLK=y",
        "CONFIG_VIRTIO_NET=y",
        "CONFIG_VIRTIO_CONSOLE=y",
        "CONFIG_DRM_VIRTIO_GPU=m",
        "CONFIG_BLK_DEV_NVME=m",
        "CONFIG_ATA=m",
        "CONFIG_SATA_AHCI=m",
        "CONFIG_USB_XHCI_HCD=m",
        "CONFIG_USB_EHCI_HCD=m",
        "CONFIG_USB_OHCI_HCD=m",
        "CONFIG_USB_UHCI_HCD=m",
        "CONFIG_USB_HID=m",
        "CONFIG_HID_GENERIC=m",
        "CONFIG_INPUT_EVDEV=y",
        "CONFIG_CPU_FREQ=y",
        "CONFIG_CPU_FREQ_GOV_SCHEDUTIL=y",
        "CONFIG_CPU_FREQ_GOV_PERFORMANCE=y",
        "CONFIG_X86_ACPI_CPUFREQ=m",
        "CONFIG_SERIO_I8042=y",
        "CONFIG_MOUSE_PS2=m",
        "CONFIG_DRM=m",
        "CONFIG_DRM_AMDGPU=m",
        "CONFIG_DRM_I915=m",
        "CONFIG_DRM_NOUVEAU=m",
        "CONFIG_NETDEVICES=y",
        "CONFIG_ETHERNET=y",
        "CONFIG_WLAN=y",
        "CONFIG_CFG80211=m",
        "CONFIG_MAC80211=m",
        "CONFIG_E1000=m",
        "CONFIG_E1000E=m",
        "CONFIG_R8169=m",
        "CONFIG_IGB=m",
        "CONFIG_IWLWIFI=m",
        "CONFIG_ATH9K=m",
        "CONFIG_ATH10K=m",
        "CONFIG_ATH11K=m",
        "CONFIG_RTL8XXXU=m",
        "CONFIG_BRCMFMAC=m",
        "CONFIG_EDAC_GHES=y",
        "CONFIG_ACPI_APEI=y",
        "CONFIG_ACPI_APEI_GHES=y",
    ];
    if arch == ImageArch::X86_64 {
        check_rust_kernel_toolchain()?;
        required.extend([
            "CONFIG_RUST=y",
            "CONFIG_SAMPLES=y",
            "CONFIG_SAMPLE_RUST_MINIMAL=m",
        ]);
    }
    let config_path = build.join(".config");
    let mut config =
        fs::read_to_string(&config_path).map_err(|e| format!("cannot read kernel config: {e}"))?;
    for setting in required {
        let key = setting.split('=').next().unwrap_or_default();
        let mut lines = config
            .lines()
            .filter(|line| {
                !line.starts_with(&format!("{key}="))
                    && !line.starts_with(&format!("# {key} is not set"))
            })
            .map(str::to_owned)
            .collect::<Vec<_>>();
        lines.push(setting.to_owned());
        config = format!("{}\n", lines.join("\n"));
    }
    fs::write(&config_path, config).map_err(|e| format!("cannot write kernel config: {e}"))?;
    make(&[OsStr::new("olddefconfig")], "kernel olddefconfig")?;
    if arch == ImageArch::X86_64 {
        make(&[OsStr::new("rustavailable")], "checking Rust-for-Linux toolchain compatibility")?;
        let resolved = fs::read_to_string(&config_path)
            .map_err(|error| format!("cannot re-read resolved kernel config: {error}"))?;
        if !resolved.lines().any(|line| line == "CONFIG_RUST=y") {
            return Err("CONFIG_RUST was not accepted by Kconfig; Rust kernel support is unavailable for this toolchain/kernel configuration".to_owned());
        }
    }
    let jobs = std::thread::available_parallelism()
        .map(usize::from)
        .unwrap_or(2)
        .to_string();
    make(
        &[
            OsStr::new("-j"),
            OsStr::new(&jobs),
            OsStr::new("bzImage"),
            OsStr::new("modules"),
        ],
        "building upstream Linux kernel and modules",
    )?;
    let image = build.join("arch/x86/boot/bzImage");
    if !image.is_file() {
        return Err(format!("kernel build produced no {}", image.display()));
    }
    if arch == ImageArch::X86_64 && !build.join("samples/rust/rust_minimal.ko").is_file() {
        return Err("CONFIG_RUST is enabled but the Rust minimal kernel sample module was not built; refusing to ship a kernel without a verified Rust module".to_owned());
    }
    println!(
        "Built local upstream Linux {version} ({}) without fetching source.",
        arch.as_str()
    );
    Ok(image)
}

fn build_image(arch: ImageArch, alpine_archive: &Path, output_iso: &Path) -> Result<(), String> {
    if !alpine_archive.is_file() {
        return Err(format!(
            "Alpine minirootfs archive not found: {}",
            alpine_archive.display()
        ));
    }
    let kernel = build_upstream_kernel(arch)?;
    let kernel_version = kernel
        .ancestors()
        .filter_map(|path| path.file_name().and_then(OsStr::to_str))
        .find_map(|name| {
            name.strip_prefix("build-")
                .and_then(|value| value.rsplit_once('-').map(|(version, _)| version))
        })
        .ok_or_else(|| "cannot determine built kernel version".to_owned())?
        .to_owned();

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

    let kernel_build = kernel
        .ancestors()
        .find(|path| {
            path.file_name()
                .and_then(OsStr::to_str)
                .is_some_and(|name| name.starts_with("build-"))
        })
        .ok_or_else(|| "cannot locate kernel build directory".to_owned())?;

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

    let kernel_source = PathBuf::from("kernel/linux");
    let rootfs_absolute = rootfs
        .canonicalize()
        .map_err(|error| format!("cannot resolve rootfs path: {error}"))?;
    let kernel_arch = match arch {
        ImageArch::X86 => "x86",
        ImageArch::X86_64 => "x86_64",
    };
    let module_status = Command::new("make")
        .arg("-C")
        .arg(&kernel_source)
        .arg(format!("O={}", kernel_build.display()))
        .arg(format!("ARCH={kernel_arch}"))
        .arg(format!("INSTALL_MOD_PATH={}", rootfs_absolute.display()))
        .arg("modules_install")
        .status()
        .map_err(|error| format!("cannot start kernel modules_install: {error}"))?;
    if !module_status.success() {
        return Err(format!(
            "installing Linux kernel modules failed with {module_status}"
        ));
    }

    install_optional_firmware(&rootfs)?;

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
    fs::copy("boot-message.sh", rootfs.join("boot-message.sh"))
        .map_err(|error| format!("cannot install root-level boot-message.sh into initramfs: {error}"))?;
    ensure_directory(&rootfs.join("var/log"))?;
    copy_binary(
        arch.target(),
        "repo-guard",
        &rootfs.join("usr/bin/repo-guard"),
    )?;
    copy_binary(arch.target(), "run-gui", &rootfs.join("usr/bin/run-gui"))?;
    for binary in ["rsfetch", "rsdoctor", "rsmem", "rsecc"] {
        copy_binary(arch.target(), binary, &rootfs.join("usr/bin").join(binary))?;
    }

    let branch = env::var("RUSTSHELL_ALPINE_BRANCH").unwrap_or_else(|_| "v3.25".to_owned());
    let repositories = format!(
        "https://dl-cdn.alpinelinux.org/alpine/{branch}/main\nhttps://dl-cdn.alpinelinux.org/alpine/{branch}/community\n"
    );
    ensure_directory(&rootfs.join("etc/apk"))?;
    fs::write(rootfs.join("etc/apk/repositories"), repositories)
        .map_err(|e| format!("cannot write Alpine repositories: {e}"))?;
    fs::write(rootfs.join("etc/hostname"), "rustshell\n")
        .map_err(|e| format!("cannot write hostname: {e}"))?;
    ensure_directory(&rootfs.join("etc/rustshell"))?;
    fs::write(
        rootfs.join("etc/rustshell/kernel-version"),
        format!("{kernel_version}\n"),
    )
    .map_err(|e| format!("cannot write kernel version metadata: {e}"))?;

    ensure_directory(&rootfs.join("run"))?;
    ensure_directory(&rootfs.join("tmp"))?;
    ensure_directory(&rootfs.join("dev"))?;
    ensure_directory(&rootfs.join("proc"))?;
    ensure_directory(&rootfs.join("sys"))?;

    ensure_directory(&iso_root.join("boot/grub"))?;
    fs::copy(&kernel, iso_root.join("boot/vmlinuz"))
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
        let serial = fs::read_to_string(&log).unwrap_or_default();
        if serial.contains("Host: rustshell | PID 1: rustshell-init") {
            let _ = child.kill();
            let _ = child.wait();
            if !serial.contains("cgroup-v2 memory policy active") {
                let excerpt = serial
                    .lines()
                    .rev()
                    .take(80)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join("\n");
                return Err(format!(
                    "PID 1 boot banner was detected, but the cgroup-v2 memory manager did not report active; serial log: {}\n--- serial output ---\n{}",
                    log.display(),
                    excerpt
                ));
            }
            println!("QEMU boot smoke test passed; PID 1 and cgroup-v2 memory manager are active.");
            return Ok(());
        }
        thread::sleep(Duration::from_millis(250));
    }

    if !exited {
        let _ = child.kill();
        let _ = child.wait();
    }
    let output = fs::read_to_string(&log).unwrap_or_default();
    if output.contains("Host: rustshell | PID 1: rustshell-init") && output.contains("cgroup-v2 memory policy active") {
        println!("QEMU boot smoke test passed; PID 1 and cgroup-v2 memory manager are active.");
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
        let reason = if output.contains("Host: rustshell | PID 1: rustshell-init") {
            "PID 1 booted, but the cgroup-v2 memory manager did not report active"
        } else {
            "QEMU did not reach the RustShell PID 1 host banner within 45 seconds"
        };
        Err(format!(
            "{reason}; serial log: {}\n--- serial output ---\n{}",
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
    println!("  cargo xtask rust-check");
    println!("  cargo xtask vendor-kernel");
    println!("  cargo xtask image <x86|x86_64> <alpine-minirootfs.tar.gz> [output.iso]");
    println!("  cargo xtask qemu <x86|x86_64> <image.iso>");
    println!("  cargo xtask smoke <x86|x86_64> <image.iso>");
    println!();
    println!("Image prerequisites: curl, tar, make, a C toolchain, grub-mkrescue, xorriso,");
    println!("and an Alpine minirootfs archive for the selected architecture.");
    println!("Run vendor-kernel once to import kernel.org stable source into kernel/linux.");
    println!("Image builds use only local kernel/linux sources and never fetch the kernel.");
    println!("RUSTSHELL_KERNEL_VERSION optionally asserts the local source version.");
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
        "rust-check" => {
            if args.next().is_some() {
                return Err("rust-check accepts no extra arguments".to_owned());
            }
            check_rust_toolchain()
        }
        "vendor-kernel" => {
            if args.next().is_some() {
                return Err("vendor-kernel accepts no extra arguments".to_owned());
            }
            vendor_kernel_source()
        }
        "image" => {
            let arch = args
                .next()
                .ok_or_else(|| "missing image architecture".to_owned())?;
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
            build_image(arch, &archive, &output)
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
