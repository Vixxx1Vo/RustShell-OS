use std::env;
use std::ffi::CStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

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
    eprintln!("  repo-guard pacman <pacman arguments...>  (x86_64 only)");
    eprintln!();
    eprintln!("Set {REPOSITORIES_ENV} to use a non-default repositories file.");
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

fn run_pacman(arguments: &[std::ffi::OsString], arch: AlpineArch) -> ExitCode {
    if !pacman_supported(arch) {
        eprintln!("repo-guard: pacman is supported only on x86_64; use apk on x86");
        return ExitCode::from(2);
    }
    if arguments.is_empty() {
        print_usage();
        return ExitCode::from(2);
    }
    match Command::new("pacman").args(arguments).status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8),
        Err(error) => {
            eprintln!("repo-guard: cannot execute pacman: {error}");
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
        "pacman" => {
            let pacman_arguments: Vec<_> = arguments.collect();
            run_pacman(&pacman_arguments, arch)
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
