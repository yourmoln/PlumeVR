"""Run isolated Windows session/HTTP regressions against an ALVR 20.14.1 copy."""
import argparse
from importlib.util import module_from_spec, spec_from_file_location
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib

HERE = Path(__file__).resolve().parent
CRATES = ("adb", "audio", "common", "events", "filesystem", "packets", "server_core",
          "server_io", "session", "sockets", "system_info")


def load(path: Path):
    spec = spec_from_file_location(path.stem, path)
    module = module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def copy_inputs(source: Path, tree: Path) -> None:
    manifest = (source / "Cargo.toml").read_text(encoding="utf8")
    if (tomllib.loads(manifest)["workspace"]["package"]["version"] != "20.14.1"
            or manifest.count('members = ["alvr/*"]') != 1):
        raise ValueError("Expected the ALVR v20.14.1 workspace")
    (tree / "Cargo.toml").write_text(manifest.replace(
        'members = ["alvr/*"]', 'members = ["alvr/server_core"]'), encoding="utf8")
    shutil.copyfile(source / "Cargo.lock", tree / "Cargo.lock")
    header = Path("openvr/headers/openvr_driver.h")
    (tree / header).parent.mkdir(parents=True)
    shutil.copyfile(source / header, tree / header)
    for name in CRATES:
        crate = Path("alvr") / name
        shutil.copytree(source / crate, tree / crate)


def packages(lock: Path) -> set:
    with lock.open("rb") as stream:
        return {(p["name"], p["version"], p.get("source"), p.get("checksum"))
                for p in tomllib.load(stream)["package"]}


def run(source: Path, work: Path) -> None:
    if sys.platform != "win32":
        raise SystemExit("The fault injection uses Windows file sharing modes")
    if work.is_relative_to(source):
        raise ValueError("Use a work directory outside the reference checkout")
    work.mkdir(parents=True, exist_ok=True)
    sys.dont_write_bytecode = True
    control = load(HERE.parent / "control/overlay.py")
    persistence = load(HERE / "persistence.py")
    with tempfile.TemporaryDirectory(prefix="session-", dir=work) as name:
        tree = Path(name)
        copy_inputs(source, tree)
        lib = tree / "alvr/server_io/src/lib.rs"
        before = lib.read_bytes()
        try:
            persistence.apply(tree)
        except ValueError as e:
            if "control/overlay.py" not in str(e):
                raise
        else:
            raise AssertionError("Missing control overlay was accepted")
        if lib.read_bytes() != before or lib.with_name("plume_persistence.rs").exists():
            raise AssertionError("Failed preflight partially edited the source copy")
        control.apply(tree)
        web = tree / "alvr/server_core/src/web_server.rs"
        untouched = web.read_text(encoding="utf8").split("ServerRequest::CaptureFrame =>", 1)[1]
        persistence.apply(tree)
        if not web.read_text(encoding="utf8").endswith(untouched):
            raise AssertionError("Unrelated HTTP handlers changed")
        shutil.copyfile(HERE / "test_persistence.rs", web.with_name("test_persistence.rs"))
        with web.open("a", encoding="utf8", newline="\n") as stream:
            stream.write('\n#[cfg(test)]\n#[path = "test_persistence.rs"]\nmod persistence_tests;\n')

        env = os.environ.copy()
        env.pop("ALVR_ROOT_DIR", None)
        env.update(PLUME_TEST_DIR=name, CARGO_NET_OFFLINE="true", TMP=name, TEMP=name,
                   CARGO_TARGET_DIR=str(work / "target"), CARGO_PROFILE_TEST_DEBUG="0",
                   CARGO_PROFILE_DEV_DEBUG="0")
        subprocess.run(["cargo", "metadata", "--offline", "--format-version", "1",
                        "--filter-platform", "x86_64-pc-windows-msvc"],
                       cwd=tree, env=env, stdout=subprocess.DEVNULL, check=True)
        if not packages(tree / "Cargo.lock") <= packages(source / "Cargo.lock"):
            raise ValueError("Unexpected dependencies outside the pinned ALVR lockfile")
        subprocess.run(["cargo", "test", "--offline", "--locked", "--lib", "-j", "2",
                        "-p", "alvr_server_core", "--", "plume_persistence_"],
                       cwd=tree, env=env, check=True)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", type=Path, required=True)
    parser.add_argument("--work-dir", type=Path, required=True)
    args = parser.parse_args()
    run(args.source.resolve(strict=True), args.work_dir.resolve())
