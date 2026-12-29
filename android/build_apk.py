"""Build a locally debug-signed, release-optimized PlumeVR NativeActivity APK."""

import argparse
import hashlib
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tarfile
import tempfile
import tomllib
import urllib.request
import zipfile

from openxr_loader import DEFAULT_LOADER, LOADERS, read_loader

HERE = Path(__file__).resolve().parent
ALVR = "a9f6542fa507a841f40ab4f3fcb531427cd02550"
OPENVR = "4c85abcb7f7f1f02adaf3812018c99fc593bc341"
TARGET = "aarch64-linux-android"
RUST_STD = "rust-std-1.88.0-aarch64-linux-android.tar.xz"
RUST_URL = "https://static.rust-lang.org/dist/2025-06-26/" + RUST_STD
RUST_SHA = "bf8ab0f708456cc29a7103e87cf730ff65d7fa25757ea6df289891da1ad0291a"


def check(condition, message):
    if not condition:
        raise ValueError(message)


def digest(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def download(work, url, expected, offline):
    cache = work / "downloads"
    cache.mkdir(exist_ok=True)
    dest = cache / url.rsplit("/", 1)[1]
    if not dest.exists():
        check(not offline, f"Missing offline dependency: {dest.name}")
        print(f"Downloading {dest.name}", flush=True)
        with tempfile.TemporaryDirectory(dir=work) as tmp:
            temp = Path(tmp) / dest.name
            with urllib.request.urlopen(url, timeout=120) as src, temp.open("wb") as output:
                shutil.copyfileobj(src, output)
            check(digest(temp) == expected, f"Bad download digest for {dest.name}")
            temp.replace(dest)
    check(digest(dest) == expected, f"Bad cached digest for {dest.name}")
    return dest


def export(repo, commit, destination, *paths):
    command = ["git", "--no-optional-locks", "-c", "core.autocrlf=false", "-C", repo]
    rev = subprocess.check_output([*command, "rev-parse", "HEAD"], text=True).strip()
    check(rev == commit, f"Expected {repo.name} revision {commit}, got {rev}")
    data = subprocess.check_output([*command, "archive", "--format=tar", commit, *paths])
    with tarfile.open(fileobj=io.BytesIO(data)) as archive:
        for member in archive:
            if member.isdir():
                continue
            path = (destination / member.name).resolve()
            check(member.isfile() and path.is_relative_to(destination), f"Invalid file {member.name}")
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(archive.extractfile(member).read())


def edit(path, *changes):
    text = path.read_text(encoding="utf-8")
    for old, new in changes:
        check(text.count(old) == 1, f"Unexpected ALVR branding or workspace in {path.name}")
        text = text.replace(old, new)
    path.write_text(text, encoding="utf-8", newline="\n")


def prepare(repo, src, overlay, env):
    export(repo, ALVR, src)
    export(repo / "openvr", OPENVR, src / "openvr", "headers", "LICENSE")
    lock = (src / "Cargo.lock").read_bytes()
    if overlay:
        subprocess.run([sys.executable, "-B", overlay, src], cwd=src, env=env, check=True)
    check((src / "Cargo.lock").read_bytes() == lock, "Overlay changed upstream Cargo.lock")
    edit(src / "Cargo.toml", ('members = ["alvr/*"]', 'members = ["alvr/client_openxr"]'))
    # Keep the protocol version and discovery magic intact. Only visible identity changes.
    edit(src / "alvr/client_openxr/src/lib.rs",
         ('application_name: "ALVR Client"', 'application_name: "PlumeVR"'))
    edit(src / "alvr/client_core/src/connection.rs",
         (r'Open ALVR on your PC then click \"Trust\"\n', r'Open PlumeVR on your PC and allow\n'),
         ('next to the device entry', 'this headset to connect.'),
         (r'ALVR v{}\nhostname:', r'PlumeVR (ALVR v{})\nhostname:'))
    return lock


def sysroot(work, offline, env):
    path = Path(subprocess.check_output(
        ["rustc", "--print", "target-libdir", "--target", TARGET], env=env, text=True).strip())
    if any(path.glob("libstd-*.rlib")):
        return None
    version = subprocess.check_output(["rustc", "-V"], env=env, text=True)
    check(version.startswith("rustc 1.88.0 "), f"Use Rust 1.88.0 or a toolchain with {TARGET} installed")
    archive = download(work, RUST_URL, RUST_SHA, offline)
    root = work / "sysroot"
    prefix = f"rust-std-1.88.0-{TARGET}/rust-std-{TARGET}/lib/rustlib/{TARGET}/"
    with tarfile.open(archive, "r:xz") as tar:
        for member in tar:
            if member.isfile() and member.name.startswith(prefix):
                dest = root / "lib/rustlib" / TARGET / member.name.removeprefix(prefix)
                check(dest.resolve().is_relative_to(root), "Unexpected rust-std archive entry")
                dest.parent.mkdir(parents=True, exist_ok=True)
                data = tar.extractfile(member).read()
                if not dest.exists() or dest.read_bytes() != data:
                    dest.write_bytes(data)
    return root


def build_env(work, ndk, sdk, jdk, offline):
    env = os.environ.copy()
    for key in ("RUSTFLAGS", "CARGO_ENCODED_RUSTFLAGS", "CARGO_BUILD_TARGET",
                "JAVA_TOOL_OPTIONS", "_JAVA_OPTIONS", "JDK_JAVA_OPTIONS", "ALVR_ROOT_DIR"):
        env.pop(key, None)
    tmp = work / "tmp"
    tmp.mkdir(exist_ok=True)
    env.update(CARGO_TARGET_DIR=str(work / "target"), CARGO_HOME=str(work / "cargo"),
               CARGO_BUILD_JOBS="2", CARGO_PROFILE_RELEASE_DEBUG="0", CARGO_INCREMENTAL="0",
               CARGO_PROFILE_RELEASE_STRIP="symbols", CARGO_PROFILE_RELEASE_LTO="thin",
               TEMP=str(tmp), TMP=str(tmp), ANDROID_USER_HOME=str(work / "android-user"),
               ANDROID_NDK_HOME=str(ndk), ANDROID_NDK_ROOT=str(ndk), ANDROID_HOME=str(sdk),
               ANDROID_SDK_ROOT=str(sdk), JAVA_HOME=str(jdk), PYTHONDONTWRITEBYTECODE="1")
    if offline:
        env["CARGO_NET_OFFLINE"] = "true"
    clang = ndk / "toolchains/llvm/prebuilt/windows-x86_64/bin"
    for variable, name in (("CC", "clang"), ("CXX", "clang++"), ("AR", "llvm-ar"),
                           ("RANLIB", "llvm-ranlib")):
        env[variable + "_aarch64_linux_android"] = str(clang / f"{name}.exe")
    env["CARGO_TARGET_AARCH64_LINUX_ANDROID_LINKER"] = str(clang / "clang.exe")
    # Cargo passes these flags to the explicit Android target only. Host build
    # scripts still use the native Windows sysroot and MSVC.
    flags = ["-C", "link-arg=--target=aarch64-linux-android26",
             "-C", "link-arg=-Wl,-z,max-page-size=16384",
             f"--remap-path-prefix={work}=/build", f"--remap-path-prefix={ndk}=/ndk"]
    if root := sysroot(work, offline, env):
        flags.append(f"--sysroot={root}")
    env["CARGO_ENCODED_RUSTFLAGS"] = "\x1f".join(flags)
    env["CC_SHELL_ESCAPED_FLAGS"] = "1"
    for variable in ("CFLAGS", "CXXFLAGS"):
        env[variable + "_aarch64_linux_android"] = (
            f'--target=aarch64-linux-android26 -DNDEBUG "-ffile-prefix-map={work.as_posix()}=/build"')
    return env


def compile_client(src, env, lock):
    metadata = json.loads(subprocess.check_output(
        ["cargo", "metadata", "--format-version", "1", "--filter-platform", TARGET],
        cwd=src, env=env))

    def pins(data):
        return {(p["name"], p["version"], p.get("source"), p.get("checksum"))
                for p in tomllib.loads(data.decode())["package"]}

    check(pins((src / "Cargo.lock").read_bytes()) <= pins(lock),
          "Resolved dependencies outside upstream Cargo.lock")
    check(all(p["version"] == "20.14.1" for p in metadata["packages"] if not p["source"]),
          "ALVR package version changed")
    subprocess.run(["cargo", "build", "--release", "--locked", "--target", TARGET,
                    "-p", "alvr_client_openxr"], cwd=src, env=env, check=True)
    library = Path(env["CARGO_TARGET_DIR"]) / TARGET / "release/libalvr_client_openxr.so"
    check(library.is_file(), "Missing NativeActivity library")
    return library, metadata["packages"]


def build_package(src, work, paths, library, packages, env, args, scratch):
    from apk_notices import collect
    from signing import sign_debug
    from verify_apk import inspect_native, verify

    ndk, tools, android_jar, jdk = paths
    loader = LOADERS[args.openxr_loader]
    aar = download(work, loader.url, loader.aar_sha256, args.offline)
    loader_elf, loader_notice, apache = read_loader(aar, loader)
    licenses = scratch / "licenses"
    collect(src, licenses, ndk, loader_notice, apache, packages)
    prebuilt = ndk / "toolchains/llvm/prebuilt/windows-x86_64"
    # The pinned Oboe build uses the static C++ runtime. Recheck the actual
    # ELF dependencies in case a caller-supplied overlay requires the shared ABI.
    needs_cxx = "libc++_shared.so" in inspect_native(library, ndk, work, env)["needed"]
    if needs_cxx:
        unstripped = prebuilt / "sysroot/usr/lib/aarch64-linux-android/libc++_shared.so"
        cxx = scratch / unstripped.name
        subprocess.run([prebuilt / "bin/llvm-strip.exe", "--strip-unneeded", "-o", cxx, unstripped],
                       cwd=work, env=env, check=True)

        def symbols(path):
            return subprocess.check_output([prebuilt / "bin/llvm-readelf.exe", "--dyn-syms", "-W", path],
                                           cwd=work, env=env)

        check(symbols(cxx) == symbols(unstripped), "C++ dynamic symbols changed during stripping")
    version = tomllib.loads((HERE.parent / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
    resources, raw = scratch / "resources.zip", scratch / "unsigned.apk"
    aapt = tools / "aapt2.exe"
    subprocess.run([aapt, "compile", "--dir", HERE / "res", "-o", resources],
                   cwd=work, env=env, check=True)
    subprocess.run([aapt, "link", "--manifest", HERE / "AndroidManifest.xml", "-I", android_jar,
                    "--version-code", str(args.version_code), "--version-name", version,
                    "-o", raw, resources], cwd=work, env=env, check=True)
    # NativeActivity has no DEX. The loader is opened dynamically by client_openxr.
    with zipfile.ZipFile(raw, "a") as archive:
        def add(name, content):
            info = zipfile.ZipInfo(name, date_time=(1980, 1, 1, 0, 0, 0))
            info.create_system = 3
            info.external_attr = 0o100644 << 16
            archive.writestr(info, content, compress_type=zipfile.ZIP_DEFLATED, compresslevel=9)

        add("lib/arm64-v8a/" + library.name, library.read_bytes())
        if needs_cxx:
            add("lib/arm64-v8a/" + cxx.name, cxx.read_bytes())
        add("lib/arm64-v8a/libopenxr_loader.so", loader_elf)
        for path in sorted(licenses.iterdir()):
            add("assets/licenses/" + path.name, path.read_bytes())

    aligned = scratch / "aligned.apk"
    subprocess.run([tools / "zipalign.exe", "-P", "16", "4", raw, aligned],
                   cwd=work, env=env, check=True)
    signed = scratch / "PlumeVR-Quest-arm64.apk"
    sign_debug(aligned, signed, work, jdk, tools, env)
    report = verify(signed, work, tools, ndk, jdk, env, loader.version)
    check(report["version_name"] == version and report["version_code"] == args.version_code,
          "APK version does not match the project Cargo.toml and requested version code")
    if (src / "alvr/sockets/src/plume_receive.rs").is_file():
        check(report["receiver_overlay_detected"], "Receiver overlay missing in final APK")
    if (src / "alvr/client_openxr/src/plume_hud.rs").is_file():
        check(report["localized_lobby_markers"] == ["en", "ja", "zh"],
              "The final APK is missing one or more lobby languages")
    source_hash = hashlib.sha256()
    for path in sorted(src.rglob("*")):
        if path.is_file():
            source_hash.update(path.relative_to(src).as_posix().encode() + b"\0")
            source_hash.update(bytes.fromhex(digest(path)))
    report.update(
        alvr_version="20.14.1", alvr_commit=ALVR, openvr_commit=OPENVR,
        loader_aar_sha256=loader.aar_sha256, loader_aar_url=loader.url, version_name=version,
        version_code=args.version_code, build_tools=tools.name, platform=android_jar.parent.name,
        rustc=subprocess.check_output(["rustc", "-V"], text=True, env=env).strip(),
        ndk=next(line.split("=", 1)[1].strip() for line in (ndk / "source.properties").read_text(
            encoding="utf-8").splitlines() if line.startswith("Pkg.Revision")),
        profile="release", lto="thin", target=TARGET, signing="local debug",
        source_tree_sha256=source_hash.hexdigest(), lock_sha256=digest(src / "Cargo.lock"),
        overlay_sha256=digest(args.overlay) if args.overlay else None,
    )
    return signed, report


def build(args):
    check(sys.platform == "win32", "Use 64-bit Windows, an x64 Rust MSVC environment and Python 3.11+")
    source, work, out = [p.resolve() for p in (args.source, args.work_dir, args.out)]
    check((source / "openvr/.git").exists(), "Missing pinned OpenVR submodule")
    check(not work.is_relative_to(HERE.parent) and not work.is_relative_to(source),
          "Keep the private work directory outside both source repositories")
    check(not out.is_relative_to(source) and not work.is_relative_to(out)
          and not any(out.is_relative_to(work / p) for p in ("upstream", "signing", "target", "tmp")),
          "Choose a separate APK output directory")
    check(not out.exists() or (out.is_dir() and not any(out.iterdir())),
          "Use a new or empty APK output directory")
    check(0 < args.version_code <= 2100000000, "Invalid Android version code")
    if args.overlay:
        args.overlay = args.overlay.resolve(strict=True)
    work.mkdir(parents=True, exist_ok=True)
    ndk = (args.ndk or work / "android-ndk-r28c").resolve()
    sdk, jdk = args.sdk.resolve(), args.jdk.resolve()
    tools = sdk / "build-tools" / args.build_tools
    android_jar = sdk / "platforms" / args.platform / "android.jar"
    for path in (ndk / "toolchains/llvm/prebuilt/windows-x86_64/bin/clang.exe",
                 ndk / "toolchains/llvm/prebuilt/windows-x86_64/bin/llvm-readelf.exe",
                 ndk / "toolchains/llvm/prebuilt/windows-x86_64/bin/llvm-strip.exe",
                 android_jar, tools / "aapt2.exe", tools / "zipalign.exe",
                 tools / "lib/apksigner.jar", jdk / "bin/java.exe", jdk / "bin/keytool.exe"):
        check(path.is_file(), f"Missing Android build prerequisite: {path}")
    env = build_env(work, ndk, sdk, jdk, args.offline)
    src = work / "upstream"
    src.mkdir()  # Exclusive. Repeated builds always start from the two pinned Git trees.
    try:
        lock = prepare(source, src, args.overlay, env)
        library, packages = compile_client(src, env, lock)
        with tempfile.TemporaryDirectory(dir=work / "tmp") as tmp:
            signed, report = build_package(src, work, (ndk, tools, android_jar, jdk),
                                           library, packages, env, args, Path(tmp))
            out.parent.mkdir(parents=True, exist_ok=True)
            with tempfile.TemporaryDirectory(dir=out.parent) as publish:
                stage = Path(publish) / "apk"
                stage.mkdir()
                shutil.copyfile(signed, stage / signed.name)
                check(digest(stage / signed.name) == report["apk_sha256"], "APK copy mismatch")
                (stage / "verification.json").write_text(
                    json.dumps(report, sort_keys=True, indent=2) + "\n", encoding="utf-8", newline="\n")
                if out.exists():
                    out.rmdir()
                stage.rename(out)
        print(f"APK: {out / signed.name}\nSHA-256: {report['apk_sha256']}")
    finally:
        if src.resolve() == work / "upstream" and src.is_dir():
            shutil.rmtree(src)


def arguments():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--source", "--alvr", type=Path, required=True)
    parser.add_argument("--work-dir", "--work", type=Path, required=True,
                        help="Private scratch directory outside the project, including local signing state")
    parser.add_argument("--out", "--output", type=Path, required=True, help="New or empty APK directory")
    parser.add_argument("--overlay", type=Path, help="Trusted Python script receiving one temporary source root")
    parser.add_argument("--offline", action="store_true", help="Require cached, pinned dependencies")
    parser.add_argument("--openxr-loader", choices=LOADERS, default=DEFAULT_LOADER,
                        help="Khronos Android loader (default 1.1.48, legacy 1.0.34 uses 4 KiB ELF)")
    parser.add_argument("--version-code", type=int, default=1)
    parser.add_argument("--sdk", type=Path, default=os.getenv("ANDROID_HOME") or os.getenv("ANDROID_SDK_ROOT"))
    parser.add_argument("--ndk", type=Path, default=os.getenv("ANDROID_NDK_HOME") or os.getenv("ANDROID_NDK_ROOT"))
    parser.add_argument("--jdk", type=Path, default=os.getenv("JAVA_HOME"))
    parser.add_argument("--build-tools", default="35.0.0")
    parser.add_argument("--platform", default="android-36")
    args = parser.parse_args()
    if not args.jdk or not args.sdk:
        parser.error("Set JAVA_HOME and ANDROID_HOME or supply --jdk and --sdk")
    return args


if __name__ == "__main__":
    try:
        build(arguments())
    except (OSError, ValueError, KeyError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        sys.exit(f"Build failed: {error}")
