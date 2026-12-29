"""Optional read-only SDK check and private r28c NDK bootstrap on Windows."""

import argparse
import hashlib
import os
from pathlib import Path
import sys
import tempfile
from xml.etree import ElementTree
import zipfile

from build_apk import HERE, check, download


NDK_URL = "https://dl.google.com/android/repository/android-ndk-r28c-windows.zip"
NDK_SHA256 = "6bec98ac2354d8a919760889a1a41d020132e5e8cfa1b1fe51610a72c36a466b"
# Text of android-sdk-license used by ndk;28.2.13676358 in Google's repository2-3.xml.
# Android SDK package XML files can differ in line endings and whitespace.
LICENSE_TEXT_SHA256 = "1268aeee833b3a62463b58bd6df146b7835a0a94d8905511223ac415fe733f57"
ROOT = "android-ndk-r28c"
LLVM = "toolchains/llvm/prebuilt/windows-x86_64"


def accepted_license(sdk):
    record = sdk / "licenses/android-sdk-license"
    if not record.is_file():
        return False
    accepted = record.read_text(encoding="utf-8").split()
    for pattern in ("platform-tools/package.xml", "build-tools/*/package.xml", "platforms/*/package.xml"):
        for file in sdk.glob(pattern):
            node = ElementTree.parse(file).find("license[@id='android-sdk-license']")
            if node is not None and node.text:
                # Match the SDK's stored package acceptance ID before comparing license text.
                identifier = hashlib.sha1(node.text.encode(), usedforsecurity=False).hexdigest()
                normalized = hashlib.sha256(" ".join(node.text.split()).encode()).hexdigest()
                if identifier in accepted and normalized == LICENSE_TEXT_SHA256:
                    return True
    return False


def prepare(sdk, work, offline):
    check(accepted_license(sdk), "No matching previously accepted SDK license. Supply an existing NDK to build_apk.py.")
    check(not work.is_relative_to(sdk) and not work.is_relative_to(HERE.parent),
          "Use a private work directory outside the SDK and project")
    work.mkdir(parents=True, exist_ok=True)
    destination = work / ROOT
    check(destination.resolve() == destination, "Unexpected link at the NDK destination")
    archive = download(work, NDK_URL, NDK_SHA256, offline)
    with zipfile.ZipFile(archive) as z, tempfile.TemporaryDirectory(dir=work, prefix="n-") as tmp:
        target = Path(tmp) / ROOT
        for info in z.infolist():
            name = info.filename
            if not (name.startswith(f"{ROOT}/{LLVM}/") or
                    name in (f"{ROOT}/NOTICE", f"{ROOT}/NOTICE.toolchain", f"{ROOT}/source.properties")):
                continue
            check((Path(tmp) / name).resolve().is_relative_to(target), "Invalid NDK archive path")
            if destination.exists():
                # Do not alter a previous extraction or another NDK installation.
                if not info.is_dir():
                    file = work / name
                    check(file.resolve().is_relative_to(destination) and file.is_file()
                          and file.stat().st_size == info.file_size,
                          "Existing toolchain is incomplete. Choose another private work directory.")
                    with file.open("rb") as actual, z.open(info) as expected:
                        check(hashlib.file_digest(actual, "sha256").digest()
                              == hashlib.file_digest(expected, "sha256").digest(),
                              f"Existing NDK file differs from the pinned archive: {name}")
            else:
                z.extract(info, tmp)
        if not destination.exists():
            target.rename(destination)
    print(f"NDK: {destination}")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--work-dir", type=Path, required=True)
    parser.add_argument("--sdk", type=Path, default=os.getenv("ANDROID_HOME") or os.getenv("ANDROID_SDK_ROOT"))
    parser.add_argument("--offline", action="store_true")
    args = parser.parse_args()
    if not args.sdk:
        parser.error("Pass --sdk or set ANDROID_HOME")
    try:
        prepare(args.sdk.resolve(), args.work_dir.resolve(), args.offline)
    except (OSError, ValueError, zipfile.BadZipFile, ElementTree.ParseError) as error:
        sys.exit(f"NDK preparation failed: {error}")
