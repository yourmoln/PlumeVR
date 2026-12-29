# Third-party components

The [PlumeVR MIT license](LICENSE) covers original PlumeVR work. Keep upstream notices with the components they cover. The sources for the OpenVR driver, OpenXR application and much of the streaming logic are dependencies of this build. The pinned revisions and lockfiles matter.

| Component | Source and notices |
| --- | --- |
| ALVR v20.14.1 | [Upstream tree](https://github.com/alvr-org/ALVR/tree/a9f6542fa507a841f40ab4f3fcb531427cd02550), [ALVR license](profiles/ALVR-LICENSE), [common crate license](licenses/ALVR-common.txt). Covers the corresponding upstream material including settings defaults, code in source patches and tests. |
| OpenVR | [Pinned Valve source](https://github.com/ValveSoftware/openvr/tree/4c85abcb7f7f1f02adaf3812018c99fc593bc341), [OpenVR](licenses/OpenVR.txt) and [driver notices](licenses/Valve.txt). |
| Windows native libraries and headers | [Source notices](licenses/Windows-native.txt) for picojson, backward.hpp, NVIDIA and AMD components. Check the applicable SDK and redistribution terms when building or distributing. |
| Rust packages | Use [the controller lockfile](Cargo.lock) and [ALVR's lockfile](https://github.com/alvr-org/ALVR/blob/a9f6542fa507a841f40ab4f3fcb531427cd02550/Cargo.lock). [Windows](runtime/notices.py) and [Android](android/apk_notices.py) notice collectors enumerate the resolved packages, declared licenses and source links. |
| Android | [Pinned Khronos loader](android/openxr_loader.py), NDK notices, [Ubuntu Font Licence](android/licenses/Ubuntu-font-1.0.txt) and [CC0](android/licenses/CC0-1.0.txt). Review the [Android build notes](android/README.md) for versions and packaging. |

The Windows build uses the non-GPL hardware encoder configuration of ALVR and includes app-local Microsoft runtime files from the developer's toolchain. The repository does not contain prebuilt drivers, redistributable binaries, Android signing keys or test packages. The platform names, hardware names and marks belong to their respective owners. PlumeVR is an independent project.
