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

    def request(path):
        info = json.loads((Path(tmp) / "service/endpoint.json").read_bytes())
        req = urllib.request.Request(f"http://127.0.0.1:{info['port']}/api/v1/{path}",
                                     headers={"Authorization": "Bearer " + info["token"]})
        with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=5) as response:
            return response.read()

    def run(text):
        (guest / ".uboot.toml").write_text(text)
        return subprocess.run([binary, "run", "uboot"], cwd=guest, timeout=60).returncode

    try:
        assert run(config.replace(os.ttyname(slave), str(guest / "missing"))) != 0
        assert not (guest / "actions").exists()
        for index, phase in enumerate(["succeeded", "failed"], 1):
            before = {j["id"] for j in json.loads(request("jobs"))}
            qemu = subprocess.Popen([
                "qemu-system-aarch64", "-machine", "virt", "-cpu", "cortex-a57",
                "-m", "512M", "-nographic", "-monitor", "none", "-serial", "stdio",
                "-net", "none", "-bios", repo / "assets/u-boot.bin"
            ], stdin=master, stdout=master)
            try:
                code = run(config if index == 1 else config.replace("PANIC", "CHECK-PASSED"))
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
                assert (guest / "actions").read_text().splitlines() == ["reset", "off"] * index
            finally:
                qemu.terminate()
                qemu.wait(timeout=10)
    finally:
        os.close(slave)
        os.close(master)
        subprocess.run([binary, "service", "stop"], timeout=10, check=True)
