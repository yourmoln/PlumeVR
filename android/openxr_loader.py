"""Pinned Khronos Android AARs and checks for the ARM64 loader used by PlumeVR."""

from dataclasses import dataclass
import hashlib
import json
from pathlib import Path
from xml.etree import ElementTree as ET
import zipfile


@dataclass(frozen=True)
class Loader:
    version: str
    aar_sha256: str
    elf_sha256: str
    alignment: int
    copyright_year: int

    @property
    def url(self):
        return ("https://github.com/KhronosGroup/OpenXR-SDK-Source/releases/download/"
                f"release-{self.version}/openxr_loader_for_android-{self.version}.aar")

    def notice(self, license_bytes):
        if hashlib.sha256(license_bytes.strip()).hexdigest() != LICENSE_TEXT_SHA256:
            raise ValueError("Unexpected Khronos Apache-2.0 license text")
        comma = "," if self.version == "1.0.34" else ""
        return (f"OpenXR Android loader {self.version}. Copyright (c) 2020-{self.copyright_year}"
                f"{comma} The Khronos Group Inc.\n\n" + license_bytes.decode("utf-8").strip())


DEFAULT_LOADER = "1.1.48"
# The release asset digest and Maven Central's .aar.sha256 agree for 1.1.48.
# Pin the separate ARM64 ELF digest for offline verification without the AAR.
LOADERS = {
    "1.1.48": Loader("1.1.48",
                     "fcca3faa670dde96d9b06fb525d0261f56cd111e2db3898cb2dd61fe93c5455a",
                     "dee33a595866b64939a2a8de3372af9a32b7d0aecd03e2349d2fac2c1c543d8a",
                     16384, 2025),
    "1.0.34": Loader("1.0.34",
                     "c8b50603ad3b81756c6bd203ab9c9d19341326e14f6cbae87ee894137ee5e256",
                     "b5f805512706a3e01ae523d7216f676854d3f1e1a26ff55268fcb451e6ff0a80",
                     4096, 2024),
}
LICENSE_TEXT_SHA256 = "283ea6cc2997a1a70da0049e09adf9317bb60ca1b51279b65196b83a69e1996b"
ARM64 = "prefab/modules/openxr_loader/libs/android.arm64-v8a/"
ANDROID = "{http://schemas.android.com/apk/res/android}"


def read_loader(path, loader):
    """Read only the pinned library. Never merge the AAR manifest into the app."""
    with zipfile.ZipFile(path) as archive:
        prefab = json.loads(archive.read("prefab/prefab.json"))
        abi = json.loads(archive.read(ARM64 + "abi.json"))
        manifest = ET.fromstring(archive.read("AndroidManifest.xml"))
        app = ET.parse(Path(__file__).with_name("AndroidManifest.xml"))
        if (prefab["name"] != "OpenXR" or prefab["version"] != loader.version
                or prefab["dependencies"] or abi["abi"] != "arm64-v8a" or abi["stl"] != "none"
                or manifest.get(ANDROID + "versionName") != loader.version
                or int(manifest.find("uses-sdk").attrib[ANDROID + "minSdkVersion"]) > 26):
            raise ValueError("Incompatible OpenXR AAR metadata")
        for tag, attr in (("uses-permission", "name"), ("queries/provider", "authorities"),
                          ("queries/intent/action", "name")):
            required = {node.attrib[ANDROID + attr] for node in manifest.findall(tag)}
            provided = {node.attrib[ANDROID + attr] for node in app.findall(tag)}
            if not required <= provided:
                raise ValueError(f"Missing OpenXR manifest declarations for {tag}")
        elf = archive.read(ARM64 + "libopenxr_loader.so")
        if hashlib.sha256(elf).hexdigest() != loader.elf_sha256:
            raise ValueError("Invalid ARM64 OpenXR loader digest")
        if loader.version != "1.0.34" and archive.read("jni/arm64-v8a/libopenxr_loader.so") != elf:
            raise ValueError("OpenXR JNI and Prefab binaries differ")
        license_bytes = archive.read("META-INF/LICENSE")
        return elf, loader.notice(license_bytes), license_bytes.decode("utf-8").strip()
