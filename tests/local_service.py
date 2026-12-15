"""Black-box local service acceptance. Requires QEMU and aarch64-unknown-none."""
import concurrent.futures
import json
import os
from pathlib import Path
import shutil
import socket
import subprocess
import sys
import tempfile
import time
import urllib.error
import urllib.request

binary = Path(sys.argv[1]).resolve()


def cli(*args, **kwargs):
    print("running", *args, flush=True)
    # A background service can outlive its launching CLI. A file capture
    # finishes with the CLI even when another handle is inherited on Windows.
    with tempfile.TemporaryFile() as out, tempfile.TemporaryFile() as err:
        result = subprocess.run([binary, *args], stdin=subprocess.DEVNULL,
                                stdout=out, stderr=err, timeout=45)
        out.seek(0)
        err.seek(0)
        result.stdout = out.read()
        result.stderr = err.read()
        if kwargs.get("check") and result.returncode:
            raise RuntimeError((args, result.returncode, result.stdout, result.stderr))
        return result


def request(path, method="GET", auth=True, origin=False):
    headers = {"Authorization": "Bearer " + endpoint["token"]} if auth else {}
    if origin:
        headers["Origin"] = "https://example.org"
    req = urllib.request.Request(base + "/api/v1/" + path, headers=headers, method=method)
    with urllib.request.build_opener(urllib.request.ProxyHandler({})).open(req, timeout=5) as r:
        return r.read()


def jobs():
    return {j["id"]: j for j in json.loads(request("jobs"))}


def scenario(phase, config):
    before = set(jobs())
    Path(".qemu.toml").write_text(config)
    if phase == "canceled":
        with concurrent.futures.ThreadPoolExecutor() as pool:
            result = pool.submit(cli, "run", "qemu")
            deadline = time.monotonic() + 20
            while time.monotonic() < deadline and not result.done():
                current = jobs()
                active = [k for k in current.keys() - before if current[k]["bytes"]]
                if active:
                    request("jobs/" + active[0], "DELETE")
                    break
                time.sleep(0.05)
            run = result.result()
    else:
        run = cli("run", "qemu")
    current = jobs()
    created = current.keys() - before
    assert len(created) == 1, (run.stdout, run.stderr, created)
    key, = created
    job = current[key]
    assert job["phase"] == phase, (job, run.stderr)
    assert (run.returncode == 0) == (phase == "succeeded"), run.stderr
    assert job["cleanup_error"] is None and not job["log_truncated"], job
    log = request(f"jobs/{key}/log")
    assert b"OSTOOL-GUEST ready" in log and len(log) == job["bytes"], log
    print(phase, key, len(log), "bytes")


with tempfile.TemporaryDirectory() as temp:
    guest = Path(temp) / "guest"
    shutil.copytree(Path(__file__).resolve().parent / "service-guest", guest)
    os.environ["OSTOOL_SERVICE_DIR"] = str(Path(temp) / "service")
    previous = Path.cwd()
    os.chdir(guest)
    try:
        with concurrent.futures.ThreadPoolExecutor() as pool:
            starts = list(pool.map(lambda _: cli("service", "start", check=True), range(2)))
        assert starts[0].stdout == starts[1].stdout
        metadata = Path(temp) / "service/endpoint.json"
        endpoint = json.loads(metadata.read_bytes())
        base = f"http://127.0.0.1:{endpoint['port']}"
        assert base.encode() in starts[0].stdout
        for auth, origin in [(False, False), (True, True)]:
            try:
                request("jobs", auth=auth, origin=origin)
            except urllib.error.HTTPError as e:
                assert e.code == 401
            else:
                raise AssertionError("unauthorized request accepted")
        config = Path(".qemu.toml").read_text()
        scenario("succeeded", config)
        scenario("failed", config.replace("PANIC", "CHECK-PASSED"))
        pending = config.replace("CHECK-PASSED", "IMPOSSIBLE")
        scenario("timed_out", pending.replace("timeout=8", "timeout=2"))
        scenario("canceled", pending)
        scenario("succeeded", config)
    finally:
        os.chdir(previous)
        cli("service", "stop", check=True)
    assert not metadata.exists()

    # Kill only the service we spawn as a direct child. QEMU owns the test
    # listener until the native process group / Job Object releases it.
    with socket.socket() as probe:
        probe.bind(("127.0.0.1", 0))
        port = probe.getsockname()[1]
    service = subprocess.Popen([binary, "service", "run"], stdin=subprocess.DEVNULL)
    try:
        deadline = time.monotonic() + 10
        while not metadata.exists():
            assert service.poll() is None and time.monotonic() < deadline
            time.sleep(0.05)
        endpoint = json.loads(metadata.read_bytes())
        base = f"http://127.0.0.1:{endpoint['port']}"
        os.chdir(guest)
        Path(".qemu.toml").write_text(pending.replace(
            "args=[", f'args=["-gdb","tcp:127.0.0.1:{port}",').replace("timeout=8", "timeout=30"))
        with concurrent.futures.ThreadPoolExecutor() as pool:
            result = pool.submit(cli, "run", "qemu")
            deadline = time.monotonic() + 20
            while not any(j["bytes"] for j in jobs().values()):
                assert not result.done() and time.monotonic() < deadline
                time.sleep(0.05)
            with socket.socket() as probe:
                try:
                    probe.bind(("127.0.0.1", port))
                except OSError:
                    pass
                else:
                    raise AssertionError("QEMU did not own its listener")
            service.kill()
            service.wait(timeout=5)
            assert result.result().returncode != 0
        deadline = time.monotonic() + 5
        while True:
            with socket.socket() as probe:
                try:
                    probe.bind(("127.0.0.1", port))
                    break
                except OSError:
                    if time.monotonic() >= deadline:
                        raise
                    time.sleep(0.05)
        previous_instance = endpoint["instance"]
        cli("service", "start", check=True)
        try:
            endpoint = json.loads(metadata.read_bytes())
            base = f"http://127.0.0.1:{endpoint['port']}"
            assert previous_instance != endpoint["instance"]
            assert jobs() == {}
            scenario("succeeded", config)
        finally:
            cli("service", "stop", check=True)
    finally:
        os.chdir(previous)
        if service.poll() is None:
            service.kill()
            service.wait(timeout=5)
