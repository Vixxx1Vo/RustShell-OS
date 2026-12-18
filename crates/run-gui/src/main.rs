use std::env;
use std::process::{Command, ExitCode};

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let Some(program) = args.next() else {
        eprintln!("usage: run-gui <application> [arguments...]");
        return ExitCode::from(2);
    };

    match Command::new(&program).args(args).status() {
        Ok(status) => ExitCode::from(status.code().unwrap_or(1) as u8),
        Err(error) => {
            eprintln!("run-gui: cannot launch {:?}: {error}", program);
            ExitCode::FAILURE
        }
    }
}
