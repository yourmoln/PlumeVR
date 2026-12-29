"""Offline receiver tests against a clean ALVR 20.14.1 reference, localhost only."""

import argparse
import csv
import json
import os
from pathlib import Path
import shutil
from statistics import median
import subprocess
import tempfile

from apply import HERE, MODULE, SOCKETS, TARGET, apply


def require(condition, description):
    if not condition:
        raise RuntimeError(description)


def prepare(original, tmp):
    tree = tmp / "overlay"
    shutil.copytree(original / SOCKETS, tree / SOCKETS)
    shutil.copyfile(original / "Cargo.toml", tree / "Cargo.toml")
    require(not (tree / MODULE).exists(), "provide a pristine ALVR reference")
    source = (tree / TARGET).read_bytes()
    (tree / TARGET).write_bytes(source + b"// changed receiver\n")
    try:
        apply(tree)
    except ValueError:
        pass
    else:
        raise RuntimeError("wrong receiver revision accepted")
    require(not (tree / MODULE).exists(), "partial receiver overlay")
    (tree / TARGET).write_bytes(source)
    apply(tree)
    expected = (tree / TARGET).read_bytes()
    apply(tree)
    require((tree / TARGET).read_bytes() == expected, "receiver is not idempotent")
    require((tree / MODULE).read_bytes() == (HERE / MODULE.name).read_bytes(), "wrong module")
    # Inject tests in the disposable crate only, to inspect internal memory use.
    with (tree / MODULE).open("a", encoding="utf-8") as module:
        module.write('\n#[cfg(test)]\n#[path = "checks.rs"]\nmod checks;\n')
    for name in ("checks.rs", "benchmark.rs"):
        shutil.copyfile(HERE / name, tree / SOCKETS / name)

    def crate(name):
        return json.dumps((original / "alvr" / name).as_posix(), ensure_ascii=False)

    shutil.copyfile(original / "Cargo.lock", tmp / "Cargo.lock")
    (tmp / "Cargo.toml").write_text(f"""
[workspace]
[package]
name = "plume-receiver-check"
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
alvr_packets = {{ path = {crate("packets")} }}
stock = {{ package = "alvr_sockets", path = {crate("sockets")} }}

[target.'cfg(windows)'.dev-dependencies]
windows-sys = {{ version = "0.52", features = [
    "Win32_Foundation", "Win32_System_Threading", "Win32_System_WindowsProgramming",
] }}

[features]
trace-performance = []
count-allocations = []
""", encoding="utf-8")


def summarize(path):
    with path.open(newline="", encoding="utf-8") as f:
        rows = list(csv.DictReader(f))
    require(len(rows) == 8 * 4 * 2 * 120, "incomplete benchmark")
    print("Median of six timing runs, two allocation runs, 120 frames per run")
    print("NAL bytes  mode    cycles/frame  p95 ms  allocations/frame  allocated B/frame")
    for size in ("40000", "140000", "280000", "900000"):
        for mode in ("stock", "plume"):
            group = [r for r in rows if r["bytes"] == size and r["mode"] == mode]
            results = []
            for arm, runs in [("timing", 6), ("allocation", 2)]:
                first, second = [], []
                for i in range(runs):
                    run = [r for r in group if r["sample"] == arm and r["round"] == str(i)]
                    require(len(run) == 120, "unexpected sample count")
                    if arm == "timing":
                        first.append(sum(int(r["thread_cycles"]) for r in run) / len(run))
                        second.append(sorted(int(r["recv_ns"]) for r in run)[113] / 1e6)
                    else:
                        first.append(sum(int(r["allocations"]) for r in run) / len(run))
                        second.append(sum(int(r["allocated_bytes"]) for r in run) / len(run))
                results.extend([median(first), median(second)])
            cpu, p95, calls, count = results
            print(f"{size:>9}  {mode:5}  {cpu:13,.0f}  {p95:6.4f}  {calls:17.4f}  {count:17,.1f}")


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stock", type=Path, help="pristine ALVR 20.14.1 including OpenVR")
    parser.add_argument("--benchmark", type=Path, metavar="CSV",
                        help="also measure CPU time and allocations on Windows")
    args = parser.parse_args()
    if args.benchmark and os.name != "nt":
        parser.error("thread cycle measurement requires Windows")
    if args.benchmark and args.benchmark.exists():
        parser.error("choose a new CSV path")
    env = dict(os.environ, CARGO_BUILD_JOBS="2", CARGO_NET_OFFLINE="true")
    parent = None
    if "CARGO_TARGET_DIR" in env:
        parent = Path(env["CARGO_TARGET_DIR"]).resolve()
        parent.mkdir(parents=True, exist_ok=True)
        env["CARGO_TARGET_DIR"] = str(parent)
    with tempfile.TemporaryDirectory(prefix="rx-", dir=parent) as root:
        tmp = Path(root)
        prepare(args.stock.resolve(strict=True), tmp)
        command = ["cargo", "test", "--lib", "--offline", "--release"]
        flags = ["--", "--test-threads=1", "--nocapture"]
        subprocess.run(command + flags, cwd=tmp, env=env, check=True)
        if args.benchmark:
            env["PLUME_RX_CSV"] = str(args.benchmark.resolve())
            for options in ([], ["--features", "count-allocations"]):
                subprocess.run(command + options + flags + ["--ignored"],
                               cwd=tmp, env=env, check=True)
            summarize(args.benchmark)


if __name__ == "__main__":
    main()
