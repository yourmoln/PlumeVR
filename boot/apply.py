"""Apply PlumeVR's Windows launch and restart policy after the control overlay."""
from pathlib import Path
import shutil


def replace(text, old, new):
    if text.count(old) != 1:
        raise ValueError(f"ALVR lifecycle anchor mismatch: {old[:80]!r}")
    return text.replace(old, new)


def apply(root: Path):
    core = root / "alvr/server_core/src"
    native = root / "alvr/server_openvr/src"
    files = [native / "lib.rs", core / "lib.rs", core / "connection.rs",
             core / "web_server.rs", core / "plume.rs"]
    provider, lib, pipeline, web, status = [p.read_text(encoding="utf8") for p in files]
    provider = replace(provider, "mod graphics;", "mod graphics;\nmod plume_boot;")
    provider = replace(provider, "extern \"C\" fn driver_ready_idle(set_default_chap: bool) {",
                       """extern "C" fn driver_ready_idle(set_default_chap: bool) {
    alvr_server_core::plume_hmd_activated();""")
    # SteamVR can start with the panel already closed. Use the real module
    # location for identity. A different panel can never select this directory.
    start = provider.index("    let dashboard_process_paths = sysinfo::System::new_all()")
    end = provider.index("    static ONCE:", start)
    provider = provider[:start] + """    if !plume_boot::installed_here(&driver_dir)
        || !plume_boot::same_file(&filesystem_layout.openvr_driver_root_dir, &driver_dir)
    {
        return ptr::null_mut();
    }

""" + provider[end:]
    start = provider.index("            // When there is already a ALVR dashboard running")
    end = provider.index("            CppInit(early_hmd_initialization);", start)
    provider = provider[:start] + """            let early_hmd_initialization = plume_boot::requested(&driver_dir) || {
                let refresh = sysinfo::ProcessRefreshKind::nothing()
                    .with_exe(sysinfo::UpdateKind::OnlyIfNotSet);
                let system = sysinfo::System::new_with_specifics(
                    sysinfo::RefreshKind::nothing().with_processes(refresh)
                );
                let dashboard = filesystem_layout.dashboard_exe();
                let name = OsStr::new(afs::dashboard_fname());
                let active = system.processes_by_name(name)
                    .filter_map(|p| p.exe()).any(|path| plume_boot::same_file(path, &dashboard));
                active
            };

""" + provider[end:]

    lib = replace(lib, "pub fn notify_restart_driver() {", """static PLUME_SAVE_FAILED: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
static PLUME_HMD_READY: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

pub fn plume_hmd_activated() {
    PLUME_HMD_READY.store(true, std::sync::atomic::Ordering::Release);
}

fn plume_can_quit() -> bool {
    PLUME_HMD_READY.load(std::sync::atomic::Ordering::Acquire)
}

pub fn notify_restart_driver() {""")
    # Don't recompute the negotiated codec/features from requested values
    # just before restarting. The next process must load the actual settings.
    lib = replace(lib, """        dbg_server_core!("Setting restart settings chache");
        {""", """        dbg_server_core!("Setting restart settings chache");
        if !plume::NEEDS_RESTART.load(std::sync::atomic::Ordering::Acquire) {""")
    lib = replace(lib, "NEEDS_RESTART.store(true, std::sync::atomic::Ordering::Relaxed)",
                  "NEEDS_RESTART.store(true, std::sync::atomic::Ordering::Release)")
    status = replace(status, '"restart":NEEDS_RESTART.load(Ordering::Relaxed)',
                     '"restart":NEEDS_RESTART.load(Ordering::Acquire), "can_quit":crate::plume_can_quit(), '
                     '"save_failed":crate::PLUME_SAVE_FAILED.load(Ordering::Relaxed)')
    for action in ("RestartSteamvr", "ShutdownSteamvr"):
        pattern = "ServerRequest::" + action + " => {"
        web = replace(web, pattern, pattern + """
                        if !crate::plume_can_quit() {
                            return reply(StatusCode::CONFLICT);
                        }""")

    # Stop after sending Restarting. No further session may enter the stream
    # pipeline with stale render dimensions before an explicit clean restart.
    pending = "crate::plume::NEEDS_RESTART.load(std::sync::atomic::Ordering::Acquire)"
    pipeline = replace(pipeline, "                for ip in &connection_info.manual_ips {",
                       """                if !connection_info.trusted { continue; }
                for ip in &connection_info.manual_ips {""")
    anchor = "    while *lifecycle_state.read() != LifecycleState::ShuttingDown {"
    pipeline = replace(pipeline, anchor, anchor + """
        if """ + pending + """ {
            thread::sleep(Duration::from_millis(250));
            continue;
        }""")
    anchor = "    let mut session_manager_lock = SESSION_MANAGER.write();"
    pipeline = replace(pipeline, anchor, anchor + """
    if """ + pending + """ {
        return Ok(());
    }""")
    # A failed SessionLock drop is logged only. Explicitly check the durable
    # replacement before announcing a restart or suspending new handshakes.
    pipeline = replace(pipeline,
        "        session_manager_lock.session_mut().openvr_config = new_openvr_config;",
        """        let mut draft = session_manager_lock.session_mut();
        draft.openvr_config = new_openvr_config;
        let saved = draft.commit();
        crate::PLUME_SAVE_FAILED.store(saved.is_err(), std::sync::atomic::Ordering::Relaxed);
        saved.to_con()?;""")
    pipeline = replace(pipeline, '    dbg_connection!("connection_pipeline: Send StartStream packet");',
        """    crate::PLUME_SAVE_FAILED.store(false, std::sync::atomic::Ordering::Relaxed);
    dbg_connection!("connection_pipeline: Send StartStream packet");""")
    pipeline = replace(pipeline, "        crate::notify_restart_driver();",
                       "        crate::notify_restart_driver();\n        return Ok(());")
    for file, data in zip(files, (provider, lib, pipeline, web, status)):
        file.write_text(data, encoding="utf8", newline="\n")
    shutil.copyfile(Path(__file__).with_name("plume_boot.rs"), native / "plume_boot.rs")
