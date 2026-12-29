//! Small portable state files. Only the driver owns a live session.
use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;
use std::{
    fs::{self, File, OpenOptions},
    io::{Read, Write},
    os::windows::fs::OpenOptionsExt,
    path::Path,
};

pub const LIMIT: u64 = 4 * 1024 * 1024;

pub fn json(path: &Path) -> Result<Option<Value>> {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let mut bytes = Vec::new();
    f.take(LIMIT + 1).read_to_end(&mut bytes)?;
    ensure!(bytes.len() as u64 <= LIMIT, "State file is too large");
    serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
        .map(Some)
        .with_context(|| format!("Cannot read {}", path.display()))
}

pub fn atomic(path: &Path, data: &Value, replace: bool) -> Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows_sys::Win32::Storage::FileSystem::{
        MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH, MoveFileExW,
    };
    // std::fs handles long paths, but the raw Win32 rename below also needs
    // an extended path. Resolve only the directory. The file may be new, and
    // a replacement must keep targeting that directory entry.
    let parent = path.parent().context("State path has no directory")?;
    let name = path.file_name().context("State path has no filename")?;
    ensure!(
        !name.encode_wide().any(|u| u == 0),
        "Invalid state filename"
    );
    let path = fs::canonicalize(parent)?.join(name);
    let temp = path.with_extension(format!("{}.new", std::process::id()));
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&temp)?;
    let result = (|| -> Result<()> {
        let mut bytes = serde_json::to_vec_pretty(data)?;
        bytes.push(b'\n');
        file.write_all(&bytes)?;
        file.sync_all()?;
        drop(file);
        let wide = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
        let flags = MOVEFILE_WRITE_THROUGH
            | if replace {
                MOVEFILE_REPLACE_EXISTING
            } else {
                0
            };
        // The buffers are NUL-terminated, owned for the duration of the call.
        if unsafe { MoveFileExW(wide(&temp).as_ptr(), wide(&path).as_ptr(), flags) } == 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(temp);
    }
    result
}

pub fn session(root: &Path) -> Result<Value> {
    let value = json(&root.join("session.json"))?.unwrap_or_else(stream_profiles::default_session);
    ensure!(
        value["server_version"] == crate::VERSION
            && value["session_settings"].is_object()
            && value["client_connections"].is_object(),
        "Unexpected session version or layout"
    );
    Ok(value)
}

pub fn lock(root: &Path) -> Result<File> {
    // Windows share mode 0 synchronizes cooperating instances of the panel and CLI.
    OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .share_mode(0)
        .open(root.join(".plume.lock"))
        .context("Another controller is writing settings")
}

pub fn commit_session(root: &Path, before: &Value, after: &Value) -> Result<()> {
    let path = root.join("session.json");
    let old = json(&path)?;
    if let Some(old) = &old {
        ensure!(old == before, "The session changed. Refresh before saving.");
        atomic(&root.join("session.plume-backup.json"), old, true)?;
    } else if before != &stream_profiles::default_session() {
        bail!("The active session disappeared")
    }
    if json(&path)? != old {
        bail!("The active session changed");
    }
    atomic(&path, after, old.is_some())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::path::PathBuf;
    pub struct Scratch(pub PathBuf);
    impl Scratch {
        pub fn new() -> Self {
            static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
            let path = std::env::temp_dir().join(format!(
                "plume-test-{}-{}-语言",
                std::process::id(),
                N.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
    }
    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }
    #[test]
    fn preserves_and_refuses_stale_state() {
        let dir = Scratch::new();
        let root = &dir.0;
        let first = session(root).unwrap();
        let mut second = first.clone();
        second["session_settings"]["video"]["preferred_fps"] = Value::from(90.0);
        commit_session(root, &first, &second).unwrap();
        assert!(commit_session(root, &first, &first).is_err());
        assert_eq!(session(root).unwrap(), second);
        commit_session(root, &second, &first).unwrap();
        assert_eq!(
            json(&root.join("session.plume-backup.json"))
                .unwrap()
                .unwrap(),
            second
        );
        fs::write(root.join("session.json"), "broken").unwrap();
        assert!(commit_session(root, &first, &first).is_err());
        assert_eq!(
            fs::read_to_string(root.join("session.json")).unwrap(),
            "broken"
        );
    }
    #[test]
    fn launch_and_session_in_deep_unicode_directories() {
        use std::os::windows::ffi::OsStrExt;
        let dir = Scratch::new();
        for length in [239, 244, 320] {
            let mut base = dir.0.clone();
            while base.as_os_str().encode_wide().count() + 100 < length {
                base.push("測".repeat(60));
            }
            let n = base.as_os_str().encode_wide().count();
            base.push("羽".repeat(length.saturating_sub(n + 1).max(1)));
            fs::create_dir_all(&base).unwrap();
            let initial = session(&base).unwrap();
            commit_session(&base, &initial, &initial).unwrap();
            assert_eq!(session(&base).unwrap(), initial);
            let marker = base.join("plume-launch.json");
            atomic(&marker, &Value::from(1), true).unwrap();
            assert!(atomic(&marker, &Value::from(2), false).is_err());
            assert_eq!(json(&marker).unwrap(), Some(Value::from(1)));
            atomic(&marker, &Value::from(3), true).unwrap();
            assert_eq!(json(&marker).unwrap(), Some(Value::from(3)));
        }
    }
    #[test]
    fn exclusive_writers() {
        let root = Scratch::new();
        let file = lock(&root.0).unwrap();
        assert!(lock(&root.0).is_err());
        drop(file);
        assert!(lock(&root.0).is_ok());
    }
}
