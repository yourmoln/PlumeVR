"""Build a portable Windows x64 alpha ZIP from a clean PlumeVR runtime."""
import argparse
import hashlib
import json
import os
from pathlib import Path, PurePosixPath
import shutil
import subprocess
import tempfile
import zipfile

from runtime.notices import write_dependencies
from runtime.verify_driver import INVENTORY, TARGET, require, sha256, verify

ROOT = Path(__file__).resolve().parent
APPS = ("PlumeVR.exe", "plume.exe")


def build(target, inventory, offline):
    env = os.environ.copy()
    for key in ("RUSTFLAGS", "CARGO_BUILD_TARGET", "ALVR_ROOT_DIR"):
        env.pop(key, None)
    env.update(CARGO_TARGET_DIR=str(target), PLUMEVR_MANIFEST_SHA256=sha256(inventory),
               CARGO_INCREMENTAL="0", CARGO_PROFILE_RELEASE_DEBUG="0")
    env.setdefault("CARGO_BUILD_JOBS", "3")
    flags = ["-C", "link-arg=/Brepro"]
    for key in ("USERPROFILE", "CARGO_HOME", "RUSTUP_HOME"):
        if env.get(key):
            flags.append(f"--remap-path-prefix={env[key]}=/{key.lower()}")
    flags.extend((f"--remap-path-prefix={ROOT}=/plumevr",
                  f"--remap-path-prefix={target}=/target"))
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    cargo = ["cargo"] + (["--offline"] if offline else [])
    metadata = json.loads(subprocess.check_output(
        cargo + ["metadata", "--format-version", "1", "--locked", "--filter-platform", TARGET],
        cwd=ROOT, env=env))
    subprocess.run(cargo + ["build", "--release", "--bins", "--locked", "--no-default-features"],
                   check=True, cwd=ROOT, env=env)
    return metadata["packages"]


def runtime_paths(report):
    require(report.get("profile") == "release" and report.get("gpl") is False,
            "Expected the hardware encoder release build")
    require(report.get("overlay_sha256") == sha256(ROOT / "apply.py"),
            "Build the driver using --overlay apply.py from this checkout")
    for name in report["files"]:
        path = PurePosixPath(name)
        require(path.as_posix() == name and not path.is_absolute()
                and ".." not in path.parts and ":" not in name and "\\" not in name,
                "Unexpected runtime path")
        require((name == "driver.vrdrivermanifest"
                 or path.parent.as_posix() == "licenses" and name.endswith(".txt")
                 or path.parent.as_posix() == "resources" and name.endswith(".svg")
                 or path.parent.as_posix() == "bin/win64" and name.endswith(".dll")),
                f"Unexpected packaged file: {name}")
        yield name
    yield INVENTORY


def verify_privacy(file):
    raw = file.read_bytes().lower()
    prefixes = [str(ROOT), os.environ.get("USERPROFILE"), os.environ.get("CARGO_HOME"),
                os.environ.get("RUSTUP_HOME")]
    for prefix in filter(None, prefixes):
        for local in {prefix.lower(), prefix.lower().replace("\\", "/")}:
            for encoding in ("utf-8", "utf-16-le"):
                require(local.encode(encoding) not in raw, f"Local path in {file.name}")


def assemble(args):
    runtime = args.runtime.resolve(strict=True)
    work = args.work_dir.resolve()
    out = args.out.resolve()
    require(out.suffix.lower() == ".zip" and not out.exists(), "Choose a new ZIP name")
    require(not work.is_relative_to(runtime) and not out.is_relative_to(runtime),
            "Keep the runtime separate from build outputs")
    report = verify(runtime)
    files = list(runtime_paths(report))
    work.mkdir(exist_ok=True, parents=True)
    out.parent.mkdir(exist_ok=True, parents=True)
    target = work / "target"
    packages = build(target, runtime / INVENTORY, args.offline)
    with tempfile.TemporaryDirectory(prefix="plume-", dir=work) as temp:
        stage = Path(temp) / "PlumeVR"
        for rel in files:
            dest = stage / rel
            dest.parent.mkdir(exist_ok=True, parents=True)
            shutil.copyfile(runtime / rel, dest)
        for app in APPS:
            shutil.copyfile(target / "release" / app, stage / app)
        shutil.copyfile(ROOT / "docs" / "QuickStart.txt", stage / "QuickStart.txt")
        write_dependencies(stage / "licenses" / "panel.txt", packages, "PlumeVR control panel and CLI")
        verify(stage, load=args.load)
        subprocess.run([stage / "plume.exe", "verify"], check=True, cwd=stage, timeout=30)
        sums = []
        for file in sorted(stage.rglob("*")):
            if file.is_file():
                verify_privacy(file)
                sums.append(f"{sha256(file)}  {file.relative_to(stage).as_posix()}")
        (stage / "SHA256SUMS.txt").write_text("\n".join(sums) + "\n", encoding="utf-8", newline="\n")
        with tempfile.NamedTemporaryFile(dir=out.parent, delete=False, suffix=".tmp") as tmp:
            draft = Path(tmp.name)
        try:
            with zipfile.ZipFile(draft, "w", compression=zipfile.ZIP_DEFLATED, compresslevel=9) as z:
                for file in sorted(stage.rglob("*")):
                    if file.is_file():
                        info = zipfile.ZipInfo(file.relative_to(temp).as_posix(), (2020, 1, 1, 0, 0, 0))
                        z.writestr(info, file.read_bytes(), zipfile.ZIP_DEFLATED, compresslevel=9)
            with zipfile.ZipFile(draft) as z:
                require(z.testzip() is None, "Corrupt ZIP")
                for line in sums:
                    digest, name = line.split("  ", 1)
                    require(hashlib.sha256(z.read("PlumeVR/" + name)).hexdigest() == digest,
                            f"ZIP digest mismatch: {name}")
            draft.rename(out)
        finally:
            draft.unlink(missing_ok=True)
    print(f"{out.name} | {out.stat().st_size} bytes | SHA-256 {sha256(out)}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    for option in ("--runtime", "--work-dir", "--out"):
        parser.add_argument(option, type=Path, required=True)
    parser.add_argument("--offline", action="store_true")
    parser.add_argument("--load", action="store_true",
                        help="Load the staged trusted DLLs and check the factory symbol")
    assemble(parser.parse_args())
