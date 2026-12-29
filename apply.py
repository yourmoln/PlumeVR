"""Apply the PC changes in order, in a disposable ALVR v20.14.1 tree."""
import argparse
from pathlib import Path
import subprocess
import sys

HERE = Path(__file__).resolve().parent
sys.path.insert(0, str(HERE / "control"))

import overlay
import backports
import telemetry
from boot import apply as boot
from boot import persistence
from gpu import apply as graphics


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("tree", type=Path)
    parser.add_argument("--stock-transport", action="store_true", help="for controlled comparisons")
    args = parser.parse_args()
    root = args.tree.resolve()
    if (root / ".git").exists() or 'version = "20.14.1"' not in (root / "Cargo.toml").read_text(encoding="utf8"):
        parser.error("Expected an unpacked, disposable ALVR v20.14.1 source tree")
    overlay.apply(root)
    backports.apply(root)
    boot.apply(root)
    persistence.apply(root)
    graphics.apply(root)
    if not args.stock_transport:
        subprocess.run([sys.executable, str(HERE / "transport/apply.py"), str(root)], check=True)
    telemetry.apply(root, args.stock_transport)


if __name__ == "__main__":
    main()
