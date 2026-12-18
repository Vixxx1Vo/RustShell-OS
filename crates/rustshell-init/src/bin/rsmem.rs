#[path = "../memory.rs"]
mod memory;
#[path = "../system.rs"]
mod system;

fn main() {
    system::run(system::Mode::Memory);
    if let Err(error) = memory::run_cli() {
        eprintln!("rsmem: {error}");
        std::process::exit(1);
    }
}
