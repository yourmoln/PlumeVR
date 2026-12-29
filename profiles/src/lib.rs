//! Opt-in PlumeVR video profiles for ALVR 20.14.1.
//!
//! Keep the original session untouched for native image settings. Only call
//! [`apply`] after the user has selected a preset. No hardware probing or I/O.

use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Preset {
    /// H.264, 1536 pixels per eye, 72 Hz, up to 40 Mbps.
    Lite,
    /// HEVC, 1856 pixels per eye, 90 Hz, up to 65 Mbps.
    Balanced,
    /// HEVC, 2144 pixels per eye, 90 Hz, up to 100 Mbps.
    Quality,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Codec {
    H264,
    Hevc,
    /// Requires a compatible host encoder. The RTX 3080 cannot encode AV1.
    Av1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tuning {
    pub preset: Preset,
    pub codec: Option<Codec>,
    /// Upper bound on the adaptive video bitrate in decimal Mbps (1..=1000).
    pub mbps: Option<u32>,
    /// Preferred display rate (60..=120). ALVR negotiates the nearest available rate.
    pub hz: Option<u32>,
    /// Width per eye (32..=8192). ALVR rounds down to a multiple of 32 at negotiation.
    pub width: Option<u32>,
}

impl Tuning {
    pub const fn new(preset: Preset) -> Self {
        Self {
            preset,
            codec: None,
            mbps: None,
            hz: None,
            width: None,
        }
    }
}

/// Unmodified Windows release `SessionConfig::default()` for **new** sessions.
/// Existing sessions must be read from the host to retain pairing and user settings.
pub fn default_session() -> Value {
    serde_json::from_str(include_str!("../session-v20.14.1.json"))
        .expect("invalid embedded ALVR 20.14.1 session")
}

struct Profile {
    preset: Preset,
    codec: Codec,
    mbps: u32,
    hz: u32,
    width: u32,
}

impl Profile {
    fn resolve(tuning: Tuning) -> Result<Self> {
        let (codec, mbps, hz, width) = match tuning.preset {
            Preset::Lite => (Codec::H264, 40, 72, 1536),
            Preset::Balanced => (Codec::Hevc, 65, 90, 1856),
            Preset::Quality => (Codec::Hevc, 100, 90, 2144),
        };
        let profile = Self {
            preset: tuning.preset,
            codec: tuning.codec.unwrap_or(codec),
            mbps: tuning.mbps.unwrap_or(mbps),
            hz: tuning.hz.unwrap_or(hz),
            width: tuning.width.unwrap_or(width),
        };
        ensure!((1..=1000).contains(&profile.mbps), "expected 1..=1000 Mbps");
        ensure!((60..=120).contains(&profile.hz), "expected 60..=120 Hz");
        ensure!(
            (32..=8192).contains(&profile.width),
            "expected 32..=8192 pixels per eye"
        );
        Ok(profile)
    }
}

const VIDEO: &str = "/session_settings/video";
const MIN_MBPS: &str = "/bitrate/mode/Adaptive/min_throughput_mbps/content";
const MIN_ENABLED: &str = "/bitrate/mode/Adaptive/min_throughput_mbps/enabled";

// Single allowlist shared by both the local edit and the wire diff. Branches
// (including inactive variants and optional contents) are never replaced.
#[derive(Clone, Copy)]
enum Rule {
    Codec,
    Fps,
    Width,
    Cap,
    Floor,
    Amf,
    Nvenc,
    Passes,
    Absolute,
    Adaptive,
    Cbr,
    LowLatency,
    Switch(bool),
    Auto,
}

const FIELDS: &[(&str, Rule)] = &[
    ("/preferred_codec/variant", Rule::Codec),
    ("/preferred_fps", Rule::Fps),
    ("/transcoding_view_resolution/variant", Rule::Absolute),
    ("/transcoding_view_resolution/Absolute/width", Rule::Width),
    (
        "/transcoding_view_resolution/Absolute/height/set",
        Rule::Switch(false),
    ),
    ("/emulated_headset_view_resolution/variant", Rule::Absolute),
    (
        "/emulated_headset_view_resolution/Absolute/width",
        Rule::Width,
    ),
    (
        "/emulated_headset_view_resolution/Absolute/height/set",
        Rule::Switch(false),
    ),
    ("/bitrate/mode/variant", Rule::Adaptive),
    (
        "/bitrate/mode/Adaptive/max_throughput_mbps/enabled",
        Rule::Switch(true),
    ),
    (
        "/bitrate/mode/Adaptive/max_throughput_mbps/content",
        Rule::Cap,
    ),
    (MIN_ENABLED, Rule::Floor),
    (
        "/encoder_config/software/force_software_encoding",
        Rule::Switch(false),
    ),
    ("/encoder_config/rate_control_mode/variant", Rule::Cbr),
    ("/encoder_config/quality_preset/variant", Rule::Amf),
    ("/encoder_config/nvenc/quality_preset/variant", Rule::Nvenc),
    (
        "/encoder_config/nvenc/tuning_preset/variant",
        Rule::LowLatency,
    ),
    ("/encoder_config/nvenc/multi_pass/variant", Rule::Passes),
    // Explicit NVENC overrides supersede the negotiated rate and ALVR bitrate manager.
    ("/encoder_config/nvenc/refresh_rate", Rule::Auto),
    ("/encoder_config/nvenc/rate_control_mode", Rule::Auto),
    ("/encoder_config/nvenc/rc_max_bitrate", Rule::Auto),
    ("/encoder_config/nvenc/rc_average_bitrate", Rule::Auto),
];

impl Rule {
    fn accepts(self, value: &Value) -> bool {
        let name = value.as_str().unwrap_or_default();
        match self {
            Self::Fps => value.as_f64().is_some_and(|v| (v as f32).is_finite()),
            Self::Width => value.as_u64().is_some_and(|v| v <= u32::MAX as u64),
            Self::Cap => value.is_u64(),
            Self::Floor | Self::Switch(_) => value.is_boolean(),
            Self::Auto => value.is_i64(),
            Self::Codec => matches!(name, "H264" | "Hevc" | "AV1"),
            Self::Absolute => matches!(name, "Absolute" | "Scale"),
            Self::Adaptive => matches!(name, "ConstantMbps" | "Adaptive"),
            Self::Cbr => matches!(name, "Cbr" | "Vbr"),
            Self::Amf => matches!(name, "Speed" | "Balanced" | "Quality"),
            Self::Nvenc => matches!(name, "P1" | "P2" | "P3" | "P4" | "P5" | "P6" | "P7"),
            Self::LowLatency => matches!(
                name,
                "HighQuality" | "LowLatency" | "UltraLowLatency" | "Lossless"
            ),
            Self::Passes => matches!(name, "Disabled" | "QuarterResolution" | "FullResolution"),
        }
    }

    fn equal(self, a: &Value, b: &Value) -> bool {
        // ALVR accepts both 72 and 72.0 for its f32 preference.
        if matches!(self, Self::Fps) {
            a.as_f64() == b.as_f64()
        } else {
            a == b
        }
    }

    fn value(self, p: &Profile, floor_enabled: bool) -> Value {
        match self {
            Self::Codec => match p.codec {
                Codec::H264 => "H264",
                Codec::Hevc => "Hevc",
                Codec::Av1 => "AV1",
            }
            .into(),
            Self::Fps => (p.hz as f32).into(),
            Self::Width => p.width.into(),
            Self::Cap => p.mbps.into(),
            Self::Floor => floor_enabled.into(),
            Self::Amf => if p.preset == Preset::Lite {
                "Speed"
            } else {
                "Balanced"
            }
            .into(),
            Self::Nvenc => if p.preset == Preset::Lite { "P1" } else { "P3" }.into(),
            Self::Passes => if p.preset == Preset::Quality {
                "QuarterResolution"
            } else {
                "Disabled"
            }
            .into(),
            Self::Absolute => "Absolute".into(),
            Self::Adaptive => "Adaptive".into(),
            Self::Cbr => "Cbr".into(),
            Self::LowLatency => "LowLatency".into(),
            Self::Switch(enabled) => enabled.into(),
            Self::Auto => (-1).into(),
        }
    }
}

fn checked_video(session: &Value) -> Result<&Value> {
    ensure!(
        session.get("server_version").and_then(Value::as_str) == Some("20.14.1"),
        "expected an ALVR 20.14.1 session"
    );
    let video = session
        .pointer(VIDEO)
        .context("missing session_settings.video")?;
    for &(path, rule) in FIELDS {
        ensure!(
            video.pointer(path).is_some_and(|v| rule.accepts(v)),
            "missing or invalid {VIDEO}{path}"
        );
    }
    ensure!(
        video.pointer(MIN_MBPS).is_some_and(Value::is_u64),
        "missing or invalid {VIDEO}{MIN_MBPS}"
    );
    Ok(video)
}

/// Apply an explicit profile in place, preserving unrelated session fields.
/// Invalid overrides, unsupported versions or missing/mistyped paths leave the input intact.
/// A forced 10-bit encoder conflicts with the target NVENC H.264 path.
pub fn apply(session: &mut Value, tuning: Tuning) -> Result<()> {
    let profile = Profile::resolve(tuning)?;
    let video = checked_video(session)?;
    // Preserve a deliberate 10-bit choice. Avoid sending an incompatible H.264
    // configuration to the host and silently changing the user's color depth.
    let encoder = &video["encoder_config"];
    ensure!(
        !(profile.codec == Codec::H264
            && encoder["server_overrides_use_10bit"] == true
            && encoder["use_10bit"] == true),
        "H.264 conflicts with forced 10-bit NVENC encoding. Choose HEVC or clear the 10-bit override."
    );
    // ALVR applies the minimum *after* the maximum. Retain a compatible floor
    // and always keep its stored number, even if we must disable the switch.
    let floor_enabled = video.pointer(MIN_ENABLED).and_then(Value::as_bool) == Some(true)
        && video
            .pointer(MIN_MBPS)
            .and_then(Value::as_u64)
            .is_some_and(|min| min < u64::from(profile.mbps));
    // All paths have been validated and point to disjoint scalar leaves.
    let video = session.pointer_mut(VIDEO).expect("validated video section");
    for &(path, rule) in FIELDS {
        let field = video.pointer_mut(path).expect("validated scalar field");
        let value = rule.value(&profile, floor_enabled);
        if !rule.equal(field, &value) {
            *field = value;
        }
    }
    Ok(())
}

/// Produce the inner array of an ALVR `SetValues` request in stable order.
/// Only scalar fields owned by the video profiles are compared. Concurrent
/// changes elsewhere (especially the client list) never enter the request.
pub fn changes(before: &Value, after: &Value) -> Result<Vec<Value>> {
    let before = checked_video(before)?;
    let after = checked_video(after)?;
    let mut pairs = Vec::new();
    for &(path, rule) in FIELDS {
        let old = before.pointer(path).expect("validated scalar field");
        let value = after.pointer(path).expect("validated scalar field");
        if !rule.equal(old, value) {
            let segments: Vec<_> = VIDEO
                .split('/')
                .chain(path.split('/'))
                .filter(|s| !s.is_empty())
                .map(|name| json!({ "Name": name }))
                .collect();
            pairs.push(json!({ "path": segments, "value": value }));
        }
    }
    Ok(pairs)
}
