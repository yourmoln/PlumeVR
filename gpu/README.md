# PlumeVR Windows GPU overlay

The default encoder path still copies the final image. A separate **opt-in** for 8-bit SDR NVENC removes the last application-owned input texture and the per-frame D3D11 copy when the encoder can safely consume the final render target. The overlay never changes the requested resolution, shaders, codec, color settings, bitrate, frame rate, preset, multipass choice or queue length to qualify.

## Install in a build

Use Python 3.11+ from the PlumeVR repository root. The input must be an **unpacked disposable** [ALVR v20.14.1](https://github.com/alvr-org/ALVR/tree/a9f6542fa507a841f40ab4f3fcb531427cd02550) tree. Do not use a checkout, an installed driver or a partial prior build.

```powershell
python -B gpu/apply.py ../scratch/alvr-source
```

The Python entry point is `from gpu import apply as graphics` followed by `graphics.apply(root)`. Run it once. The PC coordinator can invoke it after `control/backports.py` and before the telemetry overlay. If the coordinator already invokes it, use the coordinator alone. The overlay checks the workspace version and the pinned Windows inputs after normalizing line endings. It rejects source drift, a repeat application, pre-existing companion files and a Git root before staging writes. Discard the disposable tree on an I/O failure.

Only the Windows C++ subtree changes. The two companion files are included from `VideoEncoderNVENC.cpp`. The runtime needs no additional crate or DLL. Build from the transformed tree as described in [the runtime instructions](../runtime/README.md). Upstream and SDK materials retain their own licenses. This directory supplies the incremental edits and test sources.

## Select the path

Leave `plume-direct-nvenc.flag` **absent by default**. To opt in, place a regular file with that exact name next to `driver.vrdrivermanifest` in the selected driver root. The panel writes a small JSON boolean. An empty file also works because presence controls this switch. Remove the file to opt out. The check runs at NVENC initialization. Restart the driver to change modes. A headset reconnect can reuse the existing encoder.

The driver uses the absolute UTF-8 root provided by Rust, converts it through `std::filesystem::u8path` and checks the file with the wide Windows API. It ignores missing or relative roots, lookup errors, directories and reparse points. It never consults the working directory. The overlay creates no flag. In a build with the host telemetry overlay, `Direct` and `Copy` describe the initialized encoder, while `Unknown` covers shutdown or no active NVENC encoder.

### Conditions for direct input

- H.264 P1 or HEVC P3, low-latency tuning, CBR, disabled or quarter-resolution multipass. No forced software encoding, HDR, 10-bit, weighted prediction, intra refresh or explicit rate-control override.
- The effective NVENC configuration must have asynchronous completion, picture type decision, one input slot, zero output delay, frameIntervalP of one, no lookahead, fixed dimensions and repeated sequence headers. The existing ALVR wrapper computes this single slot for the tested profiles. The overlay never shrinks an existing ring.
- One private D3D11 default-usage R8G8B8A8_UNORM_SRGB texture on the encoder device. Its size must match the final encoded dimensions, including FFR if active. It has the original SRV and RTV bindings, one mip, one array slice, one sample and no CPU access or shared-resource flags. Each map must report ABGR. No SteamVR swap texture is registered.

### Ownership and recovery

The render helpers return owning WRL smart pointers. Input views and shared-cache entries retain their own references. Frame completion and early exits clear PS slots 0–1 and OM render targets. The driver still honors the compositor mutex, rendering flush and encoder completion event. The shared handle and borrowed getter pointers stay with their original owners.

The direct encoder takes one additional COM reference. Only after successful registration does it transfer that reference to the wrapper slot, which unregisters before releasing. The stock allocation path also transfers each texture only after successful registration. The direct path does not allocate a standby copy texture.

Dynamic updates are read once per frame. Both the current frame rate and bitrate are cached before reconfiguration. The first direct frame and the first usable frame after recovery request an IDR in NVENC and carry the same IDR flag through the NAL parser. Existing loss requests still work.

| Situation | Result |
| --- | --- |
| Missing flag or unsupported settings | Original copy path |
| Direct registration, event setup, pre-submit mapping or reconfiguration fails | Release the direct session, open a copy session with the latest rate and retry the same compatible input once |
| A different input arrives | Fall back. Skip an incompatible frame and keep the IDR request pending |
| NVENC already accepted the input | Discard partial output without replay. Force IDR on the next valid frame |
| Device removed or copy recovery also fails | Log the failure and stop submitting on that encoder. Recreate the driver after the underlying fault is resolved |

Recovery stays on the copy path until the next encoder initialization. Completion waits on the direct path are bounded to two seconds per wait. A consumed completion event is tracked so that teardown cannot relock the same completed bitstream after an unmap failure. The timeout is not a time limit on a malfunctioning vendor driver. The [NVENC guide](https://docs.nvidia.com/video-technologies/video-codec-sdk/13.0/nvenc-video-encoder-api-prog-guide/index.html) describes the external-resource lifetime and broader asynchronous buffering recommendations. This narrow path depends on ALVR's serial single-slot behavior.

## Reproduce

Use the pinned ALVR checkout and its OpenVR submodule at `4c85abcb7f7f1f02adaf3812018c99fc593bc341`. The runner uses committed Git archives, temporary directories outside both repositories and no network. It never invokes the driver factory, starts SteamVR, reads a real session, changes scheduling priority or contacts a headset. Temporary build products and captures are removed on exit.

```powershell
python -B gpu/tests/sizes.py
python -B gpu/tests/check.py --source ../ALVR --work-dir ../gpu-review/check
python -B gpu/tests/check.py --work-dir ../gpu-review/check --compile
python -B gpu/tests/check.py --work-dir ../gpu-review/check --gpu --integrated
python -B gpu/tests/check.py --work-dir ../gpu-review/check --surfaces
```

The last three commands use x64 MSVC and a Windows SDK. Run from x64 Developer PowerShell, or append `--sdk ../tools` when the local SDK parent already contains unpacked `microsoft.windows.sdk.cpp/c/Include` and `microsoft.windows.sdk.cpp.x64/c` directories. The latter option locates installed MSVC using vswhere. Only `--gpu` and `--surfaces` use GPU hardware. They deliberately select an RTX 3080 and sample process-local DXGI usage with a 128 MiB stop threshold. Sampling cannot establish an instantaneous peak.

- The default check tests both backport orders, CRLF inputs and rejection without edits. `--compile` also compiles 14 native translation units and runs file and configuration guards. `--integrated` runs the PC coordinator on another clean tree and uses that result for the native tests. Omit it for an independent GPU overlay plus backports.
- `--gpu` builds the real renderer, FFR, NVENC wrapper and encoder, scheduler and NAL parser. A test-only copy omits the renderer's priority request. Local callbacks replace the network, logger and Rust host. The unmodified product translation units also compile separately. The executable compares stock, patched copy and direct output including configuration NALs, video bytes, timestamps and IDR flags. It checks actual IDR NAL types. The telemetry callback is checked when present. The C++ harness runs without a headset.
- A separate executable inserts failures only in a temporary copy of the encoder wrapper. It exercises ineligible settings, async event registration, texture registration, initial and later mapping, a failure after an earlier rate change, unexpected mapped format, reconfiguration failure, failure after first and later submissions, unexpected input delay, changed or incompatible surfaces, rejected settings, bitstream lock and unmap failures. It checks the number of submissions, effective bitrate and frame rate, fallback mode, recovered IDRs and absence of duplicate output.
- `--surfaces` runs the independent WRL lifetime and timestamp probe with no ALVR dependency. Each copy case uses a separate process, one warmup, nine GPU timestamp pairs and a disjoint check. The timestamps cover only the D3D11 copy.

## Observations and limits

The [four-profile comparison](tests/scale) measures DXGI process memory while rendering synthetic stereo frames through FFR and NVENC. It builds without using the GPU by default. Hardware runs require an explicit request and an RTX 3080 with sufficient headroom. Use the [measurements](../docs/MEASUREMENTS.md#nvenc-input-and-process-local-vram) and [CSV](../docs/data/nvenc.csv) to compare paths within a profile. The 96-frame runs saved 6.375 MiB on Lite, 8.500 MiB on Balanced and 11.250 MiB on both New session and Quality. Capture bytes matched within each profile. The longer default H.264 test identified substantial allocation after frame eight, so use the final 64 frames for the later memory comparison.

One Windows x64 run used an RTX 3080 10 GiB, driver 617.14, MSVC 14.44 and Windows SDK 10.0.26100.0. The hardware probe used the pinned NVENC 12.0 API header. The stock capture matched the patched copy and direct captures for **80 synthetic frames**. Ten cases each had eight frames, with H.264 P1 and HEVC P3, single and quarter-resolution passes, FFR off and on, plus two HEVC cases with color correction. The renderer produced 320×192 directly or 384×192 from a 640×384 composition. Requests changed rates on frames 0, 2 and 5, and requested another IDR on frame 4. All 16 recovery or eligibility cases passed. The comparison included the host C++ mode callback using a local stub. The full Rust driver, concurrent compositor scheduling, real headset behavior, other drivers and sustained latency remain untested.

The combined run's temporary capture SHA-256 was `45b0b90cecae92fc59b0fd8e764c6fb5a26c65af266d3b2796808f879d12547f`. Compare runs on the same hardware and driver. This digest is informational.

For the [square-eye fixture](../profiles/tools/verify.rs) and [template FFR settings](../profiles/session-v20.14.1.json), the eliminated texture payload is `4 × encoded width × encoded height` bytes. The copy would logically read and write this payload once per frame.

| Profile | Stereo after FFR | Removed MiB with FFR | Removed MiB without FFR |
| --- | --- | ---: | ---: |
| Lite | 1856×800 | 5.66 | 18.00 |
| Balanced | 2176×960 | 7.97 | 26.28 |
| Quality | 2560×1120 | 10.94 | 35.07 |

The table above estimates logical texture sizes. Actual view aspect ratio, driver allocations, sharing, caching and compression affect memory use. The lifetime fixes shorten ownership and have no guaranteed steady-state VRAM savings.

In the separate timestamp probe, median copy times at 2176×960, 2560×1120 and 3712×1856 were 26.592, 35.712 and 81.504 microseconds respectively. There were outliers over 1 ms. The largest sampled process-local usage in that probe was 65,409,024 bytes. These timings cover the copy operation alone.
