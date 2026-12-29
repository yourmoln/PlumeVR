# PlumeVR video profiles

`stream-profiles` edits ALVR v20.14.1 session JSON in memory. Its only direct dependencies are `anyhow` and `serde_json`. The Windows host handles storage, device capabilities, connection state and delivery.

## Preserve the current image

For an existing session, keep the original JSON and skip `apply` and `SetValues` until the user explicitly chooses a preset. For a new session, `default_session()` returns the untouched official Windows release default. It has no devices, automatic trust is off, untrusted HTTP is off, and game audio and controllers are enabled.

| Choice | Codec | Width per eye | Preferred rate | Video bitrate | NVENC | Change from stock width |
| --- | --- | ---: | ---: | --- | --- | --- |
| New ALVR session | H.264 | 2144 px | 72 Hz | 30 Mbps fixed | P1, quarter-resolution multipass | None |
| Lite | H.264 | 1536 px | 72 Hz | Up to 40 Mbps | P1, single pass | 28.4% lower |
| Balanced | HEVC | 1856 px | 90 Hz | Up to 65 Mbps | P3, single pass | 13.4% lower |
| Quality | HEVC | 2144 px | 90 Hz | Up to 100 Mbps | P3, quarter-resolution multipass | None |

Lite is the compatibility choice. Balanced targets Quest 3 and 3S with an RTX 3080. Quality keeps the stock width and changes encoding, bitrate and refresh rate. All three can change the displayed image. These are tuning targets, with no guarantee of sustained frame rate or identical picture quality.

## Integration

Build the proposed edit from a recent full session. Skip delivery if the diff is empty. A single `SetValues` request carries all changed scalar leaves.

```rust
use anyhow::Result;
use serde_json::{json, Value};
use stream_profiles::{apply, changes, Preset, Tuning};

fn selected_profile(current: &Value) -> Result<Option<Value>> {
    let mut proposed = current.clone();
    let mut tuning = Tuning::new(Preset::Balanced);
    tuning.mbps = Some(70);
    apply(&mut proposed, tuning)?;
    let pairs = changes(current, &proposed)?;
    Ok((!pairs.is_empty()).then(|| json!({ "SetValues": pairs })))
}
```

- `apply` checks the version, edited paths and overrides before modifying any field. `changes` compares only the same allowlist under `session_settings.video`. Each path uses ALVR's externally tagged `Name` segments. Edits do not rewrite `openvr_config`, client connections, trust policy, audio, controls, color correction, foveation or inactive height and scale values.
- Both the stream and emulated headset use absolute per-eye widths with automatic height. The ALVR session controls accept 32–8192 px, 60–120 Hz and 1–1000 Mbps. These are schema limits. Real encoders and headsets can have tighter limits. ALVR rounds negotiated dimensions down to multiples of 32, derives height from the reported aspect ratio and selects the nearest advertised refresh rate. Resolution, encoder and refresh changes may require the driver to restart.
- The adaptive mode enables `max_throughput_mbps`. ALVR applies its minimum after its maximum. A minimum at or above the selected cap is disabled, preserving its stored number. Compatible lower bounds, latency limiters, the unused constant bitrate and network settings are retained. The cap controls ALVR's requested video bitrate. Short bursts, audio and protocol overhead can raise measured link traffic.
- The presets clear forced software encoding and select encoder CBR with NVENC LowLatency. The AMF preset is Speed for Lite and Balanced otherwise. NVENC refresh, rate-control, maximum and average bitrate overrides return to `-1` so negotiated rates and adaptive targets can take effect. Existing forced 10-bit encoding causes an H.264 request to fail before any writes. HEVC preserves that setting.
- No preset chooses AV1. Explicit `Codec::Av1` maps to `AV1` for hosts with a suitable encoder. Disable that choice on RTX 3080. The stock APK advertises AV1 decoding on Quest 3 and 3S, which says nothing about the PC encoder. The ALVR client capability fallback from AV1 to HEVC cannot detect this host limitation. The library never silently substitutes codecs.

## Reproduce offline

The template in [session-v20.14.1.json](session-v20.14.1.json) is the pretty-printed result of `alvr_session::SessionConfig::default()` plus a final LF. The release build matters because debug assertions change automatic trust and logging. No installed session is read. The ALVR reference license is in [ALVR-LICENSE](ALVR-LICENSE).

Use Windows x64, Rust 1.88, the MSVC SDK and a populated Cargo cache. The standard layout has sibling directories `stream-host`, `ALVR` and disposable `profile-dev`. The verifier checks ALVR commit `a9f6542fa507a841f40ab4f3fcb531427cd02550` with its OpenVR submodule. It materializes [the verification manifest](tools/official.toml) and a copy of the upstream lockfile under `profile-dev`. The application never links these verification dependencies.

From `stream-host` in the configured PowerShell environment, run

```powershell
cargo test --offline --locked --manifest-path ./profiles/Cargo.toml --target-dir ../profile-dev/target --jobs 2
& ./profiles/tools/check.ps1
```

To regenerate the snapshot from that same release build and check it again, run

```powershell
& ./profiles/tools/check.ps1 -Regenerate
& ./profiles/tools/check.ps1
```

[The verifier](tools/verify.rs) round-trips official sessions, decodes the actual `ServerRequest::SetValues` payload, applies it through an in-memory `ServerSessionManager` and checks the effective settings and stock stream-config packet decoder. Synthetic fast and congested samples exercise the original ALVR bitrate manager. These tests run without SteamVR, networking or a headset. Hardware encoding, image quality, latency and actual headset negotiation still need device testing.
