"""Apply the PlumeVR control-plane overlay to a disposable 20.14.1 source tree."""
from pathlib import Path
import shutil
import sys
import textwrap


def once(source, old, new):
    if source.count(old) != 1:
        raise ValueError(f"Unsupported ALVR source at {old[:70]!r}")
    return source.replace(old, new)


def limit_feedback(text: str) -> str:
    """Bound unmatched byte counts without changing ordinary rate control."""
    text = once(text, "pub struct BitrateManager {", """// This is a queue of byte counts, never encoded images. Allocate lazily.
// 4096 frames span over 34 seconds at 120 Hz, vs 256 tracking samples by default.
const PLUME_PENDING_FRAMES: usize = 4096;

pub struct BitrateManager {
    plume_evicted: bool,""")
    text = once(text, "            packet_bytes_history: VecDeque::new(),",
                "            plume_evicted: false,\n            packet_bytes_history: VecDeque::new(),")
    push = "        self.packet_bytes_history.push_back((timestamp, size_bytes));"
    text = once(text, push, """        if self.packet_bytes_history.len() >= PLUME_PENDING_FRAMES {
            self.packet_bytes_history.pop_front();
            self.plume_evicted = true;
        }
""" + push)
    # A very old feedback packet can still arrive after eviction. The original
    # miss loop would consume every newer record. Keep those for their own
    # timestamps. Do not skip the decoder limiter later in the same function.
    start = text.index("        while let Some(&(history_timestamp, size_bytes))")
    end = text.index("        if let BitrateMode::Adaptive", start)
    return text[:start] + """        if !self.plume_evicted || self.packet_bytes_history.iter().any(|&(t, _)| t == timestamp) {
""" + textwrap.indent(text[start:end].rstrip(), "    ") + "\n        }\n\n" + text[end:]


def apply(root: Path):
    core = root / "alvr/server_core/src"
    files = [core / n for n in ("lib.rs", "statistics.rs", "web_server.rs", "logging_backend.rs")]
    files.append(root / "alvr/filesystem/src/lib.rs")
    lib, stats, web, logging, fs = [p.read_text(encoding="utf8") for p in files]
    lib = once(lib, "mod statistics;", "mod statistics;\nmod plume;")
    lib = once(lib, "    ffi::OsStr,\n", "")
    # Only the local HTTP API uses this runtime. Encoding, audio and network
    # data paths have their own dedicated threads in the upstream driver.
    lib = once(lib, "let webserver_runtime = Runtime::new().unwrap();",
               """let webserver_runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(1).thread_name("plume-local").enable_all().build().unwrap();""")
    start = lib.index("pub fn notify_restart_driver() {")
    end = lib.index("\npub fn settings()", start)
    lib = lib[:start] + """pub fn notify_restart_driver() {
    plume::NEEDS_RESTART.store(true, std::sync::atomic::Ordering::Relaxed);
    alvr_events::send_event(EventType::ServerRequestsSelfRestart);
}
""" + lib[end:]
    fs = once(fs, '"ALVR Dashboard.exe"', '"PlumeVR.exe"')
    logging = once(logging, "    let debug_groups_config = SESSION_MANAGER",
                   """    crate::plume::LOG_TO_DISK.store(session_log_path.is_some(), std::sync::atomic::Ordering::Relaxed);
    let debug_groups_config = SESSION_MANAGER""")
    stats = once(stats, "pub struct StatisticsManager {",
                 "pub struct StatisticsManager {\n    pub(crate) plume: crate::plume::Metrics,")
    stats = once(stats, "            history_buffer: VecDeque::new(),",
                 "            plume: Default::default(),\n            history_buffer: VecDeque::new(),")
    stats = once(stats, "            if self.last_full_report_instant + FULL_REPORT_INTERVAL",
                 """            self.plume.record(client_stats.frame_interval);
            let send_events = crate::plume::events_requested();
            if self.last_full_report_instant + FULL_REPORT_INTERVAL""")
    stats = once(stats, "alvr_events::send_event(EventType::StatisticsSummary(StatisticsSummary {",
                 "let summary = StatisticsSummary {")
    stats = once(stats, "                }));\n\n                self.video_packets_partial_sum",
                 """                };
                if send_events {
                    alvr_events::send_event(EventType::StatisticsSummary(summary.clone()));
                }
                self.plume.last = Some((Instant::now(), summary));

                self.video_packets_partial_sum""")
    start = stats.index("            let packet_bits = frame.video_packet_bytes")
    end = stats.index("            (network_latency, game_time_latency)", start)
    stats = stats[:start] + "            if send_events {\n" + textwrap.indent(
        stats[start:end].rstrip(), "    ") + "\n            }\n\n" + stats[end:]
    web = once(web, '"0.0.0.0".parse().unwrap(),', '"127.0.0.1".parse().unwrap(),')
    # This is a native-only control endpoint. Do not expose actions to web origins.
    start = web.index("    let allow_untrusted_http = SESSION_MANAGER")
    end = web.index("    if request.method() != Method::POST", start)
    web = web[:start] + """    const X_ALVR: &str = "x-alvr";
    if request.headers().contains_key(header::ORIGIN) || request.method() == Method::OPTIONS {
        return reply(StatusCode::FORBIDDEN);
    }

""" + web[end:]
    web = once(web, """    AccessControlAllowHeaders, AccessControlAllowMethods, AccessControlRequestHeaders,
    AccessControlRequestMethod, HeaderMapExt,""", "    HeaderMapExt,")
    web = once(web, "self, HeaderName, HeaderValue, ACCESS_CONTROL_ALLOW_ORIGIN, CACHE_CONTROL, CONTENT_TYPE,",
               "self, HeaderValue, CACHE_CONTROL,")
    web = once(web, """    response
        .headers_mut()
        .insert(ACCESS_CONTROL_ALLOW_ORIGIN, HeaderValue::from_static("*"));
""", "")
    web = once(web, "        // New unified requests", """        "/api/plume/status" | "/api/plume/session" if request.method() == Method::GET => {
            let session = request.uri().path() == "/api/plume/session";
            let data = crate::plume::snapshot(connection_context, session);
            Response::builder().header(header::CONTENT_TYPE, "application/json")
                .body(json::to_vec(&data)?.into())?
        }
        // New unified requests""")
    web = once(web, '        "/api/dashboard-request" => {',
               '        "/api/dashboard-request" if request.method() == Method::POST => {')
    web = once(web, "                        SESSION_MANAGER.write().set_values(descs).ok();",
               """                        if SESSION_MANAGER.write().set_values(descs).is_err() {
                            return reply(StatusCode::BAD_REQUEST);
                        }""")
    files.append(core / "bitrate.rs")
    rates = limit_feedback(files[-1].read_text(encoding="utf8"))
    for p, data in zip(files, (lib, stats, web, logging, fs, rates)):
        p.write_text(data, encoding="utf8", newline="\n")
    shutil.copyfile(Path(__file__).with_name("plume.rs"), core / "plume.rs")


if __name__ == "__main__":
    apply(Path(sys.argv[1]).resolve())
