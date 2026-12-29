# PlumeVR Windows x64 driver

The native runtime is built from the [ALVR v20.14.1 tree](https://github.com/alvr-org/ALVR/tree/a9f6542fa507a841f40ab4f3fcb531427cd02550) and its [OpenVR submodule](https://github.com/ValveSoftware/openvr/tree/4c85abcb7f7f1f02adaf3812018c99fc593bc341). Both must be present as Git checkouts at these revisions. The scripts read committed files and ignore uncommitted changes. They do not initialize submodules, change Git configuration, register drivers, start SteamVR or touch a headset.

## Build

Use 64-bit Python 3.11+, Git, native Rust for `x86_64-pc-windows-msvc` and an x64 VS developer shell with the C++ compiler, Windows SDK headers and libraries, and Visual C++ redistributable files. The tested combination uses Rust 1.88.0, MSVC 14.44, Windows SDK 10.0.26100.0 and Python 3.12. Use a short writable path and an empty or new output directory.

From the PlumeVR repository, with ALVR in a sibling directory, run

```powershell
python -B runtime/build_driver.py --source ../ALVR --work-dir ../driver-build --out ../driver-build/plain --load
python -B runtime/verify_driver.py ../driver-build/plain --load
python -B runtime/test_driver.py ../driver-build/plain --work-dir ../driver-build
```

For a PlumeVR build, use the coordinating overlay at the repository root.

```powershell
python -B runtime/build_driver.py --source ../ALVR --work-dir ../driver-build --out ../driver-build/plume --overlay apply.py --offline --load
```

- The overlay is trusted code. It runs once using the current Python interpreter, with a single absolute positional argument pointing to the temporary ALVR root. Its working directory is that root. Locate companion files relative to `__file__`. The original checkout is never patched. Failures stop the build.
- Each simultaneous build needs its own `--work-dir`. The script fixes Cargo to two jobs and uses `<work-dir>/target`. The temporary `upstream` directory is removed on exit. The compiled `target/release/alvr_server_openvr.dll` remains for inspection.
- The first build may download locked Cargo packages and the [libclang 18.1.1 Windows x64 wheel](https://pypi.org/project/libclang/18.1.1/#files). Both the wheel and extracted DLL have pinned SHA-256 values. Only the build directory receives libclang. Supply `--libclang` or `LIBCLANG_PATH` for a local override. Use `--offline` with populated caches. Use `--redist-dir` for an explicit `x64/Microsoft.VC143.CRT` directory.
- The temporary Cargo workspace is restricted to the driver and its transitive crates. Cargo prunes the original lockfile. Every resulting crate name, version, source and checksum must exist in the pinned lockfile before `cargo build --release --locked --offline`. Rust source paths are remapped, the linker receives `/Brepro`, and release C++ uses `NDEBUG` to keep SDK assertion paths out of the DLL. Different compilers, SDKs, overlays and redistributable versions can change the output.

## Package layout and verification

The output directory itself is the OpenVR driver root. Preserve its layout when combining it with the PlumeVR executable.

```text
driver.vrdrivermanifest
runtime-manifest.json
bin/win64/driver_alvr_server.dll
bin/win64/openvr_api.dll
bin/win64/msvcp140.dll
bin/win64/vcruntime140.dll
bin/win64/vcruntime140_1.dll
resources/*.svg
licenses/*.txt
```

The driver filename follows the upstream `alvr_server` manifest name. The Win64 DLL and import library come from the same OpenVR revision as the headers. The package includes the ALVR artwork from `resources/`. Shaders are embedded by `alvr/server_openvr/src/graphics.rs`. Controller profiles in `props.rs` reference SteamVR resources. Sample driver manifests and sample input profiles would describe different devices and are omitted. The dashboard, PDBs, SDK, FFmpeg and software encoder are omitted. The stock Windows build uses hardware encoding. For Quest 3/3S with an RTX 3080, test H.264 or HEVC with the GPU driver's NVENC runtime installed.

`runtime-manifest.json` records revisions, compiler and lock fingerprints, the optional overlay script hash, a digest of the effective source tree including overlay changes, and each packaged file's SHA-256. The inventory detects accidental changes. It is unsigned. Additional host files such as `PlumeVR.exe` and `session.json` may be added at the root. Keep the DLL directory dedicated to this runtime.

Static verification reads PE headers, dependencies, the `HmdDriverFactory` export, the `IServerTrackedDeviceProvider_004` interface string, manifest fields, paths and hashes. For a trusted build, `--load` also loads the DLL in an isolated Python child with DLL-directory and System32 search paths, then resolves the symbol. It never calls the factory. This test cannot establish live tracking, GPU encoding, headset pairing or latency.

## Host contract

- The stock factory in `alvr/server_openvr/src/lib.rs` finds the **first** registered `external_drivers` entry with manifest name `alvr_server` through `alvr/server_io/src/openvr_drivers.rs`. A second ALVR installation can make it select the wrong root. The build and verification scripts never change registration.
- The native DLL can load without a dashboard. The original Windows executable name is `ALVR Dashboard.exe`. A running matching process must belong to the selected driver root. The stock driver uses its presence for early HMD initialization and the restart notification path. A renamed dummy executable is unnecessary. The PlumeVR control overlay changes the expected name to `PlumeVR.exe` and handles restart requests. Place the real host alongside `driver.vrdrivermanifest` when using that overlay.
- `alvr/filesystem/src/lib.rs` maps configuration, logs and executables to the selected root on Windows. The build unsets `ALVR_ROOT_DIR`. The server initializes and writes `<root>/session.json`, then native code reads its `openvr_config`. Use a writable, preferably ASCII path for the C++ narrow filename API. Preserve existing sessions. No paired devices, settings, log files or local paths are supplied.
- Protocol and codec negotiation stay with the pinned upstream components. ALVR's original v20.14.1 APK is the compatibility target. The PlumeVR launcher and control overlay are separate from the baseline driver package.

## Distribution

Retain the `licenses/` directory. It contains PlumeVR, ALVR and Valve notices, native third-party notices, and license texts indexed by the resolved Windows Cargo packages. Check the applicable Microsoft Visual C++ Redistributable and NVIDIA SDK terms before external redistribution. The PlumeVR MIT license applies to original project code. Third-party terms remain separate.
