"""Check a PlumeVR Windows driver directory without invoking SteamVR."""

import argparse
import hashlib
import json
from pathlib import Path
import re
import struct
import subprocess
import sys


ALVR = "a9f6542fa507a841f40ab4f3fcb531427cd02550"
OPENVR = "4c85abcb7f7f1f02adaf3812018c99fc593bc341"
TARGET = "x86_64-pc-windows-msvc"
BIN = "bin/win64"
DRIVER = f"{BIN}/driver_alvr_server.dll"
API = f"{BIN}/openvr_api.dll"
VR_MANIFEST = "driver.vrdrivermanifest"
INVENTORY = "runtime-manifest.json"
PINNED = {
    API: "c3314d8822729fb7550d070f75c3efdd2d099965e53416b2901996fc6cee744f",
    VR_MANIFEST: "974c5f112ac297aa02946cff5ac8789bbe6c5337fdb8680b5788048a976ace9d",
}
CRT = re.compile(r"(?:concrt|msvcp|vcruntime)140(?:_\w+)?\.dll", re.I)


def sha256(path):
    with path.open("rb") as stream:
        return hashlib.file_digest(stream, "sha256").hexdigest()


def require(condition, message):
    if not condition:
        raise ValueError(message)


def inspect_dll(path):
    """Read the x64 PE export names and imported module names, without loading code."""
    data = path.read_bytes()

    def read(fmt, pos):
        return struct.unpack_from("<" + fmt, data, pos)

    def u32(pos):
        return read("I", pos)[0]

    pe = u32(60)
    machine, count, _, _, _, size, flags = read("HHIIIHH", pe + 4)
    opt = pe + 24
    require(data.startswith(b"MZ") and data[pe:pe + 4] == b"PE\0\0"
            and machine == 0x8664 and flags & 0x2000 and read("H", opt)[0] == 0x20B,
            f"Expected an AMD64 PE32+ DLL: {path.name}")
    sections = [read("III", opt + size + 40 * i + 12) for i in range(count)]

    def offset(rva):
        for addr, length, raw in sections:
            if addr <= rva < addr + length:
                return raw + rva - addr
        raise ValueError(f"Invalid PE address in {path.name}")

    def name(rva):
        start = offset(rva)
        return data[start:data.index(b"\0", start)].decode("ascii")

    exports, imports = set(), set()
    export_rva, _, import_rva, _ = read("IIII", opt + 112)
    if export_rva:
        table = offset(export_rva)
        names = u32(table + 24)
        if names:
            addresses = offset(u32(table + 32))
            exports = {name(u32(addresses + 4 * i)) for i in range(names)}
    if import_rva:
        descriptor = offset(import_rva)
        while (module := u32(descriptor + 12)):
            imports.add(name(module).lower())
            descriptor += 20
    return exports, imports


def verify(root, load=False):
    root = root.resolve()
    report = json.loads((root / INVENTORY).read_text(encoding="utf-8"))
    require(report["alvr_commit"] == ALVR and report["openvr_commit"] == OPENVR
            and report["target"] == TARGET and report["alvr_version"] == "20.14.1",
            "Unexpected ALVR version, OpenVR revision or target")
    files = report["files"]
    required = {DRIVER, API, VR_MANIFEST, "resources/ALVR-Icon.svg",
                "licenses/ALVR.txt", "licenses/Valve.txt", "licenses/OpenVR.txt",
                "licenses/dependencies.txt", "licenses/native.txt"}
    require(required <= files.keys(), f"Missing files in inventory: {sorted(required - files.keys())}")
    for rel, digest in files.items():
        path = (root / rel).resolve()
        require(path.is_relative_to(root) and path.is_file() and path.stat().st_size > 0,
                f"Missing or invalid file: {rel}")
        require(sha256(path) == digest == PINNED.get(rel, digest), f"SHA-256 mismatch: {rel}")

    manifest = json.loads((root / VR_MANIFEST).read_text(encoding="utf-8"))
    require(manifest["name"] == "alvr_server" and manifest["alwaysActivate"]
            and manifest["redirectsDisplay"], "Invalid OpenVR driver manifest")
    exports, imports = inspect_dll(root / DRIVER)
    require("HmdDriverFactory" in exports, "Missing HmdDriverFactory export")
    require("openvr_api.dll" in imports, "Driver does not import openvr_api.dll")
    require(b"IServerTrackedDeviceProvider_004" in (root / DRIVER).read_bytes(),
            "Missing pinned OpenVR server interface")
    dlls = {p.name.lower() for p in (root / BIN).glob("*.dll")}
    for dll in sorted(dlls):
        require(f"{BIN}/{dll}" in files, f"Untracked DLL: {dll}")
        _, deps = inspect_dll(root / BIN / dll)
        missing = {d for d in deps if CRT.fullmatch(d)} - dlls
        require(not missing, f"{dll} requires missing app-local runtime: {sorted(missing)}")

    if load:
        # Resolve the symbol in a fresh child. Do not call the factory: it starts the server.
        require(sys.platform == "win32" and struct.calcsize("P") == 8,
                "--load needs 64-bit Python on Windows")
        probe = (
            "import ctypes, sys\n"
            "dll = ctypes.WinDLL(sys.argv[1], winmode=0x100 | 0x800)\n"
            "getattr(dll, 'HmdDriverFactory')\n"
        )
        subprocess.run([sys.executable, "-I", "-S", "-c", probe, str(root / DRIVER)],
                       check=True, cwd=root, timeout=30)
    print(f"OK: AMD64, HmdDriverFactory, {len(dlls)} DLLs, {len(files)} verified files"
          + (", load and symbol resolution passed" if load else ""))
    return report


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("root", type=Path, help="Directory containing driver.vrdrivermanifest")
    parser.add_argument("--load", action="store_true",
                        help="Load trusted DLLs in a child process and resolve the factory only")
    args = parser.parse_args()
    try:
        verify(args.root, args.load)
    except (OSError, ValueError, KeyError, struct.error, subprocess.SubprocessError) as error:
        sys.exit(f"Verification failed: {error}")
