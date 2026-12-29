# Build PlumeVR for Windows

PlumeVR builds the driver and the desktop panel separately. For the optional Android app see [the Quest build](../android/README.md). A compatible ALVR v20.14.1 headset client can be used first.

## Environment

Use a short path on a local drive, an x64 Visual Studio developer shell, 64-bit Python 3.11 or newer, Git, the Windows SDK including `rc.exe` and C++ headers, the MSVC x64 toolset with redistributable files, and Rust for `x86_64-pc-windows-msvc`. The tested Windows toolchain is Rust 1.88.0, Python 3.12, MSVC 14.44 and SDK 10.0.26100.0. Cargo uses pinned dependency versions. A first build needs network access to download dependencies. No npm, WebView or service installation is required.

## Prepare the two repositories

```powershell
git clone https://github.com/yourmoln/PlumeVR.git
git clone --branch v20.14.1 --depth 1 https://github.com/alvr-org/ALVR.git
git -C ALVR submodule update --init --depth 1 openvr
Set-Location PlumeVR
git -C ../ALVR rev-parse HEAD
git -C ../ALVR/openvr rev-parse HEAD
```

The expected commits are `a9f6542fa507a841f40ab4f3fcb531427cd02550` and `4c85abcb7f7f1f02adaf3812018c99fc593bc341`. Use trusted checkouts. The builder exports committed upstream files into a private temporary tree. All overlays operate on that copy. The generated tree is discarded after compilation.

## Build and check a portable package

Run from the repository root. Use a new output directory and ZIP name each time. Only use `--load` and the package tests on your own trusted build.

```powershell
python -B runtime/build_driver.py --source ../ALVR --work-dir ../plume-build/driver --out ../plume-build/runtime --overlay apply.py --load
python -B tests/runtime_session.py ../plume-build/runtime --work-dir ../plume-build/checks
python -B package_windows.py --runtime ../plume-build/runtime --work-dir ../plume-build/panel --out ../plume-build/PlumeVR.zip --load
python -B tests/windows_package.py ../plume-build/PlumeVR.zip --work-dir ../plume-build/checks
python -B tests/controller.py ../plume-build/runtime --work-dir ../plume-build/checks
```

The driver build can obtain a pinned libclang build from PyPI. See [runtime requirements and options](../runtime/README.md) for using a local DLL and for locating Visual C++ redistributables. Add `--offline` to the two build commands with populated caches. The session test loads the compiled driver in a child process and exercises temporary settings, pairing and write errors. The ZIP test extracts a fresh temporary copy, uses the real CLI and a hidden Win32 window and verifies checksums and intentionally damaged copies. Neither test registers a driver or launches SteamVR. Close SteamVR first to include the offline profile and data path tests.

Only the complete ZIP is portable. Extract it to a stable writable directory before registering the driver. Read [QuickStart.txt](QuickStart.txt). Keep the executable names and folder structure intact. The CLI and panel built by `package_windows.py` are tied to the exact runtime manifest at compile time. Checksums help detect damage or mixed files. These development builds have no publisher signature.

The controller integration test expects the panel dependencies in the Cargo cache and a fresh runtime directory. It substitutes the SteamVR process, URL launcher and configuration location in a private copy. It exercises actual registration code against temporary files, checks that a locked third-party manifest prevents a disruptive restart, and exports metrics from a loopback driver fixture. Use `--report ../plume-build/fixture.json` to keep that synthetic report for testing the [offline viewer](compare.html).

## Work on the panel

```powershell
cargo fmt --check
cargo test --locked --all-targets --features preview
cargo clippy --locked --all-targets --features preview -- -D warnings
cargo test --manifest-path profiles/Cargo.toml --locked
cargo test --manifest-path steamvr/Cargo.toml --locked
cargo run --locked --release --features preview --bin plume -- preview ../plume-build/ui 1.0
```

The preview feature renders the production controls using synthetic device and performance data. It reports text that cannot fit at the requested scale. The package script leaves this development feature off. A plain `cargo build` produces a controller by itself. It needs the driver payload to stream.

## Where to make changes

| Area | Source | Tests |
| --- | --- | --- |
| Win32 window, CPU drawing and translations | [src](../src) | Desktop tests and preview command |
| Settings, profiles and backups | [profiles](../profiles) and [storage](../src/storage.rs) | Profile crate and Windows package tests |
| OpenVR paths and lifecycle | [steamvr](../steamvr), [boot](../boot) | Private registry fixtures and [restart tests](../compat) |
| Driver API and selected upstream work | [control](../control/UPSTREAM.md) | Control and session tests |
| PC video sender and client reassembly | [transport](../transport), [receive](../receive) | Module tests, A/B benchmarks and [loopback matrix](../compat) |
| Windows rendering and encoding | [gpu](../gpu) | Driver build and hardware-specific checks |
| Quest lobby and APK | [headset-ui](../headset-ui), [android](../android) | Layout fixtures, ARM64 build, APK verification |

The headset and the PC have independent application settings. When changing the protocol or base revision, check the stock and optimized client combinations on both UDP and TCP before attempting device tests.
