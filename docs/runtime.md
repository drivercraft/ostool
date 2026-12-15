# Running ostool locally and in a lab

```mermaid
flowchart TD
    caller["CLI · cargo-osrun · axbuild · Agent"] --> client["ostool-service client"]
    client --> api["Board REST · WS · SSE"]
    ui["Studio / Lab Web UI"] --> api
    local["ostool service run<br/>user policy, loopback"] --> api
    lab["ostool-server<br/>lab policy, inventory, optional services"] --> api
    api --> runtime["ostool-service<br/>sessions, boot transactions, attachments"]
    runtime --> core["ostool-core<br/>scheduler, jobs, checks, processes, artifacts"]
    core --> devices["ostool-serial · QEMU · power"]
    runtime --> boot["U-Boot · axloader v7"]
```

## Start without a Web UI

From the workspace root, run `cargo install --locked --path ostool`. Linux needs the libudev development package. Install the QEMU system emulator for the target architecture and Rust's llvm-tools component for ELF conversion. The default CLI build does not run pnpm. Build-only commands do not require a running service.

Run `ostool service start` to start early, or `ostool service run` for foreground diagnostics. Concurrent callers verify the instance under a per-user OS lock. `ostool service status` does not start a stopped service. `ostool service stop` closes admission and waits for cleanup. Stop an older service deliberately before replacing its binary. Avoid changing binaries while jobs are active.

The state directory is `$XDG_STATE_HOME/ostool/service` (default `~/.local/state/ostool/service`) or `%LOCALAPPDATA%\ostool\service`. An absolute `OSTOOL_SERVICE_DIR` selects an isolated instance. Restrict access to your account (Unix mode 0700). Never publish endpoint.json, launch files or browser storage. After an unexpected exit, verify equipment state before starting a new run. Startup does not replay power, boot or OTA actions.

## Migrate a project

* Keep existing .build.toml, .qemu.toml and .uboot.toml files. Build and FIT creation stay in the project. Local QEMU and UART operations now require the service. Existing project reset and power-off hooks run under the owner's lease with the project working directory and a 60-second limit. Review hooks before running an unfamiliar project.
* When a network interface is selected, Local can serve one FIT over UDP 69 for that transfer. The port must be available and the account must have permission to bind it. For an existing system TFTP server set `net.tftp_dir` explicitly. Local no longer installs or reconfigures system services. Without network configuration, U-Boot uses YMODEM.
* New global configuration uses `[board]`, `server = "local://service/"` and `auth_mode = "disabled"`. The latter controls remote OAuth. The local credential is always required. Existing remote addresses remain remote. The first save preserves an existing config.toml as config.toml.bak. Project overrides and CLI flags still take precedence.
* To use a lab set `server = "https://lab.example.org/"` and `auth_mode = "required"` for a gateway, or an explicit HTTP URL and disabled OAuth for a trusted, isolated LAN. The Lab management endpoints are privileged. Restrict network access and upgrade gateways to forward the new [routes](api.md), including the U-Boot WebSocket. Follow the [server deployment instructions](../ostool-server/README.md).
* For inventory use `ostool device scan` and check the interface identity before registering a board. Do not infer a physical board from a COM number or tty path. For example, replace the serial number in this board.toml and run `ostool board setup board.toml`.

```toml
id = "desk-1"
board_type = "my-board"
[serial]
baud_rate = 115200
[serial.key]
kind = "serial_number"
value = "REPLACE_WITH_VERIFIED_SERIAL_NUMBER"
[power_management]
kind = "manual"
[boot]
kind = "uboot"
use_tftp = false
```

Select the board with `ostool board run --board desk-1 --wait-timeout 60s` in a configured project. Manual power requires operator action. Local normally preserves power when releasing the board. Lab retains its managed power and heartbeat policies. Assign identical `resource_id` values to custom controls that share a physical channel. Missing IDs conservatively conflict. A failed cleanup can quarantine the set. Check the cause and the hardware before restarting.

## SDK, TGOSKits and evidence

For a client-only SDK, enable the `client` feature of `ostool-service` and call `ostool_service::client::BoardServerClient::connect`. This excludes Axum, native serial backends, TFTP and the Web UI. In the full CLI library, use `ostool::board::client::BoardServerClient::connect(endpoint).await` for either endpoint. Keep the ostool executable on PATH for automatic startup from a separate SDK binary. TGOSKits axbuild can use its existing `fetch_board_types_endpoint` and `acquire_board_session_endpoint` calls. Change the resolved board endpoint to switch between Local and Lab. Agents should retain the session ID, job ID, build revision, hardware identity and result with their adaptation plan.

A normal Local session has a 30-second heartbeat lease. Use `retain_session` for a reconnectable one-hour lease and `delete_session` when finished. Only one controlling serial connection is allowed. Observe output through job logs without opening another UART. Use `jobs`, `job`, `job_log` and `cancel_job`, or `ostool job list|status|log|cancel`. Check the final phase and cleanup error. An accepted axloader handoff alone does not prove a running guest. Save output before history eviction or service shutdown. A truncated tail cannot establish a complete transcript.

## Optional Studio

Extract the contents of the ostool-studio archive into a directory named `studio` beside the executable or under the private state directory. The expected path is `studio/index.html`. Alternatively, build `ostool-server/webui` with the Node and pnpm versions in the quality workflow and copy the contents of `ostool-server/web/dist` there. Run `ostool studio` and open the printed private file within 60 seconds. It exchanges a one-time ticket via POST. Browser access lasts up to eight hours in that tab. Local hides lab-only panels. The Lab server embeds the same UI.

## Reproduce without hardware

Build `cargo build --locked -p ostool --bin ostool`, install `rustup target add aarch64-unknown-none` and `rustup component add llvm-tools`, and put qemu-system-aarch64 on PATH. Run `python3 tests/local_service.py target/debug/ostool` (append .exe on Windows). On Linux with dtc installed, also run `python3 tests/uboot_service.py target/debug/ostool`. The latter creates a private PTY, boots the repository U-Boot binary, sends a FIT and validates both matching and deliberately failing checks against service records. Neither test selects a physical serial device.

### Recover an interrupted Local lease

Local writes a small JSON resource set under `recovery/` in its state directory before opening hardware. Confirmed cleanup removes it. On restart, Local reacquires the machine locks for each unconfirmed set and keeps those resources unavailable while independent boards can run. If another service acquired a conflicting lock during downtime, Local refuses to start and identifies the recovery file. Coordinate with the current owner before retrying. A stopped service cannot hold machine locks. Stop the service, inspect the affected resource IDs, verify the connected interface, board state and any outstanding boot transaction. Move only the confirmed record out of `recovery/` for your audit trail, then restart. Removing a marker does not reset a device. QEMU-only jobs are not replayed.

To compare the registered Local and Lab boot paths, build the workspace and pass the Lab binary as a second argument to the PTY test, for example `python3 tests/uboot_service.py target/debug/ostool target/debug/ostool-server`. The Lab process uses its own loopback port and a temporary inventory.
