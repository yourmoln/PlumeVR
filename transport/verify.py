"""Offline checks against a pristine ALVR 20.14.1 tree. Only localhost is used."""

import argparse
import csv
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import tempfile

from apply import CONNECTION, HERE, MODULE, PREVIOUS_INIT, SOCKETS, apply


def require(condition, description):
    if not condition:
        raise RuntimeError(description)


def section(text, first, last):
    start = text.index(first)
    return text[start:text.index(last, start)]


def prepare(stock, scratch):
    # Only the copied overlay targets are writable. The stock receiver, header
    # types and their transitive dependencies come from the original tree.
    copy = scratch / "overlay"
    shutil.copytree(stock / SOCKETS, copy / SOCKETS)
    (copy / CONNECTION).parent.mkdir(parents=True)
    shutil.copyfile(stock / CONNECTION, copy / CONNECTION)
    shutil.copyfile(stock / "Cargo.toml", copy / "Cargo.toml")
    original = (copy / CONNECTION).read_bytes()
    require(not (copy / MODULE).exists(), "provide a clean ALVR reference")
    before = {p: p.read_bytes() for p in (copy / SOCKETS).rglob("*.rs")}
    # Fail closed on a missing late anchor, without a partial overlay.
    (copy / CONNECTION).write_bytes(original.replace(b"video_sender.send(buffer)", b"changed"))
    try:
        apply(copy)
    except ValueError:
        pass
    else:
        raise RuntimeError("unexpected source accepted")
    require(all(p.read_bytes() == b for p, b in before.items()), "partial overlay")
    (copy / CONNECTION).write_bytes(original)
    apply(copy)
    applied = {p: p.read_bytes() for p in copy.rglob("*.rs")}
    apply(copy)
    require(all(p.read_bytes() == b for p, b in applied.items()), "overlay not idempotent")
    require((copy / MODULE).read_bytes() == (HERE / MODULE.name).read_bytes(), "module mismatch")

    # Compile the actual patched server send loop with a local channel instead
    # of starting the control plane, encoder, driver or any discovery service.
    service = (copy / CONNECTION).read_text(encoding="utf-8")
    packet = section(service, "pub struct VideoPacket {", "fn align32")
    init = section(service, "    let mut video_sender =", "    let game_audio_sender:")
    # Check upgrades of a previously patched tree as well as a clean install.
    old = service.replace(init.rstrip(), PREVIOUS_INIT)
    require(old != service, "previous init fixture failed")
    (copy / CONNECTION).write_bytes(old.replace("\n", "\r\n").encode())
    apply(copy)
    require((copy / CONNECTION).read_bytes() == service.replace("\n", "\r\n").encode(),
            "CRLF overlay upgrade failed")
    worker = section(service, "    let video_send_thread =", '    #[cfg_attr(target_os = "linux"')
    (copy / SOCKETS / "server_loop.rs").write_text(
        f"""use super::*;
use alvr_common::warn;
use std::sync::mpsc::{{Receiver, RecvTimeoutError}};
const STREAMING_RECV_TIMEOUT: Duration = TIMEOUT;
fn is_streaming(_: &String) -> bool {{ true }}
{packet}
#[allow(non_snake_case, unused_mut)]
pub fn session(
    stream_socket: &crate::StreamSocket,
    FILESYSTEM_LAYOUT: &std::sync::OnceLock<alvr_filesystem::Layout>,
) -> VideoSender<VideoPacketHeader> {{
{init}
    video_sender
}}
pub fn start(stream_socket: &crate::StreamSocket, video_channel_receiver: Receiver<VideoPacket>)
    -> thread::JoinHandle<()> {{
    let client_hostname = String::new();
    let mut video_sender = session(stream_socket, &Default::default());
{worker}
    video_send_thread
}}
""", encoding="utf-8")
    # Instrumentation lives only in this temporary test crate. It can inspect
    # private batch state without adding a public testing API to PlumeVR.
    with (copy / MODULE).open("a", encoding="utf-8") as module:
        module.write('\n#[cfg(test)]\n#[path = "checks.rs"]\nmod checks;\n')
    for name in ("checks.rs", "benchmark.rs"):
        shutil.copyfile(HERE / name, copy / SOCKETS / name)

    def crate(name):
        return json.dumps((stock / "alvr" / name).as_posix(), ensure_ascii=False)

    # Isolating the socket crate keeps this test independent of unrelated
    # dashboard/OpenXR dependencies. Use the original version lock as a seed.
    shutil.copyfile(stock / "Cargo.lock", scratch / "Cargo.lock")
    (scratch / "Cargo.toml").write_text(f"""
[workspace]
[package]
name = "plume-transport-check"
version = "0.0.0"
publish = false
edition = "2021"

[lib]
name = "alvr_sockets"
path = "overlay/alvr/sockets/src/lib.rs"

[dependencies]
alvr_common = {{ path = {crate("common")} }}
alvr_session = {{ path = {crate("session")} }}
bincode = "1"
serde = "1"
serde_json = "1"
socket2 = "=0.5.8"

[dev-dependencies]
alvr_filesystem = {{ path = {crate("filesystem")} }}
alvr_packets = {{ path = {crate("packets")} }}
stock = {{ package = "alvr_sockets", path = {crate("sockets")} }}

[target.'cfg(windows)'.dev-dependencies]
windows-sys = {{ version = "0.52", features = [
    "Win32_Foundation", "Win32_Networking_WinSock", "Win32_System_Threading",
    "Win32_System_WindowsProgramming",
] }}

[features]
trace-performance = []
""", encoding="utf-8")


def summarize(path, plain_rounds=None):
    with path.open(newline="", encoding="utf-8") as file:
        rows = list(csv.DictReader(file))
    rates = ("100", "200") if plain_rounds else ("30", "100", "200")
    modes = ("Stock", "Plain") if plain_rounds else ("Stock", "Auto", "Plain")
    rounds = plain_rounds or 6
    require(len(rows) == len(rates) * len(modes) * rounds * 180, "incomplete benchmark")
    print(f"Median of {rounds} runs per arm, 180 measured frames per run")
    print("Mbps  mode   limit   cycles/frame   p95 (ms)")
    for rate in rates:
        sizes = None
        for mode in modes:
            group = [r for r in rows if r["nominal_mbps"] == rate and r["mode"] == mode]
            current = [(r["round"], r["frame"], r["bytes"]) for r in group]
            require(sizes is None or sizes == current, "different inputs between arms")
            sizes = current
            limits = {r["group_limit"] for r in group}
            require(len(limits) == 1, "inconsistent segmentation state")
            if mode != "Auto":
                require(limits == {"1"}, "unexpected segmentation")
            cpu, times = [], []
            for i in range(rounds):
                run = [r for r in group if r["round"] == str(i)]
                require([int(r["frame"]) for r in run] == list(range(180)), "missing samples")
                if plain_rounds:
                    expected = (i + modes.index(mode)) % 2
                    require(all(int(r["order"]) == expected for r in run), "wrong A/B order")
                cpu.append(sum(int(r["thread_cycles"]) for r in run) / len(run))
                times.append(sorted(int(r["send_ns"]) for r in run)[170] / 1e6)
            print(f"{rate:>4}  {mode:<5}  {limits.pop():>5}  {median(cpu):13,.0f}  {median(times):9.4f}")
            if mode == "Stock":
                stock_cpu, stock_times = cpu, times
            if mode == "Plain" and plain_rounds:
                for metric, a, b in (("cycles", stock_cpu, cpu), ("p95", stock_times, times)):
                    changes = [(y / x - 1) * 100 for x, y in zip(a, b)]
                    faster = sum(delta < 0 for delta in changes)
                    print(f"      paired {metric} median {median(changes):+.2f}%"
                          f"  lower in {faster}/{rounds} rounds")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stock", type=Path, help="pristine ALVR v20.14.1 source including OpenVR")
    parser.add_argument("--require-segmentation", action="store_true",
                        help="fail if the default 1400-byte probe or segmented sends fall back")
    parser.add_argument("--benchmark", type=Path, metavar="CSV",
                        help="also record per-frame sender cost on Windows x64")
    parser.add_argument("--plain-rounds", type=int, metavar="N",
                        help="benchmark stock vs plain at 100 and 200 Mbps in N alternating rounds")
    args = parser.parse_args()
    if args.benchmark and os.name != "nt":
        parser.error("thread cycle measurement requires Windows")
    if args.benchmark and args.benchmark.exists():
        parser.error("choose a new benchmark CSV path")
    if args.plain_rounds is not None and (
            not args.benchmark or args.plain_rounds < 2 or args.plain_rounds % 2):
        parser.error("--plain-rounds needs --benchmark and an even count of at least two")
    env = dict(os.environ, CARGO_BUILD_JOBS="2", CARGO_NET_OFFLINE="true")
    env.pop("PLUMEVR_UDP_SEGMENTATION", None)
    env.pop("PLUME_TEST_PLAIN_ROUNDS", None)
    env["PLUME_TEST_REQUIRE_SEGMENTS"] = str(int(args.require_segmentation))
    parent = None
    if "CARGO_TARGET_DIR" in env:
        parent = Path(env["CARGO_TARGET_DIR"]).resolve()
        parent.mkdir(parents=True, exist_ok=True)
        env["CARGO_TARGET_DIR"] = str(parent)
    with tempfile.TemporaryDirectory(prefix="tx-", dir=parent) as tmp:
        scratch = Path(tmp)
        prepare(args.stock.resolve(strict=True), scratch)
        command = ["cargo", "test", "--lib", "--offline", "--release", "--",
                   "--test-threads=1", "--nocapture"]
        subprocess.run(command, cwd=scratch, env=env, check=True)
        subprocess.run(command, cwd=scratch, env=dict(env, PLUMEVR_UDP_SEGMENTATION="0"),
                       check=True)
        if args.benchmark:
            env["PLUME_TEST_CSV"] = str(args.benchmark.resolve())
            if args.plain_rounds:
                env["PLUME_TEST_PLAIN_ROUNDS"] = str(args.plain_rounds)
            subprocess.run([*command, "--ignored"], cwd=scratch, env=env, check=True)
            summarize(args.benchmark, args.plain_rounds)


if __name__ == "__main__":
    main()
