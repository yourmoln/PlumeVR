//! Small, pull-based status endpoint. Never acquire the session lock while
//! holding the statistics lock. The render and network threads take neither
//! an additional lock nor an allocation to record an interval.
use crate::{ConnectionContext, FILESYSTEM_LAYOUT, SESSION_MANAGER};
use alvr_events::StatisticsSummary;
use serde_json::{json, Value};
use std::{
    sync::atomic::{AtomicBool, AtomicU8, Ordering},
    time::{Duration, Instant},
};

pub static NEEDS_RESTART: AtomicBool = AtomicBool::new(false);
pub static LOG_TO_DISK: AtomicBool = AtomicBool::new(false);
pub static NVENC: AtomicU8 = AtomicU8::new(0);
static GROUP_LIMIT: AtomicU8 = AtomicU8::new(u8::MAX);

#[allow(dead_code)] // only the packaged Windows sender reports its capabilities
pub fn note_transport(limit: u8) {
    if GROUP_LIMIT.load(Ordering::Relaxed) != limit {
        GROUP_LIMIT.store(limit, Ordering::Relaxed);
    }
}

pub fn events_requested() -> bool {
    LOG_TO_DISK.load(Ordering::Relaxed)
        || crate::logging_backend::LOGGING_EVENTS_SENDER.receiver_count() != 0
}

const HISTORY: usize = 180;

#[derive(Clone)]
pub struct Metrics {
    pub last: Option<(Instant, StatisticsSummary)>,
    intervals_us: [u32; HISTORY],
    next: usize,
    count: usize,
}

impl Default for Metrics {
    fn default() -> Self {
        Self { last: None, intervals_us: [0; HISTORY], next: 0, count: 0 }
    }
}

impl Metrics {
    pub fn record(&mut self, interval: Duration) {
        if interval.is_zero() { return; }
        self.intervals_us[self.next] = interval.as_micros().min(u32::MAX.into()) as u32;
        self.next = (self.next + 1) % HISTORY;
        self.count = (self.count + 1).min(HISTORY);
    }

    fn into_report(mut self) -> Option<Value> {
        let (at, summary) = self.last?;
        if at.elapsed() > Duration::from_secs(2) { return None; }
        let p95 = if self.count > 0 {
            let i = (self.count * 95).div_ceil(100) - 1;
            let (_, n, _) = self.intervals_us[..self.count].select_nth_unstable(i);
            Some(*n as f64 / 1000.)
        } else {
            None
        };
        Some(json!({"summary": summary, "p95_frame_ms":p95,"samples":self.count}))
    }
}

pub fn snapshot(ctx: &ConnectionContext, settings: bool) -> Value {
    let root = FILESYSTEM_LAYOUT.get().map(|l| &l.openvr_driver_root_dir);
    let mut snapshot = json!({
        "product":"PlumeVR", "api":1, "root":root,
        "version":alvr_common::ALVR_VERSION.to_string(),
        "restart":NEEDS_RESTART.load(Ordering::Relaxed)
    });
    let Some(session) = SESSION_MANAGER.try_read() else {
        snapshot["busy"] = Value::Bool(true);
        return snapshot;
    };
    if settings {
        let current = session.session().clone();
        drop(session);
        snapshot["session"] = json!(current);
    } else {
        let clients = session.client_list().clone();
        let c = &session.session().openvr_config;
        let (width, height, fps, codec, ten_bit, hdr, ffr) = (
            c.eye_resolution_width,c.eye_resolution_height,c.refresh_rate,c.codec,
            c.use_10bit_encoder,c.enable_hdr,c.enable_foveated_encoding
        );
        drop(session);
        snapshot["clients"] = json!(clients);
        if clients.values().any(|c| c.connection_state == alvr_common::ConnectionState::Streaming) {
            let data = ctx.statistics_manager.read().as_ref().map(|s| s.plume.clone());
            snapshot["metrics"] = data.and_then(Metrics::into_report).map(|mut report| {
                let limit = GROUP_LIMIT.load(Ordering::Relaxed);
                report["pipeline"] = json!({
                    "eye_width":width,"eye_height":height,"hz":fps,
                    "codec":match codec {0=>"H264",1=>"HEVC",2=>"AV1",_=>"Unknown"},
                    "ten_bit":ten_bit,"hdr":hdr,"ffr":ffr,
                    "group_limit":(limit!=u8::MAX).then_some(limit),
                    "nvenc":match NVENC.load(Ordering::Relaxed) {1=>"Copy",2=>"Direct",_=>"Unknown"}
                });
                report
            }).unwrap_or(Value::Null);
        }
    }
    snapshot
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ring_window_and_nearest_rank() {
        let mut m=Metrics::default();
        m.record(Duration::ZERO);
        assert!(m.clone().into_report().is_none());
        m.last=Some((Instant::now(),StatisticsSummary::default()));
        assert_eq!(m.clone().into_report().unwrap()["samples"],0);
        for v in 1..=200 { m.record(Duration::from_millis(v)); }
        let r=m.clone().into_report().unwrap();
        assert_eq!(r["samples"],180);
        assert_eq!(r["p95_frame_ms"],191.0);
        m.last.as_mut().unwrap().0 -= Duration::from_secs(3);
        assert!(m.into_report().is_none());
    }
}
