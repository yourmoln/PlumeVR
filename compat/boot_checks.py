"""Observe two real server-core processes sharing a private on-disk session."""

import json
from pathlib import Path
import re
import sys

from video import HEIGHT, WIDTH, require


def check_pipeline(session: dict, metrics: dict) -> dict:
    renderer = session["openvr_config"]
    expected = {
        "eye_width": WIDTH // 2, "eye_height": HEIGHT, "hz": 90,
        "codec": {0: "H264", 1: "HEVC"}[renderer["codec"]],
        "ten_bit": False, "hdr": False, "ffr": False, "nvenc": "Unknown",
    }
    actual = metrics["pipeline"]
    require(all(actual[key] == value for key, value in expected.items()),
            f"telemetry does not describe the negotiated stream: {actual!r}")
    return actual


def read_session(host: Path, codec: str) -> dict:
    path = host / "session.json"
    require(path.is_file() and not path.is_symlink(), "missing private session")
    require(not any(host.glob("session_*.json")), "session needed recovery or migration")
    data = json.loads(path.read_bytes())
    renderer = data["openvr_config"]
    expected = {
        "eye_resolution_width": WIDTH // 2, "eye_resolution_height": HEIGHT,
        "target_eye_resolution_width": WIDTH // 2, "target_eye_resolution_height": HEIGHT,
        "refresh_rate": 90, "codec": {"h264": 0, "hevc": 1}[codec],
        "use_full_range_encoding": True, "enable_hdr": False, "enable_foveated_encoding": False,
    }
    for key, value in expected.items():
        require(renderer[key] == value, f"unexpected renderer {key}={renderer[key]!r}")
    video = data["session_settings"]["video"]
    require(video["preferred_fps"] == 89 and video["preferred_codec"]["variant"].lower() == codec,
            "requested settings changed during negotiation")
    return data


def check_rollback(host: Path, live: dict) -> None:
    disk = json.loads((host / "session.json").read_bytes())
    require(not any(host.glob("session.*.tmp")), "failed commit left a staging file")
    require(live["session_settings"] == disk["session_settings"],
            "failed commit changed requested settings")
    renderer = live["openvr_config"]
    requested = live["session_settings"]["video"]["preferred_codec"]["variant"]
    require(renderer == disk["openvr_config"] and renderer["codec"] == {"H264": 1, "Hevc": 0}[requested]
            and renderer["eye_resolution_width"] == 800 and renderer["eye_resolution_height"] == 900
            and renderer["refresh_rate"] == 60, "failed commit changed the cold renderer")


def release_lock(server, client) -> None:
    # Keep the listener paused while the server checks its in-memory renderer
    # and the original file bytes. Resume only after Windows releases the handle.
    server.stdin.write("ok\n")
    server.stdin.flush()
    reply = server.stdout.readline().strip()
    require(reply == "BOOT_UNLOCKED", f"unexpected server event while locked: {reply!r}")
    client.stdin.write("retry\n")
    client.stdin.flush()


def wait_for_gate(server) -> None:
    for expected in ("RESTART_REQUESTED", "RESTART_GATE_HELD"):
        line = server.stdout.readline().strip()
        require(line == expected, f"expected {expected} from first process, received {line!r}")


def control_connections(log: str, expected: int) -> tuple[list[str], int]:
    markers = []
    opened = failed = 0
    for line in log.splitlines():
        if line.startswith("BOOT_DIAL_FAILED "):
            require(opened < expected, f"unexpected dial after negotiation: {log!r}")
            print(line, file=sys.stderr)
            failed += 1
        elif line.startswith(("BOOT_", "STREAM_SOCKET ")):
            if line == "BOOT_CONTROL_OPEN":
                opened += 1
            markers.append(line)
    require(opened == expected, f"expected {expected} control connections: {log!r}")
    return markers, failed


def stop_first(server, host: Path, codec: str, greeting: str, *,
               lock_first: bool) -> tuple[dict, int, int | None]:
    saved = read_session(host, codec)
    require(saved["client_connections"]["compat.client"]["connection_state"] == "Disconnected",
            "first process retained a live client")
    server.stdin.write("ok\n")
    server.stdin.flush()
    require(server.wait(timeout=6) == 0, "first server failed during restart")
    require(server.stdout.read().splitlines() == ["BOOT_STOPPED"], "unexpected first server events")
    log = greeting + server.stderr.read()
    require(log.count("Trusted client is incompatible!") == 1, f"unexpected rejection count {log!r}")
    # One incompatible greeting, an optional failed write, then one successful
    # negotiation. Only the last connection may send Restarting.
    markers, failed = control_connections(log, 3 if lock_first else 2)
    expected = ["BOOT_FRESH", "BOOT_CONTROL_OPEN", "BOOT_CONTROL_OPEN"]
    errors = [line for line in log.splitlines() if line.startswith("Handshake error for ")]
    save_error = None
    if lock_first:
        expected.extend(["BOOT_FILE_HELD", "BOOT_FILE_RELEASED", "BOOT_CONTROL_OPEN"])
        # Windows reports ERROR_ACCESS_DENIED or ERROR_SHARING_VIOLATION.
        # Ignore the localized message, but check the code and event ordering.
        match = re.search(r"\(os error (5|32)\)", errors[0]) if len(errors) == 1 else None
        require(match and errors[0].startswith("Handshake error for compat.client:")
                and log.index("BOOT_FILE_HELD") < log.index(errors[0]) < log.index("BOOT_FILE_RELEASED"),
                f"expected one Windows file sharing error: {log!r}")
        save_error = int(match[1])
    else:
        require(not errors, f"unexpected handshake failure: {errors}")
    require(markers == expected + ["BOOT_SEND_RESTART"],
            f"first process dialed again, tried to stream or rebuilt the cache: {log!r}")
    require(read_session(host, codec) == saved, "shutdown rewrote the negotiated session")
    return saved, failed, save_error


def check_restored(host: Path, codec: str, saved: dict, log: str, mode: str) -> int:
    markers, failed = control_connections(log, 1)
    expected = ["BOOT_RELOADED", "BOOT_CONTROL_OPEN", "BOOT_START_STREAM", f"STREAM_SOCKET {mode}"]
    require(markers in (expected, expected + ["BOOT_CACHE_RECOMPUTE"])
            and "Trusted client is incompatible!" not in log,
            f"unexpected second server lifecycle: {log!r}")
    final = read_session(host, codec)
    for key in ("session_settings", "openvr_config"):
        require(final[key] == saved[key], f"second server changed {key}")
    return failed
