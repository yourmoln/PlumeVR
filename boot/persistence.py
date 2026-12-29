"""Transactional session writes for a disposable ALVR v20.14.1 PC tree.

Run after control/overlay.py. The lifecycle overlay may run before or after this
one. Keep its connection loop, restart policy and other HTTP routes intact.
"""
from pathlib import Path
import tempfile
import tomllib


def _once(text: str, old: str, new: str) -> str:
    if text.count(old) != 1:
        raise ValueError(f"Unexpected ALVR persistence anchor: {old[:90]!r}")
    return text.replace(old, new, 1)


def _section(text: str, start: str, end: str, replacement: str) -> str:
    if text.count(start) != 1 or text.count(end) != 1:
        raise ValueError(f"Unexpected ALVR persistence section: {start!r} .. {end!r}")
    first = text.index(start)
    last = text.index(end, first)
    return text[:first] + replacement + text[last:]


# Kept in this overlay so the builder needs no new crate or build step.
_FILE = r'''//! Single writer under SESSION_MANAGER. Never truncate a live session.
use alvr_common::anyhow::Result;
use alvr_session::SessionConfig;
use serde_json::{self as json, Value};
use std::{
    fs::{self, OpenOptions},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

const BOM: &[u8] = b"\xef\xbb\xbf";

pub(super) struct SessionFile {
    pub path: PathBuf,
    // Only advance after a successful replacement. None means missing at load.
    bytes: Option<Vec<u8>>,
    unavailable: bool,
}

fn read(path: &Path) -> io::Result<Option<Vec<u8>>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

// Apply only typed changes. A serde round trip alone would discard extension
// keys, e.g. under session_settings.video or inside a retained client record.
fn patch(doc: &mut Value, old: &Value, new: &Value) {
    if old == new {
        return;
    }
    match (doc, old, new) {
        (Value::Object(out), Value::Object(a), Value::Object(b)) => {
            out.retain(|k, _| !a.contains_key(k) || b.contains_key(k));
            for (k, v) in b {
                // manual_ips is a HashSet. Its sorted comparison order need
                // not be the order in the original document.
                if k == "manual_ips" && a.get(k) != Some(v) {
                    out.insert(k.clone(), v.clone());
                } else if let (Some(src), Some(dst)) = (a.get(k), out.get_mut(k)) {
                    patch(dst, src, v);
                } else if a.get(k) != Some(v) {
                    out.insert(k.clone(), v.clone());
                }
            }
        }
        (Value::Array(out), Value::Array(a), Value::Array(b))
            if a.len() == b.len() && out.len() == a.len() =>
        {
            for ((dst, prev), next) in out.iter_mut().zip(a).zip(b) {
                patch(dst, prev, next);
            }
        }
        (slot, _, value) => *slot = value.clone(),
    }
}

impl SessionFile {
    pub fn open(path: PathBuf) -> (Self, SessionConfig) {
        let mut file = Self { path, bytes: None, unavailable: false };
        let load = || -> Result<_> {
            let Some(bytes) = read(&file.path)? else {
                return Ok((None, SessionConfig::default()));
            };
            let data = bytes.strip_prefix(BOM).unwrap_or(&bytes);
            let session = json::from_slice::<SessionConfig>(data)?;
            Ok((Some(bytes), session))
        };
        match load() {
            Ok((bytes, session)) => {
                file.bytes = bytes;
                (file, session)
            }
            Err(e) => {
                // Never replace an unreadable or incompatible file with defaults.
                // Require a fresh load even if another process later removes it.
                file.unavailable = true;
                alvr_common::error!("Cannot load session, preserving original: {e:#}");
                (file, SessionConfig::default())
            }
        }
    }

    fn check(&self) -> io::Result<()> {
        if read(&self.path)? != self.bytes {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "Session changed or was unreadable at startup. Reload before editing",
            ));
        }
        Ok(())
    }

    pub fn commit(&mut self, old: &Value, new: &Value) -> Result<()> {
        if self.unavailable {
            return Err(io::Error::new(io::ErrorKind::InvalidData,
                "Cannot edit an unreadable session. Reload after recovery").into());
        }
        let output = if let Some(bytes) = &self.bytes {
            let data = bytes.strip_prefix(BOM).unwrap_or(bytes);
            if old == new {
                if data.len() == bytes.len() {
                    return Ok(self.check()?);
                }
                // The native settings reader also needs a BOM-free document.
                data.to_vec()
            } else {
                let mut doc: Value = json::from_slice(data)?;
                patch(&mut doc, old, new);
                json::to_vec_pretty(&doc)?
            }
        } else {
            if let Some(parent) = self.path.parent() {
                fs::create_dir_all(parent)?;
            }
            json::to_vec_pretty(new)?
        };

        static NEXT: AtomicU64 = AtomicU64::new(0);
        let (temp, mut stage) = loop {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let temp = self.path.with_extension(format!("{}.{}.tmp", std::process::id(), n));
            match OpenOptions::new().create_new(true).write(true).open(&temp) {
                Ok(f) => break (temp, f),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e.into()),
            }
        };
        let result = (|| -> io::Result<()> {
            stage.write_all(&output)?;
            stage.sync_all()?;
            drop(stage);
            self.check()?;
            // Same-directory rename replaces the destination atomically on
            // Windows and Unix. Never fall back to delete + copy on failure.
            fs::rename(&temp, &self.path)
        })();
        if let Err(e) = result {
            if let Err(cleanup) = fs::remove_file(&temp) {
                alvr_common::warn!("Cannot clean session staging file: {cleanup}");
            }
            return Err(e.into());
        }
        self.bytes = Some(output);
        Ok(())
    }
}
'''


_MANAGER = r'''mod plume_persistence;
use plume_persistence::SessionFile;

// Keep upstream's mutable-guard API. The live session is never the draft.
pub struct SessionLock<'a> {
    draft: Option<SessionConfig>,
    manager: &'a mut ServerSessionManager,
}

impl Deref for SessionLock<'_> {
    type Target = SessionConfig;
    fn deref(&self) -> &Self::Target {
        self.draft.as_ref().unwrap()
    }
}

impl DerefMut for SessionLock<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.draft.as_mut().unwrap()
    }
}

impl SessionLock<'_> {
    // Explicit callers can propagate failures. Drop never retries a failed commit.
    pub fn commit(mut self) -> Result<()> {
        self.manager.try_replace_session(self.draft.take().unwrap())
    }
}

impl Drop for SessionLock<'_> {
    fn drop(&mut self) {
        if !std::thread::panicking() {
            if let Some(draft) = self.draft.take() {
                if let Err(e) = self.manager.try_replace_session(draft) {
                    error!("Session edit rolled back: {e:#}");
                }
            }
        }
    }
}

pub struct ServerSessionManager {
    session_config: SessionConfig,
    settings: Settings,
    file: Option<SessionFile>,
    // If an internal worker had to change its live state while the file was
    // locked, the next successful save must diff against the last disk state.
    pending: Option<SessionConfig>,
    // Keep discovery from reusing a removed hostname until its worker exits.
    retiring: std::collections::HashSet<String>,
}

fn comparable(session: &SessionConfig) -> Result<json::Value> {
    let mut value = json::to_value(session)?;
    // SetValues deserializes the entire session, including randomized HashSets.
    if let Some(clients) = value["client_connections"].as_object_mut() {
        for client in clients.values_mut() {
            if let Some(ips) = client["manual_ips"].as_array_mut() {
                ips.sort_unstable_by(|a, b| a.as_str().cmp(&b.as_str()));
            }
        }
    }
    Ok(value)
}

impl ServerSessionManager {
    pub fn new(session_path: Option<PathBuf>) -> Self {
        let (file, session_config) = match session_path {
            Some(path) => {
                let (file, session) = SessionFile::open(path);
                (Some(file), session)
            }
            None => (None, SessionConfig::default()),
        };
        Self {
            settings: session_config.to_settings(),
            session_config,
            file,
            pending: None,
            retiring: Default::default(),
        }
    }

    pub fn session(&self) -> &SessionConfig {
        &self.session_config
    }

    pub fn session_mut(&mut self) -> SessionLock<'_> {
        SessionLock { draft: Some(self.session_config.clone()), manager: self }
    }

    pub fn try_replace_session(&mut self, next: SessionConfig) -> Result<()> {
        let old = comparable(&self.session_config)?;
        let new = comparable(&next)?;
        let changed = old != new;
        let settings_changed = old["session_settings"] != new["session_settings"];
        if settings_changed || old["openvr_config"] != new["openvr_config"] {
            // A JSON number may overflow an f32 on conversion. Reject a
            // non-round-trippable value before ALVR's infallible to_settings().
            json::from_value::<SessionConfig>(new.clone())?;
        }
        let settings = settings_changed.then(|| next.to_settings());
        if let Some(file) = &mut self.file {
            if let Some(pending) = &self.pending {
                file.commit(&comparable(pending)?, &new)?;
                self.pending = None;
            } else {
                file.commit(&old, &new)?;
            }
        }
        if changed {
            self.session_config = next;
            if let Some(settings) = settings {
                self.settings = settings;
            }
            alvr_events::send_event(EventType::Session(Box::new(self.session_config.clone())));
        }
        Ok(())
    }

'''


_CLIENTS = r'''    // Internal connection-state transitions must still be able to stop the
    // live worker when storage is unavailable. Dashboard writes always use
    // the fallible method below and never take this fallback.
    pub fn update_client_list(&mut self, hostname: String, action: ClientListAction) {
        if matches!(action, ClientListAction::SetConnectionState(ConnectionState::Disconnected)) {
            self.retiring.remove(&hostname);
        }
        if self.retiring.contains(&hostname)
            || (matches!(action, ClientListAction::AddIfMissing { .. })
                && self.client_list().contains_key(&hostname))
        {
            return;
        }
        let live_state = match &action {
            ClientListAction::SetConnectionState(state) => Some(state.clone()),
            _ => None,
        };
        if live_state.is_some() && !self.client_list().contains_key(&hostname) {
            return;
        }
        if let Err(e) = self.try_update_client_list(hostname.clone(), action) {
            error!("Cannot persist client change: {e:#}");
            if let Some(state) = live_state {
                self.pending.get_or_insert_with(|| self.session_config.clone());
                if let Some(client) = self.session_config.client_connections.get_mut(&hostname) {
                    client.connection_state = state;
                }
            }
        }
    }

    pub fn try_update_client_list(
        &mut self,
        hostname: String,
        action: ClientListAction,
    ) -> Result<()> {
        if self.retiring.contains(&hostname) {
            bail!("Client is still disconnecting");
        }
        let mut next = self.session_config.clone();
        let clients = &mut next.client_connections;
        let mut retire = false;
        if let ClientListAction::AddIfMissing { trusted, manual_ips } = action {
            clients.entry(hostname.clone()).or_insert_with(|| ClientConnectionConfig {
                display_name: "Unknown".into(),
                current_ip: None,
                manual_ips: manual_ips.into_iter().collect(),
                trusted,
                connection_state: ConnectionState::Disconnected,
            });
        } else {
            let Some(client) = clients.get_mut(&hostname) else {
                bail!("Unknown client");
            };
            match action {
                ClientListAction::Trust => client.trusted = true,
                ClientListAction::SetDisplayName(name) => client.display_name = name,
                ClientListAction::SetManualIps(ips) => client.manual_ips = ips.into_iter().collect(),
                ClientListAction::UpdateCurrentIp(ip) => client.current_ip = ip,
                ClientListAction::SetConnectionState(state) => client.connection_state = state,
                ClientListAction::RemoveEntry => {
                    // Missing entries stop is_streaming() and the lifecycle
                    // watcher. No deferred deletion can outlive a failed POST.
                    retire = client.connection_state != ConnectionState::Disconnected;
                    clients.remove(&hostname);
                }
                ClientListAction::AddIfMissing { .. } => unreachable!(),
            }
        }
        self.try_replace_session(next)?;
        if retire {
            self.retiring.insert(hostname);
        }
        Ok(())
    }

'''


_CLEAN = r'''    pub fn clean_client_list(&mut self) {
        let mut next = self.session_config.clone();
        next.client_connections.retain(|_, c| c.trusted);
        for client in next.client_connections.values_mut() {
            client.connection_state = ConnectionState::Disconnected;
            client.current_ip = None;
        }
        if let Err(e) = self.try_replace_session(next) {
            error!("Cannot persist client cleanup: {e:#}");
            // Never wait for a connection from the previous process to exit.
            self.pending.get_or_insert_with(|| self.session_config.clone());
            for client in self.session_config.client_connections.values_mut() {
                client.connection_state = ConnectionState::Disconnected;
                client.current_ip = None;
            }
        }
    }
}

'''


def _manager(text: str) -> str:
    text = _once(text, "    error, info, ConnectionState,", "    error, ConnectionState,")
    text = _once(text, "collections::{hash_map::Entry, HashMap}", "collections::HashMap")
    text = _once(text, "    fs,\n", "")
    text = _once(text, "path::{Path, PathBuf}", "path::PathBuf")
    text = _section(text, "fn save_session(", "    pub fn settings(&self)", _MANAGER)
    text = _once(text, "serde_json::to_value(self.session_config.clone()).unwrap()",
                 "json::to_value(&self.session_config)?")
    text = _section(
        text, "        // session_json has been updated", "    pub fn client_list(&self)",
        "        self.try_replace_session(serde_json::from_value(session_json)?)\n    }\n\n",
    )
    text = _section(text, "    pub fn update_client_list(", "    pub fn client_hostnames(", _CLIENTS)
    text = _section(text, "    pub fn clean_client_list(", "impl Debug for ServerSessionManager", _CLEAN)
    return _once(text, 'write!(f, "{:?}", self.session_path)',
                 'write!(f, "{:?}", self.file.as_ref().map(|file| &file.path))')


_WEB = r'''                    ServerRequest::UpdateSession(session) => {
                        if let Err(e) = SESSION_MANAGER.write().try_replace_session(*session) {
                            return session_failure(e);
                        }
                    }
                    ServerRequest::SetValues(descs) => {
                        if let Err(e) = SESSION_MANAGER.write().set_values(descs) {
                            return session_failure(e);
                        }
                    }
                    ServerRequest::UpdateClientList { hostname, action } => {
                        if let Err(e) = SESSION_MANAGER.write().try_update_client_list(hostname, action) {
                            return session_failure(e);
                        }
                    }
'''


def _web(text: str) -> str:
    if ('"/api/plume/status"' not in text
            or "if SESSION_MANAGER.write().set_values(descs).is_err()" not in text):
        raise ValueError("Apply control/overlay.py before boot/persistence.py")
    text = _once(text, "    error, info, log, ConnectionState,", "    error, info, log,")
    text = _once(text, "use alvr_packets::{ButtonEntry, ClientListAction, ServerRequest};",
                 "use alvr_packets::{ButtonEntry, ServerRequest};")
    text = _section(text, "                    ServerRequest::UpdateSession(session) => {",
                    "                    ServerRequest::CaptureFrame => {", _WEB)
    return _once(text, "async fn http_api(", r'''fn session_failure(error: anyhow::Error) -> Result<Response<Body>> {
    let code = match error.downcast_ref::<std::io::Error>() {
        Some(e) if e.kind() == std::io::ErrorKind::AlreadyExists => StatusCode::CONFLICT,
        Some(_) => StatusCode::INTERNAL_SERVER_ERROR,
        None => StatusCode::BAD_REQUEST,
    };
    error!("Session request rejected: {error:#}");
    reply(code)
}

async fn http_api(''')


def apply(root: Path) -> None:
    root = root.resolve(strict=True)
    if (root / ".git").exists():
        raise ValueError("Expected an unpacked ALVR source copy")
    with (root / "Cargo.toml").open("rb") as source:
        if tomllib.load(source)["workspace"]["package"]["version"] != "20.14.1":
            raise ValueError("Expected ALVR v20.14.1")

    lib = root / "alvr/server_io/src/lib.rs"
    manifest = root / "alvr/server_io/Cargo.toml"
    web = root / "alvr/server_core/src/web_server.rs"
    module = lib.with_name("plume_persistence.rs")
    for path in (lib, manifest, web, module):
        if path.resolve() != path:
            raise ValueError(f"Linked overlay target: {path}")
    if module.exists():
        raise ValueError("Persistence module already exists")
    # Check both source files before publishing any changes. Replacing a path
    # also avoids writing through hard links to a reference checkout.
    changes = {
        module: _FILE,
        # Default serde_json parsing can move a retained decimal by one ULP.
        # This feature is part of the already pinned crate, with no new packages.
        manifest: _once(manifest.read_text(encoding="utf-8"), 'serde_json = "1"',
                        'serde_json = { version = "1", features = ["float_roundtrip"] }'),
        lib: _manager(lib.read_text(encoding="utf-8")),
        web: _web(web.read_text(encoding="utf-8")),
    }
    for path, data in changes.items():
        with tempfile.NamedTemporaryFile(dir=path.parent, delete=False) as staged:
            tmp = Path(staged.name)
        try:
            tmp.write_text(data, encoding="utf-8", newline="\n")
            tmp.replace(path)
        finally:
            tmp.unlink(missing_ok=True)
