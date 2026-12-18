# RustShell-Os

RustShell-Os is a minimal, console-first Linux distribution project. Project utilities, system logic, and build orchestration are implemented in Rust.

## Architecture

### Boot and console

The system is designed to boot directly into a text TTY with no background desktop session. `rustshell-init` is the PID 1 process. It prepares the essential virtual filesystems (`/proc`, `/sys`, `/dev`, and `/tmp`), sets the hostname to `rustshell`, listens for Linux kernel device uevents over netlink, and supervises an interactive login shell.

### On-demand graphics

The planned `run-gui <app>` interface is intended to launch a temporary Wayland kiosk session using Cage, with Xwayland for applications that require X11. The graphical session should run on the active TTY and be torn down when the application exits. The current crate is a minimal launcher entry point; the complete Cage/DRM lifecycle is not implemented yet.

### Packages and architecture safety

Alpine Linux `apk` is the selected package format and package manager. The target architectures are:

- `i686-unknown-linux-musl` — 32-bit x86; Alpine repository architecture must be `x86`.
- `x86_64-unknown-linux-musl` — 64-bit x86_64; Alpine repository architecture must be `x86_64`.

`repo-guard` currently detects the machine architecture and reports the matching Alpine repository architecture. Repository configuration enforcement and package-download mediation remain to be implemented.

### Build system

The `xtask` crate is the Rust-native home for future rootfs assembly, ISO generation, and QEMU execution tasks. It currently provides a small workspace task runner.

## Workspace layout

| Path | Purpose |
| --- | --- |
| `crates/rustshell-init` | PID 1, virtual filesystem setup, hostname, uevent listener, console shell supervision |
| `crates/repo-guard` | Host architecture detection and Alpine repository architecture policy |
| `crates/run-gui` | GUI application launcher entry point |
| `xtask` | Rust-native build task runner |

## Build targets

- `i686-unknown-linux-musl`
- `x86_64-unknown-linux-musl`

Install both targets with rustup and check the workspace:

```text
rustup target add i686-unknown-linux-musl x86_64-unknown-linux-musl
cargo check --workspace
```

GitHub Actions runs the native workspace check and cross-target checks for both musl targets on pushes and pull requests.

## Runtime requirements

- Linux kernel and root privileges are required for PID 1 operations and mount setup.
- The assembled root filesystem must provide a supported shell at `/bin/nu`, `/bin/ash`, or `/bin/sh`.
- The uevent listener requires Linux netlink support; failure to create or bind its socket is reported without preventing the console shell from starting.
- This repository is the initial userspace/workspace foundation, not yet a complete bootable ISO. A kernel, bootloader, rootfs assembly, and ISO pipeline are still required.
