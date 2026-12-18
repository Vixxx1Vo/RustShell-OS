use std::env;
use std::ffi::CStr;
use std::fs;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};

const DEFAULT_REPOSITORIES: &str = "/etc/apk/repositories";
const REPOSITORIES_ENV: &str = "RUSTSHELL_APK_REPOSITORIES";

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AlpineArch {
    X86,
    X86_64,
}

impl AlpineArch {
    fn as_str(self) -> &'static str {
        match self {
            Self::X86 => "x86",
            Self::X86_64 => "x86_64",
        }
    }

    fn from_machine(machine: &str) -> Result<Self, String> {
        match machine.trim() {
            "i386" | "i486" | "i586" | "i686" | "x86" => Ok(Self::X86),
            "x86_64" | "amd64" => Ok(Self::X86_64),
            other => Err(format!("unsupported machine architecture: {other}")),
        }
    }
}

fn machine_architecture() -> Result<AlpineArch, String> {
    // Read the running kernel's architecture, not the architecture this binary
    // happened to be compiled for (the binary may have been cross-compiled).
    let mut information = std::mem::MaybeUninit::<libc::utsname>::uninit();
    let result = unsafe { libc::uname(information.as_mut_ptr()) };
    if result != 0 {
        return Err(format!(
            "uname syscall failed: {}",
            std::io::Error::last_os_error()
        ));
    }

    let information = unsafe { information.assume_init() };
    let machine = unsafe { CStr::from_ptr(information.machine.as_ptr()) };
    let machine = machine
        .to_str()
        .map_err(|error| format!("kernel returned a non-UTF-8 machine name: {error}"))?;

    AlpineArch::from_machine(machine)
}

fn repository_path(url: &str) -> Result<&str, String> {
    let (_, remainder) = url
        .split_once("://")
        .ok_or_else(|| format!("repository is not an absolute URL: {url}"))?;

    let authority_end = remainder.find('/').unwrap_or(remainder.len());
    let authority = &remainder[..authority_end];
    if authority.is_empty() || authority.starts_with(':') || authority.contains('@') {
        return Err(format!("repository URL has an invalid authority: {url}"));
    }

    let path_and_suffix = &remainder[authority_end..];
    let path = path_and_suffix.split(['?', '#']).next().unwrap_or_default();
    Ok(path)
}

fn validate_repository_url(url: &str, expected: AlpineArch) -> Result<(), String> {
    let scheme = url
        .split_once("://")
        .map(|(scheme, _)| scheme)
        .unwrap_or_default()
        .to_ascii_lowercase();

    if scheme != "https" && scheme != "http" {
        return Err(format!("unsupported repository URL scheme in: {url}"));
    }

    let path = repository_path(url)?;
    let mut found_arch = None;

    for segment in path.split('/').filter(|segment| !segment.is_empty()) {
        let segment_arch = match segment {
            "x86" => Some(AlpineArch::X86),
            "x86_64" => Some(AlpineArch::X86_64),
            _ => None,
        };

        if let Some(segment_arch) = segment_arch {
            if let Some(previous) = found_arch {
                if previous != segment_arch {
                    return Err(format!(
                        "repository URL contains conflicting architecture path segments: {url}"
                    ));
                }
            }
            found_arch = Some(segment_arch);
        }
    }

    if let Some(actual) = found_arch {
        if actual != expected {
            return Err(format!(
                "architecture mismatch: {url} selects {}, but this kernel requires {}",
                actual.as_str(),
                expected.as_str()
            ));
        }
    }

    // Standard Alpine repository entries usually stop at /main or /community.
    // apk-tools appends the selected architecture when fetching APKINDEX; the
    // explicit --arch argument is therefore mandatory when invoking apk below.
    Ok(())
}

fn validate_repository_file(path: &Path, expected: AlpineArch) -> Result<usize, String> {
    let contents = fs::read_to_string(path)
        .map_err(|error| format!("cannot read {}: {error}", path.display()))?;

    let mut count = 0usize;
    for (line_number, raw_line) in contents.lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        let url = line.split_whitespace().next().unwrap_or_default();
        validate_repository_url(url, expected)
            .map_err(|error| format!("{}:{}: {error}", path.display(), line_number + 1))?;
        count += 1;
    }

    if count == 0 {
        return Err(format!(
            "{} contains no active repositories",
            path.display()
        ));
    }

    Ok(count)
}

fn repositories_file() -> PathBuf {
    env::var_os(REPOSITORIES_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_REPOSITORIES))
}

fn print_usage() {
    eprintln!("repo-guard — architecture-locked Alpine apk front-end");
    eprintln!();
    eprintln!("Usage:");
    eprintln!("  repo-guard detect");
    eprintln!("  repo-guard check [repositories-file]");
    eprintln!("  repo-guard apk <apk arguments...>");
    eprintln!("  repo-guard arch-bootstrap              (initialize Arch root, x86_64 only)");
    eprintln!("  repo-guard arch <command> [arguments...] (run inside Arch root, x86_64 only)");
    eprintln!(
        "  repo-guard pacman <pacman arguments...> (run Pacman inside Arch root, x86_64 only)"
    );
    eprintln!();
    eprintln!("Set {REPOSITORIES_ENV} to use a non-default repositories file.");
    eprintln!("Set {ARCH_ROOT_ENV} to choose a different Arch root directory.");
}

fn run_apk(arguments: &[std::ffi::OsString], arch: AlpineArch, repositories: &Path) -> ExitCode {
    for argument in arguments {
        let value = argument.to_string_lossy();
        if value == "--arch"
            || value.starts_with("--arch=")
            || value == "--repositories-file"
            || value.starts_with("--repositories-file=")
            || value == "--repository"
            || value.starts_with("--repository=")
            || value.starts_with("-X")
        {
            eprintln!(
                "repo-guard: refusing option {value:?}; architecture and repository sources are controlled by repo-guard"
            );
            return ExitCode::from(2);
        }
    }

    let mut command = Command::new("apk");
    command
        .arg("--arch")
        .arg(arch.as_str())
        .arg("--repositories-file")
        .arg(repositories)
        .args(arguments);

    match command.status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("repo-guard: cannot execute apk: {error}");
            ExitCode::FAILURE
        }
    }
}

fn pacman_supported(arch: AlpineArch) -> bool {
    arch == AlpineArch::X86_64
}

const ARCH_ROOT_ENV: &str = "RUSTSHELL_ARCH_ROOT";
const DEFAULT_ARCH_ROOT: &str = "/var/lib/rustshell/arch";
const ARCH_BOOTSTRAP_URL: &str =
    "https://geo.mirror.pkgbuild.com/iso/latest/archlinux-bootstrap-x86_64.tar.zst";

fn arch_root_path() -> Result<PathBuf, String> {
    let configured = env::var_os(ARCH_ROOT_ENV)
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(DEFAULT_ARCH_ROOT));
    if !configured.is_absolute() || configured == Path::new("/") {
        return Err("Arch root must be an absolute path other than /".to_owned());
    }
    let parent = configured
        .parent()
        .ok_or_else(|| "Arch root has no parent directory".to_owned())?;
    fs::create_dir_all(parent).map_err(|error| {
        format!(
            "cannot create Arch root parent {}: {error}",
            parent.display()
        )
    })?;
    let canonical_parent = fs::canonicalize(parent)
        .map_err(|error| format!("cannot resolve Arch root parent: {error}"))?;
    let name = configured
        .file_name()
        .ok_or_else(|| "Arch root must name a directory".to_owned())?;
    let root = canonical_parent.join(name);
    if root == Path::new("/") {
        return Err("refusing to use / as the Arch root".to_owned());
    }
    if fs::symlink_metadata(&root)
        .map(|metadata| metadata.file_type().is_symlink())
        .unwrap_or(false)
    {
        return Err("Arch root path must not be a symbolic link".to_owned());
    }
    Ok(root)
}

fn arch_root_is_extracted(root: &Path) -> bool {
    root.join("etc/arch-release").is_file()
        && root.join("usr/bin/pacman").is_file()
        && root.join("usr/lib/ld-linux-x86-64.so.2").exists()
}

fn arch_root_is_valid(root: &Path) -> bool {
    arch_root_is_extracted(root) && root.join("var/lib/rustshell-bootstrap-complete").is_file()
}

fn ensure_architecture(arch: AlpineArch) -> Result<(), String> {
    if pacman_supported(arch) {
        Ok(())
    } else {
        Err("Arch compatibility is available only on x86_64; use apk on x86".to_owned())
    }
}

struct BindMounts {
    targets: Vec<PathBuf>,
}

impl BindMounts {
    fn attach(root: &Path) -> Result<Self, String> {
        let mut mounts = Self {
            targets: Vec::new(),
        };
        for name in ["dev", "proc", "sys", "run", "tmp"] {
            let source = Path::new("/").join(name);
            let target = root.join(name);
            fs::create_dir_all(&target)
                .map_err(|error| format!("cannot create {}: {error}", target.display()))?;
            let source_c = std::ffi::CString::new(source.as_os_str().as_encoded_bytes())
                .map_err(|error| error.to_string())?;
            let target_c = std::ffi::CString::new(target.as_os_str().as_encoded_bytes())
                .map_err(|error| error.to_string())?;
            let result = unsafe {
                libc::mount(
                    source_c.as_ptr(),
                    target_c.as_ptr(),
                    std::ptr::null(),
                    libc::MS_BIND | libc::MS_REC,
                    std::ptr::null(),
                )
            };
            if result != 0 {
                return Err(format!(
                    "cannot bind-mount {} into Arch root: {}",
                    source.display(),
                    std::io::Error::last_os_error()
                ));
            }
            mounts.targets.push(target);
        }
        Ok(mounts)
    }
}

impl Drop for BindMounts {
    fn drop(&mut self) {
        for target in self.targets.iter().rev() {
            if let Ok(target_c) = std::ffi::CString::new(target.as_os_str().as_encoded_bytes()) {
                unsafe {
                    libc::umount2(target_c.as_ptr(), libc::MNT_DETACH);
                }
            }
        }
    }
}

fn run_arch_command(
    root: &Path,
    program: &str,
    arguments: &[std::ffi::OsString],
) -> Result<ExitCode, String> {
    if !arch_root_is_extracted(root) {
        return Err(format!(
            "Arch root is not extracted at {}; run repo-guard arch-bootstrap first",
            root.display()
        ));
    }
    if program.is_empty() || program.starts_with('-') {
        return Err("invalid Arch command".to_owned());
    }
    let executable = if program.starts_with('/') {
        program.to_owned()
    } else if !program.contains('/') {
        format!("/usr/bin/{program}")
    } else {
        return Err("Arch command must be an absolute path or a command name".to_owned());
    };

    if let Some(host_authority) = env::var_os("XAUTHORITY").map(PathBuf::from) {
        if host_authority.is_file() {
            let guest_authority = root.join("root/.Xauthority");
            fs::create_dir_all(root.join("root"))
                .map_err(|error| format!("cannot create Arch root home: {error}"))?;
            fs::copy(&host_authority, &guest_authority)
                .map_err(|error| format!("cannot copy X11 authorization data: {error}"))?;
        }
    }
    let _mounts = BindMounts::attach(root)?;
    let root_c = std::ffi::CString::new(root.as_os_str().as_encoded_bytes())
        .map_err(|error| error.to_string())?;
    let mut command = Command::new(&executable);
    if executable == "/usr/bin/pacman" {
        command
            .arg("--cachedir")
            .arg("/tmp/rustshell-pacman-cache");
    }
    command
        .args(arguments)
        .env(
            "PATH",
            "/usr/local/sbin:/usr/local/bin:/usr/bin:/usr/sbin:/bin:/sbin",
        )
        .env("HOME", "/root")
        .env("LANG", "C.UTF-8")
        .current_dir("/");
    for key in [
        "WAYLAND_DISPLAY",
        "DISPLAY",
        "XDG_RUNTIME_DIR",
        "DBUS_SESSION_BUS_ADDRESS",
        "PULSE_SERVER",
        "XAUTHORITY",
    ] {
        if key == "XAUTHORITY" && root.join("root/.Xauthority").is_file() {
            command.env(key, "/root/.Xauthority");
        } else if let Some(value) = env::var_os(key) {
            command.env(key, value);
        }
    }
    unsafe {
        command.pre_exec(move || {
            if libc::chroot(root_c.as_ptr()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            if libc::chdir(c"/".as_ptr()) != 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let status = command
        .status()
        .map_err(|error| format!("cannot execute {executable} inside Arch root: {error}"))?;
    Ok(ExitCode::from(
        status.code().unwrap_or(1).clamp(0, 255) as u8
    ))
}

fn copy_resolver_config(root: &Path) -> Result<(), String> {
    let source = Path::new("/etc/resolv.conf");
    if !source.is_file() {
        return Ok(());
    }
    let destination = root.join("etc/resolv.conf");
    if let Ok(metadata) = fs::symlink_metadata(&destination) {
        if metadata.file_type().is_symlink() {
            fs::remove_file(&destination).map_err(|error| error.to_string())?;
        }
    }
    fs::copy(source, &destination)
        .map_err(|error| format!("cannot copy host DNS configuration into Arch root: {error}"))?;
    Ok(())
}

fn configure_arch_pacman(root: &Path) -> Result<(), String> {
    let configuration = root.join("etc/pacman.conf");
    let contents = fs::read_to_string(&configuration)
        .map_err(|error| format!("cannot read Arch pacman.conf: {error}"))?;
    let cache_setting = "CacheDir = /tmp/rustshell-pacman-cache";
    let mut lines = Vec::new();
    let mut found_options = false;
    let mut found_cache = false;
    for line in contents.lines() {
        if line.trim() == "CheckSpace" {
            lines.push(
                "# CheckSpace disabled: pacman runs in a chroot whose / is not a mount point."
                    .to_owned(),
            );
            continue;
        }
        lines.push(line.to_owned());
        if line.trim() == cache_setting {
            found_cache = true;
        }
        if line.trim() == "[options]" {
            found_options = true;
            if !found_cache {
                lines.push(cache_setting.to_owned());
                found_cache = true;
            }
        }
    }
    if !found_options {
        return Err("Arch pacman.conf has no [options] section".to_owned());
    }
    let updated = format!("{}\\n", lines.join("\\n"));
    fs::write(&configuration, updated)
        .map_err(|error| format!("cannot configure Arch Pacman cache: {error}"))?;
    fs::create_dir_all("/tmp/rustshell-pacman-cache")
        .map_err(|error| format!("cannot create Pacman cache directory: {error}"))?;
    Ok(())
}

fn bootstrap_arch(arch: AlpineArch) -> Result<(), String> {
    ensure_architecture(arch)?;
    let root = arch_root_path()?;
    if arch_root_is_valid(&root) {
        println!("Arch root is already initialized at {}.", root.display());
        return Ok(());
    }
    if !arch_root_is_extracted(&root) {
        if root.exists()
            && fs::read_dir(&root)
                .map_err(|error| format!("cannot inspect {}: {error}", root.display()))?
                .next()
                .is_some()
        {
            return Err(format!(
                "refusing to overwrite incomplete non-empty directory {}; inspect and clear it, or set {}",
                root.display(),
                ARCH_ROOT_ENV
            ));
        }
        fs::create_dir_all(&root)
            .map_err(|error| format!("cannot create Arch root {}: {error}", root.display()))?;

        let archive = env::temp_dir().join(format!(
            "rustshell-arch-bootstrap-{}.tar.zst",
            std::process::id()
        ));
        let download = Command::new("curl")
            .args(["--fail", "--location", "--retry", "3", "--output"])
            .arg(&archive)
            .arg(ARCH_BOOTSTRAP_URL)
            .status()
            .map_err(|error| format!("cannot start curl; install curl with apk first: {error}"))?;
        if !download.success() {
            return Err(format!("Arch bootstrap download failed with {download}"));
        }

        let mut decoder = Command::new("zstd")
            .args(["-d", "-c"])
            .arg(&archive)
            .stdout(Stdio::piped())
            .spawn()
            .map_err(|error| format!("cannot start zstd; install zstd with apk first: {error}"))?;
        let decoder_stdout = decoder
            .stdout
            .take()
            .ok_or_else(|| "zstd did not provide an output stream".to_owned())?;
        let extraction = Command::new("tar")
            .args([
                "-x",
                "--numeric-owner",
                "-f",
                "-",
                "--strip-components=1",
                "-C",
            ])
            .arg(&root)
            .stdin(decoder_stdout)
            .status()
            .map_err(|error| format!("cannot start tar to extract Arch bootstrap: {error}"))?;
        let decoding = decoder
            .wait()
            .map_err(|error| format!("cannot wait for zstd: {error}"))?;
        let _ = fs::remove_file(&archive);
        if !decoding.success() || !extraction.success() {
            return Err(format!(
                "Arch bootstrap extraction failed (zstd: {decoding}, tar: {extraction})"
            ));
        }
        if !arch_root_is_extracted(&root) {
            return Err(format!(
                "downloaded bootstrap did not contain the expected x86_64 Arch root layout at {}",
                root.display()
            ));
        }
    }
    copy_resolver_config(&root)?;
    fs::write(
        root.join("etc/pacman.d/mirrorlist"),
        "Server = https://geo.mirror.pkgbuild.com/$repo/os/$arch\n",
    )
    .map_err(|error| format!("cannot configure Arch package mirrors: {error}"))?;
    configure_arch_pacman(&root)?;
    for (program, args) in [
        ("pacman-key", vec!["--init"]),
        ("pacman-key", vec!["--populate", "archlinux"]),
        ("pacman", vec!["-Sy", "--noconfirm", "archlinux-keyring"]),
    ] {
        let arguments = args
            .iter()
            .map(std::ffi::OsString::from)
            .collect::<Vec<_>>();
        let result = run_arch_command(&root, program, &arguments)?;
        if result != ExitCode::SUCCESS {
            return Err(format!("{program} {:?} failed with {result:?}", args));
        }
    }
    let completion_marker = root.join("var/lib/rustshell-bootstrap-complete");
    if let Some(parent) = completion_marker.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("cannot create Arch bootstrap marker directory: {error}"))?;
    }
    fs::write(&completion_marker, "initialized\n")
        .map_err(|error| format!("cannot write Arch bootstrap completion marker: {error}"))?;
    println!(
        "Initialized x86_64 Arch root at {}. Run repo-guard pacman -Syu to update it.",
        root.display()
    );
    Ok(())
}

fn run_arch(arguments: &[std::ffi::OsString], arch: AlpineArch, force_pacman: bool) -> ExitCode {
    if let Err(error) = ensure_architecture(arch) {
        eprintln!("repo-guard: {error}");
        return ExitCode::from(2);
    }
    if arguments.is_empty() {
        print_usage();
        return ExitCode::from(2);
    }
    let root = match arch_root_path() {
        Ok(root) => root,
        Err(error) => {
            eprintln!("repo-guard: {error}");
            return ExitCode::FAILURE;
        }
    };
    if !arch_root_is_valid(&root) {
        eprintln!(
            "repo-guard: Arch root is not fully initialized; run repo-guard arch-bootstrap first"
        );
        return ExitCode::FAILURE;
    }
    if force_pacman {
        return match run_arch_command(&root, "pacman", arguments) {
            Ok(status) => status,
            Err(error) => {
                eprintln!("repo-guard: {error}");
                ExitCode::FAILURE
            }
        };
    }
    let program = arguments[0].to_string_lossy();
    match run_arch_command(&root, &program, &arguments[1..]) {
        Ok(status) => status,
        Err(error) => {
            eprintln!("repo-guard: {error}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1);
    let Some(command) = arguments.next() else {
        print_usage();
        return ExitCode::from(2);
    };

    let arch = match machine_architecture() {
        Ok(arch) => arch,
        Err(error) => {
            eprintln!("repo-guard: {error}");
            return ExitCode::FAILURE;
        }
    };

    match command.to_string_lossy().as_ref() {
        "detect" => {
            println!("{}", arch.as_str());
            ExitCode::SUCCESS
        }
        "check" => {
            let path = arguments
                .next()
                .map(PathBuf::from)
                .unwrap_or_else(repositories_file);
            if arguments.next().is_some() {
                eprintln!("repo-guard: check accepts at most one repositories file");
                return ExitCode::from(2);
            }

            match validate_repository_file(&path, arch) {
                Ok(count) => {
                    println!(
                        "repo-guard: {count} repository entries validated for {}",
                        arch.as_str()
                    );
                    ExitCode::SUCCESS
                }
                Err(error) => {
                    eprintln!("repo-guard: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        "arch-bootstrap" => {
            if arguments.next().is_some() {
                eprintln!("repo-guard: arch-bootstrap takes no arguments");
                return ExitCode::from(2);
            }
            match bootstrap_arch(arch) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("repo-guard: {error}");
                    ExitCode::FAILURE
                }
            }
        }
        "arch" => {
            let arch_arguments: Vec<_> = arguments.collect();
            run_arch(&arch_arguments, arch, false)
        }
        "pacman" => {
            let pacman_arguments: Vec<_> = arguments.collect();
            run_arch(&pacman_arguments, arch, true)
        }
        "apk" => {
            let path = repositories_file();
            if let Err(error) = validate_repository_file(&path, arch) {
                eprintln!("repo-guard: refusing apk operation: {error}");
                return ExitCode::FAILURE;
            }
            let apk_arguments: Vec<_> = arguments.collect();
            if apk_arguments.is_empty() {
                print_usage();
                return ExitCode::from(2);
            }
            run_apk(&apk_arguments, arch, &path)
        }
        "-h" | "--help" | "help" => {
            print_usage();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("repo-guard: unknown command {other:?}");
            print_usage();
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_supported_kernel_architectures() {
        assert_eq!(AlpineArch::from_machine("i686"), Ok(AlpineArch::X86));
        assert_eq!(AlpineArch::from_machine("x86_64"), Ok(AlpineArch::X86_64));
    }

    #[test]
    fn pacman_is_enabled_only_for_x86_64() {
        assert!(!pacman_supported(AlpineArch::X86));
        assert!(pacman_supported(AlpineArch::X86_64));
    }

    #[test]
    fn arch_root_requires_release_pacman_and_glibc_loader() {
        let root = std::env::temp_dir().join("rustshell-arch-root-validation-test");
        assert!(!arch_root_is_valid(&root));
    }

    #[test]
    fn rejects_non_x86_architectures() {
        assert!(AlpineArch::from_machine("aarch64").is_err());
    }

    #[test]
    fn rejects_cross_architecture_repository_paths() {
        assert!(
            validate_repository_url(
                "https://mirror.example/alpine/v3.23/main/x86_64",
                AlpineArch::X86
            )
            .is_err()
        );
        assert!(
            validate_repository_url(
                "https://mirror.example/alpine/v3.23/main/x86",
                AlpineArch::X86_64
            )
            .is_err()
        );
    }

    #[test]
    fn accepts_matching_or_standard_alpine_repository_urls() {
        assert!(
            validate_repository_url(
                "https://mirror.example/alpine/v3.23/main/x86",
                AlpineArch::X86
            )
            .is_ok()
        );
        assert!(
            validate_repository_url(
                "https://mirror.example/alpine/v3.23/main",
                AlpineArch::X86_64
            )
            .is_ok()
        );
    }
}
