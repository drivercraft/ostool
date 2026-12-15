"""Linux service -> PTY -> QEMU U-Boot -> YMODEM FIT -> bare metal guest."""
import json
import os
import urllib.request
import time
from pathlib import Path
import pty
import shutil
import subprocess
import sys
import socket
import tempfile
import tty

repo = Path(__file__).resolve().parents[1]
binary = Path(sys.argv[1]).resolve()
with tempfile.TemporaryDirectory() as tmp:
    guest = Path(tmp) / "guest"
    shutil.copytree(repo / "tests/service-guest", guest)
    os.environ["OSTOOL_SERVICE_DIR"] = str(Path(tmp) / "service")
    master, slave = pty.openpty()
    tty.setraw(slave)
    subprocess.run(["qemu-system-aarch64", "-machine", "virt,dumpdtb=virt.dtb",
                    "-cpu", "cortex-a57", "-m", "512M", "-nographic", "-net", "none"],
                   cwd=guest, check=True, timeout=10)
    subprocess.run(["dtc", "-q", "-I", "dtb", "-O", "dtb", "-o", "board.dtb", "virt.dtb"],
                   cwd=guest, check=True, timeout=10)
    config = f"""
serial="{os.ttyname(slave)}"
board_reset_cmd="echo reset >> actions"
board_power_off_cmd="echo off >> actions"
baud_rate="115200"
dtb_file="board.dtb"
kernel_load_addr="0x40080000"
fit_load_addr="0x48000000"
fail_regex=["PANIC"]
timeout=15
[[shell_check_steps]]
shell_prefix="OSTOOL-GUEST"
success_regex=["CHECK-PASSED"]
"""

    os.environ.setdefault("RUSTUP_HOME", str(Path.home() / ".rustup"))
    os.environ.setdefault("CARGO_HOME", str(Path.home() / ".cargo"))
    os.environ["HOME"] = tmp
    lab_url = None
    lab = None

    def request(path, method="GET", data=None):
        if lab_url:
            base, headers = lab_url, {}
        else:
            info = json.loads((Path(tmp) / "service/endpoint.json").read_bytes())
            base = f"http://127.0.0.1:{info['port']}"
            headers = {"Authorization": "Bearer " + info["token"]}
        headers["Content-Type"] = "application/json"
        req = urllib.request.Request(base + "/api/v1/" + path, headers=headers, method=method,
                                     data=json.dumps(data).encode() if data is not None else None)
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=5) as response:
            return response.read()

    inventory = f"""
id="fixture"
board_type="virt"
[power_management]
kind="manual"
[serial]
baud_rate=115200
[serial.key]
kind="usb_path"
value="{os.ttyname(slave)}"
[boot]
kind="uboot"
"""
    (guest / "board.toml").write_text(inventory)
    (guest / ".board.toml").write_text('board_type="virt"\n' + config[config.index("dtb_file"):])

    def start_lab():
        global lab_url, lab
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            addr = "127.0.0.1:" + str(sock.getsockname()[1])
        lab_url = "http://" + addr
        (guest / "lab.toml").write_text(f"""
listen_addr="{addr}"
data_dir="{tmp}/data"
board_dir="{tmp}/boards"
dtb_dir="{tmp}/dtbs"
[network_test]
enabled=false
listen_addr="127.0.0.1:0"
[tftp]
provider="builtin"
enabled=false
root_dir="{tmp}/tftp"
bind_addr="127.0.0.1:0"
[network]
interface="lo"
[http_boot]
enabled=true
root_dir="{tmp}/httpboot"
public_base_url="{lab_url}"
[loader_network]
enabled=false
bind_addr="127.0.0.1:2998"
""")
        (Path(tmp) / "boards").mkdir()
        (Path(tmp) / "boards/fixture.toml").write_text(inventory)
        lab = subprocess.Popen([Path(sys.argv[2]).resolve(), "--config", "lab.toml"], cwd=guest)
        deadline = time.monotonic() + 10
        while True:
            try:
                assert json.loads(request("capabilities"))["mode"] == "lab"
                break
            except OSError:
                if lab.poll() is not None or time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)

    def run(text):
        (guest / ".uboot.toml").write_text(text)
        return subprocess.run([binary, "run", "uboot"], cwd=guest, timeout=60).returncode

    try:
        assert run(config.replace(os.ttyname(slave), str(guest / "missing"))) != 0
        assert not (guest / "actions").exists()
        modes = ["temporary", "failure", "local"]
        if len(sys.argv) > 2:
            modes.append("lab")
        for index, mode in enumerate(modes, 1):
            phase = "failed" if mode == "failure" else "succeeded"
            if mode == "local":
                subprocess.run([binary, "board", "setup", "board.toml"], cwd=guest, check=True, timeout=10)
                created = json.loads(request("sessions", "POST", {"board_type": "virt"}))
                path = "sessions/" + created["session_id"]
                retained = json.loads(request(path + "/retain", "POST"))
                assert retained["expires_at"] > created["lease_expires_at"]
                assert json.loads(request(path))["session"]["id"] == created["session_id"]
                try:
                    request("sessions", "POST", {"board_type": "virt", "wait_timeout_ms": 100})
                except urllib.error.HTTPError as error:
                    assert error.code == 408
                else:
                    raise AssertionError("second session acquired the same board")
                request(path, "DELETE")
            if mode == "lab":
                start_lab()
            print("Checking", mode, flush=True)
            before = {j["id"] for j in json.loads(request("jobs"))}
            qemu = subprocess.Popen([
                "qemu-system-aarch64", "-machine", "virt", "-cpu", "cortex-a57",
                "-m", "512M", "-nographic", "-monitor", "none", "-serial", "stdio",
                "-net", "none", "-bios", repo / "assets/u-boot.bin"
            ], stdin=master, stdout=master)
            try:
                if index <= 2:
                    code = run(config if index == 1 else config.replace("PANIC", "CHECK-PASSED"))
                else:
                    code = subprocess.run([binary, "board", "run", "--board", "fixture", "--server",
                                           lab_url or "local://service/"], cwd=guest, timeout=60).returncode
                assert (code == 0) == (phase == "succeeded"), code
                deadline = time.monotonic() + 5
                while True:
                    job, = [j for j in json.loads(request("jobs")) if j["id"] not in before]
                    if job["phase"] not in ("queued", "running", "canceling"):
                        break
                    assert time.monotonic() < deadline, job
                    time.sleep(0.05)
                assert job["phase"] == phase and job["cleanup_error"] is None, job
                log = request(f"jobs/{job['id']}/log")
                assert b"CHECK-PASSED" in log and len(log) == job["bytes"]
                assert (guest / "actions").read_text().splitlines() == ["reset", "off"] * min(index, 2)
            finally:
                qemu.terminate()
                qemu.wait(timeout=10)
    finally:
        if lab is not None:
            lab.terminate()
            lab.wait(timeout=10)
        os.close(slave)
        os.close(master)
        subprocess.run([binary, "service", "stop"], timeout=10, check=True)
