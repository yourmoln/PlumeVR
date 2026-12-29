use serde_json::{json, Value};
use std::collections::HashSet;
use stream_profiles::{apply, changes, default_session, Codec, Preset, Tuning};

const PRESETS: [Preset; 3] = [Preset::Lite, Preset::Balanced, Preset::Quality];
const VIDEO: &str = "/session_settings/video";

fn tuned(preset: Preset) -> Value {
    let mut session = default_session();
    apply(&mut session, Tuning::new(preset)).unwrap();
    session
}

#[test]
fn new_sessions_start_with_unmodified_release_settings() {
    let session = default_session();
    assert_eq!(session["server_version"], "20.14.1");
    assert_eq!(session["client_connections"], json!({}));
    let settings = &session["session_settings"];
    let connection = &settings["connection"];
    assert_eq!(
        connection["client_discovery"]["content"]["auto_trust_clients"],
        false
    );
    assert_eq!(connection["allow_untrusted_http"], false);
    assert_eq!(settings["extra"]["logging"]["log_to_disk"], false);
    assert_eq!(settings["audio"]["game_audio"]["enabled"], true);
    assert_eq!(settings["headset"]["controllers"]["enabled"], true);
    let video = &settings["video"];
    assert_eq!(video["preferred_codec"]["variant"], "H264");
    assert_eq!(video["preferred_fps"], 72.0);
    assert_eq!(
        video["transcoding_view_resolution"]["Absolute"]["width"],
        2144
    );
    assert_eq!(video["bitrate"]["mode"]["variant"], "ConstantMbps");
    assert_eq!(video["bitrate"]["mode"]["ConstantMbps"], 30);
    assert!(changes(&session, &default_session()).unwrap().is_empty());
}

#[test]
fn presets_set_explicit_adaptive_caps_and_both_eye_widths() {
    for (preset, codec, hz, width, mbps, nvenc, passes) in [
        (Preset::Lite, "H264", 72.0, 1536, 40, "P1", "Disabled"),
        (Preset::Balanced, "Hevc", 90.0, 1856, 65, "P3", "Disabled"),
        (
            Preset::Quality,
            "Hevc",
            90.0,
            2144,
            100,
            "P3",
            "QuarterResolution",
        ),
    ] {
        let session = tuned(preset);
        let v = session.pointer(VIDEO).unwrap();
        assert_eq!(v["preferred_codec"]["variant"], codec);
        assert_eq!(v["preferred_fps"], hz);
        for key in [
            "transcoding_view_resolution",
            "emulated_headset_view_resolution",
        ] {
            assert_eq!(v[key]["variant"], "Absolute");
            assert_eq!(v[key]["Absolute"]["width"], width);
            assert_eq!(v[key]["Absolute"]["height"]["set"], false);
        }
        assert_eq!(v["bitrate"]["mode"]["variant"], "Adaptive");
        assert_eq!(
            v["bitrate"]["mode"]["Adaptive"]["max_throughput_mbps"],
            json!({"enabled":true,"content":mbps})
        );
        assert_eq!(
            v["encoder_config"]["nvenc"]["quality_preset"]["variant"],
            nvenc
        );
        assert_eq!(
            v["encoder_config"]["nvenc"]["multi_pass"]["variant"],
            passes
        );
        assert_eq!(
            v["encoder_config"]["software"]["force_software_encoding"],
            false
        );
        assert_eq!(v["encoder_config"]["rate_control_mode"]["variant"], "Cbr");
    }
}

#[test]
fn custom_values_override_only_the_selected_parameters() {
    for (codec, wire) in [
        (Codec::H264, "H264"),
        (Codec::Hevc, "Hevc"),
        (Codec::Av1, "AV1"),
    ] {
        let mut session = default_session();
        let tuning = Tuning {
            preset: Preset::Lite,
            codec: Some(codec),
            mbps: Some(83),
            hz: Some(80),
            width: Some(2064),
        };
        apply(&mut session, tuning).unwrap();
        let v = session.pointer(VIDEO).unwrap();
        assert_eq!(v["preferred_codec"]["variant"], wire);
        assert_eq!(v["preferred_fps"], 80.0);
        assert_eq!(
            v["bitrate"]["mode"]["Adaptive"]["max_throughput_mbps"]["content"],
            83
        );
        assert_eq!(v["transcoding_view_resolution"]["Absolute"]["width"], 2064);
        assert_eq!(
            v["emulated_headset_view_resolution"]["Absolute"]["width"],
            2064
        );
        assert_eq!(
            v["encoder_config"]["nvenc"]["quality_preset"]["variant"],
            "P1"
        );
    }
    let before = tuned(Preset::Balanced);
    let mut after = before.clone();
    let mut tuning = Tuning::new(Preset::Balanced);
    tuning.mbps = Some(71);
    apply(&mut after, tuning).unwrap();
    assert_eq!(
        changes(&before, &after).unwrap(),
        vec![json!({
            "path": [{"Name":"session_settings"},{"Name":"video"},{"Name":"bitrate"},
                     {"Name":"mode"},{"Name":"Adaptive"},{"Name":"max_throughput_mbps"},{"Name":"content"}],
            "value": 71
        })]
    );
}

#[test]
fn all_profile_transitions_replay_exactly_and_are_idempotent() {
    for source in [
        default_session(),
        tuned(Preset::Lite),
        tuned(Preset::Balanced),
        tuned(Preset::Quality),
    ] {
        for target in PRESETS {
            let mut after = source.clone();
            apply(&mut after, Tuning::new(target)).unwrap();
            let mut replay = source.clone();
            let pairs = changes(&source, &after).unwrap();
            assert_eq!(pairs, changes(&source, &after).unwrap());
            let mut seen = HashSet::new();
            for pair in pairs {
                let mut pointer = String::new();
                for part in pair["path"].as_array().unwrap() {
                    pointer.push('/');
                    pointer.push_str(part["Name"].as_str().unwrap());
                }
                assert!(pointer.starts_with("/session_settings/video/"));
                let leaf = replay.pointer_mut(&pointer).unwrap();
                assert_ne!(*leaf, pair["value"]);
                assert!(seen.insert(pointer));
                *leaf = pair["value"].clone();
            }
            assert_eq!(replay, after);
            apply(&mut after, Tuning::new(target)).unwrap();
            assert_eq!(after, replay);
            assert!(changes(&replay, &after).unwrap().is_empty());
        }
    }
}

#[test]
fn pairing_audio_controls_and_unrelated_image_settings_survive() {
    let mut source = default_session();
    source["client_connections"]["test.invalid"] = json!({"trusted": true});
    source["openvr_config"]["refresh_rate"] = json!(120);
    let settings = &mut source["session_settings"];
    settings["connection"]["client_discovery"]["content"]["auto_trust_clients"] = json!(true);
    settings["audio"]["game_audio"]["enabled"] = json!(false);
    settings["headset"]["controllers"]["enabled"] = json!(false);
    let video = &mut settings["video"];
    video["adapter_index"] = json!(2);
    video["color_correction"]["enabled"] = json!(true);
    video["foveated_encoding"]["content"]["center_size_x"] = json!(0.66);
    video["bitrate"]["mode"]["ConstantMbps"] = json!(57);
    video["transcoding_view_resolution"]["Scale"] = json!(1.25);
    video["transcoding_view_resolution"]["Absolute"]["height"]["content"] = json!(2112);
    for preset in PRESETS {
        let mut actual = source.clone();
        apply(&mut actual, Tuning::new(preset)).unwrap();
        assert_eq!(
            changes(&source, &actual).unwrap(),
            changes(&default_session(), &tuned(preset)).unwrap()
        );
        assert!(changes(&tuned(preset), &actual).unwrap().is_empty());
        for key in ["client_connections", "openvr_config"] {
            assert_eq!(source[key], actual[key]);
        }
        for key in ["connection", "audio", "headset", "extra"] {
            assert_eq!(
                source["session_settings"][key],
                actual["session_settings"][key]
            );
        }
        for path in [
            "/adapter_index",
            "/color_correction",
            "/foveated_encoding",
            "/bitrate/mode/ConstantMbps",
            "/transcoding_view_resolution/Scale",
            "/transcoding_view_resolution/Absolute/height/content",
            "/mediacodec_extra_options",
        ] {
            assert_eq!(
                source.pointer(VIDEO).unwrap().pointer(path).unwrap(),
                actual.pointer(VIDEO).unwrap().pointer(path).unwrap()
            );
        }
    }
}

#[test]
fn minimum_cannot_override_the_cap() {
    let path = "/session_settings/video/bitrate/mode/Adaptive/min_throughput_mbps";
    for (floor, enabled) in [(5, true), (64, true), (65, false), (95, false)] {
        let mut session = default_session();
        *session.pointer_mut(path).unwrap() = json!({"enabled":true, "content":floor});
        apply(&mut session, Tuning::new(Preset::Balanced)).unwrap();
        assert_eq!(
            session.pointer(path).unwrap(),
            &json!({"enabled":enabled, "content":floor})
        );
    }
}

#[test]
fn incompatible_h264_does_not_silently_remove_forced_ten_bit_color() {
    let mut session = default_session();
    let encoder = &mut session["session_settings"]["video"]["encoder_config"];
    encoder["use_10bit"] = json!(true);
    encoder["server_overrides_use_10bit"] = json!(true);
    let original = session.clone();
    assert!(apply(&mut session, Tuning::new(Preset::Lite)).is_err());
    assert_eq!(session, original);
    apply(&mut session, Tuning::new(Preset::Balanced)).unwrap();
    let encoder = &session["session_settings"]["video"]["encoder_config"];
    assert_eq!(encoder["use_10bit"], true);
    assert_eq!(encoder["server_overrides_use_10bit"], true);
}

#[test]
fn absent_leaf_is_never_created_by_an_edit() {
    let mut session = default_session();
    session["session_settings"]["video"]["encoder_config"]["nvenc"]
        .as_object_mut()
        .unwrap()
        .remove("rc_average_bitrate");
    let original = session.clone();
    assert!(apply(&mut session, Tuning::new(Preset::Balanced)).is_err());
    assert_eq!(session, original);
    assert!(changes(&original, &default_session()).is_err());
}

#[test]
fn invalid_parameters_and_malformed_sessions_fail_before_any_mutation() {
    let clean = default_session();
    let base = Tuning::new(Preset::Quality);
    for tuning in [
        Tuning {
            mbps: Some(0),
            ..base
        },
        Tuning {
            mbps: Some(1001),
            ..base
        },
        Tuning {
            hz: Some(59),
            ..base
        },
        Tuning {
            hz: Some(121),
            ..base
        },
        Tuning {
            width: Some(31),
            ..base
        },
        Tuning {
            width: Some(8193),
            ..base
        },
    ] {
        let mut session = clean.clone();
        assert!(apply(&mut session, tuning).is_err());
        assert_eq!(session, clean);
    }
    for (path, bad) in [
        ("/server_version", json!("20.14.0")),
        (VIDEO, Value::Null),
        (
            "/session_settings/video/preferred_codec/variant",
            json!("HEVC"),
        ),
        (
            "/session_settings/video/encoder_config/nvenc/rc_average_bitrate",
            json!([]),
        ),
        (
            "/session_settings/video/bitrate/mode/Adaptive/min_throughput_mbps/content",
            json!(-1),
        ),
    ] {
        let mut session = clean.clone();
        *session.pointer_mut(path).unwrap() = bad;
        let original = session.clone();
        assert!(apply(&mut session, base).is_err());
        assert_eq!(session, original);
        assert!(changes(&session, &clean).is_err());
        assert!(changes(&clean, &session).is_err());
    }
}

#[test]
fn schema_endpoints_and_numeric_fps_equivalence() {
    for (mbps, hz, width) in [(1, 60, 32), (1000, 120, 8192)] {
        let mut session = default_session();
        apply(
            &mut session,
            Tuning {
                mbps: Some(mbps),
                hz: Some(hz),
                width: Some(width),
                ..Tuning::new(Preset::Lite)
            },
        )
        .unwrap();
    }
    let mut session = tuned(Preset::Lite);
    session["session_settings"]["video"]["preferred_fps"] = json!(72);
    let before = session.clone();
    apply(&mut session, Tuning::new(Preset::Lite)).unwrap();
    assert_eq!(session, before);
    assert!(changes(&before, &tuned(Preset::Lite)).unwrap().is_empty());
}
