//! File fixtures and fake launch callbacks only. Never call the public wrappers
//! here. They deliberately resolve the current user's real OpenVR directory.
use super::*;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    fs,
    os::windows::fs::OpenOptionsExt,
    sync::atomic::{AtomicU64, Ordering},
};

struct Fixture {
    base: PathBuf,
    root: PathBuf,
    config: PathBuf,
    runtime: PathBuf,
}

fn driver(path: &Path, name: &str) {
    fs::create_dir_all(path.join("bin/win64")).unwrap();
    fs::write(
        path.join(MANIFEST),
        json!({"name":name,"alwaysActivate":true,"redirectsDisplay":true}).to_string(),
    )
    .unwrap();
    fs::write(
        path.join("bin/win64").join(format!("driver_{name}.dll")),
        b"not executable",
    )
    .unwrap();
}

impl Fixture {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let base = std::env::temp_dir().join(format!(
            "PlumeVR-{}-{}-临时",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir(&base).unwrap();
        let root = base.join("驱动 🪶 PlumeVR");
        let config = base.join("openvr");
        let runtime = base.join("SteamVR 日本語");
        driver(&root, DRIVER);
        fs::create_dir(&config).unwrap();
        fs::create_dir_all(runtime.join("bin/win64")).unwrap();
        fs::write(runtime.join("bin/win64/vrserver.exe"), b"not executable").unwrap();
        let fixture = Self {
            base,
            root,
            config,
            runtime,
        };
        fixture.write(json!(null));
        fixture
    }

    fn file(&self) -> PathBuf {
        self.config.join(REGISTRY)
    }

    fn write(&self, drivers: Value) {
        let data = json!({
            "jsonid":"vrpathreg", "version":1,"runtime":[self.runtime],"config":["keep"],
            "log":["first","second"], "external_drivers":drivers, "unknown":{"opaque":[true,4]}
        });
        fs::write(self.file(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
    }

    fn read(&self) -> Vec<u8> {
        fs::read(self.file()).unwrap()
    }

    fn entries(&self, ext: &str) -> Vec<PathBuf> {
        fs::read_dir(&self.config)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .filter(|entry| entry.extension().is_some_and(|x| x == ext))
            .collect()
    }

    fn status(&self) -> Result<Status> {
        inspect(&self.root, &self.config, false)
    }
    fn change(&self, add: bool) -> Result<()> {
        change(&self.root, &self.config, add, || Ok(false))
    }

    fn preflight(&self) -> Result<()> {
        preflight_restart_at(&self.root, &self.config)
    }

    fn blocked(&self) -> anyhow::Error {
        launch_checked(
            &self.root,
            &self.config,
            || Ok(false),
            || panic!("unexpected Steam dispatch"),
        )
        .unwrap_err()
    }

    fn expect_launch(&self) -> Result<()> {
        let before = self.read();
        let backups = self.entries("bak").len();
        let called = Cell::new(0);
        launch_checked(
            &self.root,
            &self.config,
            || Ok(false),
            || {
                called.set(called.get() + 1);
                Ok(())
            },
        )?;
        assert_eq!(called.get(), 1);
        assert_eq!(before, self.read());
        assert_eq!(backups, self.entries("bak").len());
        Ok(())
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        // base was created exclusively by this test in temp_dir.
        if let Err(e) = fs::remove_dir_all(&self.base) {
            if !std::thread::panicking() {
                panic!("fixture cleanup failed: {e}");
            }
        }
    }
}

#[test]
fn round_trip_unicode_backup_and_idempotence() -> Result<()> {
    let f = Fixture::new();
    assert_eq!(
        f.status()?,
        Status {
            runtime: Some(f.runtime.clone()),
            ..Status::default()
        }
    );
    let original = f.read();
    f.change(true)?;
    assert!(f.status()?.registered);
    let installed = f.read();
    assert_eq!(Registry::parse(&installed)?.drivers, [f.root.clone()]);
    assert_eq!(f.entries("bak").len(), 1);
    assert_eq!(fs::read(&f.entries("bak")[0])?, original);
    f.change(true)?;
    assert_eq!(f.entries("bak").len(), 1);
    f.change(false)?;
    f.change(false)?;
    assert!(!f.status()?.registered);
    assert!(Registry::parse(&f.read())?.drivers.is_empty());
    assert_eq!(f.entries("bak").len(), 2);
    assert!(
        f.entries("bak")
            .iter()
            .any(|p| fs::read(p).unwrap() == installed)
    );
    assert!(f.entries("tmp").is_empty() && f.entries("lock").is_empty());
    Ok(())
}

#[test]
fn same_name_blocks_registration_and_launch_but_can_remove_self() -> Result<()> {
    let f = Fixture::new();
    let other = f.base.join("other");
    driver(&other, "ALVR_SERVER");
    f.write(json!([other, f.root, f.root]));
    let before = f.read();
    let state = f.status()?;
    assert!(state.registered);
    assert_eq!(state.conflicts, [other.clone(), f.root.clone()]);
    assert!(f.change(true).unwrap_err().to_string().contains("other"));
    assert!(f.blocked().to_string().contains("other"));
    assert_eq!(before, f.read());
    f.change(false)?;
    assert_eq!(Registry::parse(&f.read())?.drivers, [other]);
    Ok(())
}

#[test]
fn launch_rechecks_and_dispatches_exactly_once() -> Result<()> {
    let f = Fixture::new();
    assert!(f.blocked().to_string().contains("not registered"));
    f.change(true)?;
    let called = Cell::new(0);
    launch_checked(
        &f.root,
        &f.config,
        || Ok(false),
        || {
            called.set(called.get() + 1);
            assert!(fs::write(f.file(), b"changed").is_err());
            Ok(())
        },
    )?;
    assert_eq!(called.get(), 1);
    launch_checked(&f.root, &f.config, || Ok(true), || panic!()).unwrap_err();
    assert!(
        launch_checked(
            &f.root,
            &f.config,
            || Ok(false),
            || platform::check_shell_result(32)
        )
        .is_err()
    );
    fs::remove_file(f.root.join("bin/win64/driver_alvr_server.dll"))?;
    f.blocked();
    f.change(false)?;
    assert!(f.change(true).is_err());
    Ok(())
}

#[test]
fn overlapping_writer_fails_without_damage() -> Result<()> {
    let f = Fixture::new();
    let original = f.read();
    let folder = Folder::open(&f.config)?;
    let lock = transaction::lock(&folder)?;
    assert!(f.change(true).is_err());
    drop(lock);
    let other = fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(f.file())?;
    assert!(f.change(true).is_err());
    drop(other);
    assert_eq!(original, f.read());
    assert!(f.entries("bak").is_empty());
    f.change(true)?;
    Ok(())
}

#[test]
fn unrelated_drivers_coexist_during_registration_launch_and_removal() -> Result<()> {
    let f = Fixture::new();
    let one = f.base.join("трекер");
    let two = f.base.join("手柄");
    driver(&one, "tracker");
    driver(&two, "controls");
    let one_before = fs::read(one.join(MANIFEST))?;
    let two_before = fs::read(two.join(MANIFEST))?;
    f.write(json!([one, two, one]));
    let original = f.read();
    assert!(f.status()?.conflicts.is_empty());
    f.change(true)?;
    let mut expected: Value = serde_json::from_slice(&original)?;
    expected["external_drivers"] = json!([one, two, one, f.root]);
    assert_eq!(serde_json::from_slice::<Value>(&f.read())?, expected);
    f.expect_launch()?;
    f.change(false)?;
    assert_eq!(fs::read(one.join(MANIFEST))?, one_before);
    assert_eq!(fs::read(two.join(MANIFEST))?, two_before);
    assert_eq!(
        serde_json::from_slice::<Value>(&f.read())?,
        serde_json::from_slice::<Value>(&original)?
    );
    Ok(())
}

#[test]
fn aliases_case_and_duplicate_registrations() -> Result<()> {
    let f = Fixture::new();
    let case_variant = f
        .root
        .to_str()
        .unwrap()
        .replace("PlumeVR", "pLUMEvr")
        .replace('\\', "/")
        + "/";
    f.write(json!([case_variant]));
    assert!(f.status()?.registered);
    f.change(true)?;
    assert!(f.entries("bak").is_empty());
    let verbatim = fs::canonicalize(&f.root)?;
    f.write(json!([case_variant, verbatim, f.root]));
    assert!(f.blocked().to_string().contains("duplicate"));
    f.change(false)?;
    assert!(Registry::parse(&f.read())?.drivers.is_empty());
    change(&verbatim, &f.config, true, || Ok(false))?;
    assert_eq!(Registry::parse(&f.read())?.drivers, [f.root.clone()]);
    Ok(())
}

#[test]
fn missing_registry_is_not_created() -> Result<()> {
    let f = Fixture::new();
    fs::remove_file(f.file())?;
    for _ in 0..2 {
        assert_eq!(f.status()?, Status::default());
        assert!(f.change(true).is_err());
        f.change(false)?;
        f.blocked();
        assert!(!f.file().exists());
        if f.config.exists() {
            fs::remove_dir(&f.config)?;
        }
    }
    Ok(())
}

#[test]
fn malformed_registry_fails_closed_without_rewriting() -> Result<()> {
    let f = Fixture::new();
    for input in [
        "{}",
        "[1]",
        "null",
        "{\"jsonid\":\"other\"}",
        "{\"version\":9,\"external_drivers\":null}",
        "{\"external_drivers\":[42]}",
        "{\"external_drivers\":{}}",
        "{\"runtime\":false}",
        "{\"external_drivers\":[],\"external_driv\\u0065rs\":null}",
        "{\"external_drivers\":null} trailing",
        "{\"external_drivers\":[",
    ] {
        fs::write(f.file(), input)?;
        assert!(f.status().is_err(), "{input}");
        assert!(f.change(true).is_err());
        assert!(f.change(false).is_err());
        f.blocked();
        assert_eq!(f.read(), input.as_bytes());
    }
    assert!(f.entries("bak").is_empty());
    assert!(f.entries("lock").is_empty());
    Ok(())
}

#[test]
fn raw_fields_bom_and_missing_external_drivers_round_trip() -> Result<()> {
    let f = Fixture::new();
    let text = "\u{feff}{ \"jsonid\" : \"vrpathreg\",\r\n\"unknown\":[1286407174231701024172356777859, \"\\u2603\"] }\r\n";
    fs::write(f.file(), text)?;
    f.change(true)?;
    let after = f.read();
    assert!(after.starts_with(&text.as_bytes()[..text.len() - 3]));
    assert_eq!(fs::read(&f.entries("bak")[0])?, text.as_bytes());
    assert!(f.status()?.registered);
    f.change(false)?;
    assert!(f.read().ends_with(b"\"external_drivers\":[]}\r\n"));
    Ok(())
}

#[test]
fn unsafe_or_unreadable_external_entries_fail_closed_and_survive_unregister() -> Result<()> {
    let f = Fixture::new();
    let paths = [
        PathBuf::from("relative"),
        f.base.join("missing"),
        f.base.join("broken"),
        f.base.join("broken").join("..").join("unsafe"),
    ];
    fs::create_dir(&paths[2])?;
    fs::write(paths[2].join(MANIFEST), b"not json")?;
    f.write(json!([paths[0], paths[1], paths[2], paths[3], f.root]));
    assert!(f.status()?.conflicts.is_empty());
    assert!(f.change(true).unwrap_err().to_string().contains("unknown"));
    assert!(f.blocked().to_string().contains("unknown"));
    f.change(false)?;
    assert_eq!(Registry::parse(&f.read())?.drivers, paths);
    Ok(())
}

#[test]
fn invalid_managed_manifest_never_claims_or_removes_a_driver() -> Result<()> {
    let f = Fixture::new();
    f.write(json!([f.root]));
    let original = f.read();
    for input in [
        r#"{"name":"different"}"#,
        r#"{"name":"ALVR_SERVER"}"#,
        r#"{"name":"alvr_server","directory":"../elsewhere"}"#,
        r#"{"name":"alvr_server","resourceOnly":true}"#,
        r#"{"name":"other","name":"alvr_server"}"#,
        r#"{"name":123}"#,
    ] {
        fs::write(f.root.join(MANIFEST), input)?;
        assert!(f.status().is_err());
        assert!(f.change(true).is_err());
        assert!(f.change(false).is_err());
        f.blocked();
        assert_eq!(f.read(), original);
    }
    Ok(())
}

#[test]
fn current_runtime_is_first_and_running_is_never_interrupted() -> Result<()> {
    let f = Fixture::new();
    let data = json!({"runtime":[f.base.join("stale"),f.runtime],"external_drivers":[f.root]});
    fs::write(f.file(), serde_json::to_vec(&data)?)?;
    assert!(f.status()?.runtime.is_none());
    f.blocked();
    f.write(json!([f.root]));
    assert!(inspect(&f.root, &f.config, true)?.running);
    let original = f.read();
    assert!(change(&f.root, &f.config, false, || Ok(true)).is_err());
    assert_eq!(original, f.read());
    assert!(f.entries("bak").is_empty());
    Ok(())
}

#[test]
fn stale_snapshot_does_not_overwrite_replacement() -> Result<()> {
    let f = Fixture::new();
    let folder = Folder::open(&f.config)?;
    let before = f.read();
    let file = folder.file(REGISTRY, true)?;
    fs::rename(f.file(), f.config.join("previous"))?;
    f.write(json!(["another"]));
    let replacement = f.read();
    transaction::replace(&folder, &file, &before, b"unexpected").unwrap_err();
    assert_eq!(f.read(), replacement);
    assert!(f.entries("tmp").is_empty());
    assert!(f.entries("bak").is_empty());
    Ok(())
}

#[test]
fn replacement_denied_by_reader_leaves_original_intact() -> Result<()> {
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let f = Fixture::new();
    let before = f.read();
    let _reader = fs::OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ)
        .open(f.file())?;
    let error = f.change(true).unwrap_err();
    assert!(format!("{error:#}").contains("ReplaceFileW"));
    assert_eq!(f.read(), before);
    assert!(f.entries("tmp").is_empty() && f.entries("lock").is_empty());
    Ok(())
}

#[test]
fn hard_links_and_oversized_documents_are_rejected() -> Result<()> {
    let f = Fixture::new();
    let link = f.base.join("extra");
    fs::hard_link(f.file(), &link)?;
    assert!(f.change(true).is_err());
    assert!(f.status().is_err());
    fs::remove_file(&link)?;
    fs::hard_link(f.root.join("bin/win64/driver_alvr_server.dll"), &link)?;
    assert!(f.change(true).is_err());
    fs::remove_file(&link)?;
    fs::write(f.file(), vec![b' '; (1 << 20) + 1])?;
    assert!(f.status().is_err());
    assert!(f.change(true).is_err());
    Ok(())
}

#[test]
fn reject_nonlocal_and_ambiguous_paths_before_opening() {
    for path in [
        r"\\invalid.example\share\driver",
        r"\\?\UNC\invalid.example\share",
        r"\\.\pipe\driver",
        r"C:relative",
        r"\rooted",
        r"C:\x\..\y",
        r"C:\dir\file:stream",
        r"C:\dir\CON.txt",
        r"C:\dir\LPT3",
        r"C:\trailing. ",
        r"C:\x.",
        "C:\\null\0",
    ] {
        assert!(paths::local(Path::new(path)).is_err(), "{path:?}");
    }
}

#[test]
fn shell_result_and_process_name_boundaries() {
    for code in [0, 2, 5, 31, 32] {
        assert!(platform::check_shell_result(code).is_err());
    }
    assert!(platform::check_shell_result(33).is_ok());
    for name in ["vrserver.exe", "VRSERVER.EXE\0garbage", "VrServer.exe"] {
        assert!(platform::is_server(
            &name.encode_utf16().collect::<Vec<_>>()
        ));
    }
    for name in [
        "vrmonitor.exe",
        "myvrserver.exe",
        "vrserver.exe.bak",
        "vrserver",
        "",
    ] {
        assert!(!platform::is_server(
            &name.encode_utf16().collect::<Vec<_>>()
        ));
    }
}

#[test]
fn alvr_reader_compatibility_is_checked_before_launch() -> Result<()> {
    let f = Fixture::new();
    let verbatim = fs::canonicalize(&f.root)?;
    f.write(json!([verbatim]));
    assert_eq!(f.status()?.conflicts, [verbatim]);
    f.blocked();
    assert!(f.change(true).is_err());
    f.change(false)?;
    f.change(true)?;
    fs::write(f.root.join(MANIFEST), "\u{feff}{\"name\":\"alvr_server\"}")?;
    f.blocked();
    Ok(())
}

#[test]
fn copied_runtime_driver_is_diagnosed_and_preserved() -> Result<()> {
    let f = Fixture::new();
    f.write(json!([f.root]));
    let bundled = f.runtime.join("drivers");
    let other = bundled.join("copied");
    driver(&bundled.join("ordinary"), "ordinary");
    fs::create_dir(bundled.join("resources"))?;
    assert!(f.status()?.conflicts.is_empty());
    driver(&other, DRIVER);
    assert_eq!(f.status()?.conflicts, [other.clone()]);
    assert!(f.change(true).is_err());
    f.blocked();
    f.change(false)?;
    assert!(other.join(MANIFEST).exists());
    Ok(())
}

#[test]
fn windows_snapshot_is_read_only_and_can_be_reused() -> Result<()> {
    platform::running(true)?;
    platform::running(false)?;
    Ok(())
}

#[test]
fn launch_keeps_local_manifest_binary_and_registry_pinned() -> Result<()> {
    let f = Fixture::new();
    f.write(json!([f.root]));
    launch_checked(
        &f.root,
        &f.config,
        || Ok(false),
        || {
            for file in [
                f.file(),
                f.root.join(MANIFEST),
                f.root.join("bin/win64/driver_alvr_server.dll"),
            ] {
                assert!(fs::write(&file, b"change").is_err());
                assert!(fs::rename(&file, f.base.join("swapped")).is_err());
            }
            assert!(fs::rename(&f.root, f.base.join("moved")).is_err());
            Ok(())
        },
    )
}

#[test]
fn long_local_configuration_path_supports_backups() -> Result<()> {
    let mut f = Fixture::new();
    f.config = f.config.join("长".repeat(110)).join("长".repeat(110));
    fs::create_dir_all(&f.config)?;
    f.write(json!(null));
    let original = f.read();
    f.change(true)?;
    assert!(f.status()?.registered);
    assert_eq!(fs::read(&f.entries("bak")[0])?, original);
    f.change(false)?;
    Ok(())
}

// A directory junction exercises the same reparse-point boundary on Windows
// installations that do not grant permission to create symbolic links.
fn create_fixture_junction(link: &Path, target: &Path) -> Result<()> {
    use std::{os::windows::io::AsRawHandle, ptr::null_mut};
    use windows_sys::Win32::{
        Storage::FileSystem::{FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT},
        System::{
            IO::DeviceIoControl, Ioctl::FSCTL_SET_REPARSE_POINT,
            SystemServices::IO_REPARSE_TAG_MOUNT_POINT,
        },
    };
    fs::create_dir(link)?;
    let file = fs::OpenOptions::new()
        .write(true)
        .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
        .open(link)?;
    let name = format!(r"\??\{}", target.display())
        .encode_utf16()
        .collect::<Vec<_>>();
    let len = u16::try_from(name.len() * 2)?;
    // REPARSE_DATA_BUFFER, mount-point variant with an empty print name.
    let mut data = IO_REPARSE_TAG_MOUNT_POINT.to_le_bytes().to_vec();
    for word in [len + 12, 0, 0, len, len + 2, 0]
        .into_iter()
        .chain(name)
        .chain([0, 0])
    {
        data.extend(word.to_le_bytes());
    }
    let mut returned = 0;
    // SAFETY: synchronous request on our newly created fixture directory.
    // The input and result buffers remain live for the entire call.
    let ok = unsafe {
        DeviceIoControl(
            file.as_raw_handle(),
            FSCTL_SET_REPARSE_POINT,
            data.as_ptr().cast(),
            data.len() as u32,
            null_mut(),
            0,
            &mut returned,
            null_mut(),
        )
    };
    if ok == 0 {
        return Err(std::io::Error::last_os_error().into());
    }
    Ok(())
}

#[test]
fn trusted_driver_files_cannot_follow_a_reparse_point() -> Result<()> {
    let f = Fixture::new();
    let link = f.base.join("redirect");
    match std::os::windows::fs::symlink_dir(&f.root, &link) {
        Ok(()) => (),
        // Creating symlinks requires developer mode or SeCreateSymbolicLinkPrivilege.
        Err(err) if err.raw_os_error() == Some(1314) => create_fixture_junction(&link, &f.root)?,
        Err(err) => return Err(err.into()),
    }
    f.write(json!([link]));
    assert!(f.status()?.conflicts.is_empty());
    assert!(change(&link, &f.config, true, || Ok(false)).is_err());
    assert!(f.blocked().to_string().contains("unknown"));
    Ok(())
}

#[test]
fn redirected_configuration_and_nested_binary_directories_are_rejected() -> Result<()> {
    let f = Fixture::new();
    let before = f.read();
    let redirect = f.base.join("redirect");
    create_fixture_junction(&redirect, &f.config)?;
    assert!(change(&f.root, &redirect, true, || Ok(false)).is_err());
    assert!(inspect(&f.root, &redirect, false).is_err());
    let bin = f.root.join("bin");
    let foreign = f.base.join("foreign");
    fs::rename(&bin, &foreign)?;
    create_fixture_junction(&bin, &foreign)?;
    assert!(f.change(true).is_err());
    assert_eq!(f.read(), before);
    assert!(f.entries("bak").is_empty());
    f.write(json!([f.root]));
    f.blocked();
    Ok(())
}

#[test]
fn simultaneous_registrations_never_create_competing_roots() -> Result<()> {
    let f = Fixture::new();
    let other = f.base.join("concurrent");
    driver(&other, DRIVER);
    let barrier = std::sync::Barrier::new(2);
    let attempt = |root: &Path| {
        barrier.wait();
        change(root, &f.config, true, || Ok(false))
    };
    let (first, second) = std::thread::scope(|threads| {
        let left = threads.spawn(|| attempt(&f.root));
        let right = threads.spawn(|| attempt(&other));
        (left.join().unwrap(), right.join().unwrap())
    });
    assert_ne!(first.is_ok(), second.is_ok());
    let winner = if first.is_ok() { f.root.clone() } else { other };
    assert_eq!(Registry::parse(&f.read())?.drivers, [winner]);
    assert_eq!(f.entries("bak").len(), 1);
    assert!(f.entries("tmp").is_empty() && f.entries("lock").is_empty());
    Ok(())
}

#[test]
fn missing_directories_and_manifests_are_preserved_and_rechecked() -> Result<()> {
    let f = Fixture::new();
    let removed = f.base.join("old");
    let empty = f.base.join("empty");
    fs::create_dir(&empty)?;
    f.write(json!([removed, empty]));
    assert!(f.status()?.conflicts.is_empty());
    f.change(true)?;
    f.expect_launch()?;
    assert!(!removed.exists());
    assert!(fs::read_dir(&empty)?.next().is_none());
    // A previously missing entry can return between a status query and launch.
    driver(&removed, DRIVER);
    assert!(f.blocked().to_string().contains("old"));
    assert_eq!(f.status()?.conflicts, [removed.clone()]);
    f.change(false)?;
    assert_eq!(Registry::parse(&f.read())?.drivers, [removed, empty]);
    Ok(())
}

#[test]
fn second_package_with_renamed_manifest_is_still_a_conflict() -> Result<()> {
    let f = Fixture::new();
    let other = f.base.join("second-install");
    driver(&other, DRIVER);
    fs::write(
        other.join("runtime-manifest.json"),
        br#"{"alvr_version":"20.14.1"}"#,
    )?;
    fs::write(other.join(MANIFEST), br#"{"name":"renamed"}"#)?;
    f.write(json!([f.root, other]));
    let original = f.read();
    assert_eq!(f.status()?.conflicts, [other.clone()]);
    assert!(
        f.change(true)
            .unwrap_err()
            .to_string()
            .contains("second-install")
    );
    assert!(f.blocked().to_string().contains("second-install"));
    assert!(
        f.preflight()
            .unwrap_err()
            .to_string()
            .contains("second-install")
    );
    assert_eq!(f.read(), original);
    f.change(false)?;
    assert_eq!(Registry::parse(&f.read())?.drivers, [other.clone()]);
    assert!(other.join("bin/win64/driver_alvr_server.dll").is_file());
    Ok(())
}

#[test]
fn unrelated_inventory_or_folder_name_alone_is_not_a_plume_installation() -> Result<()> {
    let f = Fixture::new();
    let tracker = f.base.join("PlumeVR");
    driver(&tracker, "tracker");
    fs::write(tracker.join("runtime-manifest.json"), b"{}")?;
    fs::write(tracker.join(MANIFEST), "\u{feff}{\"name\":\"tracker\"}")?;
    f.write(json!([tracker, f.root]));
    assert!(f.status()?.conflicts.is_empty());
    f.expect_launch()?;
    Ok(())
}

#[test]
fn unknown_and_confirmed_drivers_have_distinct_diagnostics() -> Result<()> {
    let f = Fixture::new();
    let broken = f.base.join("broken");
    let conflict = f.base.join("confirmed");
    driver(&broken, "other");
    driver(&conflict, "PlumeVR");
    fs::write(broken.join(MANIFEST), b"bad data")?;
    f.write(json!([f.root, broken]));
    assert!(f.status()?.conflicts.is_empty());
    let message = f.blocked().to_string();
    assert!(message.contains("unknown") && message.contains("broken"));
    f.write(json!([broken, f.root, conflict]));
    assert_eq!(f.status()?.conflicts, [conflict.clone()]);
    assert!(f.blocked().to_string().contains("confirmed"));
    f.change(false)?;
    assert_eq!(Registry::parse(&f.read())?.drivers, [broken, conflict]);
    Ok(())
}

#[test]
fn locked_manifest_is_rechecked_after_release() -> Result<()> {
    let f = Fixture::new();
    let tracker = f.base.join("tracked");
    driver(&tracker, "hands");
    f.write(json!([tracker, f.root]));
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(tracker.join(MANIFEST))?;
    assert!(f.status()?.conflicts.is_empty());
    let message = f.blocked().to_string();
    assert!(message.contains("unknown") && message.contains("tracked"));
    drop(lock);
    f.expect_launch()?;
    Ok(())
}

#[test]
fn foreign_manifest_is_read_only_and_rechecked_on_each_launch() -> Result<()> {
    let f = Fixture::new();
    let other = f.base.join("controller");
    driver(&other, "controller");
    f.write(json!([f.root, other]));
    let file = other.join(MANIFEST);
    launch_checked(
        &f.root,
        &f.config,
        || Ok(false),
        || {
            assert!(fs::write(&file, b"racing update").is_err());
            Ok(())
        },
    )?;
    fs::write(&file, br#"{"name":"alvr_server"}"#)?;
    assert!(f.blocked().to_string().contains("controller"));
    assert_eq!(f.status()?.conflicts, [other]);
    Ok(())
}

#[test]
fn restart_preflight_allows_active_server_and_leaves_files_unchanged() -> Result<()> {
    use windows_sys::Win32::Storage::FileSystem::FILE_SHARE_READ;
    let f = Fixture::new();
    let tracker = f.base.join("tracker");
    driver(&tracker, "hands");
    f.write(json!([tracker, f.root, f.base.join("removed")]));
    let before = f.read();
    let marker = f.root.join("plume-launch.json");
    assert!(inspect(&f.root, &f.config, true)?.running);
    // Simulate binaries in use, without starting an executable or loading a DLL.
    let open = |path: PathBuf| {
        fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ)
            .open(path)
    };
    let _server = open(f.runtime.join("bin/win64/vrserver.exe"))?;
    let _driver = open(f.root.join("bin/win64/driver_alvr_server.dll"))?;
    f.preflight()?;
    let err = launch_checked(
        &f.root,
        &f.config,
        || Ok(true),
        || panic!("already running"),
    )
    .unwrap_err();
    assert!(err.to_string().contains("already running"));
    assert_eq!(before, f.read());
    assert_eq!(fs::read_dir(&f.config)?.count(), 1);
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn restart_preflight_catches_locked_or_malformed_driver_before_shutdown() -> Result<()> {
    let f = Fixture::new();
    let tracker = f.base.join("tracker");
    driver(&tracker, "hands");
    f.write(json!([f.root, tracker]));
    let file = tracker.join(MANIFEST);
    let lock = fs::OpenOptions::new()
        .read(true)
        .share_mode(0)
        .open(&file)?;
    let state = inspect(&f.root, &f.config, true)?;
    assert!(state.running && state.registered && state.conflicts.is_empty());
    let err = f.preflight().unwrap_err().to_string();
    assert!(err.contains("unknown") && err.contains("tracker"));
    assert_eq!(f.blocked().to_string(), err);
    drop(lock);
    f.preflight()?;
    fs::write(&file, b"bad json")?;
    assert!(f.preflight().unwrap_err().to_string().contains("unknown"));
    Ok(())
}

#[test]
fn restart_preflight_checks_registration_and_every_driver_source() -> Result<()> {
    let f = Fixture::new();
    assert!(
        f.preflight()
            .unwrap_err()
            .to_string()
            .contains("not registered")
    );
    f.write(json!([f.root, f.root]));
    assert!(f.preflight().unwrap_err().to_string().contains("duplicate"));
    let other = f.base.join("alternative");
    driver(&other, DRIVER);
    f.write(json!([other, f.root]));
    assert!(
        f.preflight()
            .unwrap_err()
            .to_string()
            .contains("alternative")
    );
    f.write(json!([f.root]));
    f.preflight()?;
    let bundled = f.runtime.join("drivers/copied");
    driver(&bundled, "ALVR_SERVER");
    assert!(f.preflight().unwrap_err().to_string().contains("copied"));
    fs::write(bundled.join(MANIFEST), br#"{"name":"hands"}"#)?;
    f.preflight()?;
    fs::write(f.root.join(MANIFEST), br#"{"name":"wrong"}"#)?;
    assert!(f.preflight().is_err());
    fs::write(f.root.join(MANIFEST), br#"{"name":"alvr_server"}"#)?;
    fs::write(f.file(), b"bad json")?;
    assert!(
        f.preflight()
            .unwrap_err()
            .to_string()
            .contains("invalid openvrpaths")
    );
    fs::remove_file(f.file())?;
    assert!(f.preflight().is_err());
    assert!(!f.file().exists());
    Ok(())
}

#[test]
fn restart_preflight_requires_nonempty_driver_and_active_runtime() -> Result<()> {
    let f = Fixture::new();
    f.write(json!([f.root]));
    for file in [
        f.root.join("bin/win64/driver_alvr_server.dll"),
        f.runtime.join("bin/win64/vrserver.exe"),
    ] {
        f.preflight()?;
        fs::write(&file, [])?;
        assert_eq!(
            f.preflight().unwrap_err().to_string(),
            f.blocked().to_string()
        );
        fs::remove_file(&file)?;
        assert_eq!(
            f.preflight().unwrap_err().to_string(),
            f.blocked().to_string()
        );
        fs::write(&file, b"fixture")?;
    }
    for entries in [json!([]), json!([f.base.join("absent"), f.runtime])] {
        let registry = json!({"external_drivers":[f.root], "runtime":entries});
        fs::write(f.file(), serde_json::to_vec(&registry)?)?;
        assert!(
            f.preflight()
                .unwrap_err()
                .to_string()
                .contains("SteamVR runtime")
        );
    }
    Ok(())
}

#[test]
fn restart_launch_reopens_every_file_after_successful_preflight() -> Result<()> {
    let f = Fixture::new();
    let tracker = f.base.join("tracker");
    driver(&tracker, "hands");
    f.write(json!([tracker, f.root]));
    f.preflight()?;
    fs::write(tracker.join(MANIFEST), br#"{"name":"alvr_server"}"#)?;
    assert!(f.blocked().to_string().contains("tracker"));
    f.write(json!([f.root]));
    f.preflight()?;
    f.write(json!([]));
    assert!(f.blocked().to_string().contains("not registered"));
    f.write(json!([f.root]));
    f.preflight()?;
    let exe = f.runtime.join("bin/win64/vrserver.exe");
    fs::remove_file(&exe)?;
    assert!(f.blocked().to_string().contains("invalid SteamVR runtime"));
    fs::write(exe, b"new server")?;
    f.preflight()?;
    let dll = f.root.join("bin/win64/driver_alvr_server.dll");
    fs::remove_file(&dll)?;
    assert!(f.blocked().to_string().contains("incomplete"));
    fs::write(dll, b"new driver")?;
    f.preflight()?;
    f.expect_launch()?;
    Ok(())
}
