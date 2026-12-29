"""Build a headless test overlay without editing or redistributing the ALVR tree."""

from hashlib import sha256
from pathlib import Path
import runpy

PRODUCT = Path(__file__).resolve().parents[1]
REVISION = "a9f6542fa507a841f40ab4f3fcb531427cd02550"
FINGERPRINT = "1900db1cfb330d2b8b748ed0f48277a6e32ad2b77130d5e74ec65c1199cb2ece"
PROVIDER_DIGEST = "22c16005cb7f697c928969fca2c61e868f8a5c6cb8235c989010a1e8781c94e3"
CRATES = (
    "common events filesystem packets session sockets system_info server_io "
    "server_core client_core audio adb"
).split()


def sources(root: Path) -> dict[str, str]:
    """Pin the inputs even when given a copy without git metadata. Accept CRLF."""
    names = ["Cargo.toml", "Cargo.lock", "openvr/headers/openvr_driver.h"]
    for crate in CRATES:
        base = root / "alvr" / crate
        names.append(f"alvr/{crate}/Cargo.toml")
        names.extend(p.relative_to(root).as_posix() for p in base.rglob("*.rs"))
    files = {}
    digest = sha256()
    for name in sorted(names):
        raw = (root / name).read_bytes().replace(b"\r\n", b"\n")
        digest.update(name.encode() + b"\0" + sha256(raw).digest())
        files[name] = raw.decode("utf-8")
    if digest.hexdigest() != FINGERPRINT:
        raise ValueError(f"Expected ALVR v20.14.1 {REVISION} with its OpenVR submodule. "
                         f"Input digest was {digest.hexdigest()}")
    return files


def cut(text: str, start: str, end: str, replacement: str = "") -> str:
    """Replace one exact anchored interval. Fail closed if the markers drift."""
    if text.count(start) != 1:
        raise ValueError(f"Ambiguous overlay anchor {start!r}")
    pos = text.index(start)
    return text[:pos] + replacement + text[text.index(end, pos + len(start)):]


def swap(text: str, old: str, new: str = "") -> str:
    if text.count(old) != 1:
        raise ValueError(f"Ambiguous overlay replacement {old!r}")
    return text.replace(old, new)


def restrict_sockets(files: dict[str, str]) -> None:
    sockets = "alvr/sockets/src/"
    lib = sockets + "lib.rs"
    files[lib] = cut(files[lib], "pub const LOCAL_IP:", "pub const HANDSHAKE_PACKET_SIZE", """
pub const LOCAL_IP: IpAddr = IpAddr::V4(Ipv4Addr::new(127, 0, 0, 2));
pub const HOST_IP: IpAddr = IpAddr::V4(Ipv4Addr::LOCALHOST);
pub fn test_port(key: &str) -> u16 {
    let port: u16 = std::env::var(key).unwrap().parse().unwrap();
    assert!(port >= 49152);
    port
}
fn control_port() -> u16 { test_port("COMPAT_CONTROL_PORT") }
pub fn stream_port() -> u16 { test_port("COMPAT_STREAM_PORT") }
pub fn simulation_udp() -> bool {
    match std::env::var("COMPAT_MODE").unwrap().as_str() {
        "udp" => true,
        "tcp" => false,
        _ => panic!("bad COMPAT_MODE"),
    }
}
""")
    control = sockets + "control_socket.rs"
    files[control] = swap(files[control], "use super::CONTROL_PORT;", "use super::control_port;")
    files[control] = files[control].replace("CONTROL_PORT,", "control_port(),")
    # The framed reader maps EOF to a retry. For the deliberately incompatible
    # peer we need to distinguish a closed socket from a silent one.
    files[control] += """
impl ProtoControlSocket {
    pub fn test_expect_close(mut self) {
        use std::io::ErrorKind;
        self.inner.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        match std::io::Read::read(&mut self.inner, &mut [0; 1]) {
            Ok(0) => (),
            Err(e) if e.kind() == ErrorKind::ConnectionReset => (),
            result => panic!("expected close with no stream config, got {result:?}"),
        }
    }
}
"""
    tcp = sockets + "backend/tcp.rs"
    text = swap(files[tcp], "    let socket = TcpListener::bind", """
    assert!(port == crate::control_port() || port == crate::stream_port());
    let socket = TcpListener::bind""")
    text = swap(text, "    if let Some(ip) = server_ip {", """
    assert_eq!(server_address.ip(), crate::HOST_IP);
    if socket.local_addr().to_con()?.port() == crate::stream_port() {
        assert!(!crate::simulation_udp());
        eprintln!("STREAM_SOCKET tcp");
    }
    if let Some(ip) = server_ip {""")
    text = swap(text, "    let split_timeout =", """
    assert_eq!(client_ips, &[LOCAL_IP]);
    assert!(port == crate::control_port() || port == crate::stream_port());
    let split_timeout =""")
    files[tcp] = swap(text, "    let socket = TcpStream::from(socket);", """
    let socket = TcpStream::from(socket);
    assert_eq!(socket.local_addr().to_con()?.ip(), crate::HOST_IP);
    if port == crate::stream_port() {
        assert!(!crate::simulation_udp());
        eprintln!("STREAM_SOCKET tcp");
    }""")
    udp = sockets + "backend/udp.rs"
    text = swap(files[udp], "    let socket = UdpSocket::bind((LOCAL_IP, port))?.into();", """
    assert!(crate::simulation_udp());
    assert_eq!(port, crate::stream_port());
    let local = match std::env::var("COMPAT_ROLE").unwrap().as_str() {
        "server" => crate::HOST_IP,
        "client" => LOCAL_IP,
        _ => panic!("unknown role"),
    };
    let socket = UdpSocket::bind((local, port))?.into();""")
    files[udp] = swap(text, "    socket.connect((peer_ip, port))?;", """
    assert_eq!(port, crate::stream_port());
    let peer = if socket.local_addr()?.ip() == LOCAL_IP { crate::HOST_IP } else { LOCAL_IP };
    assert_eq!(peer_ip, peer);
    socket.connect((peer_ip, port))?;
    assert_eq!(socket.peer_addr()?.ip(), peer);
    eprintln!("STREAM_SOCKET udp");""")


def isolate_client(files: dict[str, str]) -> None:
    base = "alvr/client_core/"
    manifest = base + "Cargo.toml"
    files[manifest] = files[manifest].split("[lib]")[0] + """
[lib]
crate-type = ["rlib"]

[features]
link-stdcpp-shared = []

[dependencies]
alvr_audio.workspace = true
alvr_common.workspace = true
alvr_packets.workspace = true
alvr_session.workspace = true
alvr_sockets.workspace = true
alvr_system_info.workspace = true
"""
    # No host account paths, client config files, mDNS, real audio, or graphics bindings.
    files[base + "src/storage.rs"] = """
#[derive(Default)]
pub struct Config { pub hostname: String, pub protocol_id: String }
impl Config {
    pub fn load() -> Self {
        Self { hostname: "compat.client".into(), protocol_id: alvr_common::protocol_id() }
    }
    pub fn store(&self) { panic!("unexpected settings write") }
}
"""
    lib = base + "src/lib.rs"
    files[lib] = swap(swap(swap(files[lib], "mod c_api;"), "mod sockets;"),
                      "pub use logging_backend::init_logging;")
    logging = base + "src/logging_backend.rs"
    files[logging] = cut(files[logging], "use alvr_common::{", "pub struct LogMirrorData", """
use alvr_common::{DebugGroupsConfig, LogSeverity, OptLazy};
use alvr_packets::ClientControlPacket;
use std::sync::mpsc;
#[allow(dead_code)]
""").split("struct RepeatedLogEvent")[0]
    connection = base + "src/connection.rs"
    text = swap(files[connection], "    sockets::AnnouncerSocket,")
    text = swap(text, "alvr_system_info::local_ip()", "alvr_sockets::LOCAL_IP")
    text = cut(text, "        let config = Config::load();", "        let listener_socket =")
    text = cut(text, "            let mut is_broadcast_ok =", "            if let Ok(pair)")
    text = cut(text, "            if !is_broadcast_ok {", "        }\n    };\n\n    let mut connection_state_lock")
    listener = ("        let listener_socket =\n"
                "            alvr_sockets::get_server_listener(HANDSHAKE_ACTION_TIMEOUT).to_con()?;")
    # Hold only the reconnect following a failed save. This leaves a stable
    # window for the parent to query both the API and CLI before unlocking.
    text = swap(text, listener, """
        static LISTENERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let attempt = LISTENERS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let locked = std::env::var("COMPAT_LOCK_FIRST").as_deref() == Ok("1");
        if locked && attempt == 1 {
            println!("BOOT_RETRY_WAITING");
            std::io::Write::flush(&mut std::io::stdout()).unwrap();
            let mut line = String::new();
            std::io::stdin().read_line(&mut line).unwrap();
            assert_eq!(line.trim(), "retry");
        }
""" + listener + """
        if std::env::var("COMPAT_BOOT").as_deref() == Ok("first")
            && attempt == 1 + usize::from(locked) {
            println!("BOOT_LISTENING");
        }""")
    for name in ["NETWORK_UNREACHABLE_MESSAGE", "LOCAL_TRY_MESSAGE", "RETRY_CONNECT_MIN_INTERVAL"]:
        text = cut(text, f"const {name}:", "\n")
    text = cut(text, "    let microphone_sample_rate =", '    dbg_connection!("connection_pipeline: Send stream',
               "    let microphone_sample_rate = 48000;\n")
    files[connection] = swap(text, "    let settings = stream_config.settings;", """
    let settings = stream_config.settings;
    assert!(!settings.audio.game_audio.enabled() && !settings.audio.microphone.enabled());
    assert_eq!(settings.connection.stream_port, alvr_sockets::stream_port());""")


def isolate_server(files: dict[str, str], control: bool, boot: bool) -> None:
    base = "alvr/server_core/src/"
    lib = base + "lib.rs"
    text = swap(files[lib], "mod sockets;\n")
    if not control:
        text = swap(text, "    ffi::OsStr,\n")
        text = cut(text, "pub fn notify_restart_driver()", "pub fn settings()",
                   "pub fn notify_restart_driver() {}\n\n")
        text = swap(text, "mod web_server;\n")
        text = cut(text, "        let webserver_runtime =", "        (\n            Self {")
        text = swap(text, "webserver_runtime: Some(webserver_runtime),", "webserver_runtime: None,")
    else:
        # The product overlay suppresses driver restart. No dashboard or websocket
        # requests may reach their handlers, even from other local processes.
        if "plume::NEEDS_RESTART.store(" not in text or "sysinfo::System::" in text:
            raise ValueError("expected PlumeVR restart flag without process discovery")
        api = base + "web_server.rs"
        web = files[api]
        if '"127.0.0.1".parse().unwrap(),' not in web or '"0.0.0.0"' in web:
            raise ValueError("the product API must listen on loopback only")
        files[api] = swap(web, "    let mut response = match request.uri().path() {", """
    if request.method() != Method::GET ||
        !matches!(request.uri().path(), "/api/plume/status" | "/api/plume/session") {
        return reply(StatusCode::FORBIDDEN);
    }
    let mut response = match request.uri().path() {""")
    text = swap(text, "pub fn notify_restart_driver() {", """
pub fn test_session(session: alvr_session::SessionConfig) {
    assert!(FILESYSTEM_LAYOUT.get().is_none());
    let settings = session.to_settings();
    assert!(!settings.audio.game_audio.enabled() && !settings.audio.microphone.enabled());
    assert!(!settings.headset.face_tracking.enabled() && !settings.headset.body_tracking.enabled());
    assert!(!settings.headset.vmc.enabled() && !settings.connection.client_discovery.enabled());
    assert!(!settings.connection.enable_on_connect_script && !settings.connection.enable_on_disconnect_script);
    assert!(!settings.extra.capture.startup_video_recording && !settings.extra.capture.rolling_video_files.enabled());
    assert_eq!(settings.connection.stream_port, alvr_sockets::stream_port());
    *SESSION_MANAGER.write().session_mut() = session;
    // Initialize the in-memory manager before giving the status API a private
    // installation identity. It must never load the CLI's temporary snapshot.
    let directory = std::env::current_dir().unwrap();
    assert_eq!(directory.file_name().unwrap(), "server");
    assert!(!directory.join("session.json").exists());
    FILESYSTEM_LAYOUT.set(afs::Layout::new(&directory)).unwrap();
}

impl ServerCoreContext {
    pub fn test_has_statistics(&self) -> bool {
        self.connection_context.statistics_manager.read().as_ref()
            .is_some_and(|s| !s.motion_to_photon_latency_average().is_zero())
    }
}

pub fn test_encoder_codec() -> CodecType {
    let manager = SESSION_MANAGER.read();
    let codec = match manager.session().openvr_config.codec {
        0 => CodecType::H264,
        1 => CodecType::Hevc,
        _ => panic!("unexpected codec in renderer configuration"),
    };
    assert_eq!(manager.settings().video.preferred_codec, codec);
    codec
}

pub fn notify_restart_driver() {
    println!("RESTART_SUPPRESSED");
""")
    if boot:
        text = cut(text, "    *SESSION_MANAGER.write().session_mut() = session;",
                   "\n}\n\nimpl ServerCoreContext {\n    pub fn test_has_statistics",
                   "    probe_boot::initialize(session);")
        text = swap(text, 'println!("RESTART_SUPPRESSED");', 'println!("RESTART_REQUESTED");')
        text = swap(text, "            session_manager_lock.session_mut().openvr_config =",
                    '            eprintln!("BOOT_CACHE_RECOMPUTE");\n'
                    '            session_manager_lock.session_mut().openvr_config =')
        text += "\nmod probe_boot;\npub use probe_boot::test_unlock_session;\n"
        files[base + "probe_boot.rs"] = Path(__file__).with_name("boot_core.rs").read_text(encoding="utf-8")
    else:
        text += '\npub fn test_unlock_session() { panic!("requires boot overlay") }\n'
    files[lib] = text
    path = base + "connection.rs"
    text = files[path]
    for line in ["    sockets::WelcomeSocket,", "use alvr_adb::{WiredConnection, WiredConnectionStatus};"]:
        text = swap(text, line + "\n")
    text = swap(text, "{AdbEvent, ButtonEvent,", "{ButtonEvent,")
    text = swap(text, "Builder, CONTROL_PORT,", "Builder,")
    text = swap(text, "net::{IpAddr, Ipv4Addr}", "net::IpAddr")
    # Upstream treats a timed-out greeting as normal for USB and returns Ok.
    # Make this branch visible in the probe's diagnostics without changing it.
    text = swap(text, 'debug!("Failed to recive client connection packet.',
                'warn!("Failed to receive client connection packet.')
    # Coordinate ONLY the synthetic malformed greeting. Let the PC finish
    # opening and cloning its socket before the test client writes to it.
    # The diagnostic travels via stdout. There are no extra bytes on the wire.
    text = swap(text, "    let connection_result = match proto_socket.recv(", """
    static FIRST_GREETING: std::sync::Once = std::sync::Once::new();
    FIRST_GREETING.call_once(|| {
        if std::env::var("COMPAT_BOOT").as_deref() != Ok("restored") {
            println!("READY_FOR_NEGATIVE");
        }
        std::io::Write::flush(&mut std::io::stdout()).unwrap();
    });
    let connection_result = match proto_socket.recv(""")
    # Leave manual-IP selection, try_connect, negotiation and media threads intact.
    text = cut(text, "    let mut welcome_socket =", "    while *lifecycle_state.read()")
    text = cut(text, '        dbg_connection!("handshake_loop: Try connect to wired',
               '        dbg_connection!("handshake_loop: Try connect to manual')
    text = cut(text, "        let discovery_config =", '    alvr_common::dbg_connection!("handshake_loop: Joining',
               "        thread::sleep(RETRY_CONNECT_MIN_INTERVAL);\n    }\n\n")
    if boot:
        change = "    if session_manager_lock.session().openvr_config != new_openvr_config {"
        text = swap(text, change, change + "\n        crate::probe_boot::lock_first_change();")
        restart = "        control_sender.send(&ServerControlPacket::Restarting).ok();"
        text = swap(text, restart, '        eprintln!("BOOT_SEND_RESTART");\n' + restart)
        # Observe the actual guard twice, including a chance for the client to
        # reconnect. Observe even attempted sends on the old socket.
        sleep = "            thread::sleep(Duration::from_millis(250));"
        text = swap(text, sleep, """
            static TICKS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            if TICKS.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
                println!("RESTART_GATE_HELD");
            }
""" + sleep)
        # A failed TCP dial never enters connection_pipeline. Keep it visible
        # separately from a control connection that could negotiate a session.
        text = swap(text, "        PeerType::AnyClient(client_ips.keys().cloned().collect()),\n    )?;", """
        PeerType::AnyClient(client_ips.keys().cloned().collect()),
    ).inspect_err(|e| eprintln!("BOOT_DIAL_FAILED {e}"))?;
    eprintln!("BOOT_CONTROL_OPEN");""")
        start = "    control_sender\n        .send(&ServerControlPacket::StartStream)"
        text = swap(text, start, '    eprintln!("BOOT_START_STREAM");\n' + start)
    files[path] = swap(text, "let wired = client_ip.is_loopback();",
                       "let wired = client_ip.is_loopback() && !alvr_sockets::simulation_udp();")


def write_sources(destination: Path, files: dict[str, str]) -> None:
    for relative, text in files.items():
        path = destination / relative
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(text, encoding="utf-8", newline="\n")


def prepare(root: Path, destination: Path, control: bool = False,
            transport: bool = False, receive: bool = False, boot: bool = False) -> None:
    files = sources(root)
    destination.mkdir()
    if boot:
        control = True
        provider = "alvr/server_openvr/src/lib.rs"
        data = (root / provider).read_bytes().replace(b"\r\n", b"\n")
        if sha256(data).hexdigest() != PROVIDER_DIGEST:
            raise ValueError("unexpected ALVR v20.14.1 OpenVR provider")
        # boot/apply.py expects the real provider alongside the core. Apply both
        # parts, but never build or load the native driver in the headless test.
        write_sources(destination, {provider: data.decode("utf-8")})
        files["Cargo.toml"] = swap(files["Cargo.toml"], 'members = ["alvr/*"]',
                                   'members = ["alvr/*"]\nexclude = ["alvr/server_openvr"]')
    if control:
        # Follow the production order for the headless Rust paths. Native GPU
        # and SteamVR provider code is never linked into the probe.
        write_sources(destination, files)
        script = PRODUCT / "control" / "overlay.py"
        runpy.run_path(str(script))["apply"](destination)
        if boot:
            runpy.run_path(str(PRODUCT / "boot" / "apply.py"))["apply"](destination)
            runpy.run_path(str(PRODUCT / "boot" / "persistence.py"))["apply"](destination)
        for relative in files:
            files[relative] = (destination / relative).read_text(encoding="utf-8")
    restrict_sockets(files)
    isolate_client(files)
    isolate_server(files, control, boot)
    files["Cargo.toml"] += """
[package]
name = "compat-probe"
edition.workspace = true
version.workspace = true
publish = false

[dependencies]
alvr_common.workspace = true
alvr_packets.workspace = true
alvr_session.workspace = true
alvr_sockets.workspace = true
alvr_server_core.workspace = true
alvr_client_core.workspace = true

[profile.dev]
debug = 0
"""
    files["src/main.rs"] = Path(__file__).with_name("probe.rs").read_text(encoding="utf-8")
    write_sources(destination, files)
    # Each process gets its own copy when only one side opts in to an overlay.
    for enabled, name in ((transport, "transport"), (receive, "receive")):
        if enabled:
            runpy.run_path(str(PRODUCT / name / "apply.py"))["apply"](destination)
    stream = (destination / "alvr/sockets/src/stream_socket.rs").read_text(encoding="utf-8")
    if ("plume_receive::Reader::new(" in stream) != receive or ("mod plume_video;" in stream) != transport:
        raise ValueError("unexpected socket implementation in prepared tree")
