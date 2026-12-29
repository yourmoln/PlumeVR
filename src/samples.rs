//! Opt-in diagnostics shared by the desktop panel and the command line.
//! Store small numeric summaries only. No session JSON, device names or IPs.
use crate::host::{Host, Metrics, State};
use anyhow::{Result, ensure};
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    time::{Duration, Instant},
};

pub const CAPACITY: usize = 90;

pub struct History {
    values: VecDeque<(Instant, Option<Metrics>)>,
    active: bool,
}

impl Default for History {
    fn default() -> Self {
        Self {
            values: VecDeque::with_capacity(CAPACITY),
            active: false,
        }
    }
}

impl History {
    pub fn observe(&mut self, state: &State, sample: bool) {
        if !state.online || (!state.busy && !state.streaming()) {
            // Keep the previous run available until the next connection.
            self.active = false;
            return;
        }
        if !self.active && state.streaming() && !state.busy {
            self.values.clear();
            self.active = true;
        }
        if self.active && sample {
            self.push(Instant::now(), state.metrics);
        }
    }

    fn push(&mut self, at: Instant, metrics: Option<Metrics>) {
        if self.values.len() >= CAPACITY {
            self.values.pop_front();
        }
        self.values.push_back((at, metrics));
    }

    pub fn len(&self) -> usize {
        self.values.len()
    }

    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }

    pub fn latency(&self) -> impl DoubleEndedIterator<Item = Option<f32>> + '_ {
        self.values
            .iter()
            .map(|(_, sample)| sample.map(|m| m.summary.total_latency_ms))
    }

    pub fn available(&self) -> bool {
        self.values.iter().any(|(_, m)| m.is_some())
    }

    pub fn report(&self) -> Result<Value> {
        ensure!(self.available(), "No performance data yet");
        let start = self.values[0].0;
        let mut latencies = vec![];
        let mut min_fps = u32::MAX;
        let mut rows = vec![];
        for (at, sample) in &self.values {
            if let Some(m) = sample {
                min_fps = min_fps.min(m.summary.client_fps);
                latencies.push(m.summary.total_latency_ms);
            }
            rows.push(
                json!({"elapsed_ms":at.duration_since(start).as_millis() as u64,
                             "metrics":sample}),
            );
        }
        latencies.sort_unstable_by(f32::total_cmp);
        let n = latencies.len();
        Ok(json!({
            "format":"plumevr.performance.v1",
            "version":env!("CARGO_PKG_VERSION"),
            "source":"sampled driver summaries, each frame P95 covers at most 180 intervals",
            "valid_samples":n, "gaps":self.values.len()-n,
            "min_sampled_client_fps":min_fps,
            "median_sampled_latency_ms":(latencies[(n-1)/2]+latencies[n/2])*0.5,
            "p95_sampled_latency_ms":latencies[(n*95).div_ceil(100)-1],
            "observations":rows
        }))
    }
}

/// Read-only CLI capture. A disconnect ends the trace. Never join two sessions.
pub fn record(host: &mut Host, seconds: u32) -> Result<Value> {
    ensure!(
        (1..=CAPACITY as u32).contains(&seconds),
        "Use 1 to {CAPACITY} seconds"
    );
    let mut history = History::default();
    for _ in 0..seconds {
        let now = Instant::now();
        let state = host.status(false)?;
        if !state.streaming() && !state.busy {
            ensure!(history.available(), "Start streaming before recording");
            break;
        }
        history.observe(&state, true);
        if history.len() == seconds as usize {
            break;
        }
        std::thread::sleep(Duration::from_secs(1).saturating_sub(now.elapsed()));
    }
    history.report()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::Device;
    #[test]
    fn privacy_gaps_percentile_and_timestamps() {
        let mut buf = History::default();
        let mut s = State {
            online: true,
            devices: vec![Device {
                name: "private-name".into(),
                current_ip: Some("192.0.2.123".into()),
                connection_state: "Streaming".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        assert!(buf.report().is_err());
        buf.observe(&s, true);
        for i in 1..=20 {
            let mut m = Metrics::default();
            m.summary.total_latency_ms = i as f32;
            m.summary.client_fps = 90 - i;
            s.metrics = Some(m);
            buf.observe(&s, true);
        }
        let data = buf.report().unwrap();
        assert_eq!(data["valid_samples"], 20);
        assert_eq!(data["gaps"], 1);
        assert_eq!(data["p95_sampled_latency_ms"], 19.0);
        assert_eq!(data["median_sampled_latency_ms"], 10.5);
        assert_eq!(data["min_sampled_client_fps"], 70);
        assert_eq!(data["observations"][0]["elapsed_ms"], 0);
        assert!(!data.to_string().contains("private-name"));
        assert!(!data.to_string().contains("192.0.2.123"));
    }
}
