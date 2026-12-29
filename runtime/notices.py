"""Collect notices from the exact Windows Cargo graph and upstream source tree."""

import os
from pathlib import Path
import re
import shutil


def license_files(root):
    for parent, directories, files in os.walk(root):
        directories[:] = sorted(d for d in directories if d not in (".git", "target"))
        for name in sorted(files):
            path = Path(parent) / name
            if (re.match(r"^(licen[cs]e|copying|copyright|notice|unlicense)([._-].*)?$", name, re.I)
                    or path.parent.name.lower() == "licenses"):
                yield path


def write_dependencies(output, packages, product="PlumeVR Windows driver"):
    # Include build dependencies as well. Deduplicate verbatim license texts only.
    registry = [p for p in packages if p["source"]]
    roots = {p["name"]: Path(p["manifest_path"]).parent for p in registry}
    texts = {}
    index = [f"{product} | Cargo packages, including build dependencies",
             "Each line lists the package, declared license, notice numbers and source.", ""]
    for package in sorted(registry, key=lambda p: (p["name"], p["version"])):
        name, version, license_id = (package[k] for k in ("name", "version", "license"))
        root = Path(package["manifest_path"]).parent
        source = f"https://crates.io/crates/{name}/{version}"
        paths = list(license_files(root))
        if package["source"].startswith("git+"):
            source = package["source"][4:]
            paths.append(root.parent / "LICENSE")
        # Some published crates declare an SPDX license without shipping its text.
        if license_id == "MPL-2.0":
            paths.append(roots["option-ext"] / "LICENSE.txt")
        if name == "dasp_sample":
            paths.append(roots["crc-catalog"] / "LICENSES/Apache-2.0.txt")
        ids = []
        for path in paths:
            notice = path.read_text(encoding="utf-8-sig").strip()
            if notice:
                ids.append(texts.setdefault(notice, len(texts) + 1))
        if not ids:
            raise ValueError(f"No license text found for {name} {version}")
        numbers = ", ".join(map(str, sorted(set(ids))))
        index.append(f"{name} {version} | {license_id} | [{numbers}] | {source}")
    for notice, number in texts.items():
        index.extend(("", f"--- [{number}] ---", notice))
    output.write_text("\n".join(index) + "\n", encoding="utf-8", newline="\n")


def write_notices(src, output, packages):
    output.mkdir()
    for name, license_file in {
        "ALVR": src / "LICENSE",
        "ALVR-common": src / "alvr/common/LICENSE",
        "Valve": src / "alvr/server_openvr/LICENSE-Valve",
        "OpenVR": src / "openvr/LICENSE",
        "PlumeVR": Path(__file__).resolve().parents[1] / "LICENSE",
    }.items():
        shutil.copyfile(license_file, output / f"{name}.txt")

    cpp = src / "alvr/server_openvr/cpp"
    notes = ["Native components from ALVR v20.14.1.",
             "Microsoft Visual C++ Redistributable (x64) | Microsoft Corporation.",
             "Microsoft runtime libraries are provided under their own terms.",
             "NVIDIA encoder SDK notices are reproduced below. See the applicable NVIDIA SDK terms."]
    for relative in ("alvr_server/include/picojson.h", "shared/backward.hpp",
                     "alvr_server/nvEncodeAPI.h", "platform/win32/NvEncoder.cpp"):
        text = (cpp / relative).read_text(encoding="utf-8")
        notes.extend(("", relative, text[:text.index("*/") + 2]))
    amd = cpp / "shared/amf/public"
    copyrights = set()
    for path in amd.rglob("*"):
        if path.suffix in (".h", ".cpp"):
            text = path.read_text(encoding="utf-8-sig")
            copyrights.update(re.findall(r"Copyright \(c\).*Advanced Micro Devices.*", text))
    terms = (amd / "include/core/Factory.h").read_text(encoding="utf-8").split("\n\n", 1)[0]
    notes.extend(("", "AMD AMF", *sorted(copyrights), terms))
    (output / "native.txt").write_text("\n".join(notes) + "\n", encoding="utf-8", newline="\n")
    write_dependencies(output / "dependencies.txt", packages)
