use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let output = match Command::new("uname").arg("-m").output() {
        Ok(output) if output.status.success() => output,
        Ok(output) => {
            eprintln!("repo-guard: uname exited with {}", output.status);
            return ExitCode::FAILURE;
        }
        Err(error) => {
            eprintln!("repo-guard: cannot execute uname: {error}");
            return ExitCode::FAILURE;
        }
    };

    let machine = String::from_utf8_lossy(&output.stdout);
    let machine = machine.trim();

    match machine {
        "i386" | "i486" | "i586" | "i686" | "x86" => {
            println!("x86: Alpine package architecture must be x86");
            ExitCode::SUCCESS
        }
        "x86_64" | "amd64" => {
            println!("x86_64: Alpine package architecture must be x86_64");
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("repo-guard: unsupported architecture: {other}");
            ExitCode::from(2)
        }
    }
}
