# RustShell-Os

RustShell-Os is a minimal, console-first Linux distribution project. Project utilities, system logic, and build orchestration are implemented in Rust.

## Architecture

### Boot and console

The system is designed to boot directly into a text TTY with no background desktop session. `rustshell-init` is the PID 1 process. It prepares the essential virtual filesystems (`/proc`, `/sys`, `/dev`, and `/tmp`), sets the hostname to `rustshell`, listens for Linux kernel device uevents over netlink, and supervises an interactive login shell.

### On-demand graphics

The planned `run-gui <app>` interface is intended to launch a temporary Wayland kiosk session using Cage, with Xwayland for applications that require X11. The graphical session should run on the active TTY and be torn down when the application exits. The current crate is a minimal launcher entry point; the complete Cage/DRM lifecycle is not implemented yet.

### Packages and architecture safety

Alpine Linux `apk` is the package manager. RustShell-Os supports:

- `i686-unknown-linux-musl` — 32-bit x86; Alpine architecture `x86`.
- `x86_64-unknown-linux-musl` — 64-bit x86_64; Alpine architecture `x86_64`.

`repo-guard` reads the running kernel architecture using the `uname(2)` system call, validates the configured repository URLs, and invokes `apk` with an explicit architecture. It rejects repository URLs containing an explicit conflicting `/x86` or `/x86_64` path segment, and blocks caller-supplied options that could override the architecture or add unvalidated repositories.

Alpine's normal repository configuration commonly uses base URLs ending in `/main` or `/community`; apk-tools itself appends the selected architecture when retrieving the index. Therefore, pinning apk-tools with `--arch x86` or `--arch x86_64` is the correct enforcement point for standard Alpine mirrors. Explicit architecture-specific URLs are accepted only when they match the running kernel.

Usage:

```text
repo-guard detect
repo-guard check
repo-guard check /path/to/repositories
repo-guard apk update
repo-guard apk add busybox
```

Set `RUSTSHELL_APK_REPOSITORIES` to validate and use a non-default repositories file. Package operations should be performed through `repo-guard apk`, not by invoking `apk` directly.

### Build system

The `xtask` crate is the Rust-native home for future rootfs assembly, ISO generation, and QEMU execution tasks. It currently provides a small workspace task runner.

## Workspace layout

| Path | Purpose |
| --- | --- |
| `crates/rustshell-init` | PID 1, virtual filesystem setup, hostname, uevent listener, console shell supervision |
| `crates/repo-guard` | Runtime architecture detection, repository validation, architecture-pinned apk wrapper |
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
