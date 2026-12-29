"""Collect source notices for the actual Android Cargo graph and native libraries."""

from pathlib import Path
import re
import shutil


HERE = Path(__file__).resolve().parent


def cargo_notices(packages, apache):
    roots = {p["name"]: Path(p["manifest_path"]).parent for p in packages}
    texts = {}
    lines = ["Cargo packages in the Android dependency graph, including build tools",
             "Package | license expression | notice numbers | source", ""]
    for p in sorted(packages, key=lambda p: (p["name"], p["version"])):
        if not p["source"]:
            continue
        root = Path(p["manifest_path"]).parent
        name, version, license_id = p["name"], p["version"], p["license"]
        paths = [f for f in root.iterdir() if f.is_file() and
                 re.match(r"^(licen[cs]e|notice|copying|copyright|unlicense)([._-].*)?$", f.name, re.I)]
        source = f"https://crates.io/crates/{name}/{version}"
        if p["source"].startswith("git+"):
            paths.extend(root.parent.glob("LICENSE*"))
            source = p["source"][4:]
        if name == "android-activity":
            paths.extend((root / "docs").glob("LICENSE-*"))
        if license_id == "MPL-2.0":
            paths.append(roots["option-ext"] / "LICENSE.txt")
        if license_id == "CC0-1.0":
            paths.append(HERE / "licenses/CC0-1.0.txt")
        notices = [f.read_text(encoding="utf-8-sig").strip() for f in sorted(paths)]
        if not notices and "Apache-2.0" in license_id:
            notices = [apache]
        if not notices:
            raise ValueError(f"No license text found for {name} {version}")
        ids = {texts.setdefault(t, len(texts) + 1) for t in notices if t}
        lines.append(f"{name} {version} | {license_id} | {sorted(ids)} | {source}")
    for text, number in texts.items():
        lines.extend(("", f"--- [{number}] ---", text))
    return "\n".join(lines) + "\n"


def collect(src, dest, ndk, loader_notice, apache, packages):
    dest.mkdir(parents=True)
    for filename, path in {
        "PlumeVR.txt": HERE.parent / "LICENSE",
        "ALVR.txt": src / "LICENSE",
        "ALVR-common.txt": src / "alvr/common/LICENSE",
        "ALVR-client.txt": src / "alvr/client_core/LICENSE",
        "OpenVR.txt": src / "openvr/LICENSE",
        "libc++.txt": ndk / "toolchains/llvm/prebuilt/windows-x86_64/NOTICE",
        "Android-NDK.txt": ndk / "NOTICE",
    }.items():
        shutil.copyfile(path, dest / filename)
    ubuntu = (HERE / "licenses/Ubuntu-font-1.0.txt").read_text(encoding="utf-8")
    (dest / "Ubuntu-font-1.0.txt").write_text(
        "Ubuntu Medium. Copyright 2011 Canonical Ltd. Licensed under the Ubuntu Font Licence 1.0\n\n"
        + ubuntu, encoding="utf-8", newline="\n")
    (dest / "OpenXR.txt").write_text(loader_notice, encoding="utf-8", newline="\n")
    (dest / "dependencies.txt").write_text(cargo_notices(packages, apache),
                                           encoding="utf-8", newline="\n")
