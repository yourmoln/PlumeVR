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
from typing import NamedTuple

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
    ("stereo", ("copy", "direct", "direct", "copy")),
    ("verify", ("direct", "copy")),
)
STABILITY = (("stability", ("copy", "direct", "direct", "copy")),)


class Profile(NamedTuple):
    eye: int
    width: int
    height: int
    hevc: bool
    quarter: bool
    hz: int
    mbps: int
    variable: bool

    @property
    def limit(self):
        return 224 if self.eye == 2144 else 184

    def limit_for(self, stage):
        # The 2560x1120 H.264 quarter-pass encoder kept allocating after
        # frame eight. Allow for the measured ramp in that longer probe only.
        if stage == "stability" and not self.hevc and self.quarter:
            return 248
        return self.limit

    def header(self):
        # Only fixed, source-controlled settings go into the disposable fixture.
        return (
            "#pragma once\nnamespace test_profile {\n"
            f"constexpr unsigned eye = {self.eye}, width = {self.width}, height = {self.height};\n"
            f"constexpr unsigned hz = {self.hz}, mbps = {self.mbps}, limit = {self.limit};\n"
            f"constexpr unsigned stability_limit = {self.limit_for('stability')};\n"
            f"constexpr bool hevc = {int(self.hevc)}, quarter = {int(self.quarter)}, "
            f"variable = {int(self.variable)};\n"
            "}\n"
        )

    def describe(self):
        rates = {"0": self.mbps}
        if self.variable:
            rates.update({"2": self.mbps - 10, "5": self.mbps})
        return dict(codec="HEVC" if self.hevc else "H264", preset="P3" if self.hevc else "P1",
                    single_pass=not self.quarter, hz=self.hz, mbps_by_frame=rates, idr=[0, 4],
                    eye=self.eye, encoded=[self.width, self.height], limit_mib=self.limit,
                    stability_limit_mib=self.limit_for("stability"))


PROFILES = {
    "original": Profile(2144, 2560, 1120, False, True, 72, 30, False),
    "lite": Profile(1536, 1856, 800, False, False, 72, 40, True),
    "balanced": Profile(1856, 2176, 960, True, False, 90, 65, True),
    "quality": Profile(2144, 2560, 1120, True, True, 90, 100, True),
}
DEFAULT = PROFILES["balanced"]


def frame_count(stage):
    return {"pilot": 3, "stability": 96}.get(stage, 8)


def options(argv):
    parser = argparse.ArgumentParser(description=__doc__, allow_abbrev=False)
    parser.add_argument("--source", type=Path, required=True, help="Pinned ALVR v20.14.1 checkout")
    parser.add_argument("--work-dir", type=Path, required=True, help="External scratch and report directory")
    parser.add_argument("--sdk", type=Path, help="Parent of the unpacked Windows SDK C++ NuGet pair")
    parser.add_argument("--profile", choices=PROFILES, default="balanced",
                        help="One square-eye fixture per run. Original uses new-session settings.")
    parser.add_argument("--through", choices=("build", "verify"), default="build",
                        help="Default only compiles and links. Verification uses the local GPU.")
    parser.add_argument("--save", action="store_true", help="Save verification status to WORK-DIR/latest.json")
    parser.add_argument("--desktop-load", action="store_true",
                        help="Check bytes and process VRAM with a lightly loaded desktop. No timing claims.")
    parser.add_argument("--stability", action="store_true",
                        help="After verification, compare four additional 96-frame stereo processes.")
    args = parser.parse_args(argv)
    if args.save != (args.through == "verify"):
        parser.error("Hardware measurement requires both --through verify and --save")
    if args.desktop_load and not args.save:
        parser.error("--desktop-load requires --through verify --save")
    if args.stability and not args.save:
        parser.error("--stability requires --through verify --save")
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


def source_hashes(profile):
    files = [HERE / name for name in ("run.py", "experiment.cpp", "fixture.h", "usage.h")]
    files.extend(base.PC / path for path in ("gpu/tests/check.py", "gpu/apply.py",
                                             "gpu/PlumeNvenc.inc", "gpu/PlumeDirect.h",
                                             "control/backports.py"))
    hashes = {path.relative_to(base.PC).as_posix(): sha256(
        path.read_bytes().replace(b"\r\n", b"\n")).hexdigest() for path in files}
    hashes["test_profile.h"] = sha256(profile.header().encode("ascii")).hexdigest()
    return hashes


def build(root, source, sdk, profile=DEFAULT):
    tree = root / "tree"
    base.prepare(source, tree)
    base.backports(tree)
    base.apply(tree)
    env = base.environment(root, sdk)
    base.fixture(tree)
    (tree / "test_profile.h").write_bytes(profile.header().encode("ascii"))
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


def preflight(desktop=False, *, resamples=3):
    fields = ("name,driver_version,memory.total,memory.free,utilization.gpu,utilization.memory,"
              "utilization.encoder,utilization.decoder,temperature.gpu")
    if desktop:
        fields += ",power.draw,clocks.current.memory,pstate"
    data = subprocess.check_output(["nvidia-smi.exe", "--query-gpu=" + fields,
                                    "--format=csv,noheader,nounits"], text=True, timeout=4,
                                   creationflags=NO_WINDOW).strip()
    require(len(data.splitlines()) == 1, "STOP. Need exactly one NVIDIA adapter")
    items = [s.strip() for s in data.split(",")]
    watts = clock = pstate = None
    if desktop:
        require(len(items) == 12 and re.fullmatch(r"P[0-9]+", items[-1])
                and items[-2].isdecimal() and re.fullmatch(r"[0-9]+(?:\.[0-9]+)?", items[-3]),
                "STOP. Missing GPU power, clock or performance state")
        pstate = items.pop()
        clock = int(items.pop())
        watts = float(items.pop())
    require(len(items) == 9 and items[1] and all(s.isdecimal() for s in items[2:]),
            "STOP. Missing GPU utilization, memory or temperature counter")
    name, driver = items[:2]
    total, free, gpu, mem, enc, dec, temp = map(int, items[2:])
    # Utilization is time spent active and can remain high at reduced clocks.
    # The optional comparison uses independent processes, no timing data,
    # and requires more free memory, lower temperature and low board power.
    if desktop:
        # At the 405 MHz P8 desktop state scanout alone can keep the memory
        # controller active for >10% of the sample. Only accept that higher
        # duty cycle when low clocks and low power independently agree.
        low_clock = pstate == "P8" and 0 < clock <= 500 and watts <= 45
        reserve = free >= 6144 and temp <= 55 and 0 < watts <= 115 and clock > 0
        headroom = reserve and gpu <= 40 and mem <= (30 if low_clock else 10)
        # Brief desktop activity at minimum clocks can straddle the sample
        # boundary. Re-read only these counters before starting any child.
        # Power, capacity, heat, adapter or codec failures always stop now.
        if (not headroom and resamples > 0 and reserve and low_clock and gpu <= 60 and mem <= 50
                and enc == dec == 0 and name == "NVIDIA GeForce RTX 3080" and total >= 10000 and free <= total):
            time.sleep(0.5)
            return preflight(True, resamples=resamples - 1)
    else:
        headroom = gpu <= 10 and mem <= 10 and free >= 4096 and temp <= 60
    require(name == "NVIDIA GeForce RTX 3080" and total >= 10000 and free <= total
            and headroom and enc == dec == 0,
            "STOP. GPU not idle or insufficient headroom: " + data)
    return dict(adapter=name, driver=driver, total_mib=total, free_mib=free, gpu_pct=gpu,
                mem_pct=mem, enc_pct=enc, dec_pct=dec, temp_c=temp, power_w=watts,
                mem_mhz=clock, pstate=pstate, resamples=3 - resamples)


def unpack(blob, count, hz=90):
    offset = 0
    frames = []
    for i in range(count):
        require(offset + 9 <= len(blob), "Missing packet metadata")
        ts, idr = struct.unpack_from("<QB", blob, offset)
        offset += 9
        require(ts == (i + 1) * 1_000_000_000 // hz and idr == int(i in (0, 4)), "Timestamp or IDR")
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


def parse_output(text, stage, mode, profile=DEFAULT):
    memory, hashes = [], {}
    pid = peak = samples = None
    n = frame_count(stage)
    dims = (1536, 672) if stage == "pilot" else (profile.width, profile.height)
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

    stereo = stage in ("stereo", "verify", "stability")
    order = [("device", 0), ("surface", 0), ("init", 0)]
    if stereo:
        order.append(("eyes", 0))
    order.extend((tag, i) for i in range(n) for tag in ("before", "after"))
    order.extend((tag, n) for tag in ("shutdown", "released", "closed"))
    require(pid and pid > 0 and [(t, i) for t, i, _, _ in memory] == order, "Missing process/frame data")
    require(samples and samples >= len(memory) and all(m[2] >= 0 and m[3] >= 0 for m in memory),
            "Invalid memory counters")
    require(0 < max(m[2] for m in memory) <= peak < profile.limit_for(stage) * MIB, "Memory sample mismatch")
    expected = dict(eye=2, ffr=n) if stage == "verify" else (dict(eye=2) if stereo else dict(upload=n))
    require({k: len(v) for k, v in hashes.items()} == expected and
            {k: len(set(v)) for k, v in hashes.items()} == expected, "Missing or static fixture")
    after = [m[2] for m in memory if m[0] == "after"]
    require(min(after) > 0, "Invalid LOCAL usage")
    # Exclude the initial residency ramp. The extended test covers the final 64 frames.
    start = 32 if stage == "stability" else 2
    window = after[start:]
    shared = [m[3] for m in memory if m[0] == "after"][start:]
    return dict(stage=stage, mode=mode, pid=pid, size=dims, peak_local=peak, samples=samples,
                samples_by_stage=memory, median_local=int(statistics.median(window)),
                range_local=[min(window), max(window)], device_local=memory[0][2], input_sha256=hashes,
                window_start=start, median_nonlocal=int(statistics.median(shared)),
                range_nonlocal=[min(shared), max(shared)])


def measure(tree, env, stage, mode, desktop=False, profile=DEFAULT):
    idle = preflight(desktop)
    if profile.limit_for(stage) > profile.limit:
        require(idle["free_mib"] >= 6144, "STOP. Need 6 GiB free for the longer H.264 probe")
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
    require(elapsed < (5000 if stage == "stability" else 3000), "STOP. Unexpectedly slow child")
    result = parse_output(text, stage, mode, profile)
    blob = capture.read_bytes()
    packets = unpack(blob, frame_count(stage), profile.hz)
    capture.unlink()
    result.update(elapsed_ms=elapsed, preflight=idle, capture_sha256=sha256(blob).hexdigest())
    print(f"{stage:9} {mode:6} PID {result['pid']}: local median {result['median_local']/MIB:.3f} MiB, "
          f"sampled high {result['peak_local']/MIB:.3f}, {elapsed} ms, "
          f"capture {result['capture_sha256'][:16]}", flush=True)
    return result, blob, packets


def check_margin(stage, runs, profile=DEFAULT):
    target = (profile.limit - 8) * MIB
    if stage == "encoded":
        require(runs[-1]["peak_local"] * (profile.width * profile.height / (1536 * 672))
                < target - 12 * MIB,
                "STOP. Insufficient scaled pilot margin")
    if stage == "stereo":
        overhead = 96 if profile.eye == 2144 else 76
        require(max(x["peak_local"] for x in runs[-2:]) + overhead * MIB < target,
                "STOP. Insufficient room for composition and eyes")
    if stage == "verify":
        require(max(x["peak_local"] for x in runs[-4:]) + 16 * MIB < target,
                "STOP. Insufficient room for independent readback")
    if stage == "stability":
        # New-session H.264 rose another 64.063 MiB after the eight-frame
        # comparison. Reserve 68 MiB in addition to the observed short peak.
        short_peak = max(x["peak_local"] for x in runs[-6:])
        extended = profile.limit_for(stage)
        require(short_peak + 24 * MIB < target and
                (extended == profile.limit or short_peak + 68 * MIB < extended * MIB),
                "STOP. Insufficient room for longer stereo comparison")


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


def assess_local(runs):
    cases = [item for item in runs if item["stage"] == "stability"]
    if not cases:
        return {"status": "short_only"}
    require([r["mode"] for r in cases] == ["copy", "direct", "direct", "copy"],
            "Missing extended comparison")
    a, b, c, d = cases
    deltas = [x["median_local"] - y["median_local"] for x, y in ((a, b), (d, c))]
    flat = all(r["range_local"] == [r["median_local"]] * 2 for r in cases)
    same_device = len({r["device_local"] for r in cases}) == 1
    same_usage = a["median_local"] == d["median_local"] and b["median_local"] == c["median_local"]
    return dict(status="repeatable" if flat and same_usage and same_device else "inconclusive",
                paired_bytes=deltas, flat_windows=flat, identical_baselines=same_device,
                identical_path_medians=same_usage)


def sequence(report, tree, env):
    runs = report["runs"]
    profile = PROFILES[report.get("profile", "balanced")]
    reference = {}
    eyes = None
    stages = STAGES + (STABILITY if report.get("stability") else ())
    for stage, modes in stages:
        check_margin(stage, runs, profile)
        group = "stereo" if stage == "verify" else stage
        first_input = None
        for i, mode in enumerate(modes):
            if runs:
                time.sleep(1.1)  # Allow the utilization reporting interval to clear.
            run, blob, packets = measure(tree, env, stage, mode, report.get("desktop_load", False), profile)
            runs.append(run)
            inputs = run["input_sha256"]
            if "eye" in inputs:
                eyes = eyes or inputs["eye"]
                require(inputs["eye"] == eyes, "Stereo source mismatch")
            first_input = first_input or inputs
            require(inputs == first_input, "Input mismatch")
            if stage == "stability":
                require(blob.startswith(reference["stereo"]), "Extended prefix differs from stereo")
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
    report["local_result"] = assess_local(runs)
    print("Local VRAM assessment:", report["local_result"]["status"])


def verify(root, source, sdk, desktop=False, stability=False, name="balanced"):
    profile = PROFILES[name]
    report = dict(utc=datetime.now(timezone.utc).isoformat(), alvr=base.ALVR, openvr=base.OPENVR,
                  through="verify", desktop_load=desktop, stability=stability,
                  runs=[], packets={}, comparisons=[], complete=False,
                  samples_layout=["tag", "zero_based_frame", "local_bytes", "nonlocal_bytes"],
                  profile=name, fixture=profile.describe())
    try:
        report["before_build"] = preflight(desktop)
        report["source_sha256"] = source_hashes(profile)
        tree, env = build(root, source, sdk, profile)
        require(report["source_sha256"] == source_hashes(profile), "Sources changed while building")
        report["executable_sha256"] = sha256((tree / "scale.exe").read_bytes()).hexdigest()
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
            build(root, source, sdk, PROFILES[args.profile])
            return
        verify(root, source, sdk, args.desktop_load, args.stability, args.profile)


if __name__ == "__main__":
    try:
        main()
    except (RuntimeError, ValueError, OSError, subprocess.SubprocessError) as exc:
        sys.exit(str(exc))
