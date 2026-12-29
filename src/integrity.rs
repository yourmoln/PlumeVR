//! Detect incomplete extractions and mixed versions, before enabling a driver.
//! A checksum beside a download cannot establish the identity of its publisher.
use crate::{VERSION, storage};
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::{
    fs::{self, File},
    io::Read,
    os::windows::fs::MetadataExt,
    path::{Component, Path},
};
use windows_sys::Win32::Storage::FileSystem::FILE_ATTRIBUTE_REPARSE_POINT;

fn digest(file: &Path) -> Result<String> {
    let mut h = Sha256::new();
    let mut input = File::open(file)?;
    let mut buf = [0u8; 32768];
    loop {
        let n = input.read(&mut buf)?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    Ok(format!("{:x}", h.finalize()))
}

fn local(path: &Path) -> Result<()> {
    let meta = fs::symlink_metadata(path)?;
    ensure!(
        meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT == 0,
        "Unexpected reparse point"
    );
    Ok(())
}

pub fn verify(root: &Path) -> Result<usize> {
    let file = root.join("runtime-manifest.json");
    local(&file)?;
    if let Some(pinned) = option_env!("PLUMEVR_MANIFEST_SHA256") {
        ensure!(
            digest(&file)? == pinned,
            "Runtime inventory differs from this release"
        );
    }
    let inventory = storage::json(&file)?.context("Missing runtime manifest")?;
    ensure!(
        inventory["alvr_commit"] == "a9f6542fa507a841f40ab4f3fcb531427cd02550"
            && inventory["alvr_version"] == VERSION
            && inventory["target"] == "x86_64-pc-windows-msvc"
            && inventory["overlay_sha256"]
                .as_str()
                .is_some_and(|x| x.len() == 64),
        "Incompatible driver inventory"
    );
    let files = inventory["files"]
        .as_object()
        .context("Missing file table")?;
    for required in [
        "bin/win64/driver_alvr_server.dll",
        "bin/win64/openvr_api.dll",
        "driver.vrdrivermanifest",
    ] {
        ensure!(files.contains_key(required), "Missing {required}");
    }
    for (name, hash) in files {
        let rel = Path::new(name);
        ensure!(
            !name.contains(':')
                && !name.contains('\\')
                && rel.components().all(|c| matches!(c, Component::Normal(_))),
            "Invalid file path"
        );
        let mut path = root.to_owned();
        for part in rel.components() {
            path.push(part);
            local(&path)?;
        }
        ensure!(
            path.is_file() && hash.as_str() == Some(digest(&path)?.as_str()),
            "Incorrect runtime file: {name}"
        );
    }
    for f in fs::read_dir(root.join("bin/win64"))? {
        let name = f?
            .file_name()
            .into_string()
            .map_err(|_| anyhow::anyhow!("Invalid file name"))?;
        if name.to_ascii_lowercase().ends_with(".dll") {
            ensure!(
                files.contains_key(&format!("bin/win64/{name}")),
                "Unexpected DLL in driver directory: {name}"
            );
        }
    }
    Ok(files.len())
}
