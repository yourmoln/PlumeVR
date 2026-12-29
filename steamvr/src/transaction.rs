//! Serialize PlumeVR writers, deny in-place writes by other applications, and
//! preserve the file actually replaced by Windows for recovery and race detection.
use crate::paths::{Folder, read_json, same_file};
use anyhow::{Context, Result, ensure};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Write},
    os::windows::{ffi::OsStrExt, fs::OpenOptionsExt},
    path::Path,
    ptr::null,
    time::{SystemTime, UNIX_EPOCH},
};
use windows_sys::Win32::Storage::FileSystem::{FILE_FLAG_DELETE_ON_CLOSE, ReplaceFileW};

pub(crate) const REGISTRY: &str = "openvrpaths.vrpath";
const LOCK: &str = "openvrpaths.vrpath.PlumeVR.lock";

// The inputs are normalized absolute local paths from Folder. Use the extended
// prefix only at the Win32 file API boundary, never inside OpenVR JSON.
fn extended(path: &Path) -> Vec<u16> {
    r"\\?\"
        .encode_utf16()
        .chain(path.as_os_str().encode_wide())
        .chain([0])
        .collect()
}

pub(crate) fn lock(folder: &Folder) -> Result<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(folder.path.join(LOCK))
        .context("cannot lock openvrpaths.vrpath for PlumeVR. Another change may be in progress")
}

fn stage(path: &Path, bytes: &[u8]) -> Result<()> {
    let mut file = OpenOptions::new()
        .create_new(true)
        .write(true)
        .share_mode(0)
        .open(path)?;
    if let Err(err) = file.write_all(bytes).and_then(|_| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(err.into());
    }
    Ok(())
}

pub(crate) fn replace(folder: &Folder, original: &File, before: &[u8], after: &[u8]) -> Result<()> {
    let id = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let prefix = format!("{REGISTRY}.PlumeVR.{id}.{}", std::process::id());
    let temp = folder.path.join(format!("{prefix}.tmp"));
    let backup = format!("{prefix}.bak");
    let backup_path = folder.path.join(&backup);
    let target = folder.path.join(REGISTRY);
    stage(&temp, after).context("cannot stage openvrpaths.vrpath")?;

    let commit = || -> Result<()> {
        ensure!(
            matches!(fs::symlink_metadata(&backup_path), Err(e) if e.kind() == io::ErrorKind::NotFound),
            "backup path already exists or is inaccessible"
        );
        let current = folder.file(REGISTRY, true)?;
        ensure!(
            same_file(original, &current)? && read_json(&current)? == before,
            "openvrpaths.vrpath changed during editing. Refresh and retry"
        );
        // SAFETY: the three wide paths are terminated buffers live for the call.
        // All reside in the pinned directory, so no cross-volume copy is possible.
        let ok = unsafe {
            ReplaceFileW(
                extended(&target).as_ptr(),
                extended(&temp).as_ptr(),
                extended(&backup_path).as_ptr(),
                0,
                null(),
                null(),
            )
        };
        if ok == 0 {
            return Err(io::Error::last_os_error()).with_context(|| {
                format!(
                    "ReplaceFileW failed. Check the registry and backup {}",
                    backup_path.display()
                )
            });
        }
        Ok(())
    };
    if let Err(err) = commit() {
        let _ = fs::remove_file(temp);
        return Err(err);
    }
    // Another program can replace a name between our last check and ReplaceFileW.
    // Verify BOTH sides and never overwrite a concurrent change by auto-restoring.
    let verify = || -> Result<()> {
        let saved = folder.file(&backup, false)?;
        ensure!(
            same_file(original, &saved)? && read_json(&saved)? == before,
            "concurrent replacement of openvrpaths.vrpath"
        );
        ensure!(
            read_json(&folder.file(REGISTRY, false)?)? == after,
            "openvrpaths.vrpath changed after replacement"
        );
        Ok(())
    };
    verify().with_context(|| {
        format!(
            "check openvrpaths.vrpath and its backup {}",
            backup_path.display()
        )
    })
}
