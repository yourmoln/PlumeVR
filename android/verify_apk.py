"""Offline PlumeVR APK checks. Does not enumerate, install on or connect to devices."""

import argparse
import hashlib
import json
import os
from pathlib import Path
import re
import subprocess
import sys
import tempfile
import zipfile

from openxr_loader import DEFAULT_LOADER, LOADERS
from signing import apksigner


PACKAGE = "io.github.yourmoln.plumevr"
ACTIVITY_LIB = "libalvr_client_openxr.so"
XR_LIB = "libopenxr_loader.so"
XR_ENTRY_POINTS = {"xrGetInstanceProcAddr", "xrCreateInstance",
                   "xrEnumerateApiLayerProperties", "xrEnumerateInstanceExtensionProperties"}
XR_DEPENDENCIES = {"libandroid.so", "libc.so", "libdl.so", "liblog.so", "libm.so"}
PERMISSIONS = {
    "android.permission.ACCESS_WIFI_STATE", "android.permission.ACCESS_NETWORK_STATE",
    "android.permission.INTERNET", "android.permission.RECORD_AUDIO", "android.permission.WAKE_LOCK",
    "org.khronos.openxr.permission.OPENXR", "org.khronos.openxr.permission.OPENXR_SYSTEM",
    "com.oculus.permission.BODY_TRACKING", "com.oculus.permission.HAND_TRACKING",
    "com.oculus.permission.WIFI_LOCK",
}


def check(ok, reason):
    if not ok:
        raise ValueError(reason)


def check_privacy(data, env, name):
    # Check raw ZIP/signature bytes and each decompressed entry. Removing NULs
    # accounts for ASCII path components embedded in UTF-16 manifest strings.
    compact = data.replace(b"\0", b"").lower()
    for key in ("USERPROFILE", "LOCALAPPDATA", "CARGO_HOME", "CARGO_TARGET_DIR", "RUSTUP_HOME",
                "ANDROID_SDK_ROOT", "ANDROID_NDK_HOME", "JAVA_HOME", "TEMP"):
        root = env.get(key, "")
        if len(root) < 4:
            continue
        for value in (root, root.replace("\\", "/")):
            check(value.lower().encode() not in compact
                  and value.lower().encode("utf-16-le") not in data.lower()
                  and value.lower().encode("utf-16-be") not in data.lower(),
                  f"Local {key} path found in {name}")
    check(not re.search(rb"(?<![a-z0-9_])[a-z]:[\\/][a-z0-9._ -]{2,}[\\/]", compact),
          f"Windows drive path found in {name}")
    check(not re.search(rb"-----begin (?:rsa |ec |encrypted |openssh )?private key-----", compact),
          f"Private signing data found in {name}")


def check_segments(report, alignment, name):
    loads = []
    writable = []
    relro = []
    for line in report.splitlines():
        parts = line.split()
        if not parts or parts[0] not in {"LOAD", "GNU_RELRO"}:
            continue
        offset, address, _, _, mem_size = [int(x, 0) for x in parts[1:6]]
        if parts[0] == "LOAD":
            size = int(parts[-1], 0)
            check(size >= alignment and size & (size - 1) == 0 and (address - offset) % size == 0,
                  f"Invalid ELF LOAD alignment in {name}, expected at least {alignment} bytes")
            loads.append(size)
            if "W" in parts[6]:
                writable.append((address, address + mem_size))
        else:
            relro.append((address, address + mem_size))
    check(loads and relro, f"Missing LOAD or GNU_RELRO in {name}")
    # Android permits an unaligned RELRO end when the remainder of that
    # page contains no writable data, e.g. a dedicated LOAD emitted by LLD.
    for start, end in relro:
        # Older LLD versions pad the RELRO size beyond the LOAD's file data
        # up to the next page boundary (the Khronos 1.1.48 AAR does this).
        check(start < end and any(lo <= start < hi and end <= (hi + alignment - 1) // alignment * alignment
                                  for lo, hi in writable),
              f"Invalid GNU_RELRO range in {name}")
        rounded_end = (end + alignment - 1) // alignment * alignment
        check(end == rounded_end or all(hi <= end or lo >= rounded_end for lo, hi in writable),
              f"Writable data shares the last GNU_RELRO page in {name}")
    return {"minimum_load_alignment": min(loads), "load_alignments": loads,
            "relro_page_size_checked": alignment}


def check_loader_imports(report, base, work, env):
    # Compare versioned strong imports against the same API level as minSdk.
    imports = set(re.findall(r"GLOBAL\s+DEFAULT\s+UND\s+(\S+)", report))
    exports = set()
    for dep in sorted(XR_DEPENDENCIES):
        lib = base / "sysroot/usr/lib/aarch64-linux-android/26" / dep
        symbols = subprocess.check_output([base / "bin/llvm-readelf.exe", "--dyn-syms", "-W", lib],
                                          cwd=work, env=env, text=True, encoding="utf-8")
        for symbol in re.findall(r"(?:GLOBAL|WEAK)\s+DEFAULT\s+\d+\s+(\S+)", symbols):
            exports.add(symbol.replace("@@", "@"))
            exports.add(symbol.split("@@")[0])
    check(imports and imports <= exports, f"Unresolved OpenXR API 26 imports: {sorted(imports - exports)}")
    return len(imports)


def inspect_native(library, ndk, work, env, loader_version=DEFAULT_LOADER):
    base = ndk / "toolchains/llvm/prebuilt/windows-x86_64"
    report = subprocess.check_output(
        [base / "bin/llvm-readelf.exe", "-W", "-h", "-l", "-d", "--dyn-syms", library],
        cwd=work, env=env, text=True, encoding="utf-8")
    check("ELF64" in report and "AArch64" in report and re.search(r"Type:\s+DYN", report),
          f"Expected an ARM64 shared library: {library.name}")
    dependencies = sorted(re.findall(r"\(NEEDED\).*?\[([^\]]+)\]", report))
    check(dependencies, f"No dynamic dependencies found in {library.name}")
    loader = LOADERS[loader_version]
    # Only the pinned legacy loader may use 4 KiB. All other DSOs require 16 KiB.
    alignment = loader.alignment if library.name == XR_LIB else 16384
    info = check_segments(report, alignment, library.name)
    data = library.read_bytes()
    digest = hashlib.sha256(data).hexdigest()
    exported = set(re.findall(r"FUNC\s+GLOBAL\s+DEFAULT\s+\d+\s+(\w+)", report))
    if library.name == ACTIVITY_LIB:
        check("ANativeActivity_onCreate" in exported, "Missing NativeActivity entry point")
        check(b"PlumeVR" in data and b"libopenxr_loader" in data, "Missing PlumeVR/OpenXR identity")
    if library.name == XR_LIB:
        check(digest == loader.elf_sha256, f"Expected pinned OpenXR loader {loader.version}")
        check(re.search(r"\(SONAME\).*?\[libopenxr_loader\.so\]", report), "Unexpected loader SONAME")
        check(XR_ENTRY_POINTS <= exported, f"Missing OpenXR exports: {sorted(XR_ENTRY_POINTS - exported)}")
        # The Rust bindings request this extension through xrGetInstanceProcAddr.
        check(b"xrInitializeLoaderKHR\0" in data, "Missing OpenXR Android initialization name")
        check(set(dependencies) == XR_DEPENDENCIES, "Unexpected OpenXR dependencies")
        info.update(api26_imports_checked=check_loader_imports(report, base, work, env),
                    entry_points=sorted(XR_ENTRY_POINTS))
    return {"bytes": len(data), "sha256": digest, "needed": dependencies, **info}


def verify(apk, work, tools, ndk, jdk, env, loader_version=DEFAULT_LOADER):
    apk = apk.resolve(strict=True)
    work.mkdir(parents=True, exist_ok=True)
    signed = apksigner(jdk, tools, work, env, "verify", "--verbose", "--print-certs", apk)
    for scheme in ("v2", "v3"):
        check(re.search(rf"Verified using {scheme} scheme .*: true", signed),
              f"Missing {scheme} signature")
    cert = re.findall(r"Signer #\d+ certificate SHA-256 digest: ([a-fA-F0-9]{64})", signed)
    check(len(cert) == 1 and "CN=Android Debug" in signed, "Expected a single debug certificate")
    subprocess.run([tools / "zipalign.exe", "-c", "-P", "16", "4", apk],
                   check=True, env=env, cwd=work)
    tool = tools / "aapt2.exe"
    badging = subprocess.check_output([tool, "dump", "badging", apk], env=env, cwd=work,
                                      text=True, encoding="utf-8")
    for field in (f"package: name='{PACKAGE}'", "application-label:'PlumeVR'",
                  "launchable-activity: name='android.app.NativeActivity'",
                  "targetSdkVersion:'32'", "android.hardware.vr.headtracking", "0x30002"):
        check(field in badging, f"Missing compiled manifest field {field}")
    check(re.search(r"(?:minSdkVersion|sdkVersion):'26'", badging), "Expected minimum SDK 26")
    version = re.search(r"versionCode='(\d+)' versionName='([^']+)'", badging)
    check(version, "Missing version in the compiled Android manifest")
    permissions = set(re.findall(r"uses-permission: name='([^']+)'", badging))
    check(permissions == PERMISSIONS, f"Unexpected permission delta: {sorted(permissions ^ PERMISSIONS)}")
    tree = subprocess.check_output([tool, "dump", "xmltree", apk, "--file", "AndroidManifest.xml"],
                                   env=env, cwd=work, text=True, encoding="utf-8")
    for field in ("android.app.lib_name", "alvr_client_openxr", "quest3|quest3s",
                  "com.oculus.intent.category.VR", "org.khronos.openxr.OpenXRRuntimeService",
                  "org.khronos.openxr.OpenXRApiLayerService",
                  "org.khronos.openxr.runtime_broker;org.khronos.openxr.system_runtime_broker"):
        check(field in tree, f"Missing Android metadata {field}")
    for field, value in (("hasCode", "false"), ("debuggable", "false"), ("exported", "true"),
                         ("extractNativeLibs", "true"), ("allowBackup", "false")):
        check(re.search(rf"android:{field}\([^)]*\)={value}\b", tree), f"Unexpected Android {field}")

    libs = {}
    check_privacy(apk.read_bytes(), env, "APK")
    with zipfile.ZipFile(apk) as archive, tempfile.TemporaryDirectory(dir=work) as tmp:
        names = set(archive.namelist())
        check(len(names) == len(archive.namelist()) and archive.testzip() is None,
              "Duplicate or damaged APK entries")
        for name in names:
            check(name in {"AndroidManifest.xml", "resources.arsc", "res/drawable/plume.xml",
                           "res/mipmap-anydpi-v26/ic_launcher.xml"}
                  or re.fullmatch(r"assets/licenses/[A-Za-z0-9.+-]+\.txt", name)
                  or re.fullmatch(r"lib/arm64-v8a/[a-z_+]+\.so", name),
                  f"Unexpected APK entry or signing file: {name}")
            check_privacy(archive.read(name), env, name)
        for name in ("ALVR.txt", "PlumeVR.txt", "OpenXR.txt", "Ubuntu-font-1.0.txt",
                     "dependencies.txt", "libc++.txt"):
            check(f"assets/licenses/{name}" in names, f"Missing license: {name}")
        expected = {ACTIVITY_LIB, XR_LIB}
        if "lib/arm64-v8a/libc++_shared.so" in names:
            expected.add("libc++_shared.so")
        check({n for n in names if n.startswith("lib/")} == {f"lib/arm64-v8a/{n}" for n in expected},
              "Unexpected ABI or missing native library")
        syslib = ndk / "toolchains/llvm/prebuilt/windows-x86_64/sysroot/usr/lib/aarch64-linux-android/26"
        for name in sorted(expected):
            library = Path(tmp) / name
            library.write_bytes(archive.read(f"lib/arm64-v8a/{name}"))
            info = inspect_native(library, ndk, work, env, loader_version)
            for dep in info["needed"]:
                check(dep in expected or (Path(dep).name == dep and (syslib / dep).is_file()),
                      f"Unresolved dependency: {name} needs {dep}")
            libs[name] = info
        notice = archive.read("assets/licenses/OpenXR.txt")
        check(LOADERS[loader_version].notice(notice.partition(b"\n\n")[2]).encode() == notice,
              "Incorrect Khronos license or version")
        native = archive.read("lib/arm64-v8a/" + ACTIVITY_LIB)
        receiver = b"plume_receive.rs" in native or b"Invalid negotiated packet size" in native
        messages = {"en": "Looking for your PC", "zh": "正在查找电脑", "ja": "PC を検索中"}
        locales = sorted(code for code, text in messages.items() if text.encode() in native)
    with apk.open("rb") as stream:
        sha = hashlib.file_digest(stream, "sha256").hexdigest()
    print(f"PASS: {PACKAGE}, PlumeVR, ARM64, {len(libs)} native libraries, NativeActivity, v2+v3, zipalign")
    return {"package": PACKAGE, "app_name": "PlumeVR", "min_sdk": 26, "target_sdk": 32,
            "version_name": version[2], "version_code": int(version[1]),
            "openxr_loader": loader_version,
            "elf_16k_aligned": all(lib["minimum_load_alignment"] >= 16384 for lib in libs.values()),
            "receiver_overlay_detected": receiver, "localized_lobby_markers": locales,
            "privacy_scan": {"entries_checked": len(names), "local_paths": 0, "signing_files": 0},
            "permissions": sorted(permissions), "certificate_sha256": cert[0].lower(),
            "signature_schemes": ["v2", "v3"], "debuggable": False, "libraries": libs,
            "apk_bytes": apk.stat().st_size, "apk_sha256": sha}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("apk", type=Path)
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument("--sdk", type=Path, required=True)
    parser.add_argument("--ndk", type=Path, required=True)
    parser.add_argument("--jdk", type=Path, default=os.environ.get("JAVA_HOME"))
    parser.add_argument("--build-tools", default="35.0.0")
    parser.add_argument("--openxr-loader", choices=LOADERS, default=DEFAULT_LOADER,
                        help="Expected loader version, defaults to the 16 KiB build")
    args = parser.parse_args()
    if not args.jdk:
        parser.error("Set JAVA_HOME or pass --jdk")
    try:
        result = verify(args.apk, args.work_dir.resolve(), args.sdk.resolve() / "build-tools" / args.build_tools,
                        args.ndk.resolve(), args.jdk.resolve(), os.environ.copy(), args.openxr_loader)
        print(json.dumps(result, sort_keys=True, indent=2))
    except (OSError, ValueError, subprocess.SubprocessError, zipfile.BadZipFile) as error:
        sys.exit(f"Verification failed: {error}")
