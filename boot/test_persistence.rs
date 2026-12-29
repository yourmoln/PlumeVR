//! Compiled only in the private test copy as a child of web_server.
use super::{http_api, ConnectionContext, SESSION_MANAGER};
use alvr_common::{
    parking_lot::{Mutex, RwLock},
    ConnectionState,
};
use alvr_packets::ClientListAction;
use alvr_server_io::ServerSessionManager;
use alvr_session::SessionConfig;
use hyper::{Body, Method, Request, StatusCode};
use serde_json::{json, Value};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
};

struct Scratch(PathBuf);

impl Scratch {
    fn new(label: &str) -> Self {
        let root = PathBuf::from(std::env::var_os("PLUME_TEST_DIR").unwrap());
        let dir = root.join(format!("会话 {label} {}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        Self(dir)
    }
    fn path(&self) -> PathBuf {
        self.0.join("session.json")
    }
    fn only_session(&self) {
        let files: Vec<_> = fs::read_dir(&self.0)
            .unwrap()
            .map(|f| f.unwrap().path())
            .collect();
        assert_eq!(files, vec![self.path()]);
    }
}

fn disk(p: &Path) -> Value {
    serde_json::from_slice(&fs::read(p).unwrap()).unwrap()
}

fn lock(p: &Path) -> fs::File {
    use std::os::windows::fs::OpenOptionsExt;
    // Permit readers. Deny writes and replacement of the live destination.
    fs::OpenOptions::new()
        .read(true)
        .share_mode(1)
        .open(p)
        .unwrap()
}

fn fixture() -> Value {
    let mut doc = json!(SessionConfig::default());
    doc["session_settings"]["connection"]["web_server_port"] = json!(19042);
    doc["client_connections"]["headset"] = json!({
        "display_name":"模拟头显","trusted":false,"manual_ips":["192.0.2.9","192.0.2.2"],
        "current_ip":null,"connection_state":"Disconnected","extension":{"v":42}
    });
    doc["extension"] = json!({"opaque":[false, null, 1234567890]});
    doc["session_settings"]["video"]["vendor"] = json!({"enabled":true});
    doc["openvr_config"]["vendor"] = json!("untouched");
    doc
}

fn connection() -> ConnectionContext {
    // No OpenVR, discovery, HTTP listener or streaming workers.
    ConnectionContext {
        events_sender: mpsc::channel().0,
        statistics_manager: Default::default(),
        bitrate_manager: Mutex::new(crate::BitrateManager::new(5, 72.0)),
        tracking_manager: RwLock::new(crate::TrackingManager::new(5)),
        decoder_config: Default::default(),
        video_mirror_sender: Default::default(),
        video_recording_file: Default::default(),
        connection_threads: Default::default(),
        clients_to_be_removed: Default::default(),
        video_channel_sender: Default::default(),
        haptics_sender: Default::default(),
    }
}

async fn post(ctx: &ConnectionContext, data: Value) -> StatusCode {
    let request = Request::builder()
        .method(Method::POST)
        .uri("/api/dashboard-request")
        .header("X-ALVR", "true")
        .header("Content-Type", "application/json")
        .body(Body::from(data.to_string()))
        .unwrap();
    http_api(ctx, request).await.unwrap().status()
}

async fn snapshot(ctx: &ConnectionContext, path: &str) -> Value {
    let request = Request::builder()
        .method(Method::GET)
        .uri(path)
        .header("X-ALVR", "true")
        .body(Body::empty())
        .unwrap();
    let response = http_api(ctx, request).await.unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&hyper::body::to_bytes(response.into_body()).await.unwrap()).unwrap()
}

fn client(action: &str) -> Value {
    json!({"UpdateClientList":{"hostname":"headset","action":action}})
}

fn fps(value: f32) -> Value {
    json!({"SetValues":[{"path":[{"Name":"session_settings"},{"Name":"video"},
        {"Name":"preferred_fps"}],"value":value}]})
}

// One process-global manager and OnceLock. Keep every route check in this test.
#[tokio::test]
async fn plume_persistence_http() {
    let dir = Scratch::new("HTTP");
    let p = dir.path();
    let mut expected = fixture();
    let initial = serde_json::to_vec(&expected).unwrap();
    fs::write(&p, [b"\xef\xbb\xbf".as_slice(), &initial].concat()).unwrap();
    crate::initialize_environment(alvr_filesystem::Layout::new(&dir.0));
    let ctx = connection();
    assert_eq!(
        fs::read(&p).unwrap(),
        initial,
        "strip BOM once, preserve bytes"
    );
    assert_eq!(
        SESSION_MANAGER.read().settings().connection.web_server_port,
        19042
    );
    let old_hz = SESSION_MANAGER.read().settings().video.preferred_fps;
    let old_session = snapshot(&ctx, "/api/plume/session").await;
    let old_status = snapshot(&ctx, "/api/plume/status").await;
    assert_eq!(old_status["clients"]["headset"]["trusted"], false);
    let hold = lock(&p);
    let mut replacement = old_session["session"].clone();
    replacement["session_settings"]["video"]["preferred_fps"] = json!(90.0);
    for change in [
        client("Trust"),
        client("RemoveEntry"),
        fps(90.0),
        json!({"UpdateSession":replacement}),
    ] {
        let status = post(&ctx, change).await;
        assert_eq!(status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(fs::read(&p).unwrap(), initial);
        assert_eq!(snapshot(&ctx, "/api/plume/status").await, old_status);
        assert_eq!(snapshot(&ctx, "/api/plume/session").await, old_session);
        assert_eq!(
            SESSION_MANAGER.read().settings().video.preferred_fps,
            old_hz
        );
        assert!(ctx.clients_to_be_removed.lock().is_empty());
        dir.only_session();
    }
    let mut bad = fps(90.0);
    bad["SetValues"]
        .as_array_mut()
        .unwrap()
        .push(json!({"path":[{"Name":"bad"}],"value":1}));
    assert_eq!(post(&ctx, bad).await, StatusCode::BAD_REQUEST);
    let mut wrong = fps(90.0);
    wrong["SetValues"][0]["value"] = json!("wrong");
    assert_eq!(post(&ctx, wrong).await, StatusCode::BAD_REQUEST);
    let mut overflow = fps(90.0);
    overflow["SetValues"][0]["value"] = json!(1.0e100);
    assert_eq!(post(&ctx, overflow).await, StatusCode::BAD_REQUEST);
    assert_eq!(snapshot(&ctx, "/api/plume/session").await, old_session);
    assert_eq!(post(&ctx, fps(old_hz)).await, StatusCode::OK);
    drop(hold);
    assert_eq!(post(&ctx, client("Trust")).await, StatusCode::OK);
    expected["client_connections"]["headset"]["trusted"] = json!(true);
    assert_eq!(disk(&p), expected);
    assert_eq!(post(&ctx, fps(90.0)).await, StatusCode::OK);
    expected["session_settings"]["video"]["preferred_fps"] = json!(90.0);
    assert_eq!(disk(&p), expected);
    assert_eq!(SESSION_MANAGER.read().settings().video.preferred_fps, 90.0);
    assert_eq!(
        snapshot(&ctx, "/api/plume/status").await["clients"]["headset"]["trusted"],
        true
    );
    let hold = lock(&p);
    for repeated in [client("Trust"), fps(90.0), json!({"SetValues":[]})] {
        assert_eq!(post(&ctx, repeated).await, StatusCode::OK);
    }
    SESSION_MANAGER.write().session_mut().commit().unwrap();
    let manager = ServerSessionManager::new(Some(p.clone()));
    assert!(manager.client_list()["headset"].trusted);
    assert_eq!(manager.settings().video.preferred_fps, 90.0);
    drop(hold);

    let ips = |a: &str, b: &str| {
        json!({"UpdateClientList":{
            "hostname":"headset", "action":{"SetManualIps":[a,b]}
        }})
    };
    assert_eq!(
        post(&ctx, ips("192.0.2.8", "192.0.2.2")).await,
        StatusCode::OK
    );
    expected["client_connections"]["headset"]["manual_ips"] = json!(["192.0.2.2", "192.0.2.8"]);
    assert_eq!(disk(&p), expected);
    let hold = lock(&p);
    assert_eq!(
        post(&ctx, ips("192.0.2.2", "192.0.2.8")).await,
        StatusCode::OK
    );
    drop(hold);

    let streaming = ClientListAction::SetConnectionState(ConnectionState::Streaming);
    SESSION_MANAGER
        .write()
        .update_client_list("headset".into(), streaming);
    let active = snapshot(&ctx, "/api/plume/status").await;
    let bytes = fs::read(&p).unwrap();
    let hold = lock(&p);
    assert_eq!(
        post(&ctx, client("RemoveEntry")).await,
        StatusCode::INTERNAL_SERVER_ERROR
    );
    assert!(ctx.clients_to_be_removed.lock().is_empty());
    assert_eq!(snapshot(&ctx, "/api/plume/status").await, active);
    assert_eq!(fs::read(&p).unwrap(), bytes);
    dir.only_session();
    drop(hold);
    assert_eq!(post(&ctx, client("RemoveEntry")).await, StatusCode::OK);
    expected["client_connections"] = json!({});
    assert_eq!(disk(&p), expected);
    assert_eq!(
        snapshot(&ctx, "/api/plume/status").await["clients"],
        json!({})
    );
    assert!(!ServerSessionManager::new(Some(p.clone()))
        .client_list()
        .contains_key("headset"));
    for action in ["Trust", "RemoveEntry"] {
        assert!(post(&ctx, client(action)).await.is_client_error());
    }
    let discover = ClientListAction::AddIfMissing {
        trusted: false,
        manual_ips: vec![],
    };
    SESSION_MANAGER
        .write()
        .update_client_list("headset".into(), discover.clone());
    assert!(SESSION_MANAGER.read().client_list().is_empty());
    SESSION_MANAGER.write().update_client_list(
        "headset".into(),
        ClientListAction::SetConnectionState(ConnectionState::Disconnected),
    );
    SESSION_MANAGER
        .write()
        .update_client_list("headset".into(), discover);
    assert!(!SESSION_MANAGER.read().client_list()["headset"].trusted);
    assert_eq!(post(&ctx, client("RemoveEntry")).await, StatusCode::OK);
    assert_eq!(disk(&p), expected);
    let before = snapshot(&ctx, "/api/plume/session").await;
    fs::write(&p, b"external editor").unwrap();
    assert_eq!(post(&ctx, fps(80.0)).await, StatusCode::CONFLICT);
    assert_eq!(post(&ctx, fps(90.0)).await, StatusCode::CONFLICT);
    assert_eq!(fs::read(&p).unwrap(), b"external editor");
    assert_eq!(snapshot(&ctx, "/api/plume/session").await, before);
    dir.only_session();
}

#[test]
fn plume_persistence_guard_and_recovery() {
    let dir = Scratch::new("guard");
    let p = dir.path();
    let mut m = ServerSessionManager::new(Some(p.clone()));
    m.session_mut().commit().unwrap();
    let original = fs::read(&p).unwrap();
    let hold = lock(&p);
    let width = m.session().openvr_config.eye_resolution_width;
    m.session_mut().openvr_config.eye_resolution_width = width + 32;
    assert_eq!(m.session().openvr_config.eye_resolution_width, width);
    let mut edit = m.session_mut();
    edit.openvr_config.eye_resolution_width = width + 32;
    assert!(edit.commit().is_err());
    assert_eq!(m.session().openvr_config.eye_resolution_width, width);
    assert_eq!(fs::read(&p).unwrap(), original);
    m.session_mut().commit().unwrap();
    drop(hold);
    m.session_mut().openvr_config.eye_resolution_width = width + 32;
    assert_eq!(
        disk(&p)["openvr_config"]["eye_resolution_width"],
        width + 32
    );
    dir.only_session();

    for invalid in [b"".as_slice(), b"broken", b"{}", b"\xff"] {
        fs::write(&p, invalid).unwrap();
        let mut m = ServerSessionManager::new(Some(p.clone()));
        assert!(m.session_mut().commit().is_err());
        assert_eq!(fs::read(&p).unwrap(), invalid);
    }
    fs::write(&p, &original).unwrap();
    let mut a = ServerSessionManager::new(Some(p.clone()));
    let mut b = ServerSessionManager::new(Some(p.clone()));
    a.session_mut().openvr_config.eye_resolution_width = width + 128;
    let mut stale = b.session_mut();
    stale.openvr_config.eye_resolution_width = width + 256;
    assert!(stale.commit().is_err());
    assert_eq!(
        disk(&p)["openvr_config"]["eye_resolution_width"],
        width + 128
    );
    assert_eq!(b.session().openvr_config.eye_resolution_width, width);
    dir.only_session();

    let mut missing = ServerSessionManager::new(Some(dir.0.join("blocked/session.json")));
    fs::write(dir.0.join("blocked"), b"occupied by a file").unwrap();
    let mut edit = missing.session_mut();
    edit.openvr_config.eye_resolution_width = width + 32;
    assert!(edit.commit().is_err());
    assert_eq!(missing.session().openvr_config.eye_resolution_width, width);

    let mut memory = ServerSessionManager::new(None);
    memory.session_mut().openvr_config.eye_resolution_width = 1600;
    assert_eq!(memory.session().openvr_config.eye_resolution_width, 1600);
}

#[test]
fn plume_persistence_atomic_reader() {
    use std::sync::{
        atomic::{AtomicBool, Ordering},
        Barrier,
    };
    let dir = Scratch::new("parallel");
    let p = dir.path();
    let mut m = ServerSessionManager::new(Some(p.clone()));
    m.session_mut().commit().unwrap();
    let ready = Barrier::new(2);
    let done = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let reader = scope.spawn(|| {
            ready.wait();
            let mut reads = 0;
            loop {
                let bytes = fs::read(&p).unwrap();
                let config: SessionConfig = serde_json::from_slice(&bytes).unwrap();
                assert!(matches!(
                    config.openvr_config.eye_resolution_width,
                    800 | 832
                ));
                reads += 1;
                if done.load(Ordering::Acquire) {
                    break;
                }
            }
            reads
        });
        ready.wait();
        let mut result = Ok(());
        for i in 0..24 {
            let mut edit = m.session_mut();
            edit.openvr_config.eye_resolution_width = if i % 2 == 0 { 832 } else { 800 };
            result = edit.commit();
            if result.is_err() {
                break;
            }
        }
        done.store(true, Ordering::Release);
        result.unwrap();
        assert!(reader.join().unwrap() > 0);
    });
    dir.only_session();
}

#[test]
fn plume_persistence_cleanup_and_retry() {
    let dir = Scratch::new("cleanup");
    let p = dir.path();
    let mut data = fixture();
    let mut paired = data["client_connections"]["headset"].clone();
    paired["trusted"] = json!(true);
    paired["connection_state"] = json!("Streaming");
    paired["current_ip"] = json!("192.0.2.9");
    data["client_connections"]["trusted"] = paired;
    fs::write(&p, data.to_string()).unwrap();
    let mut m = ServerSessionManager::new(Some(p.clone()));
    m.clean_client_list();
    assert_eq!(m.client_list().len(), 1);
    let mut expected = data;
    expected["client_connections"]
        .as_object_mut()
        .unwrap()
        .remove("headset");
    expected["client_connections"]["trusted"]["connection_state"] = json!("Disconnected");
    expected["client_connections"]["trusted"]["current_ip"] = Value::Null;
    assert_eq!(disk(&p), expected);
    let hold = lock(&p);
    m.clean_client_list();
    m.session_mut().commit().unwrap();
    m.update_client_list(
        "trusted".into(),
        ClientListAction::SetConnectionState(ConnectionState::Streaming),
    );
    assert_eq!(
        m.client_list()["trusted"].connection_state,
        ConnectionState::Streaming
    );
    assert!(m
        .try_update_client_list("trusted".into(), ClientListAction::RemoveEntry)
        .is_err());
    assert_eq!(disk(&p), expected);
    drop(hold);
    m.session_mut().commit().unwrap();
    expected["client_connections"]["trusted"]["connection_state"] = json!("Streaming");
    assert_eq!(disk(&p), expected);
    dir.only_session();
}
