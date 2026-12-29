//! Non-networking fixtures for visual regression tests. Only built with --features preview.
use crate::{
    art,
    drawing::Dib,
    host::*,
    locale::{Key, Language},
    panel::*,
};
use anyhow::{Result, ensure};
use std::{path::Path, time::Instant};
use stream_profiles::{Preset, Tuning};

pub fn render(dir: &Path, scale: f32) -> Result<()> {
    ensure!((0.6..=3.0).contains(&scale));
    std::fs::create_dir_all(dir)?;
    let hero = art::horizon(scale);
    let mut surface = Dib::new((W * scale).round() as i32, (H * scale).round() as i32)?;
    let mut overflow = 0;
    let start = Instant::now();
    let mut times = vec![];
    for lang in [Language::Zh, Language::Ja, Language::En] {
        let example = crate::manual::prompt(std::ptr::null_mut(), lang, true)?;
        ensure!(
            example.as_ref().is_some_and(|t| t.name == "0042.client"),
            "Native form test failed"
        );
        let mut p = Panel::new(lang);
        let base = stream_profiles::default_session();
        let mut balanced = base.clone();
        stream_profiles::apply(&mut balanced, Tuning::new(Preset::Balanced))?;
        let mut s = State {
            installed: true,
            runtime: true,
            original: Video::from_session(&base, None),
            video: Video::from_session(&base, None),
            ..Default::default()
        };
        let mut draw = |id: &str, p: &Panel, save: bool| -> Result<()> {
            let now = Instant::now();
            let (hits, clipped) = surface.draw(p, scale, &hero);
            overflow += clipped;
            if matches!(id, "headset-restart" | "manual-restart") {
                ensure!(
                    hits.iter().any(|h| h.action == Action::Restart) == (id == "headset-restart")
                );
            }
            times.push(now.elapsed().as_micros());
            if save {
                surface.png(&dir.join(format!("{lang:?}-{id}.png")))?;
            }
            Ok(())
        };
        p.busy = true;
        draw("loading", &p, false)?;
        p.busy = false;
        for (i, st) in [
            State::default(),
            State {
                installed: true,
                ..Default::default()
            },
            s.clone(),
            State {
                conflict: true,
                ..s.clone()
            },
            State {
                running: true,
                ..s.clone()
            },
        ]
        .into_iter()
        .enumerate()
        {
            p.update(st, false);
            draw(&format!("setup-{i}"), &p, i == 2)?;
        }
        s.registered = true;
        p.update(s.clone(), false);
        draw("ready", &p, true)?;
        p.go(Key::Advanced);
        draw("options", &p, true)?;
        p.click(Action::Option(Flag::DirectNvenc, true));
        draw("direct-confirm", &p, false)?;
        p.click(Action::Cancel);
        p.go(Key::Home);
        s.launching = true;
        p.update(s.clone(), false);
        draw("launching", &p, false)?;
        s.launching = false;
        s.running = true;
        p.update(s.clone(), false);
        draw("starting", &p, false)?;
        s.online = true;
        p.update(s.clone(), false);
        draw("waiting", &p, true)?;
        p.go(Key::Devices);
        draw("find-by-ip", &p, false)?;
        p.pair_manually(example.unwrap());
        draw("check-address", &p, false)?;
        p.click(Action::Cancel);
        p.go(Key::Home);
        s.devices = vec![Device {
            name: "Quest-3S".into(),
            display_name: "Quest 3S".into(),
            connection_state: "Disconnected".into(),
            ..Default::default()
        }];
        p.update(s.clone(), false);
        draw("found", &p, false)?;
        p.go(Key::Devices);
        draw("pair", &p, true)?;
        p.click(Action::Device(0));
        draw("dialog", &p, true)?;
        p.click(Action::Cancel);
        s.devices[0].trusted = true;
        s.save_failed = true;
        p.update(s.clone(), false);
        draw("save-failed", &p, false)?;
        p.go(Key::Home);
        draw("write-hint", &p, false)?;
        p.go(Key::Devices);
        s.save_failed = false;
        s.restart = true;
        p.update(s.clone(), false);
        draw("headset-restart", &p, true)?;
        s.manual_exit = true;
        p.update(s.clone(), false);
        draw("manual-restart", &p, false)?;
        p.go(Key::Settings);
        draw("manual-settings", &p, false)?;
        s.manual_exit = false;
        p.update(s.clone(), false);
        p.go(Key::Home);
        draw("restart", &p, false)?;
        p.error(Key::RestartCheckHint);
        draw("restart-check", &p, false)?;
        p.click(Action::Cancel);
        p.error(Key::SessionHint);
        draw("session-error", &p, false)?;
        p.click(Action::Cancel);
        s.restart = false;
        s.devices[0].connection_state = "Streaming".into();
        s.video = Video::from_session(&balanced, Some(&base["session_settings"]["video"]));
        for i in 0..90 {
            s.metrics = Some(Metrics {
                summary: Summary {
                    client_fps: 90,
                    server_fps: 90,
                    video_mbits_per_sec: 63.8,
                    total_latency_ms: if i == 89 {
                        34.2
                    } else {
                        30. + ((i * 91) % 13) as f32 * 0.65
                            + ((i as f32 * 0.29).sin() * 2.)
                            + if i == 38 || i == 69 { 9. } else { 0. }
                    },
                    network_latency_ms: 4.5,
                    encode_latency_ms: 4.1,
                    decode_latency_ms: 5.3,
                    ..Default::default()
                },
                p95_frame_ms: Some(11.58),
                samples: 180,
                pipeline: Some(Pipeline {
                    eye_width: 1856,
                    eye_height: 1856,
                    hz: 90,
                    codec: StreamCodec::HEVC,
                    ffr: true,
                    group_limit: Some(32),
                    nvenc: EncoderInput::Copy,
                    ..Default::default()
                }),
            });
            p.update(s.clone(), true);
        }
        for (page, id) in
            PAGES
                .into_iter()
                .zip(["overview", "headsets", "video", "performance", "settings"])
        {
            p.go(page);
            draw(id, &p, true)?;
        }
        p.go(Key::Quality);
        p.click(Action::Select(Choice::Quality));
        draw("video-edited", &p, false)?;
        p.click(Action::Adjust(1, -1));
        draw("custom", &p, false)?;
        p.click(Action::Apply);
        draw("video-confirm", &p, false)?;
        p.click(Action::Cancel);
        p.go(Key::Stats);
        p.dialog = Some(Dialog {
            title: Key::Exported,
            body: Key::ExportHint,
            detail: "plume-stats-1700000000000.json".into(),
            command: None,
        });
        draw("exported", &p, false)?;
        p.click(Action::Cancel);
        s.running = false;
        s.online = false;
        s.metrics = None;
        s.devices[0].connection_state = "Disconnected".into();
        p.update(s, true);
        p.go(Key::Devices);
        draw("known-stopped", &p, false)?;
    }
    times.sort();
    println!(
        "{} layouts, {} overflows, p50 {} us, p95 {} us, including PNG export {:.2}s",
        times.len(),
        overflow,
        times[times.len() / 2],
        times[times.len() * 95 / 100],
        start.elapsed().as_secs_f64()
    );
    ensure!(overflow == 0, "Clipping found");
    Ok(())
}

pub fn icon(dir: &Path) -> Result<()> {
    use std::io::Write;
    std::fs::create_dir_all(dir)?;
    let mut images = vec![];
    for size in [16, 24, 32, 48, 64, 128, 256] {
        let mut bitmap = tiny_skia::Pixmap::new(size, size).unwrap();
        let mut c = art::Canvas {
            map: bitmap.as_mut(),
            scale: size as f32 / 64.,
        };
        c.rect([1., 1., 62., 62.], 15., art::WHITE);
        c.plume(3., 4., 55.);
        for p in c.map.data_mut().chunks_exact_mut(4) {
            p.swap(0, 2);
        }
        let png = bitmap.encode_png()?;
        if size == 256 {
            std::fs::write(dir.join("plume.png"), &png)?;
        }
        images.push((size, png));
    }
    let mut file = std::fs::File::create(dir.join("PlumeVR.ico"))?;
    file.write_all(&[0, 0, 1, 0, images.len() as u8, 0])?;
    let mut offset = (6 + 16 * images.len()) as u32;
    for (sz, png) in &images {
        let s = *sz as u8;
        file.write_all(&[s, s, 0, 0, 1, 0, 32, 0])?;
        file.write_all(&(png.len() as u32).to_le_bytes())?;
        file.write_all(&offset.to_le_bytes())?;
        offset += png.len() as u32;
    }
    for (_, png) in images {
        file.write_all(&png)?;
    }
    Ok(())
}
