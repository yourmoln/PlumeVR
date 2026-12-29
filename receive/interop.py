"""Compare stock and PlumeVR receivers in separate, loopback-only core processes."""

import argparse
import json
import os
from pathlib import Path
import sys
import tempfile


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("stock", type=Path, help="pristine ALVR v20.14.1 with OpenVR")
    parser.add_argument("--scratch", type=Path, required=True, help="dedicated temporary build area")
    parser.add_argument("--with-pc", action="store_true", help="also compare the optional PC sender")
    args = parser.parse_args()
    stock = args.stock.resolve(strict=True)
    scratch = args.scratch.resolve()
    if os.name != "nt" or scratch.is_relative_to(stock):
        parser.error("use Windows and a scratch directory outside the reference tree")

    # Reuse the project's isolated handshake and codec probe unchanged. This
    # optional end-to-end test does not participate in applying either overlay.
    sys.path.insert(0, str(Path(__file__).resolve().parents[1] / "compat"))
    import run as probe

    scratch.mkdir(parents=True, exist_ok=True)
    target = scratch / "target"
    videos = [probe.Video(codec) for codec in ("h264", "hevc")]
    results = []
    reference = {}
    with tempfile.TemporaryDirectory(prefix="pairs-", dir=scratch) as tmp:
        root = Path(tmp)
        # Each build is independently exported from pristine sources. Keep
        # distinct executables even though they share a Cargo target cache.
        baseline = probe.build(stock, root / "stock", target)
        receiver = probe.build(stock, root / "rx", target, receive=True)
        hosts = [("stock", baseline)]
        if args.with_pc:
            pc = probe.build(stock, root / "tx", target, transport=True)
            hosts.extend([("auto", pc), ("plain", pc)])

        for label, host in hosts:
            if label == "plain":
                os.environ["PLUMEVR_UDP_SEGMENTATION"] = "0"
            else:
                os.environ.pop("PLUMEVR_UDP_SEGMENTATION", None)
            for receiver_name, client in (("stock", baseline), ("plume", receiver)):
                for mode in (("udp",) if label == "plain" else ("udp", "tcp")):
                    for video in videos:
                        name = f"{label}-{receiver_name}-{mode}-{video.codec}"
                        pair = {"server": host, "client": client}
                        result = probe.run_pair(pair, root / name, video, mode, False)
                        expected = reference.setdefault((mode, video.codec), result)
                        if result != expected:
                            raise RuntimeError(f"protocol or decoded-picture mismatch in {name}")
                        results.append({"sender": label, "receiver": receiver_name, **result})
                        print(f"PASS {name}", file=sys.stderr)
    print(json.dumps({"version": "20.14.1", "test": "headless-localhost", "runs": results},
                     indent=2))


if __name__ == "__main__":
    main()
