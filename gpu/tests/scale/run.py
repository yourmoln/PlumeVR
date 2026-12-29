"""Build the PlumeVR D3D11/NVENC scale fixture. Hardware needs --through verify --save."""
import argparse
from contextlib import contextmanager
from datetime import datetime, timezone
from hashlib import sha256
import json
import os
from pathlib import Path
import re
import shutil
import statistics
import struct
import subprocess
import sys
import tempfile
import time

HERE = Path(__file__).resolve().parent
sys.dont_write_bytecode = True
sys.path.insert(0, str(HERE.parent))
import check as base  # noqa: E402

require = base.require
MIB = 1 << 20
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
STAGES = (
    ("pilot", ("copy",)),
    ("encoded", ("copy", "direct")),
    ("balanced", ("copy", "direct", "direct", "copy")),
    ("verify", ("direct", "copy")),
)


def options(argv):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--source", type=Path, required=True, help="Pinned ALVR v20.14.1 checkout")
    parser.add_argument("--work-dir", type=Path, required=True, help="External scratch and report directory")
    parser.add_argument("--sdk", type=Path, help="Parent of the unpacked Windows SDK C++ NuGet pair")
    parser.add_argument("--through", choices=("build", "verify"), default="build",
                        help="Default only compiles and links. Verification uses the local GPU.")
    parser.add_argument("--save", action="store_true", help="Save verification status to WORK-DIR/latest.json")
    args = parser.parse_args(argv)
    if args.save != (args.through == "verify"):
        parser.error("Hardware measurement requires both --through verify and --save")
    return args


def paths(args):
    source = args.source.resolve()
    sdk = args.sdk.resolve() if args.sdk else None
    work = args.work_dir.resolve()
    protected = [base.PC.resolve(), source, (source / "openvr").resolve()]
    if sdk:
        protected.append(sdk)
    require(not any(work.is_relative_to(p) for p in protected),
            "Use --work-dir outside the source, host and SDK trees")
    require(source.is_dir() and (source / "openvr").is_dir(), "ALVR or its openvr submodule is missing")
    if sdk:
        require(any((sdk / "microsoft.windows.sdk.cpp/c/Include").glob("*/um/Windows.h"))
                and (sdk / "microsoft.windows.sdk.cpp.x64/c/um/x64").is_dir()
                and (sdk / "microsoft.windows.sdk.cpp.x64/c/ucrt/x64").is_dir(),
                "Expected the unpacked Microsoft.Windows.SDK.CPP and .x64 packages under --sdk")
    return source, work, sdk


@contextmanager
def scratch_directory(work):
    work.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="scale-", dir=work) as tmp:
        # Also confine subprocesses invoked by the existing offline build helpers.
        env = dict(TMP=tmp, TEMP=tmp, TMPDIR=tmp, PYTHONDONTWRITEBYTECODE="1")
        previous = {key: os.environ.get(key) for key in env}
        os.environ.update(env)
        try:
            yield Path(tmp)
        finally:
            for key, value in previous.items():
                if value is None:
                    os.environ.pop(key, None)
                else:
                    os.environ[key] = value


def build(root, source, sdk):
    tree = root / "tree"
    base.prepare(source, tree)
    base.backports(tree)
    base.apply(tree)
    env = base.environment(root, sdk)
    base.fixture(tree)
    for name in ("fixture.h", "usage.h", "experiment.cpp"):
        shutil.copyfile(HERE / name, tree / name)

    # Only the archived test copy is edited. The NVENC implementation stays intact.
    for filename, calls in (
        ("FrameRender.cpp", ("FrameRender::SetGpuPriority(m_pD3DRender->GetDevice());",)),
        ("shared/d3drender.cpp", ("pDXGIDevice1->SetGPUThreadPriority( 7 );",
                                  "pDXGIDevice1->SetMaximumFrameLatency( 1 );")),
    ):
        target = tree / base.WIN / filename
        body = target.read_text(encoding="utf-8")
        for call in calls:
            body = base.replace(body, call, "// Disabled in the off-screen test.")
        target.write_text(body, encoding="utf-8")

    sources = [p for p in base.SOURCES if p.stem not in ("CEncoder", "OvrDirectModeComponent")]
    sources.append(Path("experiment.cpp"))
    for path in [*sources, Path("fixture.h"), Path("usage.h"), base.WIN / "PlumeNvenc.inc"]:
        body = (tree / path).read_text(encoding="utf-8")
        for call in ("SetGpuPriority", "SetGPUThreadPriority", "SetPriorityClass", "SetThreadPriority",
                     "SetMaximumFrameLatency", "VR_Init"):
            require(not re.search(rf"\b{call}\s*\(", body), f"Unexpected {call} in {path.name}")
    base.compile_objects(tree, env, sources)
    link = shutil.which("link.exe", path=env["PATH"])
    require(link, "Missing MSVC linker")
    subprocess.run([link, "/NOLOGO", "/OPT:REF", "/OUT:scale.exe",
                    *(p.stem + ".obj" for p in sources), "advapi32.lib", "user32.lib", "d3d11.lib",
                    "dxgi.lib", "gdi32.lib", "bcrypt.lib"], cwd=tree, env=env, check=True, timeout=60)
    print("PASS linked scale.exe in the temporary tree", flush=True)
    return tree, env


def preflight():
    fields = ("name,driver_version,memory.total,memory.free,utilization.gpu,utilization.memory,"
              "utilization.encoder,utilization.decoder,temperature.gpu")
    data = subprocess.check_output(["nvidia-smi.exe", "--query-gpu=" + fields,
                                    "--format=csv,noheader,nounits"], text=True, timeout=4,
                                   creationflags=NO_WINDOW).strip()
    require(len(data.splitlines()) == 1, "STOP. Need exactly one NVIDIA adapter")
    items = [s.strip() for s in data.split(",")]
    require(len(items) == 9 and items[1] and all(s.isdecimal() for s in items[2:]),
            "STOP. Missing GPU utilization, memory or temperature counter")
    name, driver = items[:2]
    total, free, gpu, mem, enc, dec, temp = map(int, items[2:])
    require(name == "NVIDIA GeForce RTX 3080" and total >= 10000 and 4096 <= free <= total
            and gpu <= 10 and mem <= 10 and enc == dec == 0 and temp <= 60,
            "STOP. GPU not idle or insufficient headroom: " + data)
    return dict(adapter=name, driver=driver, total_mib=total, free_mib=free, gpu_pct=gpu,
                mem_pct=mem, enc_pct=enc, dec_pct=dec, temp_c=temp)


def unpack(blob, count):
    offset = 0
    frames = []
    for i in range(count):
        require(offset + 9 <= len(blob), "Missing packet metadata")
        ts, idr = struct.unpack_from("<QB", blob, offset)
        offset += 9
        require(ts == (i + 1) * 1_000_000_000 // 90 and idr == int(i in (0, 4)), "Timestamp or IDR")
        entry = dict(timestamp=ts, idr=bool(idr))
        for key in ("headers", "video"):
            require(offset + 4 <= len(blob), "Missing packet length")
            size, = struct.unpack_from("<I", blob, offset)
            offset += 4
            chunk = blob[offset:offset + size]
            offset += size
            require(len(chunk) == size and bool(size) == (key == "video" or bool(idr)), "Packet size")
            entry[key] = {"bytes": size, "sha256": sha256(chunk).hexdigest()}
        frames.append(entry)
    require(offset == len(blob), "Trailing bytes")
    return frames


def parse_output(text, stage, mode):
    memory, hashes = [], {}
    pid = peak = samples = None
    n = 3 if stage == "pilot" else 8
    dims = (1536, 672) if stage == "pilot" else (2176, 960)
    for line in text.splitlines():
        if line.startswith("MODE "):
            require(pid is None, "Duplicate mode")
            _, number, actual, path, w, h = line.split()
            pid = int(number)
            require((actual, path, int(w), int(h)) == (stage, mode, *dims), "Unexpected path or size")
        elif line.startswith("MEM "):
            _, tag, frame, local, nonlocal_ = line.split()
            memory.append([tag, int(frame), int(local), int(nonlocal_)])
        elif line.startswith("SHA "):
            _, kind, i, value = line.split()
            require(re.fullmatch("[0-9a-f]{64}", value) and int(i) == len(hashes.setdefault(kind, [])),
                    "Bad input hash")
            hashes[kind].append(value)
        elif line.startswith("PEAK "):
            require(peak is None, "Duplicate peak")
            _, high, total = line.split()
            peak, samples = int(high), int(total)

    stereo = stage in ("balanced", "verify")
    order = [("device", 0), ("surface", 0), ("init", 0)]
    if stereo:
        order.append(("eyes", 0))
    order.extend((tag, i) for i in range(n) for tag in ("before", "after"))
    order.extend((tag, n) for tag in ("shutdown", "released", "closed"))
    require(pid and pid > 0 and [(t, i) for t, i, _, _ in memory] == order, "Missing process/frame data")
    require(samples and samples >= len(memory) and all(m[2] >= 0 and m[3] >= 0 for m in memory),
            "Invalid memory counters")
    require(0 < max(m[2] for m in memory) <= peak < 184 * MIB, "Memory sample mismatch")
    expected = dict(eye=2, ffr=n) if stage == "verify" else (dict(eye=2) if stereo else dict(upload=n))
    require({k: len(v) for k, v in hashes.items()} == expected and
            {k: len(set(v)) for k, v in hashes.items()} == expected, "Missing or static fixture")
    after = [m[2] for m in memory if m[0] == "after"]
    require(min(after) > 0, "Invalid LOCAL usage")
    window = after[2:]
    return dict(stage=stage, mode=mode, pid=pid, size=dims, peak_local=peak, samples=samples,
                samples_by_stage=memory, median_local=int(statistics.median(window)),
                range_local=[min(window), max(window)], device_local=memory[0][2], input_sha256=hashes)


def measure(tree, env, stage, mode):
    idle = preflight()
    capture = tree / "capture.bin"
    capture.unlink(missing_ok=True)
    start = time.monotonic()
    p = subprocess.run([tree / "scale.exe", stage, mode], cwd=tree, env=env, timeout=6,
                       capture_output=True, creationflags=NO_WINDOW)
    elapsed = round(1000 * (time.monotonic() - start))
    text = (p.stdout + p.stderr).decode("utf-8", errors="replace")
    if p.returncode:
        print(text[-1800:])
        raise RuntimeError(f"STOP {stage} {mode} exit {p.returncode}")
    require(elapsed < 3000, "STOP. Unexpectedly slow child")
    result = parse_output(text, stage, mode)
    blob = capture.read_bytes()
    packets = unpack(blob, 3 if stage == "pilot" else 8)
    capture.unlink()
    result.update(elapsed_ms=elapsed, preflight=idle, capture_sha256=sha256(blob).hexdigest())
    print(f"{stage:9} {mode:6} PID {result['pid']}: local median {result['median_local']/MIB:.3f} MiB, "
          f"sampled high {result['peak_local']/MIB:.3f}, {elapsed} ms, "
          f"capture {result['capture_sha256'][:16]}", flush=True)
    return result, blob, packets


def check_margin(stage, runs):
    if stage == "encoded":
        require(runs[-1]["peak_local"] * (2176 * 960 / (1536 * 672)) < 164 * MIB,
                "STOP. Insufficient scaled pilot margin")
    if stage == "balanced":
        require(max(x["peak_local"] for x in runs[-2:]) + 76 * MIB < 176 * MIB,
                "STOP. Insufficient room for composition and eyes")
    if stage == "verify":
        require(max(x["peak_local"] for x in runs[-4:]) + 16 * MIB < 176 * MIB,
                "STOP. Insufficient room for independent readback")


def compare_pair(report, stage):
    copy, direct = sorted(report["runs"][-2:], key=lambda r: r["mode"])
    require(copy["mode"] == "copy" and direct["mode"] == "direct" and copy["pid"] != direct["pid"],
            "Expected separate copy and direct processes")
    if stage == "verify":
        print("PASS per-frame FFR pixels match and captures match both AB/BA pairs")
        return
    delta = copy["median_local"] - direct["median_local"]
    normalized = delta - (copy["device_local"] - direct["device_local"])
    report["comparisons"].append(dict(stage=stage, copy=copy["pid"], direct=direct["pid"],
                                      delta_local=delta, delta_above_device=normalized))
    print(f"PASS {stage}: all bytes equal, copy minus direct {delta/MIB:.3f} MiB", flush=True)


def sequence(report, tree, env):
    runs = report["runs"]
    reference = {}
    eyes = None
    for stage, modes in STAGES:
        check_margin(stage, runs)
        group = "balanced" if stage == "verify" else stage
        first_input = None
        for i, mode in enumerate(modes):
            if runs:
                time.sleep(1.1)  # Allow the utilization reporting interval to clear.
            run, blob, packets = measure(tree, env, stage, mode)
            runs.append(run)
            inputs = run["input_sha256"]
            if "eye" in inputs:
                eyes = eyes or inputs["eye"]
                require(inputs["eye"] == eyes, "Stereo source mismatch")
            first_input = first_input or inputs
            require(inputs == first_input, "Input mismatch")
            if group not in reference:
                reference[group] = blob
                report["packets"][group] = packets
            if reference[group] != blob:
                report["packets"]["mismatch"] = packets
                indices = [j for j, (a, b) in enumerate(zip(report["packets"][group], packets))
                           if a != b]
                raise RuntimeError(f"Byte mismatch in {stage} {mode} frames {indices}")
            if i % 2 == 1:
                compare_pair(report, stage)


def verify(root, source, sdk):
    report = dict(utc=datetime.now(timezone.utc).isoformat(), alvr=base.ALVR, openvr=base.OPENVR,
                  through="verify", runs=[], packets={}, comparisons=[], complete=False,
                  samples_layout=["tag", "zero_based_frame", "local_bytes", "nonlocal_bytes"],
                  fixture=dict(codec="HEVC", preset="P3", single_pass=True, hz=90,
                               mbps_by_frame={"0": 65, "2": 55, "5": 65}, idr=[0, 4], eye=1856))
    try:
        report["before_build"] = preflight()
        tree, env = build(root, source, sdk)
        sequence(report, tree, env)
        report["complete"] = True
    except RuntimeError as error:
        report["stop"] = str(error)
        raise
    except Exception as error:
        # Tool errors may include absolute paths. Only store their category.
        report["stop"] = type(error).__name__
        raise
    finally:
        # The scratch directory lives directly under the external work directory.
        pending = root / "report.json"
        pending.write_text(json.dumps(report, indent=2) + "\n", encoding="utf-8")
        pending.replace(root.parent / "latest.json")


def main(argv=None):
    args = options(argv)
    source, work, sdk = paths(args)
    with scratch_directory(work) as root:
        if args.through == "build":
            build(root, source, sdk)
            return
        verify(root, source, sdk)


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, ValueError, OSError, subprocess.SubprocessError) as exc:
        sys.exit(str(exc))
