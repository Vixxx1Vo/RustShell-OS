use std::env;
use std::process::{Command, ExitCode};

fn run_cargo(arguments: &[&str], label: &str) -> ExitCode {
    match Command::new("cargo").args(arguments).status() {
        Ok(status) if status.success() => ExitCode::SUCCESS,
        Ok(status) => {
            eprintln!("xtask: {label} failed with {status}");
            ExitCode::from(status.code().unwrap_or(1).clamp(0, 255) as u8)
        }
        Err(error) => {
            eprintln!("xtask: cannot execute cargo for {label}: {error}");
            ExitCode::FAILURE
        }
    }
}

fn print_help() {
    println!("RustShell-Os task runner");
    println!("  cargo xtask check    Run cargo check for the workspace");
    println!("  cargo xtask test     Run the workspace unit tests");
    println!("  cargo xtask fmt      Check Rust formatting");
    println!("  cargo xtask help     Show this help");
    println!();
    println!("Image assembly is not available yet; see README.md for the remaining boot pipeline.");
}

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| "help".to_owned());
    if args.next().is_some() {
        eprintln!("xtask: this command accepts no additional arguments");
        return ExitCode::from(2);
    }

    match command.as_str() {
        "check" => run_cargo(&["check", "--workspace"], "workspace check"),
        "test" => run_cargo(&["test", "--workspace"], "workspace tests"),
        "fmt" => run_cargo(&["fmt", "--all", "--", "--check"], "format check"),
        "help" | "--help" | "-h" => {
            print_help();
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("xtask: unknown command '{other}'");
            print_help();
            ExitCode::from(2)
        }
    }
}
