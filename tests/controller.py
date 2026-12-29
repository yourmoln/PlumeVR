"""End-to-end controller test with private OpenVR paths and a loopback driver double.

The only substituted Rust module is steamvr/src/platform.rs. The resulting
test-only binary has no Steam URL launcher or access to real OpenVR paths.
"""
import argparse
import ctypes
from ctypes import wintypes
import hashlib
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading

ROOT = Path(__file__).resolve().parents[1]

PLATFORM = """
use anyhow::{Result, ensure};
use std::{env, path::PathBuf, fs};

pub(crate) fn registry_folder() -> Result<PathBuf> {
    let path = env::current_dir()?.join("test-registry");
    ensure!(path.join("fixture").is_file(), "Must run in the private test directory");
    Ok(path)
}

pub(crate) fn running(_: bool) -> Result<bool> {
    Ok(registry_folder()?.join("running").try_exists()?)
}

pub(crate) fn dispatch() -> Result<()> {
    let path = registry_folder()?.join("dispatch");
    fs::File::create_new(path)?;
    Ok(())
}
"""


def check(ok, detail):
    if not ok:
        raise RuntimeError(detail)


def test_binary(tmp, target, inventory):
    source = tmp / "controller"
    source.mkdir()
    for item in ("Cargo.toml", "Cargo.lock", "steamvr/Cargo.toml", "profiles/Cargo.toml",
                 "profiles/session-v20.14.1.json"):
        dest = source / item
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copyfile(ROOT / item, dest)
    for item in ("src", "profiles/src", "steamvr/src"):
        shutil.copytree(ROOT / item, source / item)
    (source / "steamvr/src/platform.rs").write_text(PLATFORM, encoding="utf-8")
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS="2",
               CARGO_PROFILE_DEV_DEBUG="0", CARGO_NET_OFFLINE="true",
               PLUMEVR_MANIFEST_SHA256=hashlib.sha256(inventory.read_bytes()).hexdigest())
    subprocess.run(["cargo", "build", "--locked", "--offline", "--bin", "plume"],
                   cwd=source, env=env, check=True)
    # Never overwrite the production binary or place the test DLLs next to it.
    return Path(shutil.copyfile(target / "debug/plume.exe", tmp / "test-controller.exe"))


class Driver(BaseHTTPRequestHandler):
    def log_message(self, *args):
        pass

    def reply(self, obj):
        raw = json.dumps(obj).encode()
        self.send_response(200)
        self.send_header("Content-Type", "application/json")
        self.send_header("Content-Length", str(len(raw)))
        self.end_headers()
        self.wfile.write(raw)

    def do_GET(self):
        if self.path != "/api/plume/status" or self.headers.get("X-ALVR") != "true":
            return self.send_error(404)
        result = dict(product="PlumeVR", version="20.14.1", api=1, can_quit=True,
                      root=str(self.server.root), restart=False, clients={})
        if self.server.trace:
            result.update(self.server.trace.pop(0))
        self.reply(result)

    def do_POST(self):
        if self.path != "/api/dashboard-request" or self.headers.get("X-ALVR") != "true":
            return self.send_error(404)
        value = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        self.server.actions.append(value)
        if value == "RestartSteamvr":
            self.server.running.unlink()
        self.reply({})


def metrics(latency, group, encoder):
    pipeline = dict(eye_width=1856, eye_height=1856, hz=90, codec="HEVC", hdr=False,
                    ten_bit=False, ffr=True, group_limit=group, nvenc=encoder)
    stats = dict(client_fps=90, server_fps=90, video_mbits_per_sec=65.0, total_latency_ms=latency,
                 network_latency_ms=4.2, encode_latency_ms=3.7, decode_latency_ms=4.7,
                 packets_lost_per_sec=0, battery_hmd=80)
    headset = dict(display_name="Private Fixture", trusted=True, current_ip="192.0.2.8",
                   connection_state="Streaming")
    return dict(clients={"private.client": headset}, metrics=dict(
        summary=stats, samples=180, p95_frame_ms=11.9, pipeline=pipeline))


def exercise(tmp, host, cli, report):
    registry = tmp / "test-registry"
    registry.mkdir()
    (registry / "fixture").touch()
    running, dispatched = registry / "running", registry / "dispatch"
    registry_file = registry / "openvrpaths.vrpath"
    runtime = tmp / "runtime"
    (runtime / "bin/win64").mkdir(parents=True)
    (runtime / "bin/win64/vrserver.exe").write_bytes(b"fixture")
    other = tmp / "tracker"
    other.mkdir()
    manifest = other / "driver.vrdrivermanifest"
    manifest.write_text('{"name":"test_tracker"}', encoding="utf-8")
    registry_file.write_text(json.dumps(dict(
        jsonid="vrpathreg", version=1, runtime=[str(runtime)], external_drivers=[str(other)]
    )), encoding="utf-8")

    def command(*args, reject=False):
        proc = subprocess.run([cli, "--root", host, *args], cwd=tmp, capture_output=True,
                              timeout=20, creationflags=subprocess.CREATE_NO_WINDOW)
        check((proc.returncode == 0) != reject, f"unexpected result for {args}: {proc.stderr!r}")
        return proc.stderr if reject else json.loads(proc.stdout)

    check(command("register")["registered"], "registration not visible")
    command("start")
    marker = host / "plume-launch.json"
    check(marker.is_file() and dispatched.is_file(), "missing launch marker or dispatch")
    marker.unlink()
    dispatched.unlink()
    running.touch()

    with HTTPServer(("127.0.0.1", 0), Driver) as server:
        server.root, server.running, server.actions, server.trace = host, running, [], []
        session = host / "session.json"
        current = json.loads(session.read_bytes())
        current["session_settings"]["connection"]["web_server_port"] = server.server_port
        raw = json.dumps(current).encode()
        session.write_bytes(raw)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            kernel = ctypes.WinDLL("kernel32", use_last_error=True)
            kernel.CreateFileW.restype = wintypes.HANDLE
            kernel.CreateFileW.argtypes = [wintypes.LPCWSTR, wintypes.DWORD, wintypes.DWORD,
                                          ctypes.c_void_p, wintypes.DWORD, wintypes.DWORD, wintypes.HANDLE]
            kernel.CloseHandle.argtypes = [wintypes.HANDLE]
            held = kernel.CreateFileW(str(manifest), 0x80000000, 0, None, 3, 0, None)
            check(held != wintypes.HANDLE(-1).value, "could not lock the test tracker")
            try:
                check(command("status")["online"], "driver was not online")
                err = command("restart", reject=True)
                check(b"restart check failed" in err, "restart failed for an unrelated reason")
                check(not server.actions and running.exists() and not dispatched.exists(),
                      "controller sent a shutdown request before checking restart prerequisites")
            finally:
                kernel.CloseHandle(held)
            command("restart")
            check(server.actions == ["RestartSteamvr"] and marker.exists() and dispatched.exists(),
                  "restart after releasing tracker failed")
            print("PASS: register, start, locked manifest leaves session running, restart on retry")
            running.touch()
            server.trace = [metrics(30, 32, "Direct"), {"busy": True},
                            metrics(36, 1, "Copy"), {}, metrics(50, 1, "Copy")]
            result = command("record", "5")
            check(result["valid_samples"] == 2 and result["gaps"] == 1
                  and result["median_sampled_latency_ms"] == 33 and result["p95_sampled_latency_ms"] == 36
                  and len(server.trace) == 1, "recording crossed a disconnect or lost a gap")
            rows = result["observations"]
            check(rows[0]["metrics"]["pipeline"]["group_limit"] == 32
                  and rows[1]["metrics"] is None
                  and rows[2]["metrics"]["pipeline"]["nvenc"] == "Copy", "lost path details")
            output = json.dumps(result)
            check(not any(word in output for word in ("192.0.2.8", "private.client", "Private Fixture")),
                  "recording includes identifying information")
            if report:
                with report.open("x", encoding="utf-8") as stream:
                    stream.write(output)
            check(session.read_bytes() == raw, "recording modified session")
            print("PASS: sampled paths, gap, disconnect, privacy, read-only CLI")
        finally:
            server.shutdown()
            thread.join(timeout=5)
    running.unlink()
    command("unregister")
    check(json.loads(registry_file.read_bytes())["external_drivers"] == [str(other)],
          "unregister changed the unrelated driver")
    print("PASS: unrelated registration preserved")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("runtime", type=Path, help="New trusted driver build, without any session files")
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument("--report", type=Path, help="Optional new synthetic report for viewer tests")
    args = parser.parse_args()
    work = args.work_dir.resolve()
    work.mkdir(exist_ok=True, parents=True)
    check(not (args.runtime / "session.json").exists(), "only use a fresh build")
    with tempfile.TemporaryDirectory(prefix="plume-ctrl-", dir=work) as directory:
        tmp = Path(directory)
        host = tmp / "羽 テスト"
        host.mkdir()
        for item in ("bin", "resources", "licenses"):
            shutil.copytree(args.runtime / item, host / item)
        for item in ("driver.vrdrivermanifest", "runtime-manifest.json"):
            shutil.copyfile(args.runtime / item, host / item)
        exe = test_binary(tmp, work / "controller-target", host / "runtime-manifest.json")
        exercise(tmp, host, exe, args.report)
