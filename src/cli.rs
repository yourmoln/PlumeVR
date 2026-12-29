fn main() -> anyhow::Result<()> {
    #[cfg(feature = "preview")]
    if std::env::args().nth(1).as_deref() == Some("icon") {
        return plumevr::preview::icon(&std::path::PathBuf::from(
            std::env::args_os().nth(2).unwrap(),
        ));
    }
    #[cfg(feature = "preview")]
    if std::env::args().nth(1).as_deref() == Some("preview") {
        return plumevr::preview::render(
            &std::path::PathBuf::from(std::env::args_os().nth(2).unwrap()),
            std::env::args().nth(3).unwrap_or("1.0".into()).parse()?,
        );
    }
    dispatch()
}

const HELP: &str = "PlumeVR for Windows
  plume [--root DIRECTORY] status | verify | check-ui
  plume register | unregister | start | stop | restart | idr
  plume pair HOSTNAME | forget HOSTNAME
  plume pair HOSTNAME --ip LAN_IPV4   (for a missing headset)
  plume profile original
  plume profile lite|balanced|quality [--hz 72|80|90|120] [--width PIXELS]
        [--mbps CAP] [--codec h264|hevc]
  plume language auto|zh|ja|en
  plume record SECONDS   (1..90, prints local performance JSON)
  plume udp auto|plain   (while SteamVR is stopped)
  plume nvenc standard|direct   (direct input is experimental)

With no arguments the command is read-only. Changing profiles can change the image.
'stop' and 'restart' may end your current VR game. 'check-ui' draws a hidden
window for 6.5 seconds. Only pair a hostname shown inside your headset.";

fn dispatch() -> anyhow::Result<()> {
    use anyhow::{Context, bail, ensure};
    use plumevr::{
        desktop,
        host::{Command, Flag, Host, ManualHost, directory},
        integrity,
        locale::Language,
    };
    use stream_profiles::{Codec, Preset, Tuning};
    let mut args = std::env::args_os().skip(1).peekable();
    let root = if args.peek().is_some_and(|s| s == "--root") {
        args.next();
        std::path::absolute(args.next().context("Expected path after --root")?)?
    } else {
        directory()?
    };
    let strings = args
        .map(|s| {
            s.into_string()
                .map_err(|_| anyhow::anyhow!("Invalid Unicode argument"))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    let mut it = strings.iter().map(String::as_str);
    let command = it.next().unwrap_or("status");
    let action = match command {
        "-h" | "--help" | "help" => {
            println!("{HELP}");
            return Ok(());
        }
        "--version" | "version" => {
            println!(
                "PlumeVR {} / ALVR {}",
                env!("CARGO_PKG_VERSION"),
                plumevr::VERSION
            );
            return Ok(());
        }
        "status" => Command::Refresh,
        "udp" => Command::SetFlag(
            Flag::PlainUdp,
            match it.next() {
                Some("auto") => false,
                Some("plain") => true,
                _ => bail!("Use auto or plain"),
            },
        ),
        "nvenc" => Command::SetFlag(
            Flag::DirectNvenc,
            match it.next() {
                Some("standard") => false,
                Some("direct") => true,
                _ => bail!("Use standard or direct"),
            },
        ),
        "record" => {
            let seconds = it.next().context("Expected recording duration")?.parse()?;
            ensure!(it.next().is_none(), "Unexpected arguments");
            let data = plumevr::samples::record(&mut Host::new(root)?, seconds)?;
            println!("{}", serde_json::to_string_pretty(&data)?);
            return Ok(());
        }
        "verify" => {
            ensure!(it.next().is_none(), "Unexpected arguments");
            println!("Verified {} runtime files.", integrity::verify(&root)?);
            return Ok(());
        }
        "check-ui" => {
            ensure!(it.next().is_none(), "Unexpected arguments");
            return desktop::check_hidden(root);
        }
        "register" => Command::Register,
        "unregister" => Command::Unregister,
        "start" => Command::Launch,
        "stop" => Command::Stop,
        "restart" => Command::Restart,
        "idr" => Command::Idr,
        "pair" => {
            let name = it.next().context("Expected hostname")?;
            match it.next() {
                None => Command::Trust(name.to_string()),
                Some("--ip") => Command::Manual(ManualHost::parse(
                    name,
                    it.next().context("Expected headset IPv4")?,
                )?),
                _ => bail!("Use pair HOSTNAME or pair HOSTNAME --ip LAN_IPV4"),
            }
        }
        "forget" => Command::Forget(it.next().context("Expected hostname")?.to_string()),
        "language" => {
            let l = match it.next() {
                Some("auto") => Language::Auto,
                Some("en") => Language::En,
                Some("ja") => Language::Ja,
                Some("zh") => Language::Zh,
                _ => bail!("Use auto, zh, ja or en"),
            };
            ensure!(it.next().is_none(), "Unexpected arguments");
            l.save(&root)?;
            println!("{}", l.name(l.resolve()));
            return Ok(());
        }
        "profile" => {
            let preset = match it.next() {
                Some("original") => None,
                Some("lite") => Some(Preset::Lite),
                Some("balanced") => Some(Preset::Balanced),
                Some("quality") => Some(Preset::Quality),
                _ => bail!("Use original, lite, balanced or quality"),
            };
            if let Some(preset) = preset {
                let mut t = Tuning::new(preset);
                while let Some(option) = it.next() {
                    let value = it.next().context("Expected an option value")?;
                    match option {
                        "--hz" => {
                            let n = value.parse()?;
                            ensure!([72, 80, 90, 120].contains(&n), "Use 72, 80, 90 or 120 Hz");
                            t.hz = Some(n);
                        }
                        "--width" => {
                            let n = value.parse()?;
                            ensure!(
                                (960..=3200).contains(&n) && n % 32 == 0,
                                "Expected 960..3200 pixels per eye, multiple of 32"
                            );
                            t.width = Some(n);
                        }
                        "--mbps" => {
                            let n = value.parse()?;
                            ensure!((10..=400).contains(&n), "Use 10..400 Mbps");
                            t.mbps = Some(n);
                        }
                        "--codec" => {
                            t.codec = Some(match value {
                                "h264" => Codec::H264,
                                "hevc" => Codec::Hevc,
                                _ => bail!("Use h264 or hevc"),
                            })
                        }
                        _ => bail!("Unknown option: {option}"),
                    }
                }
                Command::Tune(Some(t))
            } else {
                Command::Tune(None)
            }
        }
        _ => bail!("{HELP}"),
    };
    ensure!(it.next().is_none(), "Unexpected arguments");
    let mut h = Host::new(root)?;
    let state = h.execute(action)?;
    println!("{}", serde_json::to_string_pretty(&state)?);
    Ok(())
}
