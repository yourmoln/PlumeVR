"""Apply the PlumeVR receiver, then the multilingual Quest lobby, to a disposable tree."""

import argparse
from pathlib import Path
import subprocess
import sys
import tomllib


HERE = Path(__file__).resolve().parent
LAYERS = ("receive/apply.py", "headset-ui/apply.py")


def apply(root: Path) -> None:
    root = root.resolve(strict=True)
    if (root / ".git").exists() or any(
        root.is_relative_to((HERE.parent / name).resolve()) for name in ("ALVR", "ALVRbuild", "lab")
    ):
        raise ValueError("Expected a disposable source export outside the reference checkouts")
    manifest = (root / "Cargo.toml").read_bytes()
    if tomllib.loads(manifest.decode()).get("workspace", {}).get("package", {}).get("version") != "20.14.1":
        raise ValueError("Expected the ALVR v20.14.1 workspace")
    lock = (root / "Cargo.lock").read_bytes()
    for layer in LAYERS:
        # Both modules are called apply.py. Keep their imports and CLI checks independent.
        subprocess.run([sys.executable, "-B", HERE / layer, root], cwd=root, check=True)
    if (root / "Cargo.toml").read_bytes() != manifest or (root / "Cargo.lock").read_bytes() != lock:
        raise ValueError("Client overlays changed workspace dependency metadata")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="Temporary ALVR v20.14.1 source export")
    args = parser.parse_args()
    try:
        apply(args.root)
    except (OSError, ValueError, subprocess.CalledProcessError) as error:
        parser.error(str(error))
