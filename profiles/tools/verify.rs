//! Offline compatibility checks against the exact ALVR release. Never start a server.
use alvr_common::glam::UVec2;
use alvr_packets::{
    decode_stream_config, encode_stream_config, NegotiatedStreamingConfig, PathSegment,
    ServerRequest,
};
use alvr_server_io::ServerSessionManager;
use alvr_session::{
    settings_schema::Switch, BitrateMode, CodecType, EncoderQualityPreset,
    EncoderQualityPresetNvidia, FrameSize, NvencMultiPass, NvencTuningPreset, RateControlMode,
    SessionConfig, VideoConfig,
};
use anyhow::{bail, ensure, Context, Result};
use serde_json::{json, Value};
use std::{collections::HashSet, time::Duration};
use stream_profiles::{apply, changes, default_session, Codec, Preset, Tuning};

// The upstream module is private. Compile it verbatim for the synthetic rate
// test without building the rest of the server or loading SteamVR.
mod bitrate {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ALVR/alvr/server_core/src/bitrate.rs"
    ));
}

#[derive(Clone, Copy)]
struct Expected {
    codec: CodecType,
    width: u32,
    hz: u32,
    cap: u64,
}

fn check_settings(video: &VideoConfig, preset: Preset, expected: Expected) -> Result<()> {
    ensure!(video.preferred_codec == expected.codec);
    ensure!(video.preferred_fps == expected.hz as f32);
    for size in [
        &video.transcoding_view_resolution,
        &video.emulated_headset_view_resolution,
    ] {
        ensure!(
            matches!(size, FrameSize::Absolute {width, height: None} if *width == expected.width)
        );
    }
    let BitrateMode::Adaptive {
        max_throughput_mbps,
        min_throughput_mbps,
        ..
    } = &video.bitrate.mode
    else {
        bail!("expected adaptive bitrate")
    };
    ensure!(matches!(max_throughput_mbps, Switch::Enabled(cap) if *cap == expected.cap));
    ensure!(matches!(min_throughput_mbps, Switch::Disabled));
    let enc = &video.encoder_config;
    ensure!(!enc.software.force_software_encoding);
    ensure!(enc.rate_control_mode == RateControlMode::Cbr);
    let nv = &enc.nvenc;
    ensure!(nv.tuning_preset == NvencTuningPreset::LowLatency);
    ensure!(
        [
            nv.refresh_rate,
            nv.rate_control_mode,
            nv.rc_average_bitrate,
            nv.rc_max_bitrate
        ] == [-1; 4]
    );
    let (amf, quality, pass) = match preset {
        Preset::Lite => (
            EncoderQualityPreset::Speed,
            EncoderQualityPresetNvidia::P1,
            NvencMultiPass::Disabled,
        ),
        Preset::Balanced => (
            EncoderQualityPreset::Balanced,
            EncoderQualityPresetNvidia::P3,
            NvencMultiPass::Disabled,
        ),
        Preset::Quality => (
            EncoderQualityPreset::Balanced,
            EncoderQualityPresetNvidia::P3,
            NvencMultiPass::QuarterResolution,
        ),
    };
    ensure!(enc.quality_preset == amf && nv.quality_preset == quality && nv.multi_pass == pass);
    Ok(())
}

fn check_bitrate(video: &VideoConfig, cap: u64) -> Result<()> {
    let limit_bps = cap as f32 * 1e6;
    let config = &video.bitrate;
    for (bytes, network_ms, saturated) in [(2_000_000, 1, true), (1024, 50, false)] {
        let mut manager = bitrate::BitrateManager::new(config.history_size, video.preferred_fps);
        for frame in 0..config.history_size {
            let ts = Duration::from_millis(frame as u64);
            manager.report_frame_present(&config.adapt_to_framerate);
            manager.report_frame_encoded(ts, Duration::from_millis(1), bytes);
            manager.report_frame_latencies(
                &config.mode,
                ts,
                Duration::from_millis(network_ms),
                Duration::from_millis(2),
            );
        }
        let (params, stats) = manager
            .get_encoder_params(config)
            .context("no rate sample")?;
        ensure!(stats.manual_max_throughput_bps == Some(limit_bps));
        ensure!(params.framerate > 0.0 && params.bitrate_bps == stats.requested_bitrate_bps);
        ensure!(params.bitrate_bps > 0.0 && params.bitrate_bps <= limit_bps);
        ensure!((params.bitrate_bps == limit_bps) == saturated);
    }
    Ok(())
}

// Compare as JSON text on the wire, including ALVR's usual f32 formatting.
fn as_json(session: &SessionConfig) -> Result<Value> {
    Ok(serde_json::from_str(&serde_json::to_string(session)?)?)
}

fn check_case(before: &Value, tuning: Tuning, expected: Expected) -> Result<usize> {
    let mut after = before.clone();
    apply(&mut after, tuning)?;
    let typed: SessionConfig = serde_json::from_value(after.clone())?;
    ensure!(as_json(&typed)? == after);
    check_settings(&typed.to_settings().video, tuning.preset, expected)?;

    let request = json!({ "SetValues": changes(before, &after)? });
    let parsed: ServerRequest = serde_json::from_value(request.clone())?;
    ensure!(serde_json::to_value(&parsed)? == request);
    let ServerRequest::SetValues(pairs) = parsed else {
        bail!("expected SetValues")
    };
    let count = pairs.len();
    let mut paths = HashSet::new();
    for pair in &pairs {
        let mut path = String::new();
        for segment in &pair.path {
            let PathSegment::Name(name) = segment else {
                bail!("unexpected index")
            };
            path.push('/');
            path.push_str(name);
        }
        ensure!(path.starts_with("/session_settings/video/"));
        ensure!(!pair.value.is_object() && !pair.value.is_array() && !pair.value.is_null());
        ensure!(before.pointer(&path).context("missing source path")? != &pair.value);
        ensure!(after.pointer(&path) == Some(&pair.value));
        ensure!(paths.insert(path), "duplicate SetValues path");
    }

    let mut server = ServerSessionManager::new(None);
    *server.session_mut() = serde_json::from_value(before.clone())?;
    server.set_values(pairs)?;
    ensure!(as_json(server.session())? == after);
    check_settings(&server.settings().video, tuning.preset, expected)?;
    check_bitrate(&server.settings().video, expected.cap)?;

    // Synthetic negotiation inputs only. Use the same stream-config encoder
    // and decoder as the server and stock client, with no sockets or devices.
    let packet = encode_stream_config(
        server.session(),
        &NegotiatedStreamingConfig {
            view_resolution: UVec2::new(expected.width, expected.width),
            refresh_rate_hint: expected.hz as f32,
            game_audio_sample_rate: 48000,
            enable_foveated_encoding: true,
            use_multimodal_protocol: false,
            use_full_range: true,
            encoding_gamma: 1.0,
            enable_hdr: false,
            wired: false,
        },
    )?;
    let client = decode_stream_config(&packet)?;
    ensure!(client.server_version.to_string() == "20.14.1");
    check_settings(&client.settings.video, tuning.preset, expected)?;
    ensure!(serde_json::to_value(client.settings)? == serde_json::to_value(server.settings())?);
    Ok(count)
}

fn customized_session() -> Value {
    let mut session = default_session();
    session["client_connections"]["test.invalid"] = json!({
        "display_name": "Synthetic", "current_ip": null, "manual_ips": [],
        "trusted": true, "connection_state": "Disconnected"
    });
    let settings = &mut session["session_settings"];
    settings["audio"]["game_audio"]["enabled"] = json!(false);
    settings["headset"]["controllers"]["enabled"] = json!(false);
    let video = &mut settings["video"];
    for key in [
        "transcoding_view_resolution",
        "emulated_headset_view_resolution",
    ] {
        video[key]["variant"] = json!("Scale");
        video[key]["Absolute"]["height"]["set"] = json!(true);
    }
    video["bitrate"]["mode"]["Adaptive"]["min_throughput_mbps"] =
        json!({"enabled": true, "content": 95});
    let enc = &mut video["encoder_config"];
    enc["software"]["force_software_encoding"] = json!(true);
    enc["rate_control_mode"]["variant"] = json!("Vbr");
    enc["nvenc"]["tuning_preset"]["variant"] = json!("HighQuality");
    enc["nvenc"]["refresh_rate"] = json!(60);
    enc["nvenc"]["rate_control_mode"] = json!(1);
    enc["nvenc"]["rc_max_bitrate"] = json!(150_000_000);
    enc["nvenc"]["rc_average_bitrate"] = json!(115_000_000);
    session
}

fn main() -> Result<()> {
    ensure!(
        cfg!(all(windows, not(debug_assertions))),
        "Use a Windows release build"
    );
    let clean = default_session();
    ensure!(clean == as_json(&SessionConfig::default())?);
    let original: SessionConfig = serde_json::from_value(clean.clone())?;
    ensure!(as_json(&original)? == clean);
    let defaults = original.to_settings();
    ensure!(matches!(
        defaults.video.bitrate.mode,
        BitrateMode::ConstantMbps(30)
    ));
    ensure!(defaults.audio.game_audio.enabled() && defaults.headset.controllers.enabled());
    for (preset, codec, width, hz, cap) in [
        (Preset::Lite, CodecType::H264, 1536, 72, 40),
        (Preset::Balanced, CodecType::Hevc, 1856, 90, 65),
        (Preset::Quality, CodecType::Hevc, 2144, 90, 100),
    ] {
        let count = check_case(
            &clean,
            Tuning::new(preset),
            Expected {
                codec,
                width,
                hz,
                cap,
            },
        )?;
        println!(
            "{preset:?}: {codec:?}, {width} px/eye, {hz} Hz, <= {cap} Mbps, {count} changed paths"
        );
    }
    let custom = Tuning {
        preset: Preset::Balanced,
        codec: Some(Codec::Av1),
        width: Some(2016),
        hz: Some(120),
        mbps: Some(77),
    };
    let count = check_case(
        &customized_session(),
        custom,
        Expected {
            codec: CodecType::AV1,
            width: 2016,
            hz: 120,
            cap: 77,
        },
    )?;
    println!("Custom AV1 (protocol only): {count} changed paths");
    println!("Passed release snapshot, typed session, SetValues replay, bitrate and client packet checks");
    Ok(())
}
