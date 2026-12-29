"""PlumeVR ALVR 20.14.1 compatibility checks. Requires pre-cached Cargo dependencies."""

import argparse
from contextlib import ExitStack, nullcontext
from http.client import HTTPConnection
import json
import os
from pathlib import Path
import re
import shutil
import socket
import subprocess
import sys
import tempfile
import tomllib

import av

import boot_checks
import overlay
from cli_fixture import build_cli, read_status
from video import COUNT, REJECT, Receiver, Video, require


def ports(udp: bool) -> tuple[int, int, int]:
    # Check both addresses (UDP uses the same port at each end). Release just
    # before spawning the client. No server dial until the client confirms bind.
    for _ in range(32):
        with ExitStack() as stack:
            def reserve(kind, ip, port=0):
                s = stack.enter_context(socket.socket(socket.AF_INET, kind))
                s.bind((ip, port))
                return s.getsockname()[1]

            try:
                control = reserve(socket.SOCK_STREAM, "127.0.0.2")
                http = reserve(socket.SOCK_STREAM, "127.0.0.1")
                stream = reserve(socket.SOCK_DGRAM if udp else socket.SOCK_STREAM, "127.0.0.2")
                if udp:
                    reserve(socket.SOCK_DGRAM, "127.0.0.1", stream)
            except OSError:
                continue
            if len({stream, control, http}) == 3 and min(stream, control, http) >= 49152:
                return control, stream, http
    raise RuntimeError("could not allocate independent high loopback ports")


def check_cli(cli: Path, host: Path, session: dict, phase: str) -> None:
    value, other = read_status(cli, host, session, live=phase != "legacy")
    for result in (value, other):
        require(result["installed"] and result["runtime"] and result["running"] and
                result["registered"] and not result["conflict"] and not result["busy"],
                "unexpected host state")
    require(other["online"] is False and other["devices"] == [] and other["metrics"] is None
            and not other["restart"], "status accepted a different driver installation")
    require(value["online"] is True and len(value["devices"]) == 1,
            "status did not reach the test driver")
    device = value["devices"][0]
    state = "Disconnected" if phase in ("locked", "pending") else "Streaming"
    require(device["name"] == "compat.client" and device["connection_state"] == state
            and device["current_ip"] == "127.0.0.2" and device["trusted"] is True,
            "status returned an unexpected peer")
    video = session["session_settings"]["video"]
    expected = video["preferred_codec"]["variant"]
    require(value["video"]["codec"] == {"H264": "H.264", "Hevc": "HEVC"}[expected]
            and value["video"]["hz"] == video["preferred_fps"],
            "CLI selected different video settings")
    require(value["restart"] is (phase in ("legacy", "pending")), "CLI restart flag is incorrect")
    if phase != "legacy":
        require(value["manual_exit"] is True, "CLI expected an active OpenVR HMD")
        require(value["save_failed"] is (phase == "locked") and other["save_failed"] is False,
                "CLI save failure flag is incorrect or leaked across installations")
    if phase in ("locked", "pending"):
        require(value["metrics"] is None, "CLI found a stream before restart")
    else:
        require(value["metrics"]["samples"] == COUNT - 1 and value["metrics"]["p95_frame_ms"] > 0,
                "status disagrees with live driver telemetry")
        if phase == "restored":
            boot_checks.check_pipeline(session, value["metrics"])


def check_control(port: int, stream: int, host: Path, status_cli: Path | None,
                  phase: str = "legacy") -> dict:
    def get(path, headers, expected):
        # No proxy handling, DNS name or redirects.
        conn = HTTPConnection("127.0.0.1", port, timeout=2)
        try:
            conn.request("GET", "/api/plume/" + path, headers=headers)
            response = conn.getresponse()
            require(response.status == expected, f"GET {path} returned {response.status}")
            require(response.getheader("Access-Control-Allow-Origin") is None,
                    "browser origin exposed")
            if expected == 200:
                return json.loads(response.read())
        finally:
            conn.close()

    headers = {"X-ALVR": "true"}
    get("status", {}, 400)
    get("status", {**headers, "Origin": "null"}, 403)
    status = get("status", headers, 200)
    settings = get("session", headers, 200)
    for response in (status, settings):
        require(response["product"] == "PlumeVR" and response["api"] == 1 and
                response["version"] == "20.14.1" and Path(response["root"]) == host and
                response["restart"] is (phase in ("legacy", "pending")),
                "unexpected control identity or restart flag")
        if phase != "legacy":
            require(response["can_quit"] is False, "headless probe cannot quit SteamVR")
            require(response["save_failed"] is (phase == "locked"),
                    f"wrong save failure flag during {phase}")
    require("session" not in status and list(status["clients"]) == ["compat.client"],
            "unexpected status contents")
    client = status["clients"]["compat.client"]
    state = "Disconnected" if phase in ("locked", "pending") else "Streaming"
    require(client["connection_state"] == state and client["current_ip"] == "127.0.0.2",
            f"expected the synthetic client to be {state}")
    conn = settings["session"]["session_settings"]["connection"]
    require(conn["stream_port"] == stream and conn["web_server_port"] == port and
            not conn["client_discovery"]["enabled"] and
            not conn["client_discovery"]["content"]["auto_trust_clients"],
            "control API returned an unexpected session")
    metrics = status.get("metrics")
    if phase in ("locked", "pending"):
        require(metrics is None, "stream metrics available before restart")
    else:
        require(metrics and metrics["samples"] == COUNT - 1 and metrics["p95_frame_ms"] > 0 and
                metrics["summary"]["video_packets_total"] > 0, "no live metrics")
    if status_cli:
        check_cli(status_cli, host, settings["session"], phase)
    report = {"status": 200, "session": 200, "missing_header": 400, "origin": 403,
              "metrics_samples": metrics["samples"] if metrics else 0, "status_cli": status_cli is not None,
              "steamvr_fixture": status_cli is not None, "cli_wrong_root_rejected": status_cli is not None}
    if phase != "legacy":
        report.update(restart=status["restart"], save_failed=status["save_failed"],
                      can_quit=status["can_quit"], client=state)
    if phase == "locked":
        boot_checks.check_rollback(host, settings["session"])
    if phase == "restored":
        report["pipeline"] = boot_checks.check_pipeline(settings["session"], metrics)
    return report


def check_rejection(server, client) -> str:
    ready = server.stdout.readline().strip()
    require(ready == "READY_FOR_NEGATIVE", f"negative handshake not ready: {ready!r}")
    client.stdin.write("ok\n")
    client.stdin.flush()
    # Read the actual upstream diagnostic now. Never proceed to the good
    # handshake on a transport error, even when the client observed a reset.
    prefix = []
    for line in server.stderr:
        prefix.append(line)
        if line.startswith(("Trusted client is incompatible!", "Handshake error",
                            "Failed to receive client connection packet", "STREAM_SOCKET ")):
            break
    reported = "".join(prefix)
    response = client.stdout.readline().strip()
    ids = re.search(r"Trusted client is incompatible! Expected protocol ID: (\d+), found: (\d+)",
                    reported)
    require(ids is not None and int(ids[1]) ^ int(ids[2]) == 1
            and response == "BAD_PROTOCOL_CLOSED",
            f"incompatible greeting failed, PC={reported!r}, client={response!r}")
    return reported


def run_pair(executables: dict, directory: Path, video: Video | None, mode: str, combined: bool,
             status_cli: Path | None = None, *, boot: bool = False, lock_first: bool = False) -> dict:
    require(not lock_first or (boot and video is not None), "lock test requires boot and media")
    control, stream, http = ports(mode == "udp")
    host = directory / "server"
    peer = directory / "client"
    host.mkdir(parents=True)
    peer.mkdir()
    if boot:
        require(combined, "boot testing requires the control overlay")
        (host / ".compat-boot").touch()
    if video is not None:
        video.write_input(host)
        receiver = Receiver(video)
    api = None
    locked_status = None
    pending = None
    saved = None
    children = []

    def start(role: str, restored: bool = False):
        env = dict(os.environ, COMPAT_MODE=mode, COMPAT_ROLE=role,
                   COMPAT_BOOT="restored" if restored else ("first" if boot else "legacy"),
                   COMPAT_LOCK_FIRST=str(int(lock_first and not restored)),
                   COMPAT_CODEC=video.codec if video is not None else "h264",
                   COMPAT_NEGATIVE_ONLY=str(int(video is None)),
                   COMPAT_HTTP_PORT=str(http), COMPAT_CONTROL=str(int(combined)),
                   COMPAT_CONTROL_PORT=str(control), COMPAT_STREAM_PORT=str(stream))
        proc = subprocess.Popen(
            [executables[role]], cwd=directory / role, env=env, text=True, encoding="utf-8",
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=subprocess.PIPE,
            creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        children.append(proc)
        return proc

    try:
        client = start("client")
        require(client.stdout.readline().strip() == "LISTENING", "client bind failed")
        server = start("server")
        require(server.pid != client.pid, "expected independent processes")
        greeting = check_rejection(server, client)
        if video is None:
            server.stdin.write("ok\n")
            server.stdin.flush()
            require(client.wait(timeout=5) == server.wait(timeout=5) == 0, "rejection probe failed")
            require(not client.stdout.read() and not server.stdout.read(), "unexpected events")
            require((greeting + server.stderr.read()).count("Trusted client is incompatible!") == 1,
                    "expected one protocol mismatch")
            return {"wrong_protocol_rejected": True}
        messages = []
        for line in client.stdout:
            line = line.strip()
            if line == "BOOT_RETRY_WAITING":
                require(lock_first and locked_status is None and saved is None and not messages,
                        f"unexpected restart or stream during failed commit: {messages}")
                locked_status = check_control(http, stream, host, status_cli, phase="locked")
                boot_checks.release_lock(server, client)
            elif line == "BOOT_LISTENING":
                require(boot and (locked_status is not None) == lock_first
                        and saved is None and messages == ["RESTART_RECEIVED"],
                        f"unexpected client relisten after {messages}")
                boot_checks.wait_for_gate(server)
                pending = check_control(http, stream, host, status_cli, phase="pending")
                saved, first_failures, save_error = boot_checks.stop_first(
                    server, host, video.codec, greeting, lock_first=lock_first)
                old_pid = server.pid
                server = start("server", restored=True)
                require(server.pid not in (old_pid, client.pid), "expected a fresh server process")
            elif line.startswith("VERIFY ") or line == "CHECK_CONTROL":
                if line == "CHECK_CONTROL":
                    require(combined and api is None, "unexpected API check")
                    api = check_control(http, stream, host, status_cli,
                                        phase="restored" if boot else "legacy")
                else:
                    receiver.verify(peer, line.removeprefix("VERIFY "))
                client.stdin.write("ok\n")
                client.stdin.flush()
            else:
                messages.append(line)
        require(client.wait(timeout=5) == 0, f"client failed at {messages}")
        require(server.wait(timeout=8) == 0, "server failed")
        server_lines = server.stdout.read().splitlines()
        require(messages == [
            "RESTART_RECEIVED", f"STREAMING {mode}",
            f"CLIENT_OK {COUNT} 3 {COUNT}",
        ], f"client events {messages}")
        expected_prefix = [] if boot else ["RESTART_SUPPRESSED"]
        require(server_lines == expected_prefix + [
            "CONNECTED", "BOOTSTRAP_IDR",
            "REQUEST_IDR 0", "REQUEST_IDR 0", f"REQUEST_IDR {REJECT + 1}",
            f"SERVER_OK {COUNT} {COUNT - 1} 3",
        ], f"server events {server_lines}")
        server_log, peer_log = server.stderr.read(), client.stderr.read()
        host_log = greeting + server_log
        for log in (host_log, peer_log):
            observed = [line for line in log.splitlines() if line.startswith("STREAM_SOCKET ")]
            require(observed == [f"STREAM_SOCKET {mode}"], f"unexpected transport {observed}")
        require(host_log.count("Trusted client is incompatible!") == 1,
                f"negative case failed, server diagnostics {host_log!r}")
        require(peer_log.count("Decoder saturation") == 2,
                f"expected initial and deliberate drops, client diagnostics {peer_log!r}")
        require(bool(api) == combined, "incomplete API check")
        result = {
            "control": api,
            "transport": mode, "wired": mode == "tcp", "wrong_protocol_rejected": True,
            "restart_reconnected": True, "tracking_samples": COUNT,
            "statistics_feedback": COUNT - 1, "views_battery_haptics": True,
            "video": receiver.finish(),
        }
        if boot:
            require(pending and saved, "second server never started")
            second_failures = boot_checks.check_restored(host, video.codec, saved, server_log, mode)
            result["boot"] = {
                "server_processes": 2, "client_processes": 1, "pending": pending,
                "control_connections": [3 if lock_first else 2, 1],
                "failed_tcp_dials": [first_failures, second_failures],
                "start_stream_attempts": [0, 1], "restart_notifications": 1,
                "saved_session_reloaded": True, "renderer_codec": video.codec,
                "renderer_hz": saved["openvr_config"]["refresh_rate"],
            }
            if lock_first:
                require(locked_status is not None, "locked handshake never ran")
                result["boot"]["locked"] = {
                    **locked_status, "windows_error": save_error, "file_unchanged": True,
                    "renderer_rolled_back": True, "restart_notifications": 0,
                    "start_stream_attempts": 0, "retry_after_unlock": True,
                }
        return result
    finally:
        for proc in children:
            if proc.poll() is None:
                proc.kill()
            proc.wait(timeout=5)
            if sys.exc_info()[0] is not None:
                print(f"{directory.name} PID {proc.pid}: {proc.stdout.read()} {proc.stderr.read()}",
                      file=sys.stderr)
            proc.stdin.close()
            proc.stdout.close()
            proc.stderr.close()


def locked_packages(lockfile: Path) -> set:
    packages = tomllib.loads(lockfile.read_text(encoding="utf-8"))["package"]
    return {(p["name"], p["version"], p.get("source"), p.get("checksum")) for p in packages}


def build(upstream: Path, directory: Path, target: Path, **options) -> Path:
    overlay.prepare(upstream, directory, **options)
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS="2",
               CARGO_NET_OFFLINE="true")
    # Prune unused workspace members offline, then enforce upstream versions
    # and checksums before executing build scripts.
    subprocess.run(["cargo", "metadata", "--offline", "--format-version", "1",
                    "--filter-platform", "x86_64-pc-windows-msvc"], cwd=directory,
                   env=env, stdout=subprocess.DEVNULL, check=True)
    added = locked_packages(directory / "Cargo.lock") - locked_packages(upstream / "Cargo.lock")
    require(added == {("compat-probe", "20.14.1", None, None)}, "dependency lock drift")
    subprocess.run(["cargo", "build", "--frozen", "-p", "compat-probe"],
                   cwd=directory, env=env, check=True)
    # The next Cargo invocation can relink the same target. Preserve the reference
    # binary before applying any PC-only changes to the shared sockets crate.
    saved = directory / "compat-probe.exe"
    shutil.copyfile(target / "debug" / "compat-probe.exe", saved)
    return saved


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--upstream", type=Path, required=True, help="ALVR root with OpenVR headers")
    parser.add_argument("--scratch", type=Path, required=True, help="dedicated temporary build area")
    parser.add_argument("--mode", choices=["tcp", "udp", "both"], default="both")
    parser.add_argument("--codec", choices=["h264", "hevc", "both"], default="both")
    parser.add_argument("--control", action="store_true", help="also test the PlumeVR status API")
    parser.add_argument("--boot", action="store_true",
                        help="test the production restart gate across two server processes (implies --control)")
    parser.add_argument("--transport", action="store_true", help="apply the PlumeVR PC video sender")
    parser.add_argument("--receive", action="store_true", help="apply the PlumeVR PC receive path")
    parser.add_argument("--client-receive", action="store_true",
                        help="apply the optional receive overlay to the client process only")
    parser.add_argument("--status-cli", action="store_true",
                        help="exercise production plume status with simulated SteamVR (implies --control)")
    parser.add_argument("--repeat", type=int, default=1)
    parser.add_argument("--negative-only", action="store_true",
                        help="only stress incorrect protocol rejection, without starting a stream")
    args = parser.parse_args()
    if os.name != "nt" or args.repeat < 1:
        parser.error("requires Windows and --repeat >= 1")
    if args.negative_only and (args.status_cli or args.mode != "both" or args.codec != "both"):
        parser.error("--negative-only exercises TCP control only. Omit --status-cli, --mode and --codec")
    if args.status_cli or args.boot:
        args.control = True
    upstream = args.upstream.resolve(strict=True)
    scratch = args.scratch.resolve()
    if scratch.is_relative_to(upstream):
        parser.error("scratch must be outside the upstream tree")
    scratch.mkdir(parents=True, exist_ok=True)
    codecs = ("h264", "hevc") if args.codec == "both" else (args.codec,)
    videos = [] if args.negative_only else [Video(codec) for codec in codecs]
    options = {"control": args.control, "transport": args.transport, "receive": args.receive,
               "boot": args.boot}
    results = []
    lock_regressions = []
    keep = os.environ.get("PLUMEVR_COMPAT_KEEP") == "1"
    workspace = (nullcontext(tempfile.mkdtemp(prefix="probe-", dir=scratch)) if keep
                 else tempfile.TemporaryDirectory(prefix="probe-", dir=scratch))
    with workspace as tmp:
        root = Path(tmp)
        target = scratch / "target"
        status_cli = None
        if args.status_cli:
            status_cli = build_cli(root / "cli", scratch / "cli-target")
        client = build(upstream, root / "client", target, receive=args.client_receive)
        separate = args.client_receive or any(options.values())
        server = build(upstream, root / "pc", target, **options) if separate else client
        executables = {"server": server, "client": client}
        modes = ("tcp", "udp") if args.mode == "both" else (args.mode,)
        if args.boot:
            # One fault-injection run per selected pair, independent of the clean repetitions.
            for mode in modes:
                for video in videos:
                    job = root / f"lock-{mode}-{video.codec}"
                    lock_regressions.append(run_pair(executables, job, video, mode, True,
                                                     status_cli, boot=True, lock_first=True))
                    print(f"PASS locked session recovery {mode} {video.codec}", file=sys.stderr)
        for iteration in range(args.repeat):
            if args.negative_only:
                job = root / f"negative-{iteration}"
                run_pair(executables, job, None, "tcp", args.control, boot=args.boot)
                if (iteration + 1) % 50 == 0 or iteration + 1 == args.repeat:
                    print(f"PASS negative {iteration + 1}/{args.repeat}", file=sys.stderr)
                continue
            for mode in modes:
                for video in videos:
                    job = root / f"{mode}-{video.codec}-{iteration}"
                    results.append(run_pair(executables, job, video, mode, args.control,
                                            status_cli, boot=args.boot))
                    print(f"PASS {mode} {video.codec} {iteration + 1}/{args.repeat}", file=sys.stderr)
    print(json.dumps({
        "product": "PlumeVR", "revision": overlay.REVISION, "pyav": av.__version__,
        "source_digest": overlay.FINGERPRINT,
        "server_overlays": (["control"] if args.control else [])
                           + (["boot", "persistence"] if args.boot else [])
                           + (["transport"] if args.transport else [])
                           + (["receive"] if args.receive else []),
        "client_overlays": ["receive"] if args.client_receive else [],
        "test": "negative-only" if args.negative_only else "headless-localhost",
        "rejection_checks": args.repeat if args.negative_only else len(results) + len(lock_regressions),
        **({"lock_regressions": lock_regressions} if lock_regressions else {}),
        "runs": results,
    }, indent=2))


if __name__ == "__main__":
    main()
