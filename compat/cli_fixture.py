"""Build the PlumeVR CLI from source with no access to SteamVR services."""

import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile

from overlay import PRODUCT


# Host::status normally needs a running, registered driver before it will
# contact the HTTP server. Only the temporary stream-steamvr crate simulates
# that prerequisite. No OS registry or SteamVR functions are linked from it.
STEAMVR_FIXTURE = """
use anyhow::{bail, ensure, Result};
use std::path::{Path, PathBuf};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Status {
    pub registered: bool,
    pub conflicts: Vec<PathBuf>,
    pub runtime: Option<PathBuf>,
    pub running: bool,
}

pub fn status(root: &Path) -> Result<Status> {
    ensure!(root == std::env::current_dir()? && root.join(".compat-fixture").is_file());
    Ok(Status {
        registered: true, conflicts: Vec::new(), runtime: Some(root.into()), running: true
    })
}
pub fn register(_: &Path) -> Result<()> { bail!("registration disabled") }
pub fn unregister(_: &Path) -> Result<()> { bail!("unregistration disabled") }
pub fn preflight_restart(_: &Path) -> Result<()> { bail!("restart disabled") }
pub fn launch(_: &Path) -> Result<()> { bail!("launch disabled") }
"""


def build_cli(directory: Path, target: Path) -> Path:
    directory.mkdir()
    for name in ("Cargo.toml", "Cargo.lock", "profiles/Cargo.toml",
                 "profiles/session-v20.14.1.json", "steamvr/Cargo.toml"):
        path = directory / name
        path.parent.mkdir(exist_ok=True, parents=True)
        shutil.copyfile(PRODUCT / name, path)
    for name in ("src", "profiles/src"):
        shutil.copytree(PRODUCT / name, directory / name)
    (directory / "steamvr/src").mkdir()
    (directory / "steamvr/src/lib.rs").write_text(STEAMVR_FIXTURE, encoding="utf-8")
    env = dict(os.environ, CARGO_TARGET_DIR=str(target), CARGO_BUILD_JOBS="2",
               CARGO_NET_OFFLINE="true", CARGO_PROFILE_DEV_DEBUG="0")
    subprocess.run(["cargo", "build", "--frozen", "--bin", "plume"],
                   cwd=directory, env=env, check=True)
    return target / "debug" / "plume.exe"


def read_status(cli: Path, host: Path, session: dict, *, live: bool = False) -> tuple[dict, dict]:
    # Use the same loopback port and data in two different installations.
    # The CLI must recognize only the directory that the live API identifies.
    isolated = host / "plume.exe"
    if not isolated.exists():
        shutil.copyfile(cli, isolated)

    def run(root: Path, *args) -> dict:
        # Only existence is checked. No real manifest or loadable DLL.
        if not (root / ".compat-fixture").exists():
            (root / ".compat-fixture").touch()
            (root / "runtime-manifest.json").write_bytes(b"{}")
            (root / "driver.vrdrivermanifest").write_bytes(b"{}")
            (root / "bin/win64").mkdir(parents=True)
            (root / "bin/win64/driver_alvr_server.dll").touch()
        snapshot = root / "session.json"
        if not (live and root == host):
            with snapshot.open("xb") as file:
                file.write(json.dumps(session).encode("utf-8"))
        # In boot mode this is the real file owned by ServerSessionManager.
        # The fixture is forbidden to create, overwrite or repair it.
        data = snapshot.read_bytes()
        result = subprocess.run(
            [isolated, *args, "status"], cwd=root, capture_output=True, stdin=subprocess.DEVNULL,
            timeout=5, creationflags=getattr(subprocess, "CREATE_NO_WINDOW", 0),
        )
        if result.returncode:
            raise RuntimeError(f"plume status exited with {result.returncode}: "
                               f"{result.stderr.decode('utf-8', errors='replace')}")
        if snapshot.read_bytes() != data:
            raise RuntimeError("plume status changed the session")
        return json.loads(result.stdout)

    # Keep this snapshot under the parent runner's workspace retention policy.
    other = Path(tempfile.mkdtemp(prefix="other installation ", dir=host.parent))
    offline = run(other, "--root", other)
    return run(host), offline
