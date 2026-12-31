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
# Transfer progress must be displayed without entering the kernel matcher.
fail_regex=["PANIC", "Uploading image"]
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
    (guest / ".board.toml").write_text(
        'board_type="virt"\nsession_files=["guest.elf"]\n' + config[config.index("dtb_file"):]
    )

    def board_contract():
        capabilities = json.loads(request("capabilities"))
        for feature in ("site", "device_connections", "force_delete",
                        "force_end", "board_recovery", "power_off_on_release"):
            assert capabilities[feature] == bool(lab_url), feature
        # The Lab fixture runs the local edition. Only public exposes device documents.
        assert capabilities["device_documents"] is False
        assert capabilities["host_qemu"] == (not lab_url)
        assert capabilities["jobs"]
        summary, = json.loads(request("admin/boards"))
        assert summary.pop("created_at") and summary.pop("updated_at")
        assert "notes" not in summary and "reset_command" not in summary
        detail = json.loads(request("admin/boards/fixture"))
        assert summary["id"] == detail["id"] == "fixture"
        assert summary["revision"] == detail["revision"] == 1
        # Each installation created its own board. Only compare the identity within it.
        incarnation = summary.pop("incarnation")
        assert incarnation and incarnation == detail.pop("incarnation")
        live = json.loads(request("admin/live?topics=jobs"))
        assert set(live) == {"jobs"} and isinstance(live["jobs"], list)
        return summary, detail

    def check_local_update():
        board = json.loads(request("admin/boards/fixture"))
        args = [binary, "board", "local", "--update", "fixture"]
        def update():
            return subprocess.run(args, cwd=guest, input=json.dumps(board).encode(),
                                  capture_output=True, timeout=10)
        assert update().returncode != 0
        board["expected_revision"] = board.pop("revision")
        board["expected_incarnation"] = board.pop("incarnation")
        board["notes"] = "saved"
        saved = update()
        assert saved.returncode == 0, saved.stderr
        assert json.loads(saved.stdout)["revision"] == board["expected_revision"] + 1
        board["notes"] = "stale"
        conflict = update()
        assert conflict.returncode != 0 and b"board_revision_conflict" in conflict.stderr
        assert json.loads(request("admin/boards/fixture"))["notes"] == "saved"

    def start_lab(backend):
        global lab_url, lab
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            addr = "127.0.0.1:" + str(sock.getsockname()[1])
        lab_url = "http://" + addr
        # The same fixture runs on a fresh SQLite file and an isolated PostgreSQL schema.
        import tomllib
        import uuid
        env = {key: value for key, value in os.environ.items() if not key.startswith("OSTOOL_")}
        env.update(
            OSTOOL_EDITION="local",
            OSTOOL_LISTEN_ADDR=addr,
            OSTOOL_PUBLIC_BASE_URL=lab_url,
            OSTOOL_DATA_DIR=str(Path(tmp) / backend),
        )
        if backend == "postgres":
            env.update(
                OSTOOL_DATABASE_URL=os.environ["OSTOOL_TEST_DATABASE_URL"],
                OSTOOL_DATABASE_SCHEMA="ostool_test_" + uuid.uuid4().hex,
            )
        lab = subprocess.Popen([Path(sys.argv[2]).resolve()], cwd=guest, env=env)
        deadline = time.monotonic() + 30  # Allow time for initial database migrations.
        while True:
            try:
                assert json.loads(request("capabilities"))["mode"] == "lab"
                break
            except OSError:
                if lab.poll() is not None or time.monotonic() >= deadline:
                    raise
                time.sleep(0.05)

        request("admin/boards", "POST", tomllib.loads(inventory))
        assert board_contract() == local_contract
        created = json.loads(request("sessions", "POST", {"board_type": "virt"}))
        try:
            request("sessions", "POST", {"board_type": "virt", "wait_timeout_ms": 100})
        except urllib.error.HTTPError as error:
            assert error.code == 408
        else:
            raise AssertionError("Lab allocated the same board twice")
        request("sessions/" + created["session_id"], "DELETE")

    def run(text):
        (guest / ".uboot.toml").write_text(text)
        return subprocess.run([binary, "run", "uboot"], cwd=guest, timeout=60).returncode

    try:
        assert run(config.replace(os.ttyname(slave), str(guest / "missing"))) != 0
        assert not (guest / "actions").exists()
        modes = ["temporary", "failure", "fallback", "local"]
        if len(sys.argv) > 2:
            modes.extend(["sqlite", "postgres"])
        for index, mode in enumerate(modes, 1):
            phase = "failed" if mode == "failure" else "succeeded"
            if mode == "local":
                subprocess.run([binary, "board", "setup", "board.toml"], cwd=guest, check=True, timeout=10)
                local_contract = board_contract()
                check_local_update()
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
            if mode in ("sqlite", "postgres"):
                if lab is not None:
                    lab.terminate()
                    lab.wait(timeout=10)
                start_lab(mode)
            print("Checking", mode, flush=True)
            before = {j["id"] for j in json.loads(request("jobs"))}
            qemu = subprocess.Popen([
                "qemu-system-aarch64", "-machine", "virt", "-cpu", "cortex-a57",
                "-m", "512M", "-nographic", "-monitor", "none", "-serial", "stdio",
                "-net", "none", "-bios", repo / "assets/u-boot.bin"
            ], stdin=master, stdout=master)
            try:
                if mode == "fallback":
                    # A configured external TFTP root with no emulated NIC
                    # forces the UART service to request the FIT for YMODEM.
                    tftp = guest / "tftp"
                    tftp.mkdir()
                    code = run(config + f'\n[net]\ninterface="lo"\ntftp_dir="{tftp}"\n')
                    assert not list(tftp.rglob("*.fit"))
                elif index <= 2:
                    code = run(config if index == 1 else config.replace("PANIC", "CHECK-PASSED"))
                else:
                    # The declared session file is created by this invocation's build.
                    (guest / "guest.elf").unlink(missing_ok=True)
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
                assert (guest / "actions").read_text().splitlines() == ["reset", "off"] * min(index, 3)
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
