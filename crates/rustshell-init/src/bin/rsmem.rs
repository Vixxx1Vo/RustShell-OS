#[path = "../system.rs"]
mod system;
#[path = "../memory.rs"]
mod memory;

fn main() {
    system::run(system::Mode::Memory);
    if let Err(error) = memory::run_cli() {
        eprintln!("rsmem: {error}");
        std::process::exit(1);
    }
}
