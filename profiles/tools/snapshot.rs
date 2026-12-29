use alvr_session::SessionConfig;
use anyhow::{ensure, Result};
use std::{fs, path::Path};

fn main() -> Result<()> {
    ensure!(
        cfg!(all(windows, not(debug_assertions))),
        "Use a Windows release build"
    );
    let session = SessionConfig::default();
    ensure!(session.server_version.to_string() == "20.14.1");
    ensure!(session.client_connections.is_empty());
    ensure!(
        !session
            .session_settings
            .connection
            .client_discovery
            .content
            .auto_trust_clients
    );
    ensure!(!session.session_settings.connection.allow_untrusted_http);

    let snapshot = serde_json::to_string_pretty(&session)? + "\n";
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../stream-host/profiles/session-v20.14.1.json");
    if std::env::args().nth(1).as_deref() == Some("--write") {
        fs::write(&path, &snapshot)?;
        println!(
            "Generated Windows release SessionConfig::default() ({} bytes)",
            snapshot.len()
        );
    } else {
        ensure!(
            fs::read_to_string(&path)?.replace("\r\n", "\n") == snapshot,
            "Embedded snapshot differs from Windows release SessionConfig::default()"
        );
        println!("Snapshot matches Windows release SessionConfig::default()");
    }
    Ok(())
}
