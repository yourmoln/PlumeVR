//! PlumeVR compatibility probe. Each process owns one upstream core.
use alvr_client_core::{ClientCapabilities, ClientCoreContext, ClientCoreEvent};
use alvr_common::{
    glam::{Quat, UVec2, Vec3},
    log, ConnectionState, DeviceMotion, Fov, Pose, ViewParams, HAND_LEFT_ID, HEAD_ID,
};
use alvr_packets::{ClientConnectionResult, Haptics, VideoStreamingCapabilities};
use alvr_server_core::{ServerCoreContext, ServerCoreEvent};
use alvr_session::{
    ClientConnectionConfig, CodecType, CodecTypeDefaultVariant, SessionConfig,
    SocketBufferSizeDefaultVariant, SocketProtocol,
};
use alvr_sockets::{simulation_udp, stream_port, PeerType, ProtoControlSocket, HOST_IP, LOCAL_IP};
use std::{
    env, fs,
    io::{self, Write},
    process,
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const VIEW: UVec2 = UVec2::new(320, 192);
const COUNT: usize = 13;
const REJECT: usize = 6;
const TIMEOUT: Duration = Duration::from_secs(20);

fn selected_codec() -> CodecType {
    match env::var("COMPAT_CODEC").unwrap().as_str() {
        "h264" => CodecType::H264,
        "hevc" => CodecType::Hevc,
        _ => panic!("unsupported codec"),
    }
}

fn timestamp(index: usize) -> Duration {
    Duration::from_nanos(1_000_000_123 + index as u64 * 11_111_111)
}

fn head(index: usize) -> Pose {
    Pose {
        position: Vec3::new(index as f32 * 0.01, 1.6, -0.125),
        orientation: Quat::from_rotation_y(0.01 * index as f32),
    }
}

fn session() -> SessionConfig {
    let mut session = SessionConfig::default();
    if env::var("COMPAT_BOOT").as_deref() == Ok("first") {
        // Cold renderer settings must be unusable for this stream, even for H.264.
        session.openvr_config.codec = selected_codec() as u8 ^ 1;
    }
    let settings = &mut session.session_settings;
    settings.audio.game_audio.enabled = false;
    settings.audio.microphone.enabled = false;
    settings.headset.face_tracking.enabled = false;
    settings.headset.body_tracking.enabled = false;
    settings.headset.vmc.enabled = false;
    settings.video.foveated_encoding.enabled = false;
    settings.video.preferred_codec.variant = match selected_codec() {
        CodecType::H264 => CodecTypeDefaultVariant::H264,
        CodecType::Hevc => CodecTypeDefaultVariant::Hevc,
        _ => unreachable!(),
    };
    settings.video.transcoding_view_resolution.Absolute.width = VIEW.x;
    settings
        .video
        .emulated_headset_view_resolution
        .Absolute
        .width = VIEW.x;
    settings.video.preferred_fps = 89.; // Force selection of the nearest supported rate.
    let conn = &mut settings.connection;
    conn.stream_port = stream_port();
    conn.web_server_port = alvr_sockets::test_port("COMPAT_HTTP_PORT");
    conn.client_discovery.enabled = false;
    conn.client_discovery.content.auto_trust_clients = false;
    conn.enable_on_connect_script = false;
    conn.enable_on_disconnect_script = false;
    conn.wired_client_autolaunch = false;
    conn.avoid_video_glitching = true;
    conn.max_queued_server_video_frames = 2;
    for buffer in [
        &mut conn.server_send_buffer_bytes,
        &mut conn.server_recv_buffer_bytes,
        &mut conn.client_send_buffer_bytes,
        &mut conn.client_recv_buffer_bytes,
    ] {
        buffer.variant = SocketBufferSizeDefaultVariant::Custom;
        buffer.Custom = 512 * 1024;
    }
    assert!(session.client_connections.is_empty());
    session.client_connections.insert(
        "compat.client".into(),
        ClientConnectionConfig {
            display_name: "Synthetic HMD".into(),
            current_ip: None,
            manual_ips: [LOCAL_IP].into(),
            trusted: true,
            connection_state: ConnectionState::Disconnected,
        },
    );
    session
}

struct Diagnostics;
impl log::Log for Diagnostics {
    fn enabled(&self, metadata: &log::Metadata) -> bool {
        metadata.level() <= log::Level::Warn
    }
    fn log(&self, record: &log::Record) {
        if self.enabled(record.metadata()) {
            eprintln!("{}", record.args());
        }
    }
    fn flush(&self) {}
}

fn server() {
    alvr_server_core::test_session(session());
    let (core, events) = ServerCoreContext::new();
    core.start_connection();
    if rejection_only() {
        // The parent has to observe the mismatch warning AND the client's EOF
        // before it can release this isolated, single-greeting process.
        wait_for_parent();
        process::exit(0);
    }
    if env::var("COMPAT_BOOT").as_deref() == Ok("first") {
        if env::var("COMPAT_LOCK_FIRST").as_deref() == Ok("1") {
            wait_for_parent();
            alvr_server_core::test_unlock_session();
            println!("BOOT_UNLOCKED");
            io::stdout().flush().unwrap();
        }
        // The real connection thread is running. The parent acknowledges the
        // production gate only after it has checked the live API and disk.
        wait_for_parent();
        core.restart();
        assert!(
            events.try_iter().next().is_none(),
            "cold server emitted stream events"
        );
        println!("BOOT_STOPPED");
        return;
    }
    let (mut connected, mut views, mut battery, mut done) = (false, false, false, false);
    let (mut sent, mut feedback, mut requests) = (0, 0, 0);
    let mut pending = None;
    let deadline = Instant::now() + TIMEOUT;
    loop {
        let event = events
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("server timeout");
        match event {
            ServerCoreEvent::ClientConnected => {
                assert!(!connected);
                connected = true;
                println!("CONNECTED");
            }
            ServerCoreEvent::ViewsConfig(v) => {
                assert_eq!(v.local_view_transforms[0].position.x, -0.032);
                assert_eq!(v.local_view_transforms[1].position.x, 0.032);
                assert_eq!(v.fov, [Fov::default(); 2]);
                views = true;
            }
            ServerCoreEvent::Battery(b) => {
                assert!(connected && !battery);
                assert_eq!(b.device_id, *HEAD_ID);
                assert_eq!(b.gauge_value, 0.75);
                assert!(!b.is_plugged);
                battery = true;
                // The Android app waits for DecoderConfig to install its decoder callback.
                // A first IDR arrives before a decoder exists. It must provoke RequestIdr.
                let codec = alvr_server_core::test_encoder_codec();
                assert_eq!(codec, selected_codec());
                core.set_video_config_nals(fs::read("config").unwrap(), codec);
                core.send_video_nal(
                    Duration::from_millis(980),
                    fs::read("frame-0").unwrap(),
                    true,
                );
                println!("BOOTSTRAP_IDR");
            }
            ServerCoreEvent::RequestIDR => {
                assert!(battery && requests < 3);
                assert_eq!(sent, if requests < 2 { 0 } else { REJECT + 1 });
                requests += 1;
                println!("REQUEST_IDR {sent}");
            }
            ServerCoreEvent::Tracking { sample_timestamp } => {
                assert!(connected && sent < COUNT);
                assert_eq!(sample_timestamp, timestamp(sent));
                let motion = core.get_device_motion(*HEAD_ID, sample_timestamp).unwrap();
                assert!(motion.pose.position.abs_diff_eq(head(sent).position, 1e-6));
                assert!(motion
                    .pose
                    .orientation
                    .abs_diff_eq(head(sent).orientation, 1e-6));
                assert!(pending.replace(sample_timestamp).is_none());
            }
            ServerCoreEvent::GameRenderLatencyFeedback(_) => {
                feedback += 1;
                assert!(feedback < COUNT && feedback <= sent);
            }
            ServerCoreEvent::ClientDisconnected => {
                assert!(done, "premature disconnect");
                break;
            }
            _ => {}
        }
        // Control and tracking have different receive threads. Either can arrive first.
        if requests == (if sent <= REJECT { 2 } else { 3 }) {
            if let Some(ts) = pending.take() {
                let idr = sent == 0 || sent == REJECT + 1;
                let data = fs::read(format!("frame-{sent}")).unwrap();
                core.report_present(ts, Duration::ZERO);
                core.report_composed(ts, Duration::ZERO);
                core.send_video_nal(ts, data, idr);
                sent += 1;
            }
        }
        if !done && views && battery && sent == COUNT && feedback == COUNT - 1 {
            assert_eq!(requests, 3);
            assert!(core.test_has_statistics(), "empty server statistics window");
            core.send_haptics(Haptics {
                device_id: *HAND_LEFT_ID,
                duration: Duration::from_millis(25),
                frequency: 160.,
                amplitude: 0.5,
            });
            done = true;
        }
    }
    drop(core);
    println!("SERVER_OK {sent} {feedback} {requests}");
}

fn rejection_only() -> bool {
    env::var("COMPAT_NEGATIVE_ONLY").as_deref() == Ok("1")
}

// Send the same capability format as the good client. Only the ID is incompatible.
fn incompatible_client(caps: &ClientCapabilities) {
    let listener = alvr_sockets::get_server_listener(Duration::from_secs(3)).unwrap();
    println!("LISTENING");
    io::stdout().flush().unwrap();
    let (mut control, peer) =
        ProtoControlSocket::connect_to(Duration::from_secs(2), PeerType::Server(&listener))
            .unwrap_or_else(|err| panic!("negative control accept failed: {err}"));
    assert_eq!(peer, HOST_IP);
    // The parent signals readiness after the PC has entered connection_pipeline.
    wait_for_parent();
    let wire_caps =
        alvr_packets::encode_video_streaming_capabilities(&VideoStreamingCapabilities {
            default_view_resolution: caps.default_view_resolution,
            supported_refresh_rates: caps.refresh_rates.clone(),
            microphone_sample_rate: 48000,
            supports_foveated_encoding: caps.foveated_encoding,
            encoder_high_profile: caps.encoder_high_profile,
            encoder_10_bits: caps.encoder_10_bits,
            encoder_av1: caps.encoder_av1,
            multimodal_protocol: true,
            prefer_10bit: caps.prefer_10bit,
            prefer_full_range: caps.prefer_full_range,
            preferred_encoding_gamma: caps.preferred_encoding_gamma,
            prefer_hdr: caps.prefer_hdr,
        })
        .unwrap();
    control
        .send(&ClientConnectionResult::ConnectionAccepted {
            client_protocol_id: alvr_common::protocol_id_u64() ^ 1,
            display_name: "Wrong protocol".into(),
            server_ip: peer,
            streaming_capabilities: Some(wire_caps),
        })
        .unwrap();
    control.test_expect_close();
    println!("BAD_PROTOCOL_CLOSED");
}

fn track(core: &ClientCoreContext, index: usize) {
    core.send_tracking(
        timestamp(index),
        vec![(
            *HEAD_ID,
            DeviceMotion {
                pose: head(index),
                ..Default::default()
            },
        )],
        [None; 2],
        Default::default(),
    );
}

// Only bytes obtained from the real client event and callback reach this directory.
// Wait for the parent to compare them and actually decode before reporting a submit.
fn verify(name: &str, bytes: &[u8]) {
    fs::write(name, bytes).unwrap();
    println!("VERIFY {name}");
    wait_for_parent();
}

fn wait_for_parent() {
    io::stdout().flush().unwrap();
    let mut reply = String::new();
    io::stdin().read_line(&mut reply).unwrap();
    assert_eq!(reply.trim(), "ok", "verifier did not confirm");
}

fn client() {
    // Quest 3 / 3S flags from client_openxr, with synthetic dimensions and rates.
    let caps = ClientCapabilities {
        default_view_resolution: VIEW,
        refresh_rates: vec![72., 90., 120.],
        foveated_encoding: true,
        encoder_high_profile: true,
        encoder_10_bits: true,
        encoder_av1: true,
        prefer_10bit: false,
        prefer_full_range: true,
        preferred_encoding_gamma: 1.,
        prefer_hdr: false,
    };
    incompatible_client(&caps);
    if rejection_only() {
        return;
    }
    let core = ClientCoreContext::new(caps);
    let (tx, rx) = mpsc::channel();
    let (mut started, mut restarted, mut haptic) = (false, false, false);
    let (mut configs, mut received, mut tracked) = (0, 0, 0);
    let deadline = Instant::now() + TIMEOUT;
    core.resume();
    while !haptic {
        assert!(
            Instant::now() < deadline,
            "client timeout at frame {received}"
        );
        while let Some(event) = core.poll_event() {
            match event {
                ClientCoreEvent::UpdateHudMessage(msg) => {
                    if msg.contains("The streamer is restarting") {
                        assert!(!restarted && !started);
                        restarted = true;
                        println!("RESTART_RECEIVED");
                    }
                }
                ClientCoreEvent::StreamingStarted(config) => {
                    assert!(restarted && !started);
                    started = true;
                    let neg = &config.negotiated_config;
                    assert_eq!(config.server_version.to_string(), "20.14.1");
                    assert_eq!(neg.view_resolution, VIEW);
                    assert_eq!(neg.refresh_rate_hint, 90.);
                    assert_eq!(neg.game_audio_sample_rate, 0);
                    assert!(neg.use_multimodal_protocol);
                    assert!(!neg.enable_foveated_encoding && !neg.enable_hdr && neg.use_full_range);
                    assert_eq!(neg.wired, !simulation_udp());
                    assert!(matches!(
                        config.settings.connection.stream_protocol,
                        SocketProtocol::Udp
                    ));
                    assert_eq!(config.settings.connection.stream_port, stream_port());
                    assert_eq!(config.settings.video.preferred_codec, selected_codec());
                    assert!(config.settings.connection.avoid_video_glitching);
                    assert!(!config.settings.connection.client_discovery.enabled());
                    println!("STREAMING {}", if neg.wired { "tcp" } else { "udp" });
                    if env::var("COMPAT_CONTROL").unwrap() == "1" {
                        // Let the 500 ms statistics window open before the first submit.
                        thread::sleep(Duration::from_millis(550));
                    }
                    core.send_view_params([-0.032, 0.032].map(|x| ViewParams {
                        pose: Pose {
                            position: Vec3::new(x, 0., 0.),
                            ..Default::default()
                        },
                        ..Default::default()
                    }));
                    core.send_battery(*HEAD_ID, 0.75, false);
                }
                ClientCoreEvent::DecoderConfig { codec, config_nal } => {
                    assert!(started && configs < 3);
                    assert_eq!(codec, selected_codec());
                    verify(&format!("config-{configs}"), &config_nal);
                    configs += 1;
                    if configs == 1 {
                        let tx = tx.clone();
                        core.set_decoder_input_callback(Box::new(move |ts, data| {
                            tx.send((ts, data.to_vec())).unwrap();
                            ts != timestamp(REJECT) // Force real decoder backpressure handling.
                        }));
                    }
                }
                ClientCoreEvent::Haptics {
                    device_id,
                    duration,
                    amplitude,
                    frequency,
                } => {
                    assert_eq!(device_id, *HAND_LEFT_ID);
                    assert_eq!(duration, Duration::from_millis(25));
                    assert_eq!((amplitude, frequency), (0.5, 160.));
                    assert_eq!(received, COUNT);
                    haptic = true;
                }
                ClientCoreEvent::StreamingStopped => panic!("early stop"),
                ClientCoreEvent::RealTimeConfig(_) => {}
            }
        }
        if let Ok((ts, data)) = rx.try_recv() {
            assert_eq!(ts, timestamp(received));
            verify(&format!("frame-{received}"), &data);
            if received != REJECT {
                core.report_frame_decoded(ts);
                let views = core.report_compositor_start(ts);
                let center = (views[0].pose.position + views[1].pose.position) * 0.5;
                assert!(center.abs_diff_eq(head(received).position, 1e-6));
                core.report_submit(ts, Duration::ZERO);
            }
            received += 1;
        }
        if tracked == received
            && tracked < COUNT
            && configs >= (if tracked <= REJECT { 2 } else { 3 })
        {
            track(&core, tracked);
            tracked += 1;
        }
        thread::sleep(Duration::from_millis(1));
    }
    assert!(rx.try_recv().is_err());
    if env::var("COMPAT_CONTROL").unwrap() == "1" {
        println!("CHECK_CONTROL");
        wait_for_parent();
    }
    drop(core);
    println!("CLIENT_OK {received} {configs} {tracked}");
}

fn main() {
    // The upstream cores spawn their own threads. Fail closed on a background panic or hang.
    let hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        hook(info);
        process::exit(1);
    }));
    thread::spawn(|| {
        thread::sleep(TIMEOUT + Duration::from_secs(10));
        eprintln!("compatibility probe timed out");
        process::exit(2);
    });
    log::set_logger(&Diagnostics).unwrap();
    log::set_max_level(log::LevelFilter::Warn);
    assert_eq!(alvr_common::protocol_id(), "20");
    assert_ne!(
        stream_port(),
        alvr_sockets::test_port("COMPAT_CONTROL_PORT")
    );
    match env::var("COMPAT_ROLE").unwrap().as_str() {
        "server" => server(),
        "client" => client(),
        _ => panic!("unknown role"),
    }
}
