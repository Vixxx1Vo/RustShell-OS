#[path = "../system.rs"]
mod system;
fn main() {
    system::run(system::Mode::Doctor);
}
