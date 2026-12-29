//! PlumeVR's Windows OpenVR path registry and SteamVR launcher.
//!
//! The caller supplies the absolute, trusted packaged driver root. No function
//! loads a DLL, executes a program from the registry, or stops a process.
#![cfg(windows)]

mod document;
mod paths;
mod platform;
mod transaction;

#[cfg(test)]
mod tests;

use anyhow::{Context, Result, ensure};
use document::{DRIVER, MANIFEST, Registry, manifest};
use paths::{Folder, missing, read_json};
use std::{
    fs::File,
    path::{Path, PathBuf},
};
use transaction::REGISTRY;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    /// At least one external entry points at this exact driver directory.
    pub registered: bool,
    /// Confirmed ALVR/PlumeVR collisions or duplicate/incompatible self entries.
    /// Registration, restart preflight and launch report unknown entries separately.
    pub conflicts: Vec<PathBuf>,
    /// First configured runtime, only if its local x64 vrserver.exe exists.
    pub runtime: Option<PathBuf>,
    /// A vrserver.exe process was present in a recent process snapshot.
    pub running: bool,
}

/// Read-only. Missing OpenVR configuration is reported as an absent runtime.
pub fn status(root: &Path) -> Result<Status> {
    inspect(
        root,
        &platform::registry_folder()?,
        platform::running(false)?,
    )
}

/// Add this root once, preserving other registrations. Never starts SteamVR.
pub fn register(root: &Path) -> Result<()> {
    change(root, &platform::registry_folder()?, true, || {
        platform::running(true)
    })
}

/// Remove only occurrences of this root, even when a conflicting driver exists.
pub fn unregister(root: &Path) -> Result<()> {
    change(root, &platform::registry_folder()?, false, || {
        platform::running(true)
    })
}

/// Check whether the driver can be relaunched before requesting a shutdown.
/// This read-only check permits a running SteamVR and never dispatches a URL.
/// On failure leave the session running. After shutdown, [launch] repeats the
/// checks against the current files and requires the server to have stopped.
pub fn preflight_restart(root: &Path) -> Result<()> {
    preflight_restart_at(root, &platform::registry_folder()?)
}

/// Request an explicit user launch. Success means the shell accepted the Steam
/// URL. Use status() later to check whether the server has actually started.
pub fn launch(root: &Path) -> Result<()> {
    launch_checked(
        root,
        &platform::registry_folder()?,
        || platform::running(true),
        platform::dispatch,
    )
}

struct Driver {
    folder: Folder,
    _manifest: File,
}

impl Driver {
    fn open(root: &Path) -> Result<Self> {
        let folder = Folder::open(root)?;
        let file = folder.file(MANIFEST, false)?;
        manifest(&read_json(&file)?, true).context("invalid PlumeVR driver.vrdrivermanifest")?;
        Ok(Self {
            folder,
            _manifest: file,
        })
    }

    fn binary(&self) -> Result<(Folder, File)> {
        let bin = Folder::open(&self.folder.path.join("bin/win64"))?;
        let dll = bin.file("driver_alvr_server.dll", false)?;
        ensure!(dll.metadata()?.len() > 0, "empty PlumeVR driver DLL");
        Ok((bin, dll))
    }
}

fn runtime(path: &Path) -> Result<(Folder, File)> {
    let root = Folder::open(path)?;
    let bin = Folder::open(&root.path.join("bin/win64"))?;
    let exe = bin.file("vrserver.exe", false)?;
    ensure!(exe.metadata()?.len() > 0, "empty SteamVR vrserver.exe");
    Ok((bin, exe))
}

struct Diagnosis {
    status: Status,
    unknown: Option<anyhow::Error>,
    // Keep the exact runtime checked for built-in conflicts. Status may report
    // an absent runtime, while restart preflight and launch require this handle.
    server: Result<(Folder, File)>,
    // Keep checked manifests stable until commit or shell dispatch.
    manifests: Vec<File>,
}

impl Diagnosis {
    fn inspect_other(&mut self, path: &Path) {
        match classify(path) {
            Ok(Identity::Competing) => self.status.conflicts.push(path.to_owned()),
            Ok(Identity::Unrelated(file)) => self.manifests.push(file),
            // An absent directory or manifest cannot currently supply a driver.
            // Keep the entry and recheck on each operation in case it returns.
            Err(err) if missing(&err) => (),
            Err(err) => {
                self.unknown.get_or_insert_with(|| {
                    anyhow::anyhow!(
                        "Cannot rule out another ALVR/PlumeVR driver at {}. \
                        The driver identity is unknown: {err:#}",
                        path.display()
                    )
                });
            }
        }
    }

    fn check(&self) -> Result<()> {
        ensure!(
            self.status.conflicts.is_empty(),
            "conflicting or duplicate ALVR/PlumeVR registrations: {:?}. No drivers were removed",
            self.status.conflicts
        );
        if let Some(reason) = &self.unknown {
            anyhow::bail!("{reason}");
        }
        Ok(())
    }
}

enum Identity {
    Competing,
    Unrelated(File),
}

fn classify(path: &Path) -> Result<Identity> {
    let folder = Folder::open(path)?;
    let file = folder.file(MANIFEST, false)?;
    let bytes = read_json(&file)?;
    // A third-party manifest may have a BOM. The managed ALVR manifest is
    // stricter because the ALVR 20.14.1 driver factory reads it directly.
    let name = manifest(bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(&bytes), false)?;
    let name = name.trim();
    ensure!(!name.is_empty(), "empty OpenVR driver name");
    if name.eq_ignore_ascii_case(DRIVER)
        || name.eq_ignore_ascii_case("PlumeVR")
        || has_plume_layout(&folder)?
    {
        return Ok(Identity::Competing);
    }
    Ok(Identity::Unrelated(file))
}

// The packaged host recognizes these files together. A renamed manifest in
// another PlumeVR installation must not turn it into an unrelated driver.
fn has_plume_layout(folder: &Folder) -> Result<bool> {
    let check = || -> Result<()> {
        let _inventory = folder.file("runtime-manifest.json", false)?;
        let bin = Folder::open(&folder.path.join("bin/win64"))?;
        let _dll = bin.file("driver_alvr_server.dll", false)?;
        Ok(())
    };
    match check() {
        Ok(()) => Ok(true),
        Err(err) if missing(&err) => Ok(false),
        Err(err) => Err(err),
    }
}

// SteamVR can also enumerate drivers shipped inside its own installation.
// Never modify that tree. Check identity using the same rules as external drivers.
fn check_runtime_drivers(root: &Path, diagnosis: &mut Diagnosis) -> Result<()> {
    let drivers = match Folder::open(&root.join("drivers")) {
        Err(err) if missing(&err) => return Ok(()),
        result => result?,
    };
    for entry in std::fs::read_dir(&drivers.path)? {
        let entry = entry?;
        if entry.file_type()?.is_file() {
            continue;
        }
        diagnosis.inspect_other(&entry.path());
    }
    Ok(())
}

fn diagnose(root: &Folder, index: &Registry<'_>) -> Result<Diagnosis> {
    let mut diagnosis = Diagnosis {
        status: Status::default(),
        unknown: None,
        server: index
            .runtime
            .as_deref()
            .context("missing SteamVR runtime")
            .and_then(|path| runtime(path).context("invalid SteamVR runtime")),
        manifests: Vec::new(),
    };
    for path in &index.drivers {
        if root.matches(path)? {
            let state = &mut diagnosis.status;
            // ALVR v20.14.1 collapses double backslashes after decoding
            // JSON. A verbatim prefix therefore won't survive its lookup.
            if state.registered || path.as_os_str().as_encoded_bytes().starts_with(br"\\?\") {
                state.conflicts.push(path.clone());
            }
            state.registered = true;
        } else {
            diagnosis.inspect_other(path);
        }
    }
    if let Some(path) = index.runtime.as_ref().filter(|_| diagnosis.server.is_ok()) {
        check_runtime_drivers(path, &mut diagnosis)?;
        diagnosis.status.runtime = Some(path.clone());
    }
    Ok(diagnosis)
}

fn inspect(root: &Path, config: &Path, running: bool) -> Result<Status> {
    let driver = Driver::open(root)?;
    let registry = Folder::open(config).and_then(|folder| folder.file(REGISTRY, false));
    let mut state = match registry {
        Ok(file) => {
            let bytes = read_json(&file)?;
            let index = Registry::parse(&bytes).context("invalid openvrpaths.vrpath")?;
            diagnose(&driver.folder, &index)?.status
        }
        Err(err) if missing(&err) => Status::default(),
        Err(err) => return Err(err),
    };
    state.running = running;
    Ok(state)
}

fn change(
    root: &Path,
    config: &Path,
    add: bool,
    running: impl FnOnce() -> Result<bool>,
) -> Result<()> {
    let driver = Driver::open(root)?;
    let root = &driver.folder;
    let folder = match Folder::open(config) {
        Err(err) if !add && missing(&err) => return Ok(()),
        result => result.context("OpenVR configuration directory is unavailable")?,
    };
    let _lock = transaction::lock(&folder)?;
    let file = match folder.file(REGISTRY, true) {
        Err(err) if !add && missing(&err) => return Ok(()),
        result => {
            result.context("OpenVR paths unavailable. Initialize SteamVR before registration")?
        }
    };
    let bytes = read_json(&file)?;
    let index = Registry::parse(&bytes).context("invalid openvrpaths.vrpath")?;
    let mut drivers = Vec::new();
    let _binary;
    let diagnosis;
    if add {
        diagnosis = diagnose(root, &index)?;
        diagnosis.check()?;
        _binary = driver
            .binary()
            .context("PlumeVR OpenVR driver is incomplete")?;
        if diagnosis.status.registered {
            return Ok(());
        }
        drivers.clone_from(&index.drivers);
        drivers.push(root.path.clone());
    } else {
        for path in &index.drivers {
            if !root.matches(path)? {
                drivers.push(path.clone());
            }
        }
        if drivers.len() == index.drivers.len() {
            return Ok(());
        }
    }
    let output = index.edit(&drivers)?;
    ensure!(
        !running()?,
        "exit SteamVR before changing driver registration"
    );
    transaction::replace(&folder, &file, &bytes, &output)
}

fn preflight_restart_at(root: &Path, config: &Path) -> Result<()> {
    with_launch_files(root, config, || Ok(()))
}

fn launch_checked(
    root: &Path,
    config: &Path,
    running: impl FnOnce() -> Result<bool>,
    dispatch: impl FnOnce() -> Result<()>,
) -> Result<()> {
    with_launch_files(root, config, || {
        ensure!(!running()?, "SteamVR is already running");
        dispatch()
    })
}

// Keep the registry, manifests and binaries open through the callback. Preflight
// releases them on return, so it cannot interfere with an orderly shutdown.
fn with_launch_files(root: &Path, config: &Path, ready: impl FnOnce() -> Result<()>) -> Result<()> {
    let driver = Driver::open(root)?;
    let folder = Folder::open(config)?;
    let file = folder.file(REGISTRY, false)?;
    let bytes = read_json(&file)?;
    let index = Registry::parse(&bytes).context("invalid openvrpaths.vrpath")?;
    let diagnosis = diagnose(&driver.folder, &index)?;
    diagnosis.check()?;
    ensure!(
        diagnosis.status.registered,
        "PlumeVR is not registered with OpenVR"
    );
    let _binary = driver
        .binary()
        .context("PlumeVR OpenVR driver is incomplete")?;
    let _server = diagnosis.server?;
    ready()
}
