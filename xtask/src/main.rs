use std::env;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let command = env::args().nth(1).unwrap_or_else(|| "help".to_owned());

    match command.as_str() {
        "check" => match Command::new("cargo").args(["check", "--workspace"]).status() {
            Ok(status) if status.success() => ExitCode::SUCCESS,
            Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
            Err(error) => {
                eprintln!("xtask: cannot run cargo check: {error}");
                ExitCode::FAILURE
            }
        },
        "help" | "--help" | "-h" => {
            println!("RustShell-Os task runner");
            println!("  cargo xtask check    Check every workspace crate");
            println!("  cargo xtask help     Show this help");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("xtask: unknown command '{other}'");
            eprintln!("Run 'cargo xtask help' for supported commands.");
            ExitCode::from(2)
        }
    }
}
