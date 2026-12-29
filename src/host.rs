use crate::{api::Api, storage};
use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use stream_profiles::{Codec, Preset, Tuning};
use stream_steamvr as vr;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Device {
    #[serde(default)]
    pub name: String,
    pub display_name: String,
    pub trusted: bool,
    pub current_ip: Option<String>,
    pub connection_state: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Summary {
    pub client_fps: u32,
    pub server_fps: u32,
    pub video_mbits_per_sec: f32,
    pub total_latency_ms: f32,
    pub network_latency_ms: f32,
    pub encode_latency_ms: f32,
    pub decode_latency_ms: f32,
    pub packets_lost_per_sec: u32,
    pub battery_hmd: u32,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Metrics {
    pub summary: Summary,
    pub p95_frame_ms: Option<f32>,
    pub samples: u32,
    #[serde(default)]
    pub pipeline: Option<Pipeline>,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum EncoderInput {
    #[default]
    Unknown,
    Copy,
    Direct,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum StreamCodec {
    #[default]
    Unknown,
    H264,
    HEVC,
    AV1,
}
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Pipeline {
    pub eye_width: u32,
    pub eye_height: u32,
    pub hz: u32,
    pub codec: StreamCodec,
    pub ten_bit: bool,
    pub hdr: bool,
    pub ffr: bool,
    /// None for an uninstrumented sender, 0 for TCP, 1 for plain UDP.
    pub group_limit: Option<u8>,
    pub nvenc: EncoderInput,
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct State {
    pub installed: bool,
    pub runtime: bool,
    pub registered: bool,
    pub conflict: bool,
    pub running: bool,
    pub launching: bool,
    pub manual_exit: bool,
    pub save_failed: bool,
    pub plain_udp: bool,
    pub direct_nvenc: bool,
    pub online: bool,
    pub busy: bool,
    pub restart: bool,
    pub devices: Vec<Device>,
    pub metrics: Option<Metrics>,
    pub video: Video,
    pub original: Video,
}
impl State {
    pub fn streaming(&self) -> bool {
        self.online
            && self
                .devices
                .iter()
                .any(|d| d.connection_state == "Streaming")
    }
    pub fn has_new(&self) -> bool {
        self.online && self.devices.iter().any(|d| !d.trusted)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize)]
pub enum Choice {
    #[default]
    Original,
    Lite,
    Balanced,
    Quality,
    Custom,
}
impl Choice {
    pub fn preset(self) -> Option<Preset> {
        match self {
            Self::Lite => Some(Preset::Lite),
            Self::Balanced => Some(Preset::Balanced),
            Self::Quality => Some(Preset::Quality),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize)]
pub struct Video {
    pub choice: Choice,
    pub codec: String,
    pub hz: u32,
    pub mbps: Option<u32>,
    pub width: Option<u32>,
    pub adaptive: bool,
    #[serde(skip)]
    pub tuning: Option<Tuning>,
}
impl Video {
    pub fn from_session(s: &Value, original: Option<&Value>) -> Self {
        let video = &s["session_settings"]["video"];
        let mut choice = Choice::Custom;
        if let Some(v) = original {
            let mut base = s.clone();
            base["session_settings"]["video"] = v.clone();
            if stream_profiles::changes(s, &base).is_ok_and(|d| d.is_empty()) {
                choice = Choice::Original;
            }
        } else {
            choice = Choice::Original;
        }
        let rate = &video["bitrate"]["mode"];
        let adaptive = rate["variant"] == "Adaptive";
        let width = &video["transcoding_view_resolution"];
        let cap = &rate["Adaptive"]["max_throughput_mbps"];
        let mbps = if adaptive {
            if cap["enabled"] == true {
                cap["content"].as_u64()
            } else {
                None
            }
        } else {
            rate["ConstantMbps"].as_u64()
        };
        let mut result = Self {
            choice,
            tuning: None,
            codec: match video["preferred_codec"]["variant"].as_str().unwrap_or("?") {
                "H264" => "H.264",
                "Hevc" | "HEVC" => "HEVC",
                "AV1" | "Av1" => "AV1",
                x => x,
            }
            .to_string(),
            hz: video["preferred_fps"].as_f64().unwrap_or_default().round() as u32,
            mbps: mbps.map(|v| v as u32),
            width: if width["variant"] == "Absolute" {
                width["Absolute"]["width"].as_u64().map(|v| v as u32)
            } else {
                None
            },
            adaptive,
        };
        if choice == Choice::Custom {
            result.recognize(s);
        }
        result
    }

    // Recover the underlying preset even after changing a single control,
    // so that the other overrides survive reopening the panel. A custom
    // session is editable only if all managed fields round-trip exactly.
    pub fn recognize(&mut self, session: &Value) {
        let matches = |t| {
            let mut candidate = session.clone();
            stream_profiles::apply(&mut candidate, t).is_ok()
                && stream_profiles::changes(session, &candidate).is_ok_and(|d| d.is_empty())
        };
        for c in [Choice::Lite, Choice::Balanced, Choice::Quality] {
            let mut t = Tuning::new(c.preset().unwrap());
            if matches(t) {
                self.choice = c;
                self.tuning = Some(t);
                return;
            }
            t.codec = match self.codec.as_str() {
                "HEVC" => Some(Codec::Hevc),
                "H.264" => Some(Codec::H264),
                _ => continue,
            };
            t.hz = Some(self.hz);
            t.width = self.width;
            t.mbps = self.mbps;
            if self
                .width
                .is_some_and(|n| (960..=3200).contains(&n) && n % 32 == 0)
                && [72, 80, 90, 120].contains(&self.hz)
                && self.mbps.is_some_and(|n| (10..=400).contains(&n))
                && matches(t)
            {
                self.choice = Choice::Custom;
                self.tuning = Some(t);
                return;
            }
        }
    }
}

#[derive(Debug, Clone)]
pub enum Command {
    Refresh,
    Register,
    Unregister,
    Launch,
    Restart,
    Stop,
    Trust(String),
    Manual(ManualHost),
    Forget(String),
    Idr,
    Tune(Option<Tuning>),
    SetFlag(Flag, bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ManualHost {
    pub name: String,
    pub address: std::net::Ipv4Addr,
}
impl ManualHost {
    pub fn parse(name: &str, ip: &str) -> Result<Self> {
        let name = name.trim();
        ensure!(
            !name.is_empty()
                && name.len() <= 32
                && name != "client.wired"
                && name
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || b"._-".contains(&c))
                && name.as_bytes()[0].is_ascii_alphanumeric(),
            "Use the hostname shown in the headset"
        );
        let name = if name.len() == 4 && name.bytes().all(|c| c.is_ascii_digit()) {
            format!("{name}.client")
        } else {
            name.to_owned()
        };
        let address: std::net::Ipv4Addr =
            ip.trim().parse().context("Expected a LAN IPv4 address")?;
        ensure!(
            address.is_private(),
            "Use the private IPv4 address shown in the headset"
        );
        Ok(Self { name, address })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flag {
    PlainUdp,
    DirectNvenc,
}

impl Flag {
    fn name(self) -> &'static str {
        match self {
            Self::PlainUdp => "plume-plain-udp.flag",
            Self::DirectNvenc => "plume-direct-nvenc.flag",
        }
    }
    fn set(self, root: &Path, enabled: bool) -> Result<()> {
        let path = root.join(self.name());
        if path.try_exists()? {
            ensure!(path.symlink_metadata()?.is_file(), "Unexpected flag type");
            if !enabled {
                ensure!(path.metadata()?.len() <= 32, "Unexpected flag contents");
                let data = std::fs::read_to_string(&path)?;
                ensure!(
                    matches!(data.trim(), "" | "true" | "1"),
                    "Unknown flag contents"
                );
                std::fs::remove_file(path)?;
            }
        } else if enabled {
            storage::atomic(&path, &json!(true), false)?;
        }
        Ok(())
    }
}

#[derive(Debug)]
pub(crate) enum Check {
    Session,
    Restart,
}

impl std::fmt::Display for Check {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(match self {
            Self::Session => "Could not read the PlumeVR session",
            Self::Restart => "SteamVR was left running because the restart check failed",
        })
    }
}

pub struct Host {
    root: PathBuf,
    api: Api,
    video: Video,
    original: Video,
    cached: Option<(Instant, vr::Status)>,
    starting: Option<Instant>,
}
impl Host {
    pub fn new(root: PathBuf) -> Result<Self> {
        ensure!(
            root.is_dir() && root.is_absolute(),
            "Use an absolute driver directory"
        );
        let session = storage::session(&root).context(Check::Session)?;
        let port = u16::try_from(
            session["session_settings"]["connection"]["web_server_port"]
                .as_u64()
                .context("No web server port")?,
        )?;
        ensure!(port > 0, "Invalid port");
        let baseline = storage::json(&root.join("plume-original-video.json"))?;
        let video = Video::from_session(&session, baseline.as_ref());
        let mut base = session;
        if let Some(v) = baseline {
            base["session_settings"]["video"] = v;
        }
        let original = Video::from_session(&base, None);
        let api = Api::new(&root, port);
        Ok(Self {
            root,
            api,
            video,
            original,
            cached: None,
            starting: None,
        })
    }

    pub fn status(&mut self, force: bool) -> Result<State> {
        let valid = runtime_exists(&self.root);
        if !valid && !self.root.join("driver.vrdrivermanifest").is_file() {
            return Ok(State {
                video: self.video.clone(),
                original: self.original.clone(),
                ..Default::default()
            });
        }
        let mut live = None;
        let launching = self
            .starting
            .is_some_and(|at| at.elapsed() < Duration::from_secs(20));
        // A matching, responsive driver is already evidence of a running
        // session. Avoid taking a system-wide process snapshot while playing.
        // Every explicit command still refreshes the registration first.
        let refresh = force
            || launching
            || self.cached.as_ref().is_none_or(|(at, vr)| {
                if at.elapsed() < Duration::from_secs(4) {
                    return false;
                }
                if valid && vr.running && vr.registered && vr.conflicts.is_empty() {
                    live = self.api.status().ok();
                }
                live.is_none()
            });
        if refresh {
            self.cached = Some((Instant::now(), vr::status(&self.root)?));
        }
        let vr = &self.cached.as_ref().unwrap().1;
        if vr.running || !launching {
            self.starting = None;
        }
        let v = if valid && vr.running && vr.registered && vr.conflicts.is_empty() {
            live.or_else(|| self.api.status().ok())
        } else {
            None
        };
        let online = v.is_some();
        let mut s = State {
            installed: valid,
            runtime: vr.runtime.is_some(),
            registered: vr.registered,
            conflict: !vr.conflicts.is_empty(),
            running: vr.running,
            launching: self.starting.is_some(),
            plain_udp: self.root.join(Flag::PlainUdp.name()).is_file(),
            direct_nvenc: self.root.join(Flag::DirectNvenc.name()).is_file(),
            online,
            video: self.video.clone(),
            original: self.original.clone(),
            ..Default::default()
        };
        if let Some(mut v) = v {
            s.manual_exit = v["can_quit"] == false;
            s.save_failed = v["save_failed"] == true;
            s.restart = v["restart"] == true;
            s.busy = v["busy"] == true;
            if !s.busy {
                s.devices = devices(v["clients"].take())?;
            }
            if s.streaming() {
                s.metrics = serde_json::from_value(v["metrics"].take())?;
            }
        } else if !vr.running {
            let mut stored = storage::session(&self.root)?;
            s.devices = devices(stored["client_connections"].take())?;
            s.devices.retain(|d| d.trusted);
            for d in &mut s.devices {
                d.connection_state = "Disconnected".into();
                d.current_ip = None;
            }
        }
        Ok(s)
    }

    pub fn execute(&mut self, action: Command) -> Result<State> {
        if matches!(action, Command::Refresh) {
            return self.status(true);
        }
        let _lock = storage::lock(&self.root)?;
        let st = self.status(true)?;
        ensure!(
            matches!(action, Command::Unregister) || st.installed,
            "Driver files are missing"
        );
        if matches!(
            action,
            Command::Launch | Command::Restart | Command::Register
        ) {
            crate::integrity::verify(&self.root)?;
        }
        match action {
            Command::Refresh => {}
            Command::Register => {
                ensure!(st.runtime, "SteamVR not found");
                vr::register(&self.root)?;
            }
            Command::Unregister => vr::unregister(&self.root)?,
            Command::SetFlag(flag, enabled) => {
                ensure!(
                    !st.running && !st.launching,
                    "Exit SteamVR before changing the data path"
                );
                flag.set(&self.root, enabled)?;
            }
            Command::Launch => {
                ensure!(
                    !st.running && !st.launching && !st.conflict && st.registered,
                    "Check the SteamVR driver registration"
                );
                let session = storage::session(&self.root)?;
                if !self.root.join("session.json").exists() {
                    storage::commit_session(&self.root, &session, &session)?;
                }
                self.launch()?;
            }
            Command::Tune(tuning) => {
                ensure!(
                    !st.running || st.online,
                    "Exit other SteamVR sessions before editing"
                );
                self.configure(tuning, st.online)?;
            }
            Command::Manual(ref target) => {
                ensure!(
                    st.online && !st.busy && !st.restart,
                    "Wait for the PlumeVR driver"
                );
                let name = &target.name;
                let addr = target.address.to_string();
                ensure!(
                    ManualHost::parse(name, &addr)? == *target,
                    "Invalid LAN client"
                );
                ensure!(
                    !st.devices.iter().any(|row| &row.name == name),
                    "Use the existing headset entry, or forget it first"
                );
                let session = self.api.session()?;
                let clients = session["client_connections"]
                    .as_object()
                    .context("Missing client list")?;
                ensure!(
                    !clients.contains_key(name)
                        && !clients.values().any(|row| {
                            row["current_ip"] == addr
                                || row["manual_ips"]
                                    .as_array()
                                    .is_some_and(|ips| ips.iter().any(|ip| ip == &addr))
                        }),
                    "Device or IP already present"
                );
                self.api
                    .command(json!({"UpdateClientList":{"hostname":name,"action":{
                        "AddIfMissing":{"trusted":true,"manual_ips":[addr]}
                    }}}))?;
            }
            Command::Trust(ref name) | Command::Forget(ref name) => {
                let trust = matches!(action, Command::Trust(_));
                validate_name(name)?;
                let target = st
                    .devices
                    .iter()
                    .find(|d| &d.name == name)
                    .context("Unknown device")?;
                ensure!(!trust || !target.trusted, "Already paired");
                if st.online {
                    let kind = if trust { "Trust" } else { "RemoveEntry" };
                    self.api
                        .command(json!({"UpdateClientList":{"hostname":name,"action":kind}}))?;
                } else {
                    ensure!(
                        !trust && !st.running,
                        "Pairing is only available during discovery"
                    );
                    let before = storage::session(&self.root)?;
                    let mut after = before.clone();
                    after["client_connections"]
                        .as_object_mut()
                        .context("Missing client list")?
                        .remove(name)
                        .context("Unknown device")?;
                    storage::commit_session(&self.root, &before, &after)?;
                }
            }
            Command::Idr => {
                ensure!(st.streaming(), "No active stream");
                self.api.command(json!("InsertIdr"))?;
            }
            Command::Stop | Command::Restart => {
                ensure!(st.online, "No active PlumeVR driver");
                ensure!(
                    !st.manual_exit,
                    "Exit SteamVR manually, then launch it from PlumeVR"
                );
                let restart = matches!(action, Command::Restart);
                if restart {
                    // Check the launch prerequisites while the old session is
                    // still live. The launcher rechecks after it shuts down.
                    vr::preflight_restart(&self.root).context(Check::Restart)?;
                }
                self.api.command(json!(if restart {
                    "RestartSteamvr"
                } else {
                    "ShutdownSteamvr"
                }))?;
                if restart {
                    let start = Instant::now();
                    while vr::status(&self.root)?.running {
                        ensure!(
                            start.elapsed() < Duration::from_secs(20),
                            "Timed out waiting for a clean SteamVR shutdown"
                        );
                        std::thread::sleep(Duration::from_millis(300));
                    }
                    self.launch()?;
                }
            }
        }
        self.status(true)
    }

    fn launch(&mut self) -> Result<()> {
        // A CLI process or panel may exit before SteamVR loads the DLL.
        // The provider consumes this short-lived marker at most once.
        let path = self.root.join("plume-launch.json");
        let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
        storage::atomic(&path, &json!(now.as_secs()), true)?;
        if let Err(error) = vr::launch(&self.root) {
            let _ = std::fs::remove_file(path);
            return Err(error);
        }
        self.starting = Some(Instant::now());
        Ok(())
    }
    fn configure(&mut self, tuning: Option<Tuning>, online: bool) -> Result<()> {
        let before = if online {
            self.api.session()?
        } else {
            storage::session(&self.root)?
        };
        let file = self.root.join("plume-original-video.json");
        let original = storage::json(&file)?;
        let mut after = before.clone();
        if let Some(t) = tuning {
            stream_profiles::apply(&mut after, t)?;
        } else if let Some(v) = &original {
            let mut src = before.clone();
            src["session_settings"]["video"] = v.clone();
            for pair in stream_profiles::changes(&before, &src)? {
                let mut slot = &mut after;
                for part in pair["path"].as_array().context("Invalid settings path")? {
                    let name = part["Name"].as_str().context("Invalid property")?;
                    slot = slot.get_mut(name).context("Invalid settings field")?;
                }
                *slot = pair["value"].clone();
            }
        }
        let diff = stream_profiles::changes(&before, &after)?;
        if !diff.is_empty() {
            if original.is_none() {
                storage::atomic(&file, &before["session_settings"]["video"], false)?;
            }
            if online {
                self.api.command(json!({"SetValues":diff}))?;
                let actual = self.api.session()?;
                ensure!(
                    stream_profiles::changes(&after, &actual)?.is_empty(),
                    "The driver did not apply all requested settings"
                );
            } else {
                ensure!(
                    !vr::status(&self.root)?.running,
                    "SteamVR started while editing"
                );
                storage::commit_session(&self.root, &before, &after)?;
            }
        }
        self.video = Video::from_session(&after, storage::json(&file)?.as_ref());
        Ok(())
    }
}

pub fn directory() -> Result<PathBuf> {
    let mut exe = std::env::current_exe()?;
    ensure!(exe.pop(), "Executable has no parent");
    Ok(exe)
}

pub fn validate_name(s: &str) -> Result<()> {
    ensure!(
        !s.trim().is_empty()
            && s.len() <= 255
            && !s
                .chars()
                .any(|c| c.is_control()
                    || matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}')),
        "Invalid device name"
    );
    Ok(())
}

fn devices(value: Value) -> Result<Vec<Device>> {
    let map: BTreeMap<String, Device> = serde_json::from_value(value)?;
    let mut rows = Vec::new();
    for (name, mut item) in map {
        if validate_name(&name).is_err() {
            continue;
        }
        item.name = name;
        if validate_name(&item.display_name).is_err() {
            item.display_name = String::new();
        }
        rows.push(item);
    }
    rows.sort_by_key(|d| (d.trusted, d.connection_state != "Streaming"));
    Ok(rows)
}

pub fn runtime_exists(dir: &Path) -> bool {
    dir.join("runtime-manifest.json").is_file()
        && dir.join("bin/win64/driver_alvr_server.dll").is_file()
        && dir.join("driver.vrdrivermanifest").is_file()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn names() {
        for n in ["", "pico\n", "\u{202e}123", " \t  "] {
            assert!(validate_name(n).is_err());
        }
        assert!(validate_name("Quest-3S").is_ok());
    }
    #[test]
    fn manual_host_accepts_headset_codes_on_the_lan_only() {
        let h = ManualHost::parse(" 0042 ", "192.168.12.34").unwrap();
        assert_eq!(h.name, "0042.client");
        assert_eq!(ManualHost::parse(&h.name, "192.168.12.34").unwrap(), h);
        for name in ["", "client.wired", "bad name", "x/y", "a\nname", "."] {
            assert!(ManualHost::parse(name, "10.0.0.4").is_err());
        }
        for ip in [
            "",
            "127.0.0.1",
            "172.32.2.1",
            "203.0.113.42",
            "10.0.0.333",
            "example.org",
            "::1",
        ] {
            assert!(ManualHost::parse("0042.client", ip).is_err());
        }
    }
    #[test]
    fn profiles_identified() {
        let base = stream_profiles::default_session();
        let original = &base["session_settings"]["video"];
        for c in [Choice::Lite, Choice::Balanced, Choice::Quality] {
            let mut s = base.clone();
            stream_profiles::apply(&mut s, Tuning::new(c.preset().unwrap())).unwrap();
            let v = Video::from_session(&s, Some(original));
            assert_eq!(v.choice, c);
            assert!(v.adaptive);
            assert!(v.mbps.is_some());
        }
        assert_eq!(
            Video::from_session(&base, Some(original)).choice,
            Choice::Original
        );
    }
}
