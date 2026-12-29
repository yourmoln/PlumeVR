use super::*;
use alvr_session::{DecoderLatencyLimiter, SessionConfig};

fn config(adaptive: bool) -> BitrateConfig {
    let mut cfg = SessionConfig::default().to_settings().video.bitrate;
    cfg.mode = if adaptive {
        BitrateMode::Adaptive {
            saturation_multiplier: 0.85,
            max_throughput_mbps: Switch::Enabled(185),
            min_throughput_mbps: Switch::Enabled(10),
            max_network_latency_ms: Switch::Enabled(12),
            encoder_latency_limiter: Switch::Disabled,
            decoder_latency_limiter: Switch::Enabled(DecoderLatencyLimiter {
                max_decoder_latency_ms: 10,
                latency_overstep_frames: 3,
                latency_overstep_multiplier: 0.85,
            }),
        }
    } else {
        BitrateMode::ConstantMbps(65)
    };
    cfg
}

#[test]
fn normal_decisions_match_including_loss_and_reordering() {
    for adaptive in [false, true] {
        let cfg = config(adaptive);
        let mut old = original::BitrateManager::new(256, 90.0);
        let mut new = BitrateManager::new(256, 90.0);
        for frame in 1..=20_000u64 {
            let ts = Duration::from_micros(frame * 11111);
            // Simulated frame times are deterministic. Do not derive an
            // adaptive frame rate from how fast this test machine runs.
            old.report_frame_present(&Switch::Disabled);
            new.report_frame_present(&Switch::Disabled);
            let bytes = (50_000 + (frame * 911) % 120_000) as usize;
            let encode = Duration::from_micros(3200 + frame % 57);
            old.report_frame_encoded(ts, encode, bytes);
            new.report_frame_encoded(ts, encode, bytes);
            if frame > 6 && frame % 17 != 0 {
                let lag = if frame % 83 == 0 { 5 } else { 3 };
                let at = ts - Duration::from_micros(lag * 11111);
                let net = Duration::from_millis(frame % 16);
                let decode = Duration::from_millis(frame % 19);
                old.report_frame_latencies(&cfg.mode, at, net, decode);
                new.report_frame_latencies(&cfg.mode, at, net, decode);
            }
            assert_eq!(old.decision(&cfg), new.decision(&cfg), "frame {frame}");
            assert_eq!(old.pending(), new.pending());
        }
        assert!(!new.plume_evicted);
    }
}

#[test]
fn missing_or_zero_feedback_is_bounded_and_recovers() {
    let cfg = config(true);
    let sample = Duration::from_millis(3);
    for hz in [72u64, 90, 120] {
        for zero in [false, true] {
            let mut old = original::BitrateManager::new(256, hz as f32);
            let mut new = BitrateManager::new(256, hz as f32);
            let mut ts = Duration::ZERO;
            for frame in 1..=hz * 3600 {
                ts = Duration::from_nanos(frame * 1_000_000_000 / hz);
                let bytes = 30_000 + (frame % 100_000) as usize;
                old.report_frame_encoded(ts, sample, bytes);
                new.report_frame_encoded(ts, sample, bytes);
                if zero {
                    old.report_frame_latencies(&cfg.mode, ts, Duration::ZERO, sample);
                    new.report_frame_latencies(&cfg.mode, ts, Duration::ZERO, sample);
                }
            }
            let size = std::mem::size_of::<(Duration, usize)>();
            println!(
                "hz={hz} zero={zero} pending={} -> {} reserved={} -> {} bytes",
                old.pending().0,
                new.pending().0,
                old.pending().1 * size,
                new.pending().1 * size
            );
            assert_eq!(old.pending().0, (hz * 3600) as usize);
            assert_eq!(new.pending(), (PLUME_PENDING_FRAMES, PLUME_PENDING_FRAMES));
            assert_eq!(old.decision(&cfg), new.decision(&cfg));
            old.report_frame_latencies(&cfg.mode, ts, sample, sample);
            new.report_frame_latencies(&cfg.mode, ts, sample, sample);
            assert_eq!(old.decision(&cfg), new.decision(&cfg));
            assert_eq!((old.pending().0, new.pending().0), (0, 0));
        }
    }
}

#[test]
fn expired_feedback_keeps_newer_entries_and_decoder_guard() {
    let mut b = BitrateManager::new(256, 90.0);
    let cfg = config(true);
    let sample = Duration::from_millis(4);
    for i in 0..PLUME_PENDING_FRAMES + 3 {
        b.report_frame_encoded(Duration::from_millis(i as u64), sample, 90_000 + i);
    }
    let net_before = b.network_latency_average.get_average();
    for n in 0..3 {
        b.report_frame_latencies(
            &cfg.mode,
            Duration::from_millis(n),
            sample,
            Duration::from_millis(30),
        );
    }
    assert_eq!(b.pending().0, PLUME_PENDING_FRAMES);
    assert_eq!(b.network_latency_average.get_average(), net_before);
    assert!(b.dynamic_decoder_max_bytes_per_frame < f32::MAX);
    b.report_frame_latencies(&cfg.mode, Duration::from_millis(3), sample, sample);
    assert_eq!(b.pending().0, PLUME_PENDING_FRAMES - 1);
    assert_ne!(b.network_latency_average.get_average(), net_before);
}
