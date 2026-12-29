"""Exercise a trusted built driver's C API in two clean, isolated processes.

No OpenVR factory, Steam process, VR hardware, LAN or discovery thread is used.
The parent chooses a private temporary directory and a loopback-only endpoint.
"""
import argparse
import ctypes as ct
from http.client import HTTPConnection
import json
from pathlib import Path
import shutil
from socket import socket
import subprocess
import sys
import tempfile
import time

ROOT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(ROOT / "runtime"))
from verify_driver import verify  # noqa: E402


def require(test, description):
    if not test:
        raise RuntimeError(description)


class TargetConfig(ct.Structure):
    _fields_ = [(k, ct.c_uint32) for k in ("game_w", "game_h", "stream_w", "stream_h")]


def exercise(directory, second):
    session = directory / "session.json"
    load = lambda: json.loads(session.read_text(encoding="utf-8-sig"))
    name = "PlumeFixture"
    with socket() as reserved:
        reserved.bind(("127.0.0.1", 0))
        port = reserved.getsockname()[1]
        data = load()
        data["session_settings"]["connection"]["web_server_port"] = port
        data["session_settings"]["video"]["plume_test_extension"] = {"persist": True}
        session.write_text(json.dumps(data), encoding="utf-8-sig")
        lib = ct.CDLL(str(directory / "driver_alvr_server.dll"), winmode=0x900)
        lib.alvr_initialize_environment.argtypes = [ct.c_char_p, ct.c_char_p]
        lib.alvr_initialize_environment.restype = None
        lib.alvr_initialize.argtypes = []
        lib.alvr_initialize.restype = TargetConfig
        lib.alvr_shutdown.argtypes = []
        lib.alvr_shutdown.restype = None
        config = str(directory).encode("utf8")
        lib.alvr_initialize_environment(config, config)
        require(load()["session_settings"]["connection"]["web_server_port"] == port, "BOM reload")
    lib.alvr_initialize()

    def call(path="plume/status", data=None, expected=200, origin=False):
        headers = {"X-ALVR": "true", "Content-Type": "application/json"}
        if origin:
            headers["Origin"] = "http://localhost"
        http = HTTPConnection("127.0.0.1", port, timeout=2)
        try:
            http.request("GET" if data is None else "POST", "/api/" + path,
                         json.dumps(data) if data is not None else None, headers)
            result = http.getresponse()
            raw = result.read()
            require(result.status == expected, f"{path}: expected {expected}, received {result.status}")
            return json.loads(raw) if raw else None
        finally:
            http.close()

    def update(action, expected=200):
        call("dashboard-request", {"UpdateClientList": {"hostname": name, "action": action}}, expected)

    try:
        for attempt in range(40):
            try:
                status = call()
                break
            except ConnectionRefusedError:
                if attempt == 39:
                    raise
                time.sleep(.05)
        # The raw C API has an empty OpenVR driver root. Verify both the
        # identity and private session port before sending any fixture edits.
        require(status["product"] == "PlumeVR" and status["version"] == "20.14.1"
                and status["root"] == "" and not status["can_quit"], "Wrong server")
        current = call("plume/session")["session"]
        require(current["session_settings"]["connection"]["web_server_port"] == port, "Wrong port")
        call(origin=True, expected=403)
        for action in ("RestartSteamvr", "ShutdownSteamvr"):
            call("dashboard-request", action, 409)
        if second:
            require(status["clients"][name]["trusted"], "Persisted trust missing")
            require(current["session_settings"]["video"]["preferred_fps"] == 90, "Video not persisted")
            update("RemoveEntry")
            require(name not in call()["clients"] and name not in load()["client_connections"],
                    "Removal not saved")
        else:
            update({"AddIfMissing": {"trusted": False, "manual_ips": []}})
            # A Windows reader without FILE_SHARE_DELETE prevents replacement.
            with session.open("rb") as reader:
                before = reader.read()
                update("Trust", 500)
                require(not call()["clients"][name]["trusted"], "Volatile trust after failed write")
                require(session.read_bytes() == before, "Failed save damaged on-disk state")
            update("Trust")
            require(call()["clients"][name]["trusted"] and load()["client_connections"][name]["trusted"],
                    "Trust not persisted")
            path = [{"Name": k} for k in ("session_settings", "video", "preferred_fps")]
            call("dashboard-request", {"SetValues": [{"path": path, "value": 90.0}]})
            require(load()["session_settings"]["video"]["preferred_fps"] == 90, "Missing setting")
    finally:
        lib.alvr_shutdown()
    require(load()["session_settings"]["video"]["plume_test_extension"]["persist"],
            "Unknown field was lost")
    print("PASS: " + ("session reloaded in a new process, headset forgotten" if second
                      else "BOM, origin, no HMD, locked save, recovery, trust, video settings"))


def run(runtime, work):
    report = verify(runtime)
    work.mkdir(exist_ok=True, parents=True)
    with tempfile.TemporaryDirectory(prefix="plume-本地 テスト-", dir=work) as folder:
        root = Path(folder)
        for name in report["files"]:
            if name.endswith(".dll"):
                shutil.copyfile(runtime / name, root / Path(name).name)
        shutil.copyfile(ROOT / "profiles/session-v20.14.1.json", root / "session.json")
        for phase in ["first", "second"]:
            subprocess.run([sys.executable, "-I", "-B", Path(__file__).resolve(),
                            "--fixture", phase], check=True, cwd=root, timeout=25)


if __name__ == "__main__":
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("runtime", type=Path, nargs="?")
    cli.add_argument("--work-dir", type=Path)
    cli.add_argument("--fixture", choices=("first", "second"), help=argparse.SUPPRESS)
    args = cli.parse_args()
    if args.fixture:
        here = Path.cwd()
        require(here.name.startswith("plume-本地 テスト-"), "Expected a private test directory")
        exercise(here, args.fixture == "second")
    elif args.runtime and args.work_dir:
        run(args.runtime.resolve(strict=True), args.work_dir.resolve())
    else:
        cli.error("Supply a trusted runtime directory and --work-dir")
