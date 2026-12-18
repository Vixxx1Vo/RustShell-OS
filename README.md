# RustShell-Os

RustShell-Os is a console-first Linux distribution foundation. Project-owned system utilities and build orchestration are written in Rust. It uses an unmodified upstream Linux kernel from the official kernel.org stable Git repository, Alpine Linux userspace, and supports 32-bit x86 and x86_64.

**Status:** the repository contains the Rust PID 1, architecture-locked package frontend, temporary Cage launcher, and a Rust-native initramfs/ISO builder. The complete upstream Linux 7.3.9 source tree is now vendored directly in `kernel/linux` as ordinary repository files (not a Git submodule). The image builder reads this local tree. `cargo xtask vendor-kernel` remains available for an intentional future source refresh. Cloning RustShell-OS now provides the kernel source directly and image builds do not contact kernel.org. Kernel compilation and full ISO/QEMU boot validation still need to be run; do not treat the image pipeline as verified until those tests pass.

## Design

- Boot directly to a text virtual terminal; no desktop starts automatically.
- Run `rustshell-init` as PID 1.
- Launch a graphical app only on request: `run-gui <application> [arguments...]`.
- Use Alpine `apk` on both x86 and x86_64. On x86_64, provision an isolated Arch Linux x86_64 root with the official Arch bootstrap and run Arch packages inside that glibc environment.
- Keep project-owned userspace utilities and build orchestration in Rust. The upstream Linux kernel is consumed as-is, including its native C source and Kbuild Makefiles.
- Build for `i686-unknown-linux-musl` and `x86_64-unknown-linux-musl`.

## Components

### `rustshell-init` — PID 1

- Requires PID 1 and refuses to run as an ordinary process.
- Mounts `/proc`, `/sys`, `/dev`, `/dev/pts`, `/dev/shm`, `/run`, and `/tmp`.
- Sets the hostname to `rustshell`.
- Listens for kernel device uevents over netlink.
- Starts an available `/bin/nu`, `/bin/ash`, or `/bin/sh` login shell and reaps child processes.

This is early userspace, not a kernel implementation. The image builder compiles a separate, unmodified upstream Linux kernel from kernel.org.

### `repo-guard` — architecture-locked apk frontend

```text
repo-guard detect
repo-guard check
repo-guard apk update
repo-guard apk add busybox
```

- Detects the running kernel architecture using `uname(2)`, not the binary's compile target.
- Maps 32-bit x86 names to Alpine `x86`, and x86_64 to Alpine `x86_64`.
- Validates repository entries and rejects explicit conflicting architecture path segments.
- Invokes apk with an explicit `--arch` and validated repositories file.
- Blocks caller options that could override architecture or repository selection.

Alpine repository entries normally end in `/main` or `/community`; apk-tools appends the architecture while retrieving package indexes. The architecture pin therefore belongs in apk's `--arch` option, not in a rewritten mirror URL.

Set `RUSTSHELL_APK_REPOSITORIES` to select an alternate repositories file. Use `repo-guard apk` for Alpine package operations on both architectures. Arch compatibility is x86_64-only and uses a separate glibc-based root at `/var/lib/rustshell/arch` (override with `RUSTSHELL_ARCH_ROOT`). Arch packages are never installed into Alpine's musl rootfs. On 32-bit x86, Arch support is deliberately disabled.

### Arch Linux application compatibility — x86_64 only

The Alpine system remains the host userspace. Arch applications run in a separate official Arch Linux bootstrap root, which supplies glibc, its own `/usr`, `/etc`, package database, keyring, and Pacman configuration. This avoids installing glibc-based Arch packages into Alpine's musl filesystem.

On an x86_64 installation, install the small host-side bootstrap tools and initialize the Arch root:

```text
repo-guard apk add curl zstd tar
repo-guard arch-bootstrap
repo-guard pacman -Syu
repo-guard pacman -S firefox
run-gui repo-guard arch /usr/bin/firefox
```

- `arch-bootstrap` downloads the official Arch x86_64 bootstrap archive, extracts it into the configured Arch root, copies the host DNS resolver configuration, initializes the Arch keyring, and installs the current `archlinux-keyring`.
- `pacman` always runs the Arch root's Pacman, never Alpine's Pacman.
- `arch <command> [args...]` executes a program inside the Arch root using chroot. It bind-mounts `/dev`, `/proc`, `/sys`, `/run`, and `/tmp` for device, process, and desktop-socket access, then detaches those mounts after the command exits.
- Common Wayland/X11 and audio session environment variables are forwarded to Arch applications. GPU access uses the host's `/dev` nodes; driver compatibility still depends on the host kernel and userspace libraries.
- This is filesystem and ABI separation, **not a security sandbox**. Arch applications run with the caller's privileges (normally root in this early live system). Do not run untrusted software.
- The current system boots from an initramfs-based live image. The Arch root is therefore volatile and will be lost on reboot until persistent storage is implemented.
- Arch support is disabled on 32-bit x86.

The bootstrap requires network access and the host-side `curl`, `zstd`, and GNU-compatible `tar` utilities. If extraction fails and leaves an incomplete directory, inspect and remove that directory before retrying. If extraction completed but keyring or mirror initialization failed, rerunning `arch-bootstrap` resumes initialization without downloading the archive again.

### `run-gui` — temporary graphical session

```text
run-gui <application> [arguments...]
```

- Requires a real controlling terminal and verifies it is the active Linux virtual terminal.
- Starts Cage directly, without a shell, passing the app and arguments as separate OS arguments.
- Cage/wlroots manages the Wayland compositor and DRM/KMS session. Xwayland support depends on the Cage/wlroots build and installed runtime packages.
- Returns the compositor exit status; Cage releases its session resources when it exits.

Install Cage, graphics drivers, and any needed Xwayland packages in the Alpine root filesystem. The launcher does not implement a compositor, DRM driver, or X server. Set `RUSTSHELL_CAGE` to select another Cage executable path.

### `xtask` — Rust-native image builder

The Cargo alias is configured in `.cargo/config.toml`.

Build and test the workspace:

```text
cargo xtask check
cargo xtask test
cargo xtask fmt
```

Create a bootable ISO from an Alpine minirootfs archive. The image builder compiles the complete local source tree at `kernel/linux`; it does not initialize Git submodules, query kernel.org, or fetch kernel sources. To intentionally refresh the vendored source later, run `cargo xtask vendor-kernel` on a connected build host and commit the updated `kernel/linux` directory. The import command uses `latest_stable.version` from kernel.org and the matching official source archive. `RUSTSHELL_KERNEL_VERSION` can assert that the local tree has the expected version:

```text
cargo xtask image x86_64 alpine-minirootfs.tar.gz
cargo xtask smoke x86_64 target/rustshell-x86_64.iso
cargo xtask qemu x86_64 target/rustshell-x86_64.iso
```

For 32-bit x86, use `x86` and the matching x86 Alpine minirootfs. By default, every image build selects the latest stable kernel.org release. Set `RUSTSHELL_KERNEL_VERSION` to pin a specific upstream release. The resolved version is recorded in `/etc/rustshell/kernel-version` inside the image. The image builder:

1. Cross-builds all Rust workspace binaries for the selected musl target.
2. Extracts the supplied Alpine minirootfs.
3. Installs the compiled Linux kernel modules into the Alpine rootfs and runs the kernel's `modules_install` target.
4. Installs `rustshell-init`, `repo-guard`, `run-gui`, `rsfetch`, `rsdoctor`, `rsmem`, and `rsecc` into that rootfs.
4. Writes Alpine repository configuration and hostname.
5. Creates a Linux `newc` initramfs, including early console device nodes.
6. Writes a GRUB menu and invokes `grub-mkrescue` to produce a hybrid ISO.

Required host tools: `curl`, `tar`, GNU `make`, an x86-capable C toolchain, `depmod` (kmod), kernel build dependencies (`bc`, `bison`, `flex`, OpenSSL and ELF development headers), `grub-mkrescue`, and `xorriso`; QEMU is required for the smoke test. Only the Alpine minirootfs archive must be supplied: the kernel source is already in this repository and is compiled locally without project patches. Cross-compilation can use `cross`; set `RUSTSHELL_CARGO=cross`. Set `RUSTSHELL_ALPINE_BRANCH` to override the default repository branch (`v3.25`). Set `RUSTSHELL_FIRMWARE_DIR` to a host firmware directory (for example `/lib/firmware`) to copy its contents and relative symlinks into the image's `/lib/firmware`; this is optional and avoids silently assuming that every Wi-Fi/GPU device has its required firmware.

Clone normally with `git clone https://github.com/Vixxx1Vo/RustShell-OS.git`. The committed `kernel/linux` directory must contain the full source tree; no Git submodule or Git operation is needed to build an image. The one-time `vendor-kernel` import needs network access, curl, and tar with xz support. Actual image builds need make, a C toolchain, and the normal kernel build dependencies.\n\nThe repository currently has Rust workspace CI for both targets. Full kernel compilation, ISO production, and QEMU boot testing are not yet wired into GitHub Actions; use the `xtask` commands above on a Linux build host with the required dependencies. Runtime kernel self-updating is not implemented yet: the current image is a live initramfs without a persistent boot partition or installer. That must be added before an installed system can safely stage a new kernel, update its bootloader entry, and retain a rollback kernel.

## Hardware initialization

At startup, PID 1 scans PCI and USB sysfs device entries and resolves each
`modalias` through Alpine's `modprobe`. The kmod database
(`modules.alias` and `modules.dep`) resolves aliases and dependency order;
the kernel firmware loader reads firmware from `/lib/firmware`. The init
process also attempts to load common HID/input modules, raises loopback and
detected network links, and invokes BusyBox `udhcpc` for DHCP.

This is best-effort early-userspace hardware initialization, not a replacement
for kernel drivers or firmware. CPU support is normally built into the kernel;
GPU and network support depends on the selected kernel's enabled drivers and
the Alpine firmware packages installed in the root filesystem. Proprietary
NVIDIA modules are not bundled.

### System diagnostics and memory/ECC reporting

The image includes four Rust utilities:

- `rsfetch` — OS, kernel, architecture, CPU threads, RAM, PCI/USB, GPU vendor/device IDs, network interfaces, and ECC telemetry summary.
- `rsdoctor` — bound PCI/USB drivers, input devices, network and block drivers, critical system files, root mount information, kernel/syslog warnings, and EDAC/RAS information.
- `rsmem` — RAM/swap/cache accounting, Linux PSI memory pressure, and cgroup-v2 process placement.
- `rsecc` — EDAC memory-controller counters and relevant RAS/MCE kernel log entries.

Examples:

```text
rsfetch
rsdoctor
rsecc
rsmem status
rsmem run foreground -- firefox
rsmem run background -- sync-client
rsmem move 1234 background
```

PID 1 mounts cgroup v2 and attempts to initialize the RustShell memory hierarchy. The foreground group receives a soft `memory.low` protection of 25% of detected RAM; the background group starts with a `memory.high` reclaim/throttling threshold of 60%. A PID 1 monitor samples Linux PSI every five seconds and adjusts the background threshold between 30% and 60% of RAM as memory pressure rises. These are policy thresholds, not fixed RAM reservations or hard limits. The kernel continues to manage page cache, reclaim, swap, and OOM behavior. Applications must be launched through `rsmem run` or explicitly moved with `rsmem move` to enter a managed group. If cgroup v2 or the memory controller is unavailable, the manager reports that it is unavailable and leaves kernel defaults in place.

The image builder now builds and installs the kernel's configured modules into `/lib/modules/<kernel-release>`, so PID 1's modalias scan and `modprobe` can resolve actual module dependencies. A device can still require firmware blobs or a driver not enabled in the kernel configuration. The build host needs `depmod` (normally supplied by kmod) for a complete module dependency index. The kernel configuration includes baseline CPU frequency scaling, USB/HID input, virtio, NVMe/AHCI, Intel/AMD/NVIDIA graphics, Ethernet, and selected Wi-Fi driver families. The selected kernel defconfig and hardware still determine which options survive Kconfig dependency resolution.

The x86_64 kernel build enables upstream Rust-for-Linux (`CONFIG_RUST=y`) and builds the upstream `rust_minimal.ko` sample module as a hard verification gate. Kernel compilation runs `make rustavailable` before building; the image build is aborted if Kconfig rejects Rust support or the sample Rust module is absent. Rust kernel support is currently enabled for x86_64 only; the upstream 32-bit x86 kernel target remains available for the C kernel and Rust userspace, but does not claim Rust-in-kernel support. The kernel configuration enables PSI, memory cgroups, EDAC, ACPI GHES/RAS reporting, and a baseline set of virtio, storage, USB HID, GPU, and network drivers. Actual ECC operation still requires ECC-capable DIMMs, a supporting CPU memory controller and motherboard, and ECC enabled in firmware/BIOS. If the platform or firmware does not expose EDAC/RAS telemetry, `rsecc` reports the status as unknown rather than claiming ECC is disabled.

Filesystem checks are deliberately read-only. They validate critical system paths, read access, and root mount visibility; they do not run filesystem repair or a destructive online `fsck`. For full filesystem integrity checks, boot a maintenance environment and run the filesystem-specific checker while the target filesystem is unmounted.
## Runtime prerequisites

- Linux kernel with procfs, sysfs, devtmpfs, netlink uevents, VT, and DRM/KMS support.
- Root privileges for PID 1 and the required mount operations.
- A supported shell at `/bin/nu`, `/bin/ash`, or `/bin/sh`.
- For graphical sessions: Cage built with the required wlroots backends, graphics drivers, and any needed Xwayland packages.
- A physical active virtual terminal; pseudo-terminals and remote SSH sessions are intentionally rejected by `run-gui`.

## Current limitations

- The image builder compiles an upstream kernel.org source release with a baseline architecture defconfig plus the options required for initramfs, userspace, and device discovery. It does not carry project-owned kernel patches.
- The initial image is a live initramfs-based system, not an installer and not a persistent disk installation. Kernel.org latest-stable selection happens when building an image; it does not update a running live system.
- No desktop environment is bundled; Cage and graphics packages must be installed into the Alpine rootfs separately if graphical sessions are desired.
- Arch compatibility is available on x86_64 through an explicitly bootstrapped, volatile chroot root; it is not a hardened container and does not yet persist across reboot.
- QEMU smoke testing only checks that PID 1 reaches its console banner. It is not a full hardware compatibility test.
- Hardware testing, persistence/installer support, and a polished release process remain future work.


## Rust development toolchain

Rust is a first-class project language, not an optional host convenience. The checked-in `rust-toolchain.toml` makes rustup select the stable toolchain and automatically provision `rust-src`, `rustfmt`, `clippy`, and the x86/x86_64 musl compilation targets when Rust is invoked from the repository. Install rustup once on a development machine, then run:

```sh
rustup show
cargo xtask rust-check
cargo xtask check
cargo xtask test
cargo xtask fmt
```

For Rust-for-Linux kernel builds on x86_64, the host additionally needs LLVM/Clang, libclang development headers, and the `bindgen-cli` executable. The CI image job installs these dependencies and checks `rust-src` before configuring the kernel. The kernel's own `make rustavailable` check is authoritative for compatibility between the selected stable Rust compiler and the exact vendored Linux source version. Do not manually pin a random Rust compiler version independently of the kernel: update the stable toolchain and kernel source together, then require the kernel Rust sample-module build to pass.
