# RustShell-Os

RustShell-Os is a console-first Linux distribution foundation. Its project-owned system utilities and build orchestration are written in Rust. It targets Alpine Linux userspace and supports 32-bit x86 and x86_64.

> **Development status:** the Rust workspace and CI checks are implemented. This repository does not yet publish a bootable ISO. A reproducible Alpine root filesystem, kernel/initramfs integration, bootloader configuration, and end-to-end QEMU boot test remain required before calling this a complete distribution.

## Design goals

- Boot to a text virtual terminal; do not start a desktop environment at boot.
- Run `rustshell-init` as PID 1.
- Provide an on-demand GUI command: `run-gui <application> [arguments...]`.
- Use Alpine `apk` with runtime architecture detection and repository validation.
- Keep project-owned utilities and build orchestration in Rust; no project shell scripts, Python build scripts, C source, or Makefiles.
- Build for `i686-unknown-linux-musl` and `x86_64-unknown-linux-musl`.

## Components

### `rustshell-init` — PID 1

- Requires PID 1 and refuses to run as an ordinary process.
- Mounts `/proc`, `/sys`, `/dev`, and `/tmp`.
- Sets the hostname to `rustshell`.
- Listens for kernel device uevents over netlink.
- Starts an available `/bin/nu`, `/bin/ash`, or `/bin/sh` login shell and supervises/reaps child processes.

The init process is an early userspace component, not a Linux kernel. A bootable system still needs a kernel, initramfs, root filesystem, and bootloader.

### `run-gui` — temporary graphical session

```text
run-gui <application> [arguments...]
```

- Requires a controlling terminal and verifies that it is the active Linux virtual terminal.
- Starts Cage directly, without invoking a shell, and passes the requested application and arguments as separate OS arguments.
- Uses Cage/wlroots to manage the Wayland compositor and its DRM/KMS session. Xwayland support depends on the Cage/wlroots build and installed runtime packages.
- Returns the application/compositor exit status. When Cage exits, its session resources are released by the compositor.

Install Cage and the required graphics drivers/runtime packages in the target Alpine root filesystem. The launcher does not itself implement a compositor, DRM driver, or X server.

Set `RUSTSHELL_CAGE` to an alternate Cage executable path if needed.

### `repo-guard` — architecture-locked apk frontend

```text
repo-guard detect
repo-guard check
repo-guard check /path/to/repositories
repo-guard apk update
repo-guard apk add busybox
```

- Detects the running kernel architecture using `uname(2)`, not the binary's compile target.
- Maps 32-bit x86 kernel names to Alpine `x86`, and x86_64 to Alpine `x86_64`.
- Validates active repository entries and rejects explicit conflicting architecture path segments.
- Invokes apk with an explicit `--arch` and validated repositories file.
- Blocks caller options that would override architecture or repository selection.

Alpine repository entries normally end in paths such as `/main` or `/community`; apk-tools appends the architecture while retrieving package indexes. The architecture pin therefore belongs in apk's `--arch` option, not in a rewritten mirror URL.

Set `RUSTSHELL_APK_REPOSITORIES` to select an alternate repositories file. Package operations in the target system should use `repo-guard apk`, not invoke apk directly.

### `xtask` — Rust-native task runner

```text
cargo xtask help
cargo xtask check
cargo xtask test
```

Build orchestration belongs in this crate. Image assembly and QEMU boot tasks are planned but are not yet represented as completed functionality.

## Workspace

| Path | Responsibility |
| --- | --- |
| `crates/rustshell-init` | PID 1, mounts, hostname, uevents, console shell supervision |
| `crates/repo-guard` | Runtime architecture detection and apk policy enforcement |
| `crates/run-gui` | Active-VT Cage launcher |
| `xtask` | Rust-native developer/build task runner |

## Build and test

Install Rust stable and both musl targets:

```text
rustup target add x86_64-unknown-linux-musl i686-unknown-linux-musl
cargo check --workspace
cargo test --workspace
cargo check --workspace --target x86_64-unknown-linux-musl
cargo check --workspace --target i686-unknown-linux-musl
```

GitHub Actions runs workspace checks and both cross-target checks on pushes and pull requests.

## Runtime prerequisites

- Linux kernel with procfs, sysfs, devtmpfs, netlink uevents, VT, and DRM/KMS support.
- Root privileges for PID 1 and the required mount operations.
- A supported shell at `/bin/nu`, `/bin/ash`, or `/bin/sh`.
- For graphical sessions: Cage built with the required wlroots backends, graphics drivers, and any needed Xwayland packages.
- A real active virtual terminal; pseudo-terminals and remote SSH sessions are intentionally rejected by `run-gui`.

## What is not finished yet

- Reproducible Alpine rootfs assembly and package manifest.
- Kernel and initramfs integration.
- Bootloader configuration and bootable ISO generation.
- QEMU smoke test that boots the generated image and verifies PID 1 / console login.
- Hardware testing on both supported architectures.

The current repository is an actively developed userspace foundation, not yet a ready-to-install operating system image.
