//! Communications are restricted to a loopback process identified by installation
//! directory and API version. The check prevents accidental cross-installation edits.
use crate::{VERSION, storage};
use anyhow::{Context, Result, ensure};
use serde_json::Value;
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

pub struct Api {
    agent: ureq::Agent,
    port: u16,
    root: PathBuf,
}

impl Api {
    pub fn new(root: &Path, port: u16) -> Self {
        Self {
            agent: ureq::Agent::config_builder()
                .timeout_global(Some(Duration::from_millis(850)))
                .proxy(None)
                .max_redirects(0)
                .build()
                .into(),
            root: root.into(),
            port,
        }
    }
    fn url(&self, path: &str) -> String {
        format!("http://127.0.0.1:{}/api/{path}", self.port)
    }
    fn read(&self, path: &str) -> Result<Value> {
        let mut res = self
            .agent
            .get(self.url(path))
            .header("X-ALVR", "true")
            .call()?;
        ensure!(
            res.status().as_u16() == 200,
            "Driver returned {}",
            res.status()
        );
        let bytes = res
            .body_mut()
            .with_config()
            .limit(storage::LIMIT)
            .read_to_vec()?;
        let value: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            value["product"] == "PlumeVR" && value["api"] == 1 && value["version"] == VERSION,
            "Unexpected driver version"
        );
        let root = Path::new(
            value["root"]
                .as_str()
                .context("Driver did not identify its installation")?,
        );
        ensure!(
            root.is_absolute() && same_installation(root, &self.root),
            "A different installation is active"
        );
        Ok(value)
    }
    pub fn status(&self) -> Result<Value> {
        self.read("plume/status")
    }
    pub fn session(&self) -> Result<Value> {
        let mut v = self.read("plume/session")?;
        ensure!(
            v["busy"] != true && v["session"]["server_version"] == VERSION,
            "Driver is negotiating"
        );
        Ok(v["session"].take())
    }
    pub fn command(&self, command: Value) -> Result<()> {
        let status = self.status()?;
        ensure!(status["busy"] != true, "Driver is negotiating");
        let res = self
            .agent
            .post(self.url("dashboard-request"))
            .header("X-ALVR", "true")
            .header("Content-Type", "application/json")
            .send(serde_json::to_vec(&command)?)?;
        ensure!(
            res.status().as_u16() == 200,
            "Action failed with {}",
            res.status()
        );
        Ok(())
    }
}

fn same_installation(a: &Path, b: &Path) -> bool {
    // Do not resolve remote paths supplied by a process bound to the same port.
    fn normalize(p: &Path) -> String {
        let s = p.to_string_lossy().replace('/', "\\");
        s.strip_prefix(r"\\?\")
            .unwrap_or(&s)
            .trim_end_matches('\\')
            .to_lowercase()
    }
    normalize(a) == normalize(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::{
        io::{BufRead, BufReader, Write},
        net::TcpListener,
        thread,
    };
    #[test]
    fn checks_identity_before_commands() {
        let srv = TcpListener::bind("127.0.0.1:0").unwrap();
        let client = Api::new(Path::new(r"C:\Plume"), srv.local_addr().unwrap().port());
        let th = thread::spawn(move || {
            let (mut sock, _) = srv.accept().unwrap();
            let mut r = BufReader::new(&sock);
            let mut h = String::new();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                    break;
                }
                h.push_str(&line);
            }
            assert!(h.starts_with("GET /api/plume/status"));
            assert!(h.to_lowercase().contains("x-alvr: true"));
            let data = json!({"product":"PlumeVR","api":1,"version":VERSION,"root":r"C:\Other"})
                .to_string();
            write!(
                sock,
                "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                data.len(),
                data
            )
            .unwrap();
        });
        let res = client.command(json!("InsertIdr")).unwrap_err();
        assert!(res.to_string().contains("different installation"));
        th.join().unwrap();
    }
    #[test]
    fn paths() {
        assert!(same_installation(
            Path::new(r"\\?\C:\Program Files\PLUME"),
            Path::new("c:/program files/plume/")
        ));
    }
}
