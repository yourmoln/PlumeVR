mod plume_hud;
use plume_hud::{write_rgba, Hud, Language, Notice, Status};
use std::collections::HashSet;

const SEARCH: &str = "Searching for streamer...\nOpen PlumeVR on your PC";
const STARTING: &str = "The stream will begin soon\nPlease wait...";
const TIMEOUT: &str = "Connection timeout.";

fn event(body: &str) -> String {
    format!("ALVR v20.14.1\nhostname: 0427.client\nIP: 192.0.2.38\n\n{body}")
}

#[test]
fn primary_language_only() {
    for locale in ["zh", "ZH-hant-TW", "zh_HK", "zh-Hans-CN"] {
        assert_eq!(Language::primary(locale), Language::Zh);
    }
    for locale in ["ja", "ja-JP", "JA_jp"] {
        assert_eq!(Language::primary(locale), Language::Ja);
    }
    for locale in ["", "en", "en-US", "de-DE", "es-JP", "ko", "japan", "zhx"] {
        assert_eq!(Language::primary(locale), Language::En);
    }
}

#[test]
fn complete_translations_and_english_rescue() {
    use Status::*;
    let statuses = [
        Searching,
        Network,
        Connected,
        Local,
        Starting,
        Restarting,
        Disconnected,
        Timeout,
        Unexpected,
        Error,
    ];
    for (language, action) in [
        (Language::En, "Pair"),
        (Language::Zh, "配对"),
        (Language::Ja, "ペアリング"),
    ] {
        let mut headings = HashSet::new();
        assert!(language.lines(Searching)[2].contains(action));
        for status in statuses {
            let lines = language.lines(status);
            assert!(headings.insert(lines[0]));
            assert!(!lines[0].is_empty() && !lines[1].is_empty());
            for line in language.labels().into_iter().chain(lines) {
                assert!(!line.chars().any(char::is_control));
                if !line.is_empty() {
                    assert_eq!(line.is_ascii(), language == Language::En, "{line}");
                }
            }
            let fallback = Notice {
                version: "ALVR v20.14.1",
                hostname: "0427.client",
                ip: "192.0.2.38",
                status,
            }
            .fallback();
            assert!(fallback.is_ascii() && fallback.contains("0427.client"));
            assert!(fallback.lines().all(|line| line.len() <= 30));
            assert!(fallback.contains(Language::En.lines(status)[0]));
        }
    }
}

#[test]
fn accepts_both_packaging_headers() {
    let original = event(SEARCH);
    let branded = original.replace("ALVR v20.14.1", "PlumeVR (ALVR v20.14.1)");
    let parsed = Notice::parse(&branded);
    assert_eq!(parsed, Notice::parse(&original));
    assert_eq!(parsed.status, Status::Searching);
    assert_eq!(parsed.version, "ALVR v20.14.1");
    assert_eq!(parsed.hostname, "0427.client");
    assert_eq!(parsed.ip, "192.0.2.38");
}

#[test]
fn does_not_pair_using_ambiguous_names_or_nested_diagnostics() {
    for name in ["", "bad\nname", "bad\u{202e}name", &"a".repeat(200)] {
        let raw = event(SEARCH).replace("0427.client", name);
        let parsed = Notice::parse(&raw);
        assert_eq!(parsed.hostname, "-");
        assert_eq!(parsed.status, Status::Error);
    }
    for body in [
        "Connection error:\nSearching for streamer...\nprivate",
        "unknown error",
    ] {
        let raw = event(body);
        let parsed = Notice::parse(&raw);
        assert_eq!(parsed.status, Status::Error);
        assert!(!parsed.fallback().contains(body));
    }
}

#[test]
fn renders_once_per_change_only_in_the_lobby() {
    let mut hud = Hud::default();
    hud.ready();
    assert!(hud.take(false).is_none());
    hud.queue(event(SEARCH));
    hud.queue(event(STARTING));
    assert_eq!(hud.take(false).unwrap().status, Status::Starting);
    hud.queue(event(STARTING));
    assert!(hud.take(false).is_none());
    hud.queue(event(TIMEOUT));
    for _ in 0..10_000 {
        assert!(hud.take(true).is_none());
    }
    hud.stopped();
    assert_eq!(hud.take(false).unwrap().status, Status::Timeout);
    assert!(hud.take(false).is_none());
    hud.ready();
    assert_eq!(hud.take(false).unwrap().status, Status::Timeout);
}

#[test]
fn silent_stop_does_not_leave_a_stale_starting_notice() {
    let mut hud = Hud::default();
    hud.queue(event(STARTING));
    assert!(hud.take(true).is_none());
    hud.stopped();
    assert_eq!(hud.take(false).unwrap().status, Status::Disconnected);
    hud.queue(event(STARTING));
    assert_eq!(hud.take(false).unwrap().status, Status::Starting);
}

#[test]
fn bitmap_readback_preserves_alpha_and_color_order() {
    let mut result = [0; 12];
    write_rgba(
        &mut result,
        &[0, 0x80402010_u32 as i32, 0xff65e4d3_u32 as i32],
    );
    assert_eq!(result, [0, 0, 0, 0, 64, 32, 16, 128, 101, 228, 211, 255]);
}
