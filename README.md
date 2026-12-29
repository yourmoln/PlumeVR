<p align="center"><img src="assets/plume.png" alt="" width="88"></p>

<h1 align="center">PlumeVR</h1>

<p align="center">Wireless PC VR for Windows and SteamVR · Quest 3 and 3S</p>

<p align="center"><a href="docs/zh-CN.md">简体中文</a>　·　<a href="docs/ja-JP.md">日本語</a>　·　<a href="docs/BUILD.md">Build from source</a>　·　<a href="docs/MEASUREMENTS.md">Measurements</a></p>

![PlumeVR panel with a paper plane over a mountain lake](docs/images/en-overview.png)

*The preview uses synthetic headset readings. Run the preview command in the [build guide](docs/BUILD.md) to reproduce it.*

**0.1.0-alpha.1 · source preview.** The Windows driver, controller and optional Android client build locally. A headset session over Wi-Fi still needs validation. This repository publishes source only.

## What runs during a game

The SteamVR driver owns tracking, audio, encoding and video transport. Open the independent Rust panel to register the driver, pair a headset or check performance. Close it to release the whole panel process while your game continues.

- **A small native panel.** Win32 handles events. Tiny-skia draws directly into the Windows bitmap. System fonts provide English, Simplified Chinese and Japanese. Settings follow the Windows display language by default and fall back to English. Minimizing pauses polling.
- **Keep the original picture.** The default leaves video settings alone. Optional [profiles](profiles) change the encoder, resolution, rate and bitrate explicitly. Original restores the managed fields from before the first change.
- **Less work per packet.** The Windows sender probes UDP segmentation and falls back to individual packets. The optional Android client reuses fragment tracking and bounds reassembly. The ALVR v20.14.1 wire format is retained.
- **Bounded feedback history.** The driver keeps at most 4,096 unmatched frame sizes during a loss of latency feedback. A late report for an expired record cannot discard newer measurements.
- **An experimental NVIDIA path.** Eligible SDR H.264 and HEVC sessions can try sharing the final texture with NVENC. Standard input is the default. The panel reports the active path so a fallback is visible.
- **Local measurements.** Save up to 90 samples from Performance. Reports include timing, packet loss, negotiated video parameters and active paths. Device names and IP addresses stay out of the report.

## Try it

1. [Build and verify the portable ZIP](docs/BUILD.md). Install SteamVR and run it once, then exit. Extract the ZIP into a writable local folder.
2. Open `PlumeVR.exe` and select **Register driver**. If another ALVR driver is registered, unregister it in its own application first. PlumeVR preserves unrelated registration entries.
3. Start SteamVR from the panel. Open the [ALVR v20.14.1 headset client](https://github.com/alvr-org/ALVR/releases/tag/v20.14.1) or the [optional PlumeVR Quest app](android) on the same trusted LAN. Run one headset app at a time.
4. Under **Headsets**, match the hostname on both displays before pairing. If discovery fails, use **Pair by IP** with the hostname and private IPv4 address displayed in the headset. When prompted, save your game and confirm a SteamVR restart.
5. Leave **Video → Original** selected for the first session. Try one change at a time. Under **Settings → Streaming options**, compare Auto and Individual UDP or try direct NVENC input with SteamVR stopped.

Before moving or removing the folder, exit SteamVR and choose **Settings → Unregister**. See [Quick start and troubleshooting](docs/QuickStart.txt) for all three languages.

## Command line

```powershell
.\plume.exe verify
.\plume.exe status
.\plume.exe record 60 > perf.json
.\plume.exe --help
```

`record` needs a live session. The status output can contain headset names and addresses. Keep status dumps, session files and logs private. The native control interface listens on IPv4 loopback. Discovery, tracking and video use the LAN. Use a trusted private network and keep the streaming ports off the public internet.

## Architecture and lineage

PlumeVR is an independent repository built with AI assistance. The panel, CLI, build tools and optimizations here use [ALVR v20.14.1](https://github.com/alvr-org/ALVR/tree/a9f6542fa507a841f40ab4f3fcb531427cd02550) as a pinned source dependency for the OpenVR provider, native encoders, protocol and OpenXR application. The build exports disposable trees and applies [selected upstream fixes](control/UPSTREAM.md) alongside the PlumeVR changes. The original checkout stays intact.

Start with [Windows runtime](runtime), [SteamVR registration](steamvr), [GPU](gpu), [sender](transport), [receiver](receive), [headset localization](headset-ui) or the [two-process compatibility tests](compat). For a useful bug report, include the build revision, GPU and driver, headset OS, network, video settings, active paths and a short reproduction. Report problems here. Respect [ALVR's contribution and AI rules](https://github.com/alvr-org/ALVR/blob/main/CONTRIBUTING.md#ai-policy) in upstream spaces.

## License

Original PlumeVR code is available under the [MIT license](LICENSE). [ALVR's notices](profiles/ALVR-LICENSE) and other component licenses apply to their respective code. The build collects notices for the exact packages it uses. See [third-party components](THIRD_PARTY.md).
