# ostool

[![Check](https://github.com/drivercraft/ostool/actions/workflows/check.yaml/badge.svg)](https://github.com/drivercraft/ostool/actions/workflows/check.yaml)
[![Crates.io](https://img.shields.io/crates/v/ostool.svg)](https://crates.io/crates/ostool)
[![License](https://img.shields.io/badge/license-MIT%2FApache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.70+-orange.svg)](https://www.rust-lang.org)

---

## 🌐 Language | 语言

**简体中文** | **[English](README.md)** (当前 | Current)

---

## 📖 Project Overview

See [docs/axloader-network-control.md](docs/axloader-network-control.md) for axloader network control (the v7-only protocol, serial auto-binding, and reverse OTA), persistent MAC binding, web administration, built-in QEMU virtual boards, and local validation with a real FAT disk image. The complete API contract is documented in [docs/api.md](docs/api.md).

The local edition only serves the console at `/admin/`, with `/` redirecting to `/admin/overview`; the public edition serves its website at `/` and console at `/qcl/`. The management UI uses React + shadcn/ui. In the new-board form, choose a power module and power it on before selecting a discovered MAC or entering one manually; saving completes the binding. All management pages receive SSE updates and preserve displayed data and drafts across reconnects. See [Admin UI and event protocol](docs/admin-ui.md).

Zhongsheng relays support default power switching and optional power button mode (50–1000 ms presses, 200 ms by default). Button mode has no physical power feedback; actual power is unknown. The 200 ms setting was validated only on the current SE3588 Linux setup. See [server documentation](ostool-server/README.md#relay-switch-and-power-button-modes) for configuration, operational limits, and rollback precautions.

**ostool** is a Rust toolset designed specifically for operating system development, aiming to provide OS developers with convenient build, configuration, and startup environments. It's particularly suitable for embedded system development, supporting system testing and debugging through Qemu virtual machines and U-Boot bootloader.

### ✨ Core Features

- 🔧 **Integrated Toolchain** - Complete solution integrating build, configuration, and execution
- 🖥️ **Modern TUI** - Terminal-based user interface providing intuitive configuration editing experience
- ⚙️ **Smart Configuration Management** - JSON Schema-driven configuration validation and editing
- 🚀 **Multiple Boot Methods** - Support for both Qemu virtual machines and U-Boot hardware boot
- 🌐 **Cross-platform Support** - Compatible with Linux, Windows, and other platforms
- 📦 **Modular Architecture** - Extensible component design for customization and integration

## 🏗️ Project Architecture

The CLI handles builds and terminal interaction. The service runs programs, controls devices and releases resources. Local and Lab share runtime code and keep separate sessions and job histories. Boards sharing a power channel must take turns, while independent boards can run concurrently. See the [runtime guide and architecture diagram (Chinese)](docs/runtime.md).

### Core Components

| Component | Description | Primary Use |
|-----------|-------------|-------------|
| **ostool** | Main toolkit | CLI tools for building and running systems |
| **ostool-core** | Hardware runtime components | Resource scheduling, job history, discovery, power control and artifact storage |
| **ostool-service** | Shared service and client | Sessions, jobs, files, consoles and deployment policy |
| **ostool-server** | Lab service | Hardware components, HTTP endpoints and admin UI |
| **jkconfig** | Configuration editor | TUI configuration editing interface |
| **fitimage** | FIT image builder | U-Boot compatible boot image generation |
| **uboot-shell** | U-Boot communication | Serial communication and command execution |

### Technology Stack

- **Rust** - Core development language providing memory safety and performance
- **Ratatui** - Modern TUI framework
- **JSON Schema** - Configuration validation and type safety
- **Tokio** - Async runtime
- **Serialport** - Serial communication
- **Clap** - Command-line argument parsing

## 🚀 Quick Start

### Installation

```bash
# Install from crates.io
cargo install ostool

# Or build from source
git clone https://github.com/drivercraft/ostool.git
cd ostool
cargo install --locked --path ostool
```

### Local and Lab services

`local://service/` stores boards and DTBs in `ostool.sqlite3` in the current user's state directory. Existing file inventories require a [one-time offline import](docs/runtime.md#迁移本机开发板和-dtb). Both Lab editions accept HTTP(S) connections and default to SQLite. A PostgreSQL URL selects PostgreSQL. The public edition checks account permissions and rental windows before assigning a board. See [Lab deployment](ostool-server/README.md).

The first use of local hardware or QEMU starts a per-user service. Build-only commands need no service. The default installation skips the Web UI and requires neither Node, pnpm nor systemd. Existing HTTP(S) endpoints still select the configured lab. Connection failures are reported. To switch to Local, set `server = "local://service/"` in the global configuration below, remove the port override and disable remote OAuth. Local connections always use a private user credential. An explicit `--server local://service/` ignores inherited remote port and OAuth settings without changing saved configuration. Omit `--port` when using Local.

```sh
ostool service status
ostool run qemu
ostool job --server local://service/ list
ostool job --server local://service/ log JOB_ID
ostool service stop
```

Run `ostool device scan`, verify the device identity, then register the board with `ostool board setup board.toml`. For `ostool board local --update ID`, include `expected_revision` and `expected_incarnation` in the complete JSON configuration. Use the `revision` and `incarnation` from the `ostool board local` listing you started editing. Use `ostool board run --board ID --wait-timeout 60s` to wait for that board. Optional `ostool studio` uses the prebuilt admin UI. See [architecture, deployment and migration](docs/runtime.md).

### Basic Usage

#### 1. View Help

```bash
# View main help
ostool --help

# View build help
ostool build --help

# View run help
ostool run --help

# View configuration help
ostool menuconfig --help
```

#### 2. Configuration Management

```bash
# Use TUI to edit build configuration
ostool menuconfig

# Configure QEMU runtime parameters
ostool menuconfig qemu

# Configure U-Boot runtime parameters
ostool menuconfig uboot
```

#### 3. Build System

```bash
# Build project (using default config file .build.toml)
ostool build

# Build with specific config file
ostool build --config custom-build.toml

# Temporarily override Cargo package / binary target
ostool build --config custom-build.toml --package paging-test --bin basic

# Temporarily build a Cargo test target
ostool build --config custom-build.toml --package paging-test --test kernel_axtest

# Build in specified working directory
ostool --workdir /path/to/project build
```

#### 4. Run System

```bash
# Run with Qemu
ostool run qemu

# Run with Qemu and enable debugging
ostool run qemu --debug

# Run with Qemu and dump DTB file
ostool run qemu --dtb-dump

# Run with specific Qemu config file
ostool run qemu --qemu-config my-qemu.toml

# Run after temporarily overriding Cargo package / binary/test target
ostool run qemu --package paging-test --bin basic

# Run with U-Boot
ostool run uboot

# Run with specific U-Boot config file
ostool run uboot --uboot-config my-uboot.toml

# Configure the remote board server
ostool board config

# List remote board types
ostool board ls

# Connect a specific remote board
ostool board connect -b OrangePi-5-Plus --board-id OrangePi-5-Plus-2

# Run on a remote board
ostool board run

# Run a specific Cargo binary/test target on a remote board
ostool board run --package paging-test --bin basic
```

> Exit shortcut: In the serial terminal (e.g., `ostool run uboot`), press `Ctrl+A` then `x` to quit; the tool captures this sequence and exits gracefully instead of sending it to the target device.

Board runs and local U-Boot sessions read the keyboard when both stdin and stdout are terminals. A recorder that has verified a foreground interactive session can set `OSTOOL_BOARD_KEYBOARD=1` for that child alone and pipe stdout to a log. Stdin must still be a terminal. Set the variable to `0` to disable keyboard input. Configured `shell_check_steps` always own input exclusively.

Library callers can select a per-run `QemuTerminal` with `ostool::run::qemu::run_qemu_with_terminal`. `Auto` requires terminal stdin and stdout. `Local` reads a terminal stdin even when a recorder pipes stdout. `Disabled` only displays output. `External(Box::new(stream))` exchanges raw bytes over a Tokio duplex stream and mirrors output to stdout. Drain the stream continuously. Disconnecting cancels the run. Configured `shell_check_steps` take exclusive control and disable interactive attachment.

Unix interactive terminals forward input and output as raw bytes and do not enable mouse capture themselves. Guest applications control mouse modes; cursor reports and bracketed paste sequences are forwarded intact. Ordinary shells retain the host terminal’s mouse selection and paste behavior. When the serial exit prefix is enabled, press `Ctrl+A` twice to send one literal `Ctrl+A`.

`ostool board connect` requires both stdin and stdout to be TTYs; pipes or redirection fail before a board is allocated. Use `ostool board run` for automation.

If serial paste loses characters, try `ostool board connect -b <BOARD_TYPE> --input-delay-ms 5` to leave at least 5 milliseconds between keyboard bytes. The range is 0–1000, with a default of 0 (no pacing). The 64 KiB limit includes queued keyboard input and pending WebSocket writes even with pacing disabled. Exceeding it reports an error and disconnects. Serial output and programmatic commands are unaffected. Pending keyboard input is discarded on exit. This option reduces input bursts; it does not verify echoes or retransmit lost bytes.

Unix interactive terminals restore their previous terminal attributes on normal exit, errors, task cancellation, or panic unwinding. The CLI handles SIGTERM, SIGHUP, and SIGINT and restores the terminal when cancelling a command. Once a session is acquired, `board connect` and `board run` abort the heartbeat and request release on interruption. Cleanup lasts up to 5 seconds. Another signal ends it early. The terminal library installs no signal handlers; library callers own cancellation and cleanup. Keyboard `Ctrl+C` in raw mode is still forwarded to the board; use `Ctrl+A` then `x` to disconnect.

Serial sessions isolate serial and WebSocket I/O with bounded channels. Each binary or decoded `tx` command is limited to 256 KiB; queue overflow fails the session instead of silently dropping bytes. See [server serial transport](ostool-server/README.md#serial-transport).

The client `connect_serial_stream()` owns separate buffer endpoints for each direction. Remote closure or failure ends input after received bytes are consumed; stopping local output closes the WebSocket independently, without waiting for the reader to exit first.

> For more keyboard mappings, see `ostool/src/sterm/mod.rs`.

## ⚙️ Configuration Files

ostool uses multiple independent TOML configuration files, each responsible for different functional modules:

### Build Configuration (.build.toml)

The build configuration file defines how to compile your operating system kernel.

#### Cargo Build System Example

```toml
[system]
# Use Cargo build system
system = "Cargo"

[system.Cargo]
# Target triple
target = "aarch64-unknown-none"

# Package name
package = "my-os-kernel"

# Binary target name. Omit it when the package has only one binary;
# set it here or pass `--bin <name>` when the package has multiple binaries.
bin = "my-os-kernel"

# Test target name. Use this for executable `[[test]]` targets, such as
# `harness = false` kernel tests. This is mutually exclusive with `bin`;
# it can also be selected with `--test <name>`.
# test = "my-os-kernel-axtest"

# Enabled features
features = ["page-alloc-4g"]

# Log level
log = "Info"

# Environment variables
env = { "RUSTFLAGS" = "-C link-arg=-Tlinker.ld" }

# Cargo build profile. Supported values are "Debug" and "Release".
# When omitted, legacy behavior is preserved: QEMU --debug uses Debug,
# while other builds/runs use Release.
profile = "Release"

# To disable automatic Cargo argument injection from someboot build-info.toml, set this to true.
# disable_someboot_build_config = true

# Additional cargo arguments
args = []

# Pre-build commands
pre_build_cmds = ["make prepare"]

# Post-build commands
post_build_cmds = ["make post-process"]

# Optional compatibility setting. U-Boot, board, and UEFI QEMU runs prepare the required BIN automatically.
to_bin = false
```

Command-line `--package`/`--bin`/`--test` overrides are applied to the final Cargo
selection before `${package}` variable expansion and someboot `build-info.toml`
argument injection.

#### ELF Analysis Artifacts

Enable the analysis outputs you need at the root of `.build.toml`. All three
switches default to `false`; when disabled, ostool invokes no analysis tools and
registers no analysis files.

```toml
[artifacts.analysis]
disassembly = true
elf_info = true
symbols = true
```

Analysis runs after the existing post-build hooks and always reads the same
preserved original ELF. For Cargo builds, this is Cargo's selected executable, so
it honors `package`, `bin`, `test`, and `profile`; for custom builds, it is
`elf_path`. Cargo may already have copied or converted a runtime artifact, but
analysis still uses this original source, so all three outputs describe the
original input rather than a runtime copy.

Files are written beside that original ELF with stable suffixes appended to its
full source filename: `<ELF>.disassembly`, `<ELF>.elf-info`, and
`<ELF>.symbols`. They are independent of `--bin-dir`. Each build regenerates the
requested files and refreshes this build's artifact registry; disabling a switch
later does not delete an older corresponding file from disk.

`elf-info` reports the architecture and entry address parsed from the ELF object, every `PT_LOAD`
entry (including physical and virtual addresses), an optional
`__executable_start`, and detailed `llvm-readobj` output. If the ELF has no
needed symbol, the output says so explicitly and the build still succeeds.

This feature uses LLVM tools from the existing Rust toolchain. If they are
missing, install them with `rustup component add llvm-tools`; no `cargo-binutils`
wrapper is required. A missing tool, nonzero tool exit, or malformed ELF fails
the build before the runner starts.

For library callers, `build::cargo_run_with_config` accepts the complete
`BuildConfig` for Cargo builds. `build::prepare_with_config` prepares either
build system's runtime and analysis outputs before callers load and run their
runner configuration. Existing `cargo_build` and `cargo_run` use default analysis
settings. Add `artifacts: Default::default()` to direct `BuildConfig` literals:

```rust
let config = BuildConfig {
    system,
    artifacts: Default::default(),
};
```

#### Custom Build System Example

```toml
[system]
# Use custom build system
system = "Custom"

[system.Custom]
# Build command
build_cmd = "make ARCH=aarch64 A=examples/helloworld"

# Generated ELF file path
elf_path = "examples/helloworld/helloworld_aarch64-qemu-virt.elf"

# Optional compatibility setting. U-Boot, board, and UEFI QEMU runs prepare the required BIN automatically.
to_bin = false
```

### QEMU Configuration (.qemu.toml)

The QEMU configuration file defines virtual machine startup parameters.

```toml
# QEMU startup arguments
args = ["-machine", "virt", "-cpu", "cortex-a57", "-nographic"]

# Enable UEFI boot
uefi = false

# Optional host archive and kernel command line
initramfs = "images/host.cpio.gz"
cmdline = "console=ttyAMA0 rdinit=/init -- rescue"

# Optional compatibility setting; UEFI QEMU prepares the required BIN automatically
to_bin = false

# Failure regex patterns (for auto-detection)
fail_regex = ["panic", "error", "failed"]
```

### U-Boot Configuration (.uboot.toml)

The U-Boot configuration file defines hardware startup parameters.

```toml
# Serial device
serial = "/dev/ttyUSB0"

# Baud rate
baud_rate = "115200"

# Device tree file (optional)
dtb_file = "tools/device_tree.dtb"

# Optional FIT ramdisk, device tree overlays, and U-Boot bootargs
initramfs = "images/host.cpio.gz"
dtb_overlays = ["overlays/board-extra.dtbo"]
cmdline = "console=ttyS0 rdinit=/init"

# Kernel load address (optional)
kernel_load_addr = "0x80080000"

# Board reset command (optional)
board_reset_cmd = "reset"

# Board power off command (optional)
board_power_off_cmd = "poweroff"

# Failure boot regex patterns
fail_regex = ["Boot failed", "Error loading kernel"]

# Network boot configuration (optional)
[net]
interface = "eth0"
board_ip = "192.168.1.100"
```

`BootPayloadConfig.cmdline` and `initramfs` are independent optional fields. They are top-level runtime settings for QEMU, board, and U-Boot configurations rather than build settings. `initramfs` is the **host** archive, separate from a Linux guest initrd. For direct boot, ostool passes `cmdline` as `-append` and `initramfs` as `-initrd`. Support depends on the QEMU machine and kernel image. HTTP Boot command-line length and character restrictions do not apply to direct boot. With UEFI enabled, ostool writes `EFI/BOOT/cmdline.txt` and `EFI/BOOT/initramfs.cpio` on the ESP. U-Boot includes the archive as a FIT ramdisk and sets `bootargs` before booting. FIT generation removes inherited `linux,initrd-start/end` properties and any exactly matching memory reservation from the input DTB. If the FIT contains a ramdisk, U-Boot writes the range for this boot. The serial command path rejects a `cmdline` containing a single quote.

U-Boot and board HTTP Boot share `dtb_overlays` (an ordered list of `.dtbo` paths, empty by default). When present, ostool validates the base FDT magic and total size and runs host `fdtoverlay` (from `device-tree-compiler`) in array order; blank entries are rejected. Local U-Boot runs require `dtb_file`. Remote U-Boot and HTTP Boot runs fall back to downloading the board preset `boot.dtb_name` when `dtb_file` is omitted, and fail if neither exists. Remote U-Boot uploads the local or merged DTB to `boot/override.dtb` in the session, leaving the read-only board preset intact.

For board HTTP Boot, the kernel, optional archive, and optional DTB belong to the same session. The server snapshots the DTB at publication and verifies the kernel and archive sizes and SHA-256 digests before delivery. Device control supports only v7: `/api/v1/status` reports `protocol_version: 7` (plus optional `boot_capabilities`), and every boot, serial, and OTA mutation plus the CLI-to-server files/kernel uploads carry `X-Axloader-Protocol-Version: 7`. Missing or incorrect versions return the fixed `unsupported_protocol` error before body parsing, serial takeover, or mutation. The server owns transfer, length/digest, session, epoch, binding, and capability checks; axloader checks the ELF machine, format, load ranges, and its local EFI entry using the target's own rules. Native UEFI passes cmdline through EFI LoadOptions and exposes initramfs through `EFI_LOAD_FILE2_PROTOCOL`. The archive limit is 256 MiB, the HTTP Boot DTB limit is 2 MiB, and the command-line limit is 4095 printable ASCII bytes. Firmware and kernels on physical boards must implement the corresponding handoff.

By default, HTTP Boot uploads the prepared runtime ELF (remote name `kernel.elf`). `.board.toml` provides two opt-in raw ARM64 Linux `Image` options:

- `http_boot_image = true` (default `false`): requires/prepares the raw BIN artifact, validates the 64-byte ARM64 `Image` header, and uploads it as `Image`;
- `http_boot_image_file = "path/to/Image"` (omitted by default): reads a prebuilt ARM64 `Image` directly, takes precedence over `http_boot_image` and the ELF, skips requiring a prepared runtime BIN, validates the header, and uploads it as `Image`.

Both options require an `image_size` at least as large as the file. The loader checks endianness, placement and available memory before launch.

HTTP Boot DTB precedence is: (1) `.board.toml` `dtb_file` (with optional `dtb_overlays`); (2) when `dtb_file` is omitted and `dtb_overlays` is set, the board preset `boot.dtb_name` fetched from the server with overlays applied on the host; (3) when no override header is sent, the board preset `boot.dtb_name` selected by the server (if configured); (4) otherwise no `dtb` is sent. When a manifest requests `dtb`, the server requires `boot_capabilities.dtb == true` from `/api/v1/status`; older loaders missing that capability fail preflight with `boot_preflight_failed` before any boot job is created. When `dtb` is not requested, the field is omitted from the JSON manifest to stay compatible with older v7 loaders that reject unknown fields.

Upload the device tree in the admin UI and select it in the HTTP Boot board’s preset DTB field. The admin upload limit is 10 MiB. The server sends the DTB before the kernel and optional archive.

For direct boot, use `ostool axloader run --device http://192.0.2.1:2999 --kernel kernel.elf --dtb board.dtb`. The tree applies only to this boot. If an older local service rejects the request, release active sessions, stop the old service and retry with the updated CLI.

HTTP Boot does not persist `boot_arch` and does not migrate old configuration; `httpboot` is the only current wire/config kind. The CLI uploads the actual file bytes and sends no architecture, image-format, or entry headers. It does not reject `Architecture::Unknown`, an unlisted `e_machine`, or ELF32 on the host. Axloader's `arch` is an open nonempty display string and is shown verbatim; identity and association continue to use MAC, `boot_epoch`, and the serial ID/binding. An incompatible real image is rejected by the device with an open `{code,message}` error, and the host preserves the first terminal failure.

OTA images are opaque bytes to the server. `OtaStore` accepts nonempty content up to 32 MiB, stores its label, length and SHA-256, and checks storage integrity before delivery; axloader validates PE/COFF format, `Machine` and platform loadability. The server and Web UI do not restrict OTA by CPU architecture. Offline jobs may queue; missing actual `ota` state leaves a visible waiting reason. Reverse OTA keeps `PUT /api/v1/ota/image`, `POST /api/v1/ota/confirm`, and `boot_epoch`; legacy discovery/poll/OTA-download routes are removed.

A device's `202` only means a request was accepted or a boot image was prepared for handoff, not that the kernel is already running; success still requires serial output or an OTA trial. For boot jobs, `422` is terminal: the first `code/message` remains queryable, and later PUT/start calls do not reparse or resend the large buffers. `400`/`413` are also shown as explicit refusals. A normal reboot after OTA acceptance stays in the existing trial/confirm flow and is not classified as boot failure. If the `POST start` result is uncertain, the host queries only the same `boot_epoch + boot_id`; it retries the same ID only when that job is still `ready`. A failed job is terminal, while any other result is reported as an unconfirmed handoff. The host never automatically deletes/rebuilds the job, changes its ID, or retries across epochs. See [boot transactions](docs/axloader-network-control.md#21-启动事务) and [loader upgrade](docs/axloader-network-control.md#22-装载器升级).

### Ordered shell initialization steps

QEMU, U-Boot, and board configurations use `shell_check_steps` for ordered shell commands and result checks. For example, switch from the Axvisor shell to a VM console before running a guest test command:

```toml
fail_regex = ["(?i)failed|panic"]

shell_check_steps = [
  { shell_prefix = "axvisor:/$", shell_cmd = "vm console 1" },
  { shell_prefix = "root@starry:/root #", shell_cmd = "pwd && echo 'starry guest test pass'", success_regex = ["(?m)^starry guest test pass\\s*$"], fail_regex = ["(?i)failed|panic"], timeout = 30 },
]
```

Array order is execution order. A step that sends a command must resolve a non-empty `shell_prefix`. A later command step inherits the previous prefix when omitted; an explicitly empty prefix is rejected. `shell_cmd` may be omitted; such a passive step does not wait for a prompt or send input and only checks output against `success_regex` and `fail_regex`. This is useful for profile autorun and self-running kernel tests.

When a step contains both `success_regex` and `fail_regex`, failure patterns are checked first. Any success pattern advances to the next step, while any failure pattern fails the test. A step with `fail_regex` but no success condition is rejected. `timeout` is the number of seconds to wait after a command step has been written and flushed, and must be greater than zero; passive steps must use the top-level overall `timeout`.

A step without either result field advances after its command completes write/flush. Completing the last step marks the shell-check sequence as successful. Top-level `fail_regex` and `timeout` are the global failure conditions and overall timeout; a step-level `fail_regex` is active only while that step waits for its result.

Top-level `success_regex` has been removed; success conditions must be placed on the relevant `shell_check_steps` entry. Step prefixes, commands, and regexes support normal variable expansion. Board placeholders `${boardServerIp}`, `${boardServerHttpBaseUrl}`, and `${sessionFile:<relative-path>}` expand only in each step's `shell_cmd`.

Use a commandless step when only self-generated output needs to be checked:

```toml
[[shell_check_steps]]
success_regex = ["(?m)^TEST_PASSED\\s*$"]
```

This is a hard configuration switch: the former top-level shell prefix/command, the former step array, and the former step command field have been removed. Existing configurations must be migrated as a unit and are not read through compatibility aliases.

When entering the U-Boot shell, ostool normally detects the prompt from the
`<INTERRUPT>` line. Some vendor U-Boot builds add timestamps to interrupt
markers, such as `=> [   2.209] <INTERRUPT>` or `[ 115.141] <INTERRUPT>`;
ostool recognizes those formats automatically, with no extra configuration.

For a Starry guest behind Axvisor, move the former top-level success pattern into the step that runs the guest command. That step's success/failure patterns then determine its result, while top-level failure patterns still guard the entire run.

### Environment Variable Support

Configuration files support environment variable substitution using `${env:VAR_NAME:-default}` format:

```toml
# .uboot.toml example
serial = "${env:SERIAL_DEVICE:-/dev/ttyUSB0}"
baud_rate = "${env:BAUD_RATE:-115200}"
```

### Board Global Config (`~/.ostool/config.toml`)

`ostool board` commands read a user-level global config. The first board command will create it automatically when missing:

```toml
[board]
server = "local://service/"
auth_mode = "disabled"
```

Use the TUI editor to update it:

```bash
ostool board config
```

A remote `server` should be a complete URL including `http://` or `https://`; the optional `port` overrides the URL port. For legacy LAN configurations, a bare IPv4 or IPv6 address is interpreted as `http://`. The base release's persisted `server_ip` / `port` pair is also migrated to `server` / `port` when read; the next configuration save writes only the new format. Bare host names are not supported. Project-local `.board.toml` `server` / `port` fields still apply to `ostool board run`, with precedence lower than CLI flags and higher than the global config.

`ostool board connect -b <BOARD_TYPE>` allocates any available board of that type; pass `--board-id <BOARD_ID>` as well when you need to connect a specific board.

For server-managed U-Boot, the CLI shows transfer progress first. Keyboard input and the terminal timeout start when the server signals that the console is ready.

A `.board.toml` file can declare shared files relative to its own directory with
`session_files`. `ostool board run` collects these files after the build and before
requesting a board, so the build can generate them. Library callers supply that directory through
`BoardRunRequest::with_session_files`; after the board session is created,
ostool uploads each file under its unchanged relative path. In every
`shell_check_steps` entry, `shell_cmd` can expand `${boardServerIp}`,
`${boardServerHttpBaseUrl}`, and `${sessionFile:<relative-path>}`. Absolute
paths, `..`, symlink escapes, duplicate paths, and missing files are rejected
before the run starts. The interface does not support aliases or renamed
uploads.

### Public board authentication

Direct LAN connections to `ostool-server` keep the anonymous HTTP configuration above. A public authentication gateway uses a complete HTTPS URL:

```toml
[board]
server = "https://203.0.113.10:8443"
auth_mode = "required"
```

Sign in through browser device authorization, or import a personal access token (PAT) created in the web UI from standard input:

```bash
ostool login --server https://203.0.113.10:8443
printf '%s' "$OSTOOL_PAT" | ostool login --with-token --server https://203.0.113.10:8443
ostool auth status --server https://203.0.113.10:8443
ostool logout --server https://203.0.113.10:8443
```

OAuth sign-in automatically refreshes short-lived access tokens. A PAT is sent directly as a Bearer token and is never refreshed. Credentials are stored in the system credential store when available, with a warned user-level credential-file fallback. Automation can use `OSTOOL_BOARD_ACCESS_TOKEN`; it is neither stored nor refreshed.

Public authentication requires HTTPS. The client verifies certificates only through the system trust store; deployments using a private CA must install its root certificate on client systems. Do not use HTTP, bypass certificate verification, or put tokens in configuration files.

## 🛠️ Subproject Details

### JKConfig - Smart Configuration Editor

**JKConfig** is a TUI configuration editor based on JSON Schema, providing the following features:

#### Main Features

- 🎯 **Smart Interface Generation** - Automatically generate editing interfaces from JSON Schema
- 🔒 **Type Safety** - Support complex data types and validation rules
- 📝 **Multi-format Support** - Read/write TOML, JSON formats
- 💾 **Automatic Backup** - Automatically create backup files when saving
- ⌨️ **Shortcut Key Support** - Vim-style keyboard operations

#### Usage

```bash
# Install
cargo install jkconfig

# Edit configuration
jkconfig -c config.toml -s config-schema.json

# Auto-detect schema
jkconfig -c config.toml
```

#### Keyboard Shortcuts

```text
Navigation:
↑/↓ or j/k       - Move up/down
Enter            - Edit item
Esc              - Return to upper level

Operations:
S                - Save and exit
Q                - Exit without saving
C                - Clear current value
M                - Toggle menu state
Tab              - Switch options
~                - Debug console
```

### FitImage - FIT Image Builder

**FitImage** is a professional tool for creating U-Boot compatible FIT (Flattened Image Tree) images:

#### Main Features

- 🏗️ **Standard FIT Format** - Fully compliant with U-Boot FIT specification
- 📦 **Multi-component Support** - Kernel, device tree, ramdisk, etc.
- 🗜️ **Compression Support** - gzip compression to reduce image size
- 🔐 **Checksum Support** - Multiple checksum algorithms like CRC32, SHA1
- 🎯 **Architecture Compatibility** - ARM, ARM64, and other architectures

#### Usage Example

```rust
use fitimage::{FitImageBuilder, FitImageConfig, ComponentConfig};

// Create FIT image configuration
let config = FitImageConfig::new("My FIT Image")
    .with_kernel(
        ComponentConfig::new("kernel", kernel_data)
            .with_type("kernel")
            .with_arch("arm64")
            .with_load_address(0x80080000)
    )
    .with_fdt(
        ComponentConfig::new("fdt", fdt_data)
            .with_type("flat_dt")
            .with_arch("arm64")
    );

// Build image
let mut builder = FitImageBuilder::new();
let fit_data = builder.build(config)?;

// Save file
std::fs::write("image.fit", fit_data)?;
```

## 🎯 Use Cases

### 1. Local Development Workflow

```bash
# 1. Initialize project
git clone <your-os-project>
cd <your-os-project>

# 2. Use menuconfig to configure build parameters
ostool menuconfig

# 3. Configure QEMU runtime parameters
ostool menuconfig qemu

# 4. Build project
ostool build

# 5. Run with Qemu
ostool run qemu

# 6. Run with debug mode
ostool run qemu --debug
```

### 2. Remote Build and Hardware Testing

```bash
# 1. Use menuconfig to configure custom build
ostool menuconfig

# 2. Configure U-Boot runtime parameters
ostool menuconfig uboot

# 3. Execute build
ostool build

# 4. Boot to hardware via U-Boot
ostool run uboot

# 5. Run with custom U-Boot config
ostool run uboot --uboot-config custom-uboot.toml
```

### 3. Embedded System Development

- 🎯 **Multi-architecture support** - ARM64, RISC-V64, and other architectures
- 🔧 **Device tree management** - Automatic DTB file handling and device tree configuration
- 📡 **Network boot** - Support for TFTP network boot and remote loading
- 🖥️ **Serial debugging** - Real-time serial monitoring and debug output
- 🔐 **FIT images** - Create U-Boot compatible FIT boot images
- ⚡ **Automated builds** - Support for pre/post-build scripts and custom commands

### 4. Advanced Debugging Scenarios

```bash
# Enable verbose logging
RUST_LOG=debug ostool run qemu

# Dump DTB file for debugging
ostool run qemu --dtb-dump

# Work in specified directory
ostool --workdir /path/to/kernel build
ostool --workdir /path/to/kernel run qemu
```

## 🔧 Advanced Configuration

### U-Boot Network Boot Setup

In DHCP mode, `dhcp <TFTP server IPv4 address>:<FIT filename>` obtains a lease
and downloads the image. The service specifies the resolved TFTP address so a
different boot server in the DHCP reply cannot override it.
Lease acquisition has a 20-second deadline. Static IP mode uses the configured
addresses and runs `tftp <FIT filename>` directly. If the network is unavailable,
ostool checks `net list`. An empty list triggers `bootdev hunt ethernet` and one
retry after successful discovery. Both attempts share a download timeout of
300 seconds by default. The UART service accepts a positive `timeout` in seconds
to override it. For managed boots the server limits transfer time and the
project timeout starts at terminal handoff.

Each run uses its own FIT file. Serial fallback keeps the same image even if
another build replaces `image.fit`. The success log shows the retained
`image.fit` path. Replacing an existing file preserves its Unix permission bits.
Before each network or serial attempt, ostool sets `autostart=no` and
`filesize=0` in the current U-Boot session without running `saveenv`. After download, the
UART service reads `filesize` as hexadecimal. It runs `bootm`
only when the byte count is positive and matches the current FIT file size.
Missing or mismatched sizes stop the boot. The U-Boot warning
`gatewayip needed but not set` alone indicates neither progress nor failure.
YMODEM allows five seconds each
for the handshake, individual block acknowledgements and prompt recovery.
A timeout stops the boot. In CRC mode, a NAK triggers retransmission of the
current block. The end handshake accepts both the standard single ACK and
the SE3588 double ACK.

With the U-Boot UART service, a failed PHY initialization, exhausted DHCP
or ARP retries or a discovery timeout allow serial fallback once the shell prompt is
confirmed. A later link coming up clears earlier link failures on multi-port
boards. Server-managed boots use the board's configured transfer method.

`TFTP from server` and `Loading:` only announce a download. A download timeout
before visible progress allows serial fallback. An interruption after a progress
mark (`#`) or `Bytes transferred`, missing required network settings or missing
files stop the boot. The UART service also stops if `fail_regex` matches during
discovery, download or the final `loady` reply. Managed boots expose only
transfer progress to the client. Project failure rules apply after handoff.
Errors and progress received during prompt recovery
also affect the fallback decision.

The CLI and the UART service must both support FIT size verification. Restart
older services after active sessions have ended. With external TFTP, the CLI
sends the image over the UART service connection only on serial fallback.
The built-in TFTP server reuses its staged image for fallback.

```bash
# TFTP requires root privileges to bind port 69
sudo setcap cap_net_bind_service=+eip $(which ostool)
```

With a network interface and no `net.tftp_dir`, the service serves only the current FIT on that interface during transfer. When using an existing Linux TFTP root (e.g. `net.tftp_dir = "/srv/tftp"`), ostool stages
FIT images under `/srv/tftp/ostool` and removes the staging directory with the
regular user's permissions after each run. Configure a dedicated group for
this directory:

```bash
# One-time setup
sudo groupadd ostool
sudo usermod -aG ostool "$USER"
sudo install -d -o root -g ostool -m 2775 /srv/tftp/ostool
```

After setup, log in again. Alternatively, start a shell with the new group in
the current terminal:

```bash
newgrp ostool
```

Skip `groupadd` if the `ostool` group already exists. Run `newgrp ostool`, log in
again to activate the new group; restarting `tftpd-hpa` is not required. ostool
does not use `sudo rmdir` after a run; cleanup returns an error when the
directory does not grant group write access.

### Debug Configuration

```toml
[qemu]
args = "-s -S"  # Enable GDB debugging

[uboot]
# Enable verbose logging
log_level = "debug"
```

## 🐛 Troubleshooting

### Common Issues

**Q: U-Boot boot failure?**
A: Check the following:
- Serial device path is correct (`/dev/ttyUSB0` or other)
- Serial permissions are sufficient (may need `sudo usermod -a -G dialout $USER`)
- Baud rate settings match hardware
- Device tree file path is correct

**Q: Qemu won't start?**
A: Check the following:
- Built kernel file exists
- Architecture parameters in QEMU configuration are correct
- QEMU for target architecture is installed (e.g., `qemu-system-aarch64`)

**Q: Build failure?**
A: Check the following:
- Build configuration file format is correct
- Custom build commands can execute in terminal
- Cross-compilation toolchain for target architecture is installed

**Q: Configuration file format error?**
A: Check the following:
- TOML syntax is correct (use online TOML validators)
- Configuration file uses correct field names
- Array and string formats conform to specifications

**Q: menuconfig won't start?**
A: Check the following:

- Terminal supports TUI interface
- Necessary dependencies are installed (such as ncurses)
- Configuration file permissions are correct

### Debugging Tips

```bash
# Enable verbose logging
RUST_LOG=debug ostool run qemu

# View complete command-line help
ostool --help
ostool build --help
ostool run --help
ostool run qemu --help
ostool run uboot --help
ostool menuconfig --help

# Check if configuration files are loaded correctly
RUST_LOG=debug ostool build 2>&1 | grep -i config

# Debug in specified working directory
ostool --workdir /path/to/project build
```

### Permission Issues Resolution

```bash
# Add user to dialout group for serial device access
sudo usermod -a -G dialout $USER
# Re-login or restart for permissions to take effect

# Or temporarily use sudo
sudo ostool run uboot
```

## 🤝 Contributing

We welcome community contributions! Please follow these steps:

1. **Fork** this repository
2. **Create** a feature branch (`git checkout -b feature/amazing-feature`)
3. **Commit** your changes (`git commit -m 'Add some amazing feature'`)
4. **Push** to the branch (`git push origin feature/amazing-feature`)
5. **Create** a Pull Request

### Development Environment Setup

```bash
git clone https://github.com/drivercraft/ostool.git
cd ostool
cargo build
cargo test
```

## 📄 License

This project is dual-licensed:

- [MIT License](LICENSE)
- [Apache License 2.0](LICENSE)

## 🔗 Related Links

- [GitHub Repository](https://github.com/ZR233/ostool)
- [Crates.io Package](https://crates.io/crates/ostool)
- [Issue Tracker](https://github.com/ZR233/ostool/issues)
- [Documentation Wiki](https://github.com/ZR233/ostool/wiki)

## 🙏 Acknowledgments

Thanks to all developers and users who have contributed to the ostool project!
