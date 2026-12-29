"""Export a small, anonymous CSV from completed scale reports. No GPU or network."""
import argparse
import csv
import json
from pathlib import Path
import re
from statistics import median
import sys

sys.dont_write_bytecode = True
import run  # noqa: E402

HEADER = ("run,profile,stage,order,mode,frames,first_frame_0based,device_local_bytes,"
          "median_local_bytes,min_local_bytes,max_local_bytes,peak_local_bytes,"
          "median_nonlocal_bytes,min_nonlocal_bytes,max_nonlocal_bytes,capture_sha256,local_result").split(",")


def rows(report, number):
    check = run.require
    name = report["profile"]
    check(report.get("complete") is True and name in run.PROFILES and report["through"] == "verify",
          "Expected a completed hardware report")
    profile = run.PROFILES[name]
    settings = profile.describe()
    # Resource guards may have been tightened since a report was recorded.
    # Require identical picture settings and honor the stricter limit below.
    recorded = dict(report["fixture"])
    limit = recorded.pop("stability_limit_mib")
    check(type(limit) is int and limit > 0, "Missing extended limit")
    settings.pop("stability_limit_mib")
    check(report["alvr"] == run.base.ALVR and report["openvr"] == run.base.OPENVR
          and recorded == settings, "Unexpected build or profile")
    stages = run.STAGES + (run.STABILITY if report["stability"] else ())
    order = [(stage, i, path) for stage, paths in stages for i, path in enumerate(paths, 1)]
    check(len(order) == len(report["runs"]), "Incomplete run list")
    assessment = run.assess_local(report["runs"])
    check(assessment == report.get("local_result", assessment), "Inconsistent VRAM assessment")
    captures = {}
    for item, (stage, i, mode) in zip(report["runs"], order):
        count = run.frame_count(stage)
        start = 32 if stage == "stability" else 2
        check((item["stage"], item["mode"], item["window_start"]) == (stage, mode, start),
              "Unexpected sampling order")
        digest = item["capture_sha256"]
        group = "stereo" if stage == "verify" else stage
        check(re.fullmatch("[a-f0-9]{64}", digest) and captures.setdefault(group, digest) == digest,
              "Inconsistent packet capture")
        samples = item["samples_by_stage"]
        data = [(frame, local, shared) for tag, frame, local, shared in samples if tag == "after"]
        check([d[0] for d in data] == list(range(count)), "Missing samples")
        device, peak = item["device_local"], item["peak_local"]
        ceiling = min(limit, profile.limit_for(stage)) if stage == "stability" else profile.limit
        check(all(type(v) is int and v >= 0 for v in (device, peak))
              and all(type(v) is int and v >= 0 for d in data for v in d)
              and samples[0][:3] == ["device", 0, device]
              and max(d[1] for d in data) <= peak < ceiling * run.MIB,
              "Invalid byte counter")
        stats = []
        for col, kind in ((1, "local"), (2, "nonlocal")):
            window = [d[col] for d in data[start:]]
            value, low, high = int(median(window)), min(window), max(window)
            check(value == item["median_" + kind] and [low, high] == item["range_" + kind],
                  "Inconsistent window statistics")
            stats.extend((value, low, high))
        status = assessment["status"] if stage == "stability" else ""
        yield [number, name, stage, i, mode, count, start, device, *stats[:3], peak, *stats[3:], digest, status]


def main():
    cli = argparse.ArgumentParser(description=__doc__)
    cli.add_argument("reports", type=Path, nargs="+")
    cli.add_argument("--output", type=Path, required=True, help="New CSV path")
    args = cli.parse_args()
    data = []
    seen = set()
    for number, path in enumerate(args.reports, 1):
        obj = json.loads(path.read_text(encoding="utf-8"))
        identity = (obj["utc"], obj["profile"])
        run.require(identity not in seen, "Duplicate report")
        seen.add(identity)
        data.extend(rows(obj, number))
    with args.output.open("x", newline="", encoding="utf-8") as f:
        writer = csv.writer(f, lineterminator="\n")
        writer.writerow(HEADER)
        writer.writerows(data)
    print(f"Saved {len(data)} process summaries across {len(seen)} runs")


if __name__ == "__main__":
    main()
