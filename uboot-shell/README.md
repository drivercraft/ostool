# U-Boot Shell

A crate for communicating with u-boot.

## 1. Command transport

`UbootShell::cmd` and `set_env` require a console with input echo enabled. They
keep at most one unacknowledged input byte in flight. A host write or flush is
not an acknowledgement from the target UART. Commands must be single lines
without control bytes; the firmware's command-line size limit still applies.

### 1.1 Echo validation and recovery

The command sender checks the next echoed character rather than searching ahead
for a matching byte. Complete, syntactically valid terminal CSI sequences are
formatting, not character acknowledgements. An unexpected echo stops the attempt
immediately and reports its byte offset, expected byte and observed byte.
Missing echo retains the five-second deadline, and one send attempt retains its
thirty-second deadline.

When a command starts with `[`, the first echo can also begin a board timestamp
such as `[   8.878] `. The sender waits up to 300 ms for the next byte before
accepting a lone bracket. If another byte arrives, the sender validates the
whole timestamp and waits for the actual bracket before sending more input.

The completion marker determines whether the reply carries board timestamps.
Plain replies preserve bracketed text such as `[1.2] hello`. Recovery accepts
a timestamp before `<INTERRUPT>` and still checks the next prompt exactly.

CSI recognition requires `ESC [`, parameter bytes followed by any intermediate
bytes, and a final byte, in that order. A CR or LF inside or outside such a
sequence is evidence of possible early execution, not ignorable formatting.
An incomplete sequence shares the current character's deadline.

Before the sender attempts the terminating newline, an echo mismatch or missing
echo can be recovered by interrupting the unfinished line with Ctrl-C and
observing a fresh prompt. The next attempt sends the whole command again, never
just the remaining suffix. There are at most three send attempts. Failed prompt
recovery stops the operation; exhausting the attempts must not leave an
unaccounted partial line for a later command. A disconnect, unexpected line
ending or other evidence that execution may already have started is not a
recoverable echo failure.

Recovery shares one five-second deadline across draining, Ctrl-C writes and
strict interrupt/prompt verification. An idle, incomplete interrupt response
allows another Ctrl-C within that same budget, not another command submission.
Repeated interrupts also require a final idle drain before commands resume.
The [recovery contract](../design/uboot-command-recovery.md) defines these
boundaries. Unsupported consoles and persistent corruption still fail; this
does not repair the physical link or guarantee immunity to arbitrary delays.

### 1.2 Execution boundary and cancellation

`UbootShell` owns the command phase across asynchronous suspension and
cancellation. It records possible execution **before attempting to write the
newline**, not after a successful flush. A newline write error, reply timeout,
invalid completion reply or failed command never causes automatic re-execution.
Such errors identify the stage and whether execution is uncertain.

A cancelled send can leave a partial input line, so the next command must first
recover the prompt. Cancellation or failure after possible submission cannot be
turned into a new attempt by calling `cmd` again: an unresolved session refuses
further implicit command submission. The caller must establish a new shell
session and decide how to handle the possibly executed operation.

Receiving a fully identified failed command result and losing the result are
different outcomes; neither permits automatic replay. In particular, a missing
or corrupt completion marker is not proof that the command was never executed.
Recovery cancellation keeps the session dirty, and a final pre-submission
failure either completes recovery or leaves that requirement recorded.

### 1.3 Network downloads

`UbootShell::download` uses `dhcp` for dynamic addresses and `tftp` for static
addresses. `NetworkProtocol::Dhcp { server }` takes the TFTP server's IPv4
address and sends `dhcp <server>:<filename>` on each attempt. Static transfers
use the current `serverip`. DHCP lease acquisition has a 20-second deadline, even when BOOTP
retries keep producing output. The supplied download budget covers discovery
and a single retry following a successful Ethernet hunt.

Pass the expected FIT size in bytes. Each attempt runs
`setenv autostart no && setenv filesize 0` before the transfer and reads
`echo $filesize` after a successful command. The shell parses the result as
hexadecimal and requires an exact, nonzero byte count. These changes apply to
the current session. No environment variables are persisted.

The output callback receives consecutive UTF-8 fragments, including line
endings. Callers can match errors as soon as they arrive. Live output keeps
bracketed prefixes unless the current command echo confirms a timestamp.
The shell ignores ANSI color codes and leading whitespace when interpreting
progress and errors. It tracks progress marks even on incomplete lines. A
server announcement or an empty `Loading:` line alone provides no evidence
that the board received data. The hashes in `## Warning: gatewayip needed but not set`
are diagnostic text. This warning still reaches the observer and a successful
transfer must pass the same size check.

The method returns `true` for a completed download and `false` when the caller
can use a different transport. After a timeout waiting for a download,
`net list` or `bootdev hunt ethernet` reply, the shell requires a fresh
interrupt and prompt handshake before allowing fallback. Late progress or
errors in the drained bytes still prevent fallback. Only a newly received
interrupt marker and prompt can complete the handshake.
An incomplete handshake, a TFTP file error or an interrupted file transfer
returns an error. Ordinary `cmd` calls retain their cancellation contract.

### 1.4 Checked serial transfers

`loady_checked` checks the local image size before issuing transfer commands.
It clears `filesize` and disables autostart for each attempt.
After the prompt returns, it passes the reply to the caller for failure
matching, checks any hexadecimal `## Total Size` report and reads `filesize`
using the same rules as a network download. A mismatch or a rejected reply
stops the transfer without retrying it.

Both `loady` and `loady_checked` bound the start handshake, each block and
its acknowledgement, end handshake, final prompt and retry recovery to five
seconds per operation. A timeout ends the transfer. An explicit receiver
rejection still has a bounded retry budget. In CRC mode, a NAK or a Rockchip
`C` retry request resends the same block. After the filename ACK, the sender
allows 200 ms for an optional data request because some Rockchip receivers
wait for the first block immediately.

Both methods rewind the same file for retries. The sender reads exactly the
advertised number of bytes and pads only the final block. Early EOF fails
the transfer. A CRC request must start a line, optionally after a board
timestamp, so an address like `0x0C000000` in the banner is ignored.

At end of file the sender repeats EOT on NAK, accepts either one ACK or the
SE3588 double ACK, then waits for the next header request. The ACK for the
empty header completes YMODEM. The shell retains all subsequent bytes for
diagnostics and size verification.

### 1.5 Raw I/O and guarantee limits

`cmd_without_reply` and `loady` retain their raw-command and YMODEM protocols;
they do not inherit ordinary-command retries. Their entry and completion paths
must respect unresolved ordinary-command state. A successful `loady` returns to
the prompt before normal commands resume. A caller using the public `tx`, `rx`
or raw I/O interfaces directly owns protocol synchronization.

`loady` checks admission before entering its own retry loop, so an unresolved
ordinary command cannot be reclassified as a recoverable YMODEM error. A raw
boot command does not need to return to U-Boot; the caller may take the streams
and continue interacting with the booted system.

This is not an end-to-end checksummed console protocol. Echo checking detects
observable input corruption; it cannot prove arbitrary output is lossless or
that electrical noise did not turn a byte into an execution control character.
The library fails conservatively when it observes evidence of possible early
execution. It does not promise exactly-once execution over an arbitrarily
corrupting serial line, change baud rate or parity, or repair the physical link.

## Usage

```rust
use uboot_shell::UbootShell;

let port = "/dev/ttyUSB0";
let baud = 115200;
let rx = serialport::new(port, baud)
    .open()
    .unwrap();
let tx = rx.try_clone().unwrap();
println!("wait for u-boot shell...");
let mut uboot = UbootShell::new(tx, rx).unwrap();
println!("u-boot shell ready");
let res = uboot.cmd("help").unwrap();
println!("{}", res);
```
