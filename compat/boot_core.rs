//! Test-only access to the private session manager in alvr_server_core.
use super::{afs, initialize_environment, plume, plume_can_quit, SESSION_MANAGER};
use alvr_session::SessionConfig;
use std::{
    env, fs,
    os::windows::fs::OpenOptionsExt,
    sync::{atomic::Ordering, Mutex, Once},
};

static HELD: Mutex<Option<(fs::File, Vec<u8>)>> = Mutex::new(None);

// Called inside the configuration mismatch branch, with the session write
// lock already held. No preceding client-list write can trigger this fault.
pub(super) fn lock_first_change() {
    static FIRST: Once = Once::new();
    if env::var("COMPAT_LOCK_FIRST").as_deref() == Ok("1") {
        FIRST.call_once(|| {
            assert_eq!(env::var("COMPAT_BOOT").unwrap(), "first");
            assert!(std::path::Path::new(".compat-boot").is_file());
            // FILE_SHARE_READ permits status queries but prevents replacement.
            let file = fs::OpenOptions::new()
                .read(true)
                .share_mode(1)
                .open("session.json")
                .unwrap();
            let bytes = fs::read("session.json").unwrap();
            *HELD.lock().unwrap() = Some((file, bytes));
            eprintln!("BOOT_FILE_HELD");
        });
    }
}

pub fn test_unlock_session() {
    let (file, before) = HELD
        .lock()
        .unwrap()
        .take()
        .expect("session was never locked");
    let original: SessionConfig = serde_json::from_slice(&before).unwrap();
    assert!(
        before == fs::read("session.json").unwrap(),
        "locked file changed"
    );
    assert_eq!(
        SESSION_MANAGER.read().session().openvr_config,
        original.openvr_config
    );
    assert!(super::PLUME_SAVE_FAILED.load(Ordering::Relaxed));
    assert!(!plume::NEEDS_RESTART.load(Ordering::Acquire));
    drop(file);
    eprintln!("BOOT_FILE_RELEASED");
}

pub(super) fn initialize(seed: SessionConfig) {
    let root = env::current_dir().unwrap();
    assert_eq!(root.file_name().unwrap(), "server");
    assert!(root.join(".compat-boot").is_file());
    let layout = afs::Layout::new(&root);
    let path = layout.session();
    assert_eq!(path, root.join("session.json"));
    assert!(!plume_can_quit());
    assert!(!plume::NEEDS_RESTART.load(Ordering::Acquire));
    match env::var("COMPAT_BOOT").unwrap().as_str() {
        "first" => {
            assert!(!path.exists());
            assert_ne!(
                seed.openvr_config.codec,
                seed.to_settings().video.preferred_codec as u8
            );
            initialize_environment(layout);
            *SESSION_MANAGER.write().session_mut() = seed;
            assert!(path.is_file());
            eprintln!("BOOT_FRESH");
        }
        "restored" => {
            // Check the private input before ALVR opens it. Do not seed the new
            // process. Its manager must deserialize the previous process's file.
            assert!(path.is_file() && !path.is_symlink());
            let saved: SessionConfig = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
            assert_eq!(saved.server_version, seed.server_version);
            assert_eq!(saved.client_connections.len(), 1);
            let peer = &saved.client_connections["compat.client"];
            assert!(peer.trusted && peer.current_ip == Some(alvr_sockets::LOCAL_IP));
            assert_eq!(
                peer.manual_ips,
                seed.client_connections["compat.client"].manual_ips
            );
            assert!(
                serde_json::to_value(&saved.session_settings).unwrap()
                    == serde_json::to_value(&seed.session_settings).unwrap()
            );
            assert_eq!(
                saved.openvr_config.codec,
                seed.to_settings().video.preferred_codec as u8
            );
            initialize_environment(layout);
            let manager = SESSION_MANAGER.read();
            assert!(
                serde_json::to_value(manager.session()).unwrap()
                    == serde_json::to_value(&saved).unwrap()
            );
            eprintln!("BOOT_RELOADED");
        }
        _ => panic!("unexpected boot phase"),
    }
}
