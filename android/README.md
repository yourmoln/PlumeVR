# PlumeVR for Quest 3 and 3S

This optional Android client uses the [ALVR v20.14.1 source](https://github.com/alvr-org/ALVR/tree/a9f6542fa507a841f40ab4f3fcb531427cd02550) and its [OpenVR headers](https://github.com/ValveSoftware/openvr/tree/4c85abcb7f7f1f02adaf3812018c99fc593bc341). The headset package is `io.github.yourmoln.plumevr`, with its own app storage, PlumeVR label, adaptive icon and headset connection prompt. Its package ID differs from upstream `alvr.client.stable`, allowing both apps to be installed. The PC runtime can still target the original ALVR v20.14.1 APK.

## Build on Windows x64

Use Python 3.11+, Git, an x64 MSVC developer shell, Rust 1.88.0 for Windows MSVC, a JDK with `keytool`, an existing Android SDK with Build Tools 35.0.0 and platform android-36, and an ARM64-capable Windows Android NDK. The tested NDK is r28c. Set `JAVA_HOME`, `ANDROID_HOME` and `ANDROID_NDK_HOME` in the build process, or pass `--jdk`, `--sdk` and `--ndk`. A pre-extracted `<work-dir>/android-ndk-r28c` is the default when no NDK path is set.

If the SDK has no NDK, the optional bootstrap below checks for a matching previously accepted Android SDK license, verifies the official Windows r28c ZIP by SHA-256, and extracts only the Windows LLVM toolchain, sysroot and notices into the work directory. It cannot accept a license. Skip this step when using an existing NDK.

```powershell
python -B android/prepare_ndk.py --work-dir ../quest-build --sdk "$env:ANDROID_HOME"
$env:ANDROID_NDK_HOME = (Resolve-Path ../quest-build/android-ndk-r28c).Path
```

## Build the complete client

Run these commands from the PlumeVR root, with the pinned ALVR checkout and its initialized OpenVR submodule next to the repository. [apply_client.py](../apply_client.py) applies [the receiver](../receive/apply.py) first and [the multilingual lobby](../headset-ui/apply.py) second. The Windows overlay is separate.

```powershell
python -B android/build_apk.py --source ../ALVR --work-dir ../quest-build --out ../quest-build/final-alpha1-16k --overlay apply_client.py
python -B android/verify_apk.py ../quest-build/final-alpha1-16k/PlumeVR-Quest-arm64.apk --work-dir ../quest-build --sdk "$env:ANDROID_HOME" --ndk "$env:ANDROID_NDK_HOME"
python -B android/test_loader.py
python -B headset-ui/test.py ../ALVR --android-jar "$env:ANDROID_HOME/platforms/android-36/android.jar"
```

Add `--offline` to the build command once the cache is populated. Use a fresh output directory for each build. Its only files are `PlumeVR-Quest-arm64.apk` and `verification.json`. The report includes the final APK hash, native dependencies, ELF load alignments, signer certificate fingerprint, tool versions, effective source digest, overlay script hash, privacy checks and detected language markers.

For controlled comparisons, omit `--overlay` to retain the upstream receiver and English lobby. Use `--overlay receive/apply.py` for only the receiver or `--overlay headset-ui/apply.py` for only the lobby. These variants share the PlumeVR package ID and signing identity when built in the same private directory.

- The scripts export committed files into an exclusive temporary tree. Local modifications in ALVR are ignored. A trusted `--overlay` receives one absolute positional argument pointing at that temporary root, before branding and compilation. Use `__file__` to find files next to the overlay script. Use the same work directory sequentially to reuse caches and the signing identity.
- Cargo resolves only the OpenXR client and its dependencies. Every package in the reduced lockfile must match a name, version, origin and checksum from the upstream lockfile. Cargo builds `aarch64-linux-android` in release mode with thin LTO, stripped symbols and two jobs. The pinned Oboe build links C++ statically. Only an ELF import of `libc++_shared.so` triggers inclusion of a stripped, ABI-checked copy. The client keeps upstream's protocol version and discovery identifier. The APK uses Android NativeActivity without a Java application or DEX.
- First use populates a private Cargo cache, the selected Khronos Android loader, and the official Rust 1.88.0 ARM64 Android standard library if missing. Both non-Cargo downloads use pinned SHA-256 checks. The script leaves the global Rust toolchain and SDK unchanged. It never calls SDK Manager, accepts licenses, runs ADB, detects headsets, installs an APK or uploads anything.

## OpenXR loader and 16 KiB pages

The default is the official [Khronos 1.1.48 release](https://github.com/KhronosGroup/OpenXR-SDK-Source/releases/tag/release-1.1.48), which introduced Android 16 KiB builds. Its [release asset digest](https://github.com/KhronosGroup/OpenXR-SDK-Source/releases/expanded_assets/release-1.1.48) and [Maven Central checksum](https://repo.maven.apache.org/maven2/org/khronos/openxr/openxr_loader_for_android/1.1.48/openxr_loader_for_android-1.1.48.aar.sha256) both give SHA-256 `fcca3faa670dde96d9b06fb525d0261f56cd111e2db3898cb2dd61fe93c5455a`. [openxr_loader.py](openxr_loader.py) pins that AAR and the ARM64 ELF separately. The build verifies the JNI and Prefab copies match, checks the AAR's SDK minimum, permissions and service queries against the existing app, and packages only the ARM64 loader and its Apache 2.0 notice. The [Khronos POM](https://repo.maven.apache.org/maven2/org/khronos/openxr/openxr_loader_for_android/1.1.48/openxr_loader_for_android-1.1.48.pom) identifies the license. The AAR manifest is never merged into the app.

The pinned Rust bindings continue to request OpenXR 1.0.34. [Khronos loader code](https://github.com/KhronosGroup/OpenXR-SDK-Source/blob/release-1.1.48/src/loader/loader_core.cpp#L202-L214) accepts this API version. The ARM64 loader retains all 55 OpenXR exports of 1.0.34. Checks cover the four symbols loaded directly by the bindings, the Android initialization name requested via `xrGetInstanceProcAddr`, the SONAME and every strong import against API 26 system stubs, including symbol versions. Actual runtime discovery, extension availability and session creation still require a headset.

For a controlled fallback to [the legacy loader 1.0.34](https://github.com/KhronosGroup/OpenXR-SDK-Source/releases/tag/release-1.0.34), explicitly select it for both commands. The loader alone may then have 4 KiB alignment. The report records `elf_16k_aligned: false`. There is no automatic downgrade.

```powershell
python -B android/build_apk.py --source ../ALVR --work-dir ../quest-build --out ../quest-build/legacy-alpha1 --overlay apply_client.py --openxr-loader 1.0.34
python -B android/verify_apk.py ../quest-build/legacy-alpha1/PlumeVR-Quest-arm64.apk --work-dir ../quest-build --sdk "$env:ANDROID_HOME" --ndk "$env:ANDROID_NDK_HOME" --openxr-loader 1.0.34
```

## Signing and verification

The package is release-optimized and sets `android:debuggable=false`. A local **debug certificate** signs it using APK Signature Scheme v2 and v3. The test key is generated by JDK keytool and stored only in the private work directory under `signing/`, protected by current-user Windows DPAPI. The script passes its random passphrase via child-process environment variables. The temporary PKCS#12 file exists only during signing. Do not publish or share the work directory or signing state. A new work directory creates a different certificate. Preserve the same private test identity for in-place updates and increase `--version-code` when appropriate. The APK version name comes from the PlumeVR Cargo manifest.

The verifier runs apksigner and zipalign, reads the compiled manifest with aapt2, checks the ZIP inventory, then examines the extracted ELF headers and dynamic tables with llvm-readelf. The packager compares the final signed manifest's `versionName` to the root `Cargo.toml` package version, including prerelease suffixes such as `0.1.0-alpha.1`. The upstream protocol version remains `20.14.1`.

The verifier checks the raw signed APK and every decompressed file for local build paths and private-key markers. It permits only expected resources, the ARM64 libraries and license texts. The public certificate is part of the APK signing block. The private key, password, signing files and build logs stay outside the output. A combined build must contain the receiver and all three lobby language markers in its compiled native library.

The default verifier requires every ARM64 ELF `LOAD` segment to have at least 16 KiB alignment and congruent virtual address and file offset. It also checks that rounding the end of `GNU_RELRO` to a page boundary cannot protect following writable data, including the case of a dedicated RELRO segment described in the [Android page-size guide](https://developer.android.com/guide/practices/page-sizes). Compressed native libraries use `extractNativeLibs=true`. The separate `zipalign -c -P 16 4` check covers APK layout. Test on the intended headset OS before distribution. Packaging checks do not measure streaming performance or establish runtime compatibility.

## Permissions

The manifest keeps the upstream minimum API 26 and target API 32. Quest Pro eye/face permissions and other vendors' loaders and permissions are omitted. No camera, storage or location permission is declared.

| Permission group | Purpose and request site |
| --- | --- |
| `android.permission.INTERNET`, `ACCESS_NETWORK_STATE`, `ACCESS_WIFI_STATE` | Streamer discovery, connection and network state. |
| `android.permission.RECORD_AUDIO` | The pinned client calls `try_get_permission` on initialization in `alvr/client_core/src/lib.rs`, even before microphone streaming is enabled. |
| `android.permission.WAKE_LOCK`, `com.oculus.permission.WIFI_LOCK` | The upstream client requests a Wi-Fi lock in the same initialization path. |
| `org.khronos.openxr.permission.OPENXR`, `OPENXR_SYSTEM` | OpenXR runtime discovery and interaction. The manifest also declares the runtime broker and service queries. |
| `com.oculus.permission.HAND_TRACKING`, `BODY_TRACKING` | Optional Quest tracking. The body request depends on the active tracking settings in `alvr/client_openxr/src/interaction.rs`. |

## Chinese, Japanese and English lobby

The [headset UI overlay](../headset-ui/README.md) uses the first Android system locale. `zh` selects Simplified Chinese, `ja` selects Japanese and other languages select English. The PC panel has its own language setting.

1. The core creates connection and error messages in `alvr/client_core/src/connection.rs`. Keep their status lines, hostname/IP envelope and the wire discovery name intact. Edit translated labels and prompts in [plume_hud.rs](../headset-ui/plume_hud.rs).
2. `ClientCoreEvent::UpdateHudMessage` reaches `alvr/client_openxr/src/lib.rs`. The overlay coalesces notices and defers presentation while a stream is active. The lobby resumes drawing after a disconnect.
3. [plume_android.rs](../headset-ui/plume_android.rs) uses Android system fonts for measurement and rasterization. The graphics overlay uploads the RGBA result to the existing 1024-square texture. The bundled Ubuntu font provides an English fallback on JNI failure. Verify line wrapping, glyph availability and clipping in both eyes on hardware.
4. The launcher label lives in `android/res/values/strings.xml`. The Android permission dialog uses OS-provided text. OpenXR's application name lives in `client_openxr/src/lib.rs`, and its action-set display name is in `client_openxr/src/interaction.rs`.

## Release notes

This is an independent PlumeVR test build. Keep the upstream and component notices in `assets/licenses/`, including the Ubuntu font, Khronos loader, NDK and Rust packages. Original PlumeVR code uses the repository MIT license. Third-party components retain their own terms. The Ubuntu Font Licence and CC0 texts here are sourced from the `epaint_default_fonts 0.31.1` and `constant_time_eq 0.3.1` source archives. Before public distribution review the included licenses, availability of corresponding sources for MPL components, permissions, SDK level, target device compatibility and production signing. The supplied tool handles local debug signing only.
