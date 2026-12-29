"""Build and stage the native PlumeVR runtime from a pinned ALVR checkout."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import struct
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.request
import zipfile

from verify_driver import (
    ALVR, API, BIN, CRT, DRIVER, INVENTORY, OPENVR, TARGET, VR_MANIFEST,
    inspect_dll, require, sha256, verify,
)


WHEEL = "libclang-18.1.1-py2.py3-none-win_amd64.whl"
WHEEL_URL = ("https://files.pythonhosted.org/packages/0b/2d/"
             "3f480b1e1d31eb3d6de5e3ef641954e5c67430d5ac93b7fa7e07589576c7/" + WHEEL)
WHEEL_SHA256 = "4dd2d3b82fab35e2bf9ca717d7b63ac990a3519c7e312f19fa8e86dcc712f7fb"
CLANG_SHA256 = "b13ec96d9a036d6c6c36dd09e00415ead7acc7fcfd40e721bf33ea86b3490f9d"


def libclang(work, override, offline):
    if override:
        path = Path(override).resolve()
        dll = path / "libclang.dll" if path.is_dir() else path
        require(dll.is_file(), f"libclang.dll not found at {dll}")
        return dll
    dll = work / "clang" / "libclang.dll"
    if not dll.exists():
        wheel = work / WHEEL
        if not wheel.exists():
            require(not offline, f"Offline build needs {wheel.name} or --libclang")
            print(f"Fetching {WHEEL} from PyPI", flush=True)
            with tempfile.TemporaryDirectory(dir=work) as tmp:
                download = Path(tmp) / WHEEL
                with urllib.request.urlopen(WHEEL_URL, timeout=120) as stream, download.open("wb") as f:
                    shutil.copyfileobj(stream, f)
                require(sha256(download) == WHEEL_SHA256, "Unexpected PyPI wheel digest")
                download.replace(wheel)
        require(sha256(wheel) == WHEEL_SHA256, "Incorrect cached libclang wheel")
        dll.parent.mkdir(exist_ok=True)
        with zipfile.ZipFile(wheel) as archive:
            dll.write_bytes(archive.read("libclang-18.1.1.data/platlib/clang/native/libclang.dll"))
    require(sha256(dll) == CLANG_SHA256, "Incorrect cached libclang.dll")
    return dll


def archive(repo, commit, destination, *paths):
    # Read committed blobs, including the submodule's real Windows library and headers.
    # Neither local edits nor untracked build artifacts enter the temporary tree.
    git = ["git", "--no-optional-locks", "-c", "core.autocrlf=false", "-C", repo]
    actual = subprocess.check_output([*git, "rev-parse", "HEAD"], text=True).strip()
    require(actual == commit, f"{repo.name} must be checked out at {commit}, got {actual}")
    content = subprocess.check_output([*git, "archive", "--format=tar", commit, *paths])
    with tarfile.open(fileobj=io.BytesIO(content)) as tar:
        for entry in tar:
            if entry.isdir():
                continue
            path = (destination / entry.name).resolve()
            require(entry.isfile() and path.is_relative_to(destination), f"Invalid file: {entry.name}")
            path.parent.mkdir(parents=True, exist_ok=True)
            # New mtimes invalidate cached objects when an overlay is removed.
            path.write_bytes(tar.extractfile(entry).read())


def prepare(repo, src, overlay, env):
    archive(repo, ALVR, src)
    archive(repo / "openvr", OPENVR, src / "openvr", "headers", "lib/win64", "bin/win64", "LICENSE")
    lock = (src / "Cargo.lock").read_bytes()
    if overlay:
        print(f"Running overlay {overlay.name} on the temporary checkout", flush=True)
        subprocess.run([sys.executable, "-B", overlay, src], cwd=src, env=env, check=True)
    require((src / "Cargo.lock").read_bytes() == lock, "Overlay changed the upstream lockfile")
    # Limit Cargo resolution to this driver and its transitive workspace dependencies.
    # This avoids the unrelated OpenXR client git dependency and the dashboard.
    root = src / "Cargo.toml"
    manifest = root.read_text(encoding="utf-8")
    members = 'members = ["alvr/*"]'
    require(manifest.count(members) == 1, "Unexpected upstream workspace")
    root.write_text(manifest.replace(members, 'members = ["alvr/server_openvr"]'),
                    encoding="utf-8", newline="\n")
    return lock


def environment(work, clang, offline):
    for tool in ("cargo", "rustc", "cl", "link", "git"):
        require(shutil.which(tool), f"Missing {tool}. Use an x64 MSVC developer environment.")
    env = os.environ.copy()
    for key in ("ALVR_ROOT_DIR", "CARGO_BUILD_TARGET", "RUSTFLAGS"):
        env.pop(key, None)
    env.update(CARGO_BUILD_JOBS="2", CARGO_TARGET_DIR=str(work / "target"),
               CARGO_PROFILE_RELEASE_DEBUG="0", CARGO_INCREMENTAL="0",
               PYTHONDONTWRITEBYTECODE="1", LIBCLANG_PATH=str(clang))
    # cc-rs sets /O2 but not NDEBUG. Otherwise DirectXMath's assert() embeds
    # an absolute SDK filename (wide string) even in an optimized driver.
    env["CXXFLAGS_x86_64_pc_windows_msvc"] = "/DNDEBUG"
    if offline:
        env["CARGO_NET_OFFLINE"] = "true"
    flags = ["-C", "link-arg=/Brepro"]
    for key in ("USERPROFILE", "CARGO_HOME", "RUSTUP_HOME"):
        if env.get(key):
            flags.append(f"--remap-path-prefix={env[key]}=/{key.lower()}")
    flags.append(f"--remap-path-prefix={work}=/build")
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    return env


def compile_driver(src, env, lock):
    def packages(content):
        return {(p["name"], p["version"], p.get("source"), p.get("checksum"))
                for p in tomllib.loads(content.decode())["package"]}

    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--filter-platform", TARGET],
        cwd=src, env=env))
    pruned = (src / "Cargo.lock").read_bytes()
    require(packages(pruned) <= packages(lock), "Resolved dependencies outside upstream Cargo.lock")
    require(all(p["version"] == "20.14.1" for p in metadata["packages"] if not p["source"]),
            "Local workspace packages must retain ALVR v20.14.1")
    subprocess.run(["cargo", "build", "--release", "--locked", "--offline", "-p", "alvr_server_openvr"],
                   cwd=src, env=env, check=True)
    dll = Path(env["CARGO_TARGET_DIR"]) / "release" / "alvr_server_openvr.dll"
    require(dll.is_file(), "Expected alvr_server_openvr.dll in the release target")
    return dll, metadata["packages"]


def source_digest(src):
    """Fingerprint the actual tree, including companion files used by an overlay."""
    digest = hashlib.sha256()
    for path in sorted(src.rglob("*")):
        if path.is_file():
            digest.update(path.relative_to(src).as_posix().encode() + b"\0")
            digest.update(bytes.fromhex(sha256(path)))
    return digest.hexdigest()


def runtime_libraries(stage, redist):
    """Use one matching VS redistributable set, including transitive CRT imports."""
    if not redist:
        cl = Path(shutil.which("cl")).resolve()
        version = ".".join(cl.parents[3].name.split(".")[:2])
        candidates = sorted((cl.parents[6] / "Redist/MSVC").glob(
            f"{version}.*/x64/Microsoft.VC*.CRT"))
        require(candidates, "Cannot locate x64 VC redistributables. Pass --redist-dir.")
        redist = candidates[-1]
    queue = [stage / DRIVER, stage / API]
    while queue:
        _, imports = inspect_dll(queue.pop())
        for name in sorted(imports):
            dest = stage / BIN / name
            if CRT.fullmatch(name) and not dest.exists():
                shutil.copyfile(redist / name, dest)
                queue.append(dest)


def stage_driver(src, stage, dll, packages, args, env, clang):
    from notices import write_notices

    (stage / BIN).mkdir(parents=True)
    shutil.copyfile(dll, stage / DRIVER)
    shutil.copyfile(src / "openvr" / API, stage / API)
    shutil.copyfile(src / "alvr/xtask/resources" / VR_MANIFEST, stage / VR_MANIFEST)
    shutil.copytree(src / "resources", stage / "resources")
    runtime_libraries(stage, args.redist_dir)
    write_notices(src, stage / "licenses", packages)

    for file in stage.rglob("*"):
        if file.is_file():
            data = file.read_bytes().lower()
            for key in ("USERPROFILE", "CARGO_HOME", "RUSTUP_HOME", "CARGO_TARGET_DIR"):
                if env.get(key):
                    for codec in ("utf-8", "utf-16-le"):
                        raw = env[key].lower()
                        require(all(p.encode(codec) not in data for p in (raw, raw.replace("\\", "/"))),
                                f"Local {key} path was embedded in {file.name}")
    report = {
        "alvr_version": "20.14.1", "alvr_commit": ALVR, "openvr_commit": OPENVR,
        "target": TARGET, "profile": "release", "gpl": False,
        "rustc": subprocess.check_output(["rustc", "-V"], env=env, text=True).strip(),
        "libclang_sha256": sha256(clang),
        "lock_sha256": sha256(src / "Cargo.lock"),
        "source_tree_sha256": source_digest(src),
        "cl_sha256": sha256(Path(shutil.which("cl"))),
        "link_sha256": sha256(Path(shutil.which("link"))),
        "overlay_sha256": sha256(args.overlay) if args.overlay else None,
        "files": {p.relative_to(stage).as_posix(): sha256(p)
                  for p in sorted(stage.rglob("*")) if p.is_file()},
    }
    (stage / INVENTORY).write_text(json.dumps(report, sort_keys=True, indent=2) + "\n",
                                   encoding="utf-8", newline="\n")
    verify(stage, load=args.load)


def build(args):
    require(sys.platform == "win32" and struct.calcsize("P") == 8,
            "Run with 64-bit Python 3.11+ on Windows")
    source, work, out = [p.resolve() for p in (args.source, args.work_dir, args.out)]
    require((source / "openvr/.git").exists(), "Expected the complete ALVR OpenVR submodule")
    require(not work.is_relative_to(source) and not out.is_relative_to(source),
            "Use a work and output directory outside the ALVR checkout")
    require(not out.is_relative_to(work / "upstream") and not work.is_relative_to(out),
            "Output must be separate from the temporary source and cannot contain the work directory")
    require(not out.exists() or (out.is_dir() and not any(out.iterdir())),
            "Use a new or empty output directory. Existing installations are never overwritten.")
    if args.overlay:
        args.overlay = args.overlay.resolve(strict=True)
    require(not any(out.is_relative_to(work / name) for name in ("target", "clang")),
            "Keep output outside the compiler cache and tool directories")
    work.mkdir(parents=True, exist_ok=True)
    clang = libclang(work, args.libclang or os.environ.get("LIBCLANG_PATH"), args.offline)
    env = environment(work, clang, args.offline)
    rustc = subprocess.check_output(["rustc", "-vV"], env=env, text=True)
    require(f"host: {TARGET}" in rustc, f"Expected a native {TARGET} toolchain")
    # Keep the path stable for alvr_filesystem's compile-time workspace_dir().
    src = work / "upstream"
    src.mkdir()  # Exclusive. Never reuse or erase a pre-existing source tree.
    try:
        lock = prepare(source, src, args.overlay, env)
        dll, packages = compile_driver(src, env, lock)
        out.parent.mkdir(parents=True, exist_ok=True)
        with tempfile.TemporaryDirectory(dir=out.parent, prefix="plume-") as tmp:
            stage = Path(tmp) / "runtime"
            stage_driver(src, stage, dll, packages, args, env, clang)
            if out.exists():
                out.rmdir()  # Only succeeds if the caller's directory is still empty.
            stage.rename(out)
        print(f"Driver: {out / DRIVER}\nSHA-256: {sha256(out / DRIVER)}")
    finally:
        if src.resolve() == work / "upstream" and src.is_dir():
            shutil.rmtree(src)


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", "--alvr", type=Path, required=True, help="ALVR v20.14.1 git checkout")
    parser.add_argument("--out", "--output", type=Path, required=True, help="New or empty driver root")
    parser.add_argument("--work-dir", "--work", type=Path, default=Path("driver-build"),
                        help="Exclusive scratch directory for temporary sources, tools and Cargo target")
    parser.add_argument("--overlay", type=Path, help="Trusted Python script taking the temporary ALVR root")
    parser.add_argument("--libclang", type=Path, help="Path to an existing x64 libclang.dll or its directory")
    parser.add_argument("--redist-dir", type=Path, help="x64 Microsoft.VC143.CRT directory")
    parser.add_argument("--offline", action="store_true", help="Require cached Cargo packages and libclang")
    parser.add_argument("--load", action="store_true", help="Also load the staged DLL in a child process")
    return parser.parse_args()


if __name__ == "__main__":
    try:
        build(arguments())
    except (OSError, ValueError, KeyError, struct.error, subprocess.SubprocessError) as error:
        sys.exit(f"Build failed: {error}")
