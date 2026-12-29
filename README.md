# PlumeVR

Lightweight wireless PC VR streaming for Windows and SteamVR.

PlumeVR is an independent project for people who want to leave as much of their PC as possible to a VR game. The Windows control panel is separate from the SteamVR driver. The goal is to let players close the panel completely once a session is running.

**In development.** The first target is Windows x64 with the [ALVR v20.14.1 headset client](https://github.com/alvr-org/ALVR/releases/tag/v20.14.1). The first hardware target is Quest 3 and 3S. Device compatibility and performance need testing on real headsets.

## Design

- Native Rust control panel with Chinese, Japanese and English. System language detection falls back to English.
- Explicit headset pairing and a local-only control interface.
- Lightweight, balanced and quality profiles. Users can tune the stream for their GPU and network.
- A pinned [ALVR](https://github.com/alvr-org/ALVR/tree/v20.14.1) runtime dependency for the OpenVR driver, encoders and headset protocol. No custom APK required for the target protocol.

## Contributing

Measurements are most useful when they include the GPU, headset, codec, refresh rate, resolution and network setup. Please remove device identifiers and network addresses from logs before sharing. Report PlumeVR issues in this repository.

## License

Original PlumeVR code is available under the [MIT license](LICENSE). Upstream code and third-party components retain their respective licenses. PlumeVR is independent of the ALVR project.
