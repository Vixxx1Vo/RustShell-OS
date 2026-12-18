#[path = "../system.rs"]
mod system;
fn main() {
    if !system::run(system::Mode::Doctor) {
        std::process::exit(1);
    }
}
