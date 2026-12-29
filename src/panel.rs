//! Immediate drawing is driven by Win32 invalidations. No animation loop or GPU.
use crate::samples::History;
use crate::{
    art::*,
    host::{Choice, Command, EncoderInput, Flag, ManualHost, State, Video},
    locale::{Key as K, Language},
};
use stream_profiles::{Codec, Tuning};
pub const W: f32 = 1016.;
pub const H: f32 = 678.;
const X: f32 = 234.;
const R: f32 = 984.;
const PW: f32 = 750.;
pub const PAGES: [K; 5] = [K::Home, K::Devices, K::Quality, K::Stats, K::Settings];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Action {
    Nav(K),
    Lang(Language),
    Refresh,
    Export,
    Register,
    Unregister,
    Launch,
    Stop,
    Restart,
    Device(usize),
    Manual,
    Next,
    Previous,
    Select(Choice),
    Adjust(usize, i8),
    Option(Flag, bool),
    Apply,
    Confirm,
    Cancel,
}
#[derive(Clone, Debug)]
pub struct Hit {
    pub rect: Box4,
    pub action: Action,
}
impl Hit {
    pub fn contains(&self, x: f32, y: f32) -> bool {
        let [a, b, w, h] = self.rect;
        x >= a && y >= b && x < a + w && y < b + h
    }
}
#[derive(Clone)]
pub struct Dialog {
    pub title: K,
    pub body: K,
    pub detail: String,
    pub command: Option<Command>,
}
#[derive(Debug)]
pub struct Label {
    pub pos: Box4,
    pub text: String,
    pub size: f32,
    pub weight: i32,
    pub color: u32,
    pub align: u8,
    pub wrap: bool,
}
pub struct Frame<'a> {
    pub c: Canvas<'a>,
    pub texts: Vec<Label>,
    pub hits: Vec<Hit>,
    lang: Language,
    pointer: Option<Action>,
    focus: Option<Action>,
    blocked: bool,
    hero: &'a tiny_skia::Pixmap,
}

pub struct Panel {
    pub language: Language,
    pub lang: Language,
    pub page: K,
    pub state: State,
    pub history: History,
    pub focus: Option<Action>,
    pub hover: Option<Action>,
    pub busy: bool,
    pub dialog: Option<Dialog>,
    pub offset: usize,
    pub tuning: Option<Tuning>,
    pub preview: Video,
    pub dirty: bool,
    pub notice: Option<K>,
}

#[derive(Debug)]
pub enum Effect {
    Idle,
    Run(Command),
    Save(Language),
    Prompt,
    Export,
}

impl Panel {
    pub fn new(language: Language) -> Self {
        Self {
            language,
            lang: language.resolve(),
            page: K::Home,
            state: State::default(),
            history: History::default(),
            focus: None,
            hover: None,
            busy: false,
            dialog: None,
            offset: 0,
            tuning: None,
            preview: Video::default(),
            dirty: false,
            notice: None,
        }
    }
    pub fn update(&mut self, mut state: State, sample: bool) {
        if state.busy && state.online {
            state.devices = self.state.devices.clone();
        }
        self.history.observe(&state, sample);
        if self.state.devices != state.devices {
            self.hover = None;
            self.focus = None;
        }
        if self.offset >= state.devices.len() {
            self.offset = 0;
        }
        self.state = state;
        if !self.dirty {
            self.preview = self.state.video.clone();
            self.tuning = self.preview.tuning;
        }
    }
    fn choose(&mut self, t: Option<Tuning>) {
        self.tuning = t;
        self.preview = if let Some(t) = t {
            let mut s = stream_profiles::default_session();
            if stream_profiles::apply(&mut s, t).is_err() {
                return;
            }
            let mut v = Video::from_session(&s, None);
            v.recognize(&s);
            v
        } else {
            self.state.original.clone()
        };
        self.dirty = self.preview != self.state.video;
    }
    pub fn go(&mut self, page: K) {
        self.page = page;
        self.hover = None;
        self.focus = None;
        self.offset = 0;
        self.dirty = false;
        self.preview = self.state.video.clone();
        self.tuning = self.state.video.tuning;
    }
    pub fn error(&mut self, code: K) {
        self.dialog = Some(Dialog {
            title: K::Failed,
            body: code,
            detail: String::new(),
            command: None,
        });
        self.focus = None;
        self.hover = None;
    }
    pub fn pair_manually(&mut self, target: ManualHost) {
        if self.state.devices.iter().any(|d| d.name == target.name) {
            self.error(K::Existing);
            return;
        }
        self.dialog = Some(Dialog {
            title: K::Manual,
            body: K::ManualCheck,
            detail: format!("{}   ·   {}", target.name, target.address),
            command: Some(Command::Manual(target)),
        });
        self.focus = None;
        self.hover = None;
    }
    pub fn click(&mut self, a: Action) -> Effect {
        use Action::*;
        self.hover = None;
        self.focus = None;
        self.notice = None;
        if self.busy {
            return Effect::Idle;
        }
        if self.dialog.is_some() {
            match a {
                Confirm => {
                    if let Some(c) = self.dialog.take().and_then(|d| d.command) {
                        self.busy = true;
                        return Effect::Run(c);
                    }
                }
                Cancel => self.dialog = None,
                _ => {}
            }
            return Effect::Idle;
        }
        let (title, body, detail, cmd) = match a {
            Nav(k) => {
                self.go(k);
                return Effect::Idle;
            }
            Lang(l) => {
                self.language = l;
                self.lang = l.resolve();
                return Effect::Save(l);
            }
            Launch => {
                self.busy = true;
                return Effect::Run(Command::Launch);
            }
            Export => {
                return if self.history.available() {
                    Effect::Export
                } else {
                    Effect::Idle
                };
            }
            Refresh => {
                self.busy = true;
                return Effect::Run(Command::Refresh);
            }
            Next => {
                if self.offset + 4 < self.state.devices.len() {
                    self.offset += 4;
                }
                return Effect::Idle;
            }
            Previous => {
                self.offset = self.offset.saturating_sub(4);
                return Effect::Idle;
            }
            Select(c) => {
                self.choose(c.preset().map(Tuning::new));
                return Effect::Idle;
            }
            Adjust(id, d) => {
                if let Some(mut t) = self.tuning {
                    let v = &self.preview;
                    match id {
                        0 => {
                            t.codec = Some(if v.codec == "H.264" {
                                Codec::Hevc
                            } else {
                                Codec::H264
                            })
                        }
                        1 => {
                            t.width = Some(
                                (v.width.unwrap_or(1856) as i32 + (d as i32) * 32).clamp(960, 3200)
                                    as u32,
                            )
                        }
                        2 => {
                            let options = [72, 80, 90, 120];
                            let i = options.iter().position(|n| *n == v.hz).unwrap_or(2);
                            t.hz = Some(options[(i as i32 + d as i32).rem_euclid(4) as usize]);
                        }
                        3 => {
                            t.mbps = Some(
                                (v.mbps.unwrap_or(65) as i32 + (d as i32) * 5).clamp(10, 400)
                                    as u32,
                            )
                        }
                        _ => return Effect::Idle,
                    }
                    self.choose(Some(t));
                }
                return Effect::Idle;
            }
            Register => (K::Register, K::PcOnly, String::new(), Command::Register),
            Manual => return Effect::Prompt,
            Option(flag, enabled) => {
                if self.state.running || self.state.launching || !self.state.installed {
                    return Effect::Idle;
                }
                let (title, selection) = match flag {
                    Flag::PlainUdp => (K::SendMode, if enabled { K::Plain } else { K::Automatic }),
                    Flag::DirectNvenc => {
                        (K::DirectMode, if enabled { K::Direct } else { K::Standard })
                    }
                };
                (
                    title,
                    K::SetOption,
                    self.lang.t(selection).to_owned(),
                    Command::SetFlag(flag, enabled),
                )
            }
            Unregister => (K::Remove, K::PcOnly, String::new(), Command::Unregister),
            Restart => (K::Restart, K::Interrupt, String::new(), Command::Restart),
            Stop => (K::Stop, K::Interrupt, String::new(), Command::Stop),
            Device(i) => {
                let Some(row) = self.state.devices.get(i) else {
                    return Effect::Idle;
                };
                if row.trusted {
                    (
                        K::Forget,
                        K::ForgetConfirm,
                        row.name.clone(),
                        Command::Forget(row.name.clone()),
                    )
                } else {
                    (
                        K::Trust,
                        K::Compare,
                        row.name.clone(),
                        Command::Trust(row.name.clone()),
                    )
                }
            }
            Apply => (
                K::Save,
                K::ProfileConfirm,
                video_spec(&self.preview, self.lang),
                Command::Tune(self.tuning),
            ),
            Confirm | Cancel => return Effect::Idle,
        };
        self.dialog = Some(Dialog {
            title,
            body,
            detail,
            command: Some(cmd),
        });
        Effect::Idle
    }
    pub fn render<'a>(&self, canvas: Canvas<'a>, hero: &'a tiny_skia::Pixmap) -> Frame<'a> {
        let mut f = Frame {
            c: canvas,
            texts: Vec::new(),
            hits: Vec::new(),
            lang: self.lang,
            pointer: self.hover,
            focus: self.focus,
            blocked: self.busy,
            hero,
        };
        f.c.bg(BG);
        f.sidebar(self);
        if let Some(dialog) = &self.dialog {
            f.hits.clear();
            f.confirm(dialog);
        } else {
            f.header(self);
            match self.page {
                K::Home => f.home(self),
                K::Stats => f.stats(self),
                K::Quality => f.profiles(self),
                K::Devices => f.devices(self),
                K::Settings => f.settings(self),
                K::Advanced => f.options(self),
                _ => {}
            }
        }
        if self.busy {
            f.hits.clear();
        }
        f
    }
}

pub fn name(c: Choice) -> K {
    match c {
        Choice::Original => K::Original,
        Choice::Lite => K::Lite,
        Choice::Balanced => K::Balanced,
        Choice::Quality => K::High,
        Choice::Custom => K::Custom,
    }
}
pub fn video_spec(v: &Video, l: Language) -> String {
    if v.codec.is_empty() {
        return l.t(K::AsIs).to_owned();
    }
    let width = v
        .width
        .map(|n| format!("{n} px"))
        .unwrap_or_else(|| l.t(K::Source).into());
    let cap = v
        .mbps
        .map(|n| format!("{}{n} Mbps", if v.adaptive { "≤ " } else { "" }))
        .unwrap_or_else(|| l.t(K::Adaptive).into());
    format!("{}   ·   {width}   ·   {} Hz   ·   {cap}", v.codec, v.hz)
}

impl Frame<'_> {
    fn t(&self, k: K) -> &'static str {
        self.lang.t(k)
    }
    fn text(&mut self, b: Box4, s: impl Into<String>, size: f32, weight: i32, color: u32) {
        self.texts.push(Label {
            pos: b,
            text: s.into(),
            size,
            weight,
            color,
            align: 0,
            wrap: false,
        });
    }
    fn center(&mut self, b: Box4, s: impl Into<String>, size: f32, weight: i32, color: u32) {
        self.text(b, s, size, weight, color);
        self.texts.last_mut().unwrap().align = 1;
    }
    fn right(&mut self, b: Box4, s: impl Into<String>, size: f32, weight: i32, color: u32) {
        self.text(b, s, size, weight, color);
        self.texts.last_mut().unwrap().align = 2;
    }
    fn para(&mut self, b: Box4, s: &str, size: f32, color: u32) {
        self.text(b, s, size, 400, color);
        self.texts.last_mut().unwrap().wrap = true;
    }
    fn hit(&mut self, b: Box4, a: Action) -> bool {
        if self.blocked {
            return false;
        }
        self.hits.push(Hit { rect: b, action: a });
        if self.focus == Some(a) {
            self.c.border(
                [b[0] - 2., b[1] - 2., b[2] + 4., b[3] + 4.],
                12.,
                2.,
                0x5392fd,
            );
        }
        self.pointer == Some(a)
    }
    fn card(&mut self, b: Box4) {
        self.c.rect(b, 17., WHITE);
        self.c.border(b, 17., 1., LINE);
    }
    fn button(&mut self, b: Box4, label: K, a: Action, strong: bool) {
        let active = self.hit(b, a);
        let (bg, fg) = if strong {
            (if active { 0x1445c8 } else { BLUE }, WHITE)
        } else {
            (if active { 0xdbe9ff } else { TINT }, BLUE)
        };
        self.c.rect(b, 10., bg);
        self.center(b, self.t(label), 14., 600, fg);
    }
    fn sidebar(&mut self, p: &Panel) {
        self.c.rect([0., 0., 204., H], 0., WHITE);
        self.c.line(&[(203.5, 0.), (203.5, H)], 1., LINE);
        self.c.plume(20., 20., 39.);
        self.text([66., 18., 132., 42.], "PlumeVR", 23., 700, INK);
        let icons = [
            Icon::Home,
            Icon::Headset,
            Icon::Sliders,
            Icon::Pulse,
            Icon::Settings,
        ];
        for (i, (&k, icon)) in PAGES.iter().zip(icons).enumerate() {
            let y = 95. + i as f32 * 53.;
            let b = [14., y, 176., 45.];
            let active = p.page == k || (k == K::Settings && p.page == K::Advanced);
            let hover = self.hit(b, Action::Nav(k));
            if active || hover {
                self.c.rect(b, 12., if active { TINT } else { BG });
            }
            let color = if active { BLUE } else { 0x53647d };
            self.c.icon(icon, 29., y + 12., 21., color);
            self.text(
                [62., y, 125., 45.],
                self.t(k),
                if p.lang == Language::Ja { 14. } else { 15. },
                if active { 650 } else { 500 },
                color,
            );
            if k == K::Devices && p.state.has_new() {
                self.c.circle(177., y + 10., 3.5, 0xe28a27);
            }
        }
        self.c.line(&[(24., 564.5), (180., 564.5)], 1., LINE);
        let b = [14., 579., 176., 43.];
        if self.hit(b, Action::Nav(K::Settings)) {
            self.c.rect(b, 10., BG);
        }
        self.c.icon(Icon::Globe, 28., 590., 20., MUTED);
        self.text([59., 579., 100., 43.], p.lang.name(p.lang), 14., 500, INK);
        self.c.icon(Icon::Chevron, 159., 592., 16., MUTED);
        self.text(
            [29., 626., 155., 29.],
            concat!("v", env!("CARGO_PKG_VERSION")),
            12.,
            600,
            MUTED,
        );
    }
    fn header(&mut self, p: &Panel) {
        self.text([X, 18., 354., 43.], self.t(p.page), 27., 700, INK);
        let (label, col) = if p.busy {
            (K::Working, BLUE)
        } else if let Some(n) = p.notice {
            (n, GREEN)
        } else if p.state.streaming() {
            (K::Active, GREEN)
        } else if p.state.online {
            (K::Online, GREEN)
        } else if p.state.running {
            (K::Pairing, 0x94560d)
        } else {
            (K::Idle, MUTED)
        };
        if p.notice.is_some() && !p.busy {
            self.right([499., 24., 427., 32.], self.t(label), 13., 600, col);
        } else {
            let extra = if self.c.scale < 0.8 { 24. } else { 0. };
            let b = [734. - extra, 23., 194. + extra, 34.];
            self.c
                .rect(b, 16., if col == GREEN { 0xd9f4ec } else { 0xe6edf6 });
            self.c.circle(753. - extra, 40., 4., col);
            let s = if p.busy {
                self.t(label).to_string()
            } else {
                format!("SteamVR  ·  {}", self.t(label))
            };
            self.center([763. - extra, 23., 153. + extra, 34.], s, 13., 600, col);
        }
        let b = [943., 20., 41., 40.];
        let hover = self.hit(b, Action::Refresh);
        self.c.rect(b, 11., if hover { 0xe1ebff } else { WHITE });
        self.c.border(b, 11., 1., LINE);
        self.c.icon(
            Icon::Refresh,
            953.,
            29.,
            21.,
            if hover { BLUE } else { MUTED },
        );
    }
    fn home(&mut self, p: &Panel) {
        use Action::*;
        let s = &p.state;
        let (title, hint, key, action) = if p.busy && s.video.codec.is_empty() {
            (K::Working, K::StartingHint, K::Refresh, Refresh)
        } else if !s.installed {
            (K::MissingTitle, K::MissingHint, K::Check, Nav(K::Settings))
        } else if !s.runtime {
            (
                K::NoRuntimeTitle,
                K::NoRuntimeHint,
                K::Check,
                Nav(K::Settings),
            )
        } else if s.conflict {
            (
                K::ConflictTitle,
                K::ConflictHint,
                K::Check,
                Nav(K::Settings),
            )
        } else if !s.registered && s.running {
            (K::CloseFirst, K::CloseHint, K::Refresh, Refresh)
        } else if !s.registered {
            (K::Setup, K::SetupHint, K::Register, Register)
        } else if s.launching {
            (K::BusyTitle, K::StartingHint, K::Refresh, Refresh)
        } else if !s.running {
            (K::Standby, K::StartHint, K::Launch, Launch)
        } else if s.save_failed {
            (K::WriteFailed, K::WriteHint, K::Refresh, Refresh)
        } else if !s.online || s.busy {
            (K::BusyTitle, K::BusyHint, K::Refresh, Refresh)
        } else if s.restart && s.manual_exit {
            (K::RestartTitle, K::ManualExit, K::Refresh, Refresh)
        } else if s.restart {
            (K::RestartTitle, K::RestartHint, K::Restart, Restart)
        } else if s.streaming() {
            (K::IsLive, K::LiveHint, K::Details, Nav(K::Stats))
        } else if s.has_new() {
            (K::FoundTitle, K::FoundHint, K::Devices, Nav(K::Devices))
        } else {
            (K::PairTitle, K::PairHint, K::Devices, Nav(K::Devices))
        };
        self.c.composite(X, 81., self.hero);
        self.text(
            [X + 29., 117., 433., 46.],
            self.t(title),
            if p.lang == Language::Ja { 26. } else { 30. },
            700,
            WHITE,
        );
        self.para([X + 30., 170., 375., 50.], self.t(hint), 15., 0xe0eefd);
        let btn = [X + 30., 233., 203., 47.];
        let hover = self.hit(btn, action);
        self.c.rect(btn, 12., if hover { 0xdbebff } else { WHITE });
        self.center(
            [btn[0] + 5., btn[1], btn[2] - 39., btn[3]],
            self.t(key),
            15.,
            650,
            0x163969,
        );
        self.c
            .icon(Icon::Arrow, btn[0] + 165., btn[1] + 14., 19., 0x163969);
        self.text([X, 334., 328., 37.], self.t(K::Metrics), 19., 650, INK);
        let b = [R - 155., 333., 155., 38.];
        let active = self.hit(b, Nav(K::Stats));
        self.right(
            [R - 155., 333., 129., 38.],
            self.t(K::Details),
            14.,
            600,
            if active { 0x0d3291 } else { BLUE },
        );
        self.c.icon(Icon::Chevron, R - 20., 344., 17., BLUE);
        let m = s.metrics.map(|v| v.summary);
        let vals = [
            (
                K::ClientFps,
                Icon::Pulse,
                m.map(|s| s.client_fps.to_string()),
                "FPS",
                0x2465dc,
                TINT,
            ),
            (
                K::Latency,
                Icon::Clock,
                m.map(|s| format!("{:.1}", s.total_latency_ms)),
                "ms",
                0x087c70,
                0xdff6ef,
            ),
            (
                K::Bitrate,
                Icon::Chart,
                m.map(|s| format!("{:.1}", s.video_mbits_per_sec)),
                "Mbps",
                0x7651cd,
                0xf0ebff,
            ),
        ];
        for (i, (k, icon, v, unit, fg, bg)) in vals.into_iter().enumerate() {
            let x = X + i as f32 * 255.;
            self.card([x, 382., 240., 115.]);
            self.c.rect([x + 18., 399., 32., 32.], 10., bg);
            self.c.icon(icon, x + 24., 405., 20., fg);
            self.text([x + 60., 398., 166., 34.], self.t(k), 14., 550, MUTED);
            self.text(
                [x + 19., 438., 146., 44.],
                v.unwrap_or_else(|| "—".into()),
                29.,
                650,
                INK,
            );
            self.right([x + 150., 444., 69., 37.], unit, 14., 500, MUTED);
        }
        self.card([X, 516., PW, 129.]);
        self.c.rect([X + 22., 548., 62., 62.], 17., 0xeaf1fe);
        self.c.icon(Icon::Sliders, X + 37., 563., 32., BLUE);
        self.text(
            [X + 103., 532., 425., 26.],
            self.t(K::VideoProfile),
            13.,
            500,
            MUTED,
        );
        self.text(
            [X + 103., 558., 435., 33.],
            self.t(name(s.video.choice)),
            21.,
            650,
            INK,
        );
        self.text(
            [X + 103., 595., 465., 25.],
            video_spec(&s.video, p.lang),
            14.,
            400,
            MUTED,
        );
        self.button([R - 145., 560., 122., 41.], K::Edit, Nav(K::Quality), false);
    }
}

impl Frame<'_> {
    fn profiles(&mut self, p: &Panel) {
        self.para([X, 82., PW, 43.], self.t(K::Different), 14., MUTED);
        let v = &p.preview;
        for (n, (choice, icon, desc)) in [
            (Choice::Original, Icon::Eye, self.t(K::Unchanged)),
            (Choice::Lite, Icon::Bolt, "H.264  ·  72 Hz"),
            (Choice::Balanced, Icon::Pulse, "HEVC  ·  90 Hz"),
            (Choice::Quality, Icon::Screen, "HEVC  ·  90 Hz"),
        ]
        .into_iter()
        .enumerate()
        {
            let x = X + n as f32 * 190.;
            let b = [x, 137., 180., 130.];
            let custom = v.choice == Choice::Custom
                && v.tuning.is_some_and(|t| Some(t.preset) == choice.preset());
            let sel = v.choice == choice || custom;
            let desc = if custom { self.t(K::Custom) } else { desc };
            let hover = self.hit(b, Action::Select(choice));
            self.c
                .rect(b, 16., if sel || hover { 0xeaf2ff } else { WHITE });
            self.c.border(
                b,
                16.,
                if sel { 2. } else { 1. },
                if sel { BLUE } else { LINE },
            );
            self.c
                .icon(icon, x + 17., 155., 24., if sel { BLUE } else { MUTED });
            if sel {
                self.c.circle(x + 151., 165., 10., BLUE);
                self.c.icon(Icon::Check, x + 144., 158., 14., WHITE);
            }
            self.text(
                [x + 17., 191., 148., 30.],
                self.t(name(choice)),
                18.,
                650,
                if sel { BLUE } else { INK },
            );
            self.text([x + 17., 225., 149., 24.], desc, 13., 450, MUTED);
        }
        self.card([X, 286., PW, 260.]);
        let width = v
            .width
            .map(|w| format!("{w} px"))
            .unwrap_or_else(|| self.t(K::Source).to_owned());
        let mbps = v
            .mbps
            .map(|m| format!("{}{m} Mbps", if v.adaptive { "≤ " } else { "" }))
            .unwrap_or_else(|| self.t(K::Adaptive).to_owned());
        let data = [
            (K::Codec, Icon::Chip, v.codec.clone()),
            (K::EyeWidth, Icon::Eye, width),
            (K::Rate, Icon::Pulse, format!("{} Hz", v.hz)),
            (K::Cap, Icon::Chart, mbps),
        ];
        for (i, (k, icon, value)) in data.into_iter().enumerate() {
            let y = 286. + 65. * i as f32;
            if i > 0 {
                self.c.line(&[(X + 23., y), (R - 23., y)], 1., LINE);
            }
            self.c.icon(icon, X + 25., y + 22., 21., MUTED);
            self.text([X + 61., y, 292., 65.], self.t(k), 15., 550, INK);
            if p.tuning.is_some() {
                for (sign, x) in [(-1, R - 233.), (1, R - 57.)] {
                    let b = [x, y + 15., 34., 34.];
                    let hover = self.hit(b, Action::Adjust(i, sign));
                    self.c.rect(b, 10., if hover { 0xdce8ff } else { BG });
                    if i == 0 {
                        self.c.icon(
                            if sign < 0 { Icon::Back } else { Icon::Arrow },
                            x + 8.,
                            y + 23.,
                            18.,
                            BLUE,
                        );
                    } else {
                        self.c
                            .line(&[(x + 11., y + 32.), (x + 23., y + 32.)], 1.7, BLUE);
                        if sign > 0 {
                            self.c
                                .line(&[(x + 17., y + 26.), (x + 17., y + 38.)], 1.7, BLUE);
                        }
                    }
                }
                self.center([R - 190., y, 123., 65.], value, 16., 600, INK);
            } else {
                self.right([R - 272., y, 246., 65.], value, 16., 600, INK);
            }
        }
        self.text(
            [X, 572., 495., 53.],
            self.t(if p.dirty {
                K::Reconnect
            } else if v.choice == Choice::Original {
                K::AutoProfile
            } else {
                name(v.choice)
            }),
            14.,
            450,
            MUTED,
        );
        let b = [R - 192., 576., 192., 46.];
        if p.dirty {
            self.button(b, K::Save, Action::Apply, true);
        } else {
            self.c.rect(b, 11., 0xe0e9f4);
            self.center(b, self.t(K::Applied), 14., 600, 0x4d627e);
        }
    }

    fn stats(&mut self, p: &Panel) {
        let m = p.state.metrics;
        let d = m.map(|x| x.summary);
        let fields = [
            (K::ClientFps, d.map(|s| format!("{} FPS", s.client_fps))),
            (K::ServerFps, d.map(|s| format!("{} FPS", s.server_fps))),
            (
                K::Latency,
                d.map(|s| format!("{:.1} ms", s.total_latency_ms)),
            ),
            (
                K::FrameP95,
                m.and_then(|s| s.p95_frame_ms).map(|v| format!("{v:.2} ms")),
            ),
            (
                K::Network,
                d.map(|s| format!("{:.1} ms", s.network_latency_ms)),
            ),
            (
                K::Encoding,
                d.map(|s| format!("{:.1} ms", s.encode_latency_ms)),
            ),
            (
                K::Decoding,
                d.map(|s| format!("{:.1} ms", s.decode_latency_ms)),
            ),
            (K::Lost, d.map(|s| s.packets_lost_per_sec.to_string())),
        ];
        for (i, (k, v)) in fields.into_iter().enumerate() {
            let x = X + (i % 4) as f32 * 190.;
            let y = 83. + (i / 4) as f32 * 116.;
            self.card([x, y, 180., 104.]);
            self.text([x + 15., y + 12., 150., 31.], self.t(k), 13., 500, MUTED);
            self.text(
                [x + 15., y + 45., 149., 42.],
                v.unwrap_or_else(|| "—".into()),
                23.,
                650,
                INK,
            );
        }
        self.card([X, 324., PW, 270.]);
        self.text(
            [X + 23., 337., 183., 40.],
            self.t(K::History),
            18.,
            650,
            INK,
        );
        if let Some(path) = m.and_then(|v| v.pipeline) {
            let mut parts = Vec::with_capacity(2);
            match path.group_limit {
                Some(0) => parts.push("TCP"),
                Some(1) => parts.push(self.t(K::PlainUsed)),
                Some(_) => parts.push(self.t(K::GroupedUsed)),
                None => {}
            }
            match path.nvenc {
                EncoderInput::Direct => parts.push(self.t(K::DirectUsed)),
                EncoderInput::Copy => parts.push(self.t(K::CopyUsed)),
                EncoderInput::Unknown => {}
            }
            self.center(
                [X + 207., 337., 307., 40.],
                parts.join("   ·   "),
                13.,
                600,
                BLUE,
            );
        }
        self.right(
            [R - 229., 337., 205., 40.],
            self.t(K::Seconds),
            13.,
            500,
            MUTED,
        );
        let left = X + 73.;
        let right = R - 28.;
        let base = 559.;
        let top = 399.;
        let hi = (p
            .history
            .latency()
            .flatten()
            .filter(|n| n.is_finite())
            .fold(40.0_f32, |b, n| b.max(n))
            * 1.1
            / 20.)
            .ceil()
            * 20.;
        for i in 0..=4 {
            let y = top + (base - top) * i as f32 / 4.;
            self.c.line(&[(left, y), (right, y)], 1., 0xe9eff7);
            let tick = format!("{:.0}", hi * (4 - i) as f32 / 4.);
            self.right(
                [X + 13., y - 11., 46., 22.],
                if i == 0 { tick + " ms" } else { tick },
                12.,
                450,
                MUTED,
            );
        }
        if !p.history.available() {
            self.center(
                [left, 453., right - left, 49.],
                self.t(K::NoData),
                15.,
                500,
                MUTED,
            );
        } else {
            let mut points = Vec::new();
            for (i, v) in p.history.latency().chain(std::iter::once(None)).enumerate() {
                if let Some(v) = v {
                    let x = right - (p.history.len() - 1 - i) as f32 * (right - left) / 89.;
                    let y = base - (base - top) * (v / hi).clamp(0., 1.);
                    points.push((x, y));
                } else if let Some(&(x, y)) = points.last() {
                    if points.len() > 1 {
                        let mut area = points.clone();
                        area.push((x, base));
                        area.push((points[0].0, base));
                        self.c.area(&area, top, base, BLUE);
                        self.c.line(&points, 2.4, BLUE);
                    }
                    self.c.circle(x, y, 4., BLUE);
                    points.clear();
                }
            }
        }
        self.text(
            [X + 1., 606., PW - 185., 38.],
            self.t(K::Samples),
            13.,
            450,
            MUTED,
        );
        if p.history.available() {
            self.button(
                [R - 172., 605., 172., 40.],
                K::Export,
                Action::Export,
                false,
            );
        }
    }

    fn devices(&mut self, p: &Panel) {
        let s = &p.state;
        self.card([X, 81., PW, 404.]);
        self.text(
            [X + 22., 95., 300., 38.],
            self.t(K::Discovery),
            18.,
            650,
            INK,
        );
        if p.offset > 0 {
            self.button([R - 196., 96., 80., 34.], K::Back, Action::Previous, false);
        }
        if s.online && !s.busy && !s.restart {
            let paged = s.devices.len() > 4;
            self.button(
                [if paged { R - 380. } else { R - 201. }, 96., 174., 34.],
                K::Manual,
                Action::Manual,
                false,
            );
        }
        if p.offset + 4 < s.devices.len() {
            self.button([R - 105., 96., 82., 34.], K::More, Action::Next, false);
        }
        if s.devices.is_empty() {
            self.c.circle(X + 375., 221., 48., TINT);
            self.c.icon(Icon::Headset, X + 349., 195., 52., BLUE);
            self.center(
                [X + 10., 283., PW - 20., 42.],
                self.t(K::NoDevices),
                21.,
                650,
                INK,
            );
            self.center(
                [X + 12., 335., PW - 24., 31.],
                self.t(K::DiscoverHint),
                14.,
                450,
                MUTED,
            );
            if !s.running && !s.launching && s.installed && s.runtime && !s.conflict {
                if s.registered {
                    self.button([X + 275., 395., 200., 44.], K::Launch, Action::Launch, true);
                } else {
                    self.button(
                        [X + 275., 395., 200., 44.],
                        K::Register,
                        Action::Register,
                        true,
                    );
                }
            }
        }
        for (i, d) in s.devices.iter().enumerate().skip(p.offset).take(4) {
            let y = 144. + (i - p.offset) as f32 * 84.;
            self.c.line(&[(X + 22., y), (R - 22., y)], 1., LINE);
            self.c.rect([X + 23., y + 19., 46., 46.], 13., TINT);
            self.c.icon(Icon::Headset, X + 33., y + 29., 26., BLUE);
            self.text([X + 84., y + 11., 340., 31.], &d.name, 16., 600, INK);
            let desc = match (&d.display_name, d.current_ip.as_deref()) {
                (a, Some(ip)) if !a.is_empty() && a != "Unknown" => format!("{a}  ·  {ip}"),
                (_, Some(ip)) => ip.to_string(),
                (a, None) if !a.is_empty() && a != "Unknown" => a.clone(),
                _ => self
                    .t(if d.trusted { K::Paired } else { K::Pending })
                    .to_string(),
            };
            self.text([X + 84., y + 42., 340., 25.], desc, 13., 450, MUTED);
            let (label, fg) = if !d.trusted {
                (K::Pending, 0x985000)
            } else if d.connection_state == "Streaming" {
                (K::Active, GREEN)
            } else if d.connection_state == "Disconnected" {
                (K::Paired, MUTED)
            } else {
                (K::Pairing, BLUE)
            };
            self.right([R - 297., y + 22., 140., 40.], self.t(label), 13., 500, fg);
            if !s.busy && (s.online || !s.running) {
                self.button(
                    [R - 137., y + 22., 112., 40.],
                    if d.trusted { K::Forget } else { K::Trust },
                    Action::Device(i),
                    !d.trusted,
                );
            }
        }
        self.card([X, 504., PW, 140.]);
        if s.save_failed {
            self.text(
                [X + 23., 518., PW - 46., 36.],
                self.t(K::WriteFailed),
                17.,
                650,
                INK,
            );
            self.para(
                [X + 23., 558., PW - 46., 60.],
                self.t(K::WriteHint),
                14.,
                MUTED,
            );
            return;
        }
        if s.online && s.restart {
            self.text(
                [X + 23., 518., 485., 36.],
                self.t(K::RestartTitle),
                17.,
                650,
                INK,
            );
            self.para(
                [X + 23., 557., 480., 65.],
                self.t(if s.manual_exit {
                    K::ManualExit
                } else {
                    K::RestartHint
                }),
                14.,
                MUTED,
            );
            if !s.manual_exit && !s.busy {
                self.button(
                    [R - 222., 552., 197., 43.],
                    K::Restart,
                    Action::Restart,
                    true,
                );
            }
            return;
        }
        if !s.running
            && !s.launching
            && s.installed
            && s.runtime
            && s.registered
            && !s.conflict
            && !s.devices.is_empty()
        {
            self.text(
                [X + 23., 518., 485., 36.],
                self.t(K::Standby),
                17.,
                650,
                INK,
            );
            self.para([X + 23., 557., 480., 65.], self.t(K::StartHint), 14., MUTED);
            self.button([R - 222., 552., 197., 43.], K::Launch, Action::Launch, true);
            return;
        }
        self.text([X + 23., 518., 470., 36.], self.t(K::Client), 17., 650, INK);
        self.text(
            [X + 23., 558., PW - 46., 28.],
            self.t(K::ClientInfo),
            14.,
            450,
            MUTED,
        );
        self.text(
            [X + 23., 593., PW - 46., 28.],
            self.t(K::Compare),
            14.,
            450,
            MUTED,
        );
    }
    fn settings(&mut self, p: &Panel) {
        let s = &p.state;
        self.card([X, 81., PW, 163.]);
        self.text(
            [X + 23., 95., 470., 33.],
            self.t(K::Language),
            18.,
            650,
            INK,
        );
        self.text(
            [X + 23., 128., PW - 46., 27.],
            self.t(K::AutoHint),
            14.,
            450,
            MUTED,
        );
        for (i, l) in Language::ALL.into_iter().enumerate() {
            let b = [X + 23. + i as f32 * 178., 174., 169., 45.];
            let hover = self.hit(b, Action::Lang(l));
            let active = p.language == l;
            self.c.rect(
                b,
                10.,
                if active {
                    BLUE
                } else if hover {
                    TINT
                } else {
                    BG
                },
            );
            self.center(
                b,
                l.name(p.lang),
                15.,
                550,
                if active { WHITE } else { INK },
            );
        }
        self.card([X, 263., PW, 169.]);
        self.c.rect([X + 23., 285., 46., 46.], 12., TINT);
        self.c.icon(Icon::Chip, X + 34., 296., 24., BLUE);
        self.text([X + 85., 282., 380., 29.], self.t(K::Driver), 17., 650, INK);
        let status = if s.conflict {
            K::Conflict
        } else if !s.installed {
            K::Missing
        } else if s.registered {
            K::Registered
        } else {
            K::NotRegistered
        };
        self.text(
            [X + 85., 311., 378., 24.],
            self.t(status),
            14.,
            500,
            if s.registered && !s.conflict {
                GREEN
            } else {
                MUTED
            },
        );
        if !s.running {
            if s.registered {
                self.button(
                    [R - 206., 285., 183., 43.],
                    K::Remove,
                    Action::Unregister,
                    false,
                );
            } else if s.installed && s.runtime && !s.conflict {
                self.button(
                    [R - 206., 285., 183., 43.],
                    K::Register,
                    Action::Register,
                    true,
                );
            }
        }
        let msg = if s.conflict {
            K::ConflictHelp
        } else if !s.installed {
            K::MissingHint
        } else if !s.runtime {
            K::NoRuntimeHint
        } else if s.running {
            K::CloseHint
        } else {
            K::PcOnly
        };
        self.c.line(&[(X + 23., 352.), (R - 23., 352.)], 1., LINE);
        self.para([X + 23., 370., PW - 46., 51.], self.t(msg), 14., MUTED);
        self.card([X, 451., PW, 134.]);
        self.text(
            [X + 23., 465., 261., 37.],
            self.t(K::Runtime),
            18.,
            650,
            INK,
        );
        self.text(
            [X + 23., 503., PW - 46., 25.],
            self.t(if !s.runtime {
                K::NoRuntimeHint
            } else if s.manual_exit {
                K::ManualExit
            } else if s.launching || (s.running && !s.online) {
                K::BusyHint
            } else if s.running {
                K::Running
            } else {
                K::NotRunning
            }),
            14.,
            450,
            MUTED,
        );
        if s.online && !s.manual_exit && !s.busy {
            self.button(
                [R - 381., 465., 174., 39.],
                K::Restart,
                Action::Restart,
                false,
            );
            self.button([R - 195., 465., 173., 39.], K::Stop, Action::Stop, false);
        } else if s.registered
            && s.runtime
            && !s.running
            && !s.launching
            && !s.conflict
            && s.installed
        {
            self.button([R - 207., 465., 183., 40.], K::Launch, Action::Launch, true);
        }
        self.text(
            [X + 23., 541., PW - 46., 26.],
            self.t(K::LiveHint),
            13.,
            450,
            MUTED,
        );
        self.text(
            [X + 2., 599., PW - 216., 46.],
            self.t(K::OptionsHint),
            13.,
            450,
            MUTED,
        );
        self.button(
            [R - 194., 600., 194., 43.],
            K::Advanced,
            Action::Nav(K::Advanced),
            false,
        );
    }

    fn options(&mut self, p: &Panel) {
        let s = &p.state;
        let change = s.installed && !s.running && !s.launching;
        self.text(
            [X, 76., PW, 38.],
            self.t(if !s.installed {
                K::MissingHint
            } else if change {
                K::OptionsHint
            } else {
                K::OptionsLocked
            }),
            14.,
            500,
            MUTED,
        );
        for (index, (flag, title, body, icon, enabled, labels)) in [
            (
                Flag::PlainUdp,
                K::SendMode,
                K::UdpInfo,
                Icon::Pulse,
                s.plain_udp,
                [K::Automatic, K::Plain],
            ),
            (
                Flag::DirectNvenc,
                K::DirectMode,
                K::DirectInfo,
                Icon::Chip,
                s.direct_nvenc,
                [K::Standard, K::Direct],
            ),
        ]
        .into_iter()
        .enumerate()
        {
            let y = 129. + index as f32 * 232.;
            self.card([X, y, PW, 218.]);
            self.c.rect([X + 22., y + 20., 40., 40.], 12., TINT);
            self.c.icon(icon, X + 30., y + 28., 24., BLUE);
            self.text(
                [X + 78., y + 19., PW - 105., 42.],
                self.t(title),
                19.,
                650,
                INK,
            );
            self.para([X + 24., y + 73., PW - 48., 67.], self.t(body), 14., MUTED);
            for (n, label) in labels.into_iter().enumerate() {
                let chosen = (n == 1) == enabled;
                let b = [X + 24. + n as f32 * 206., y + 151., 193., 43.];
                if chosen || !change {
                    self.c.rect(b, 11., if chosen { TINT } else { BG });
                    if chosen {
                        self.c.border(b, 11., 1.5, BLUE);
                    }
                    self.center(
                        b,
                        self.t(label),
                        14.,
                        600,
                        if chosen { BLUE } else { MUTED },
                    );
                } else {
                    self.button(b, label, Action::Option(flag, n == 1), false);
                }
            }
        }
        self.button(
            [X, 600., 201., 43.],
            K::ReturnSettings,
            Action::Nav(K::Settings),
            false,
        );
    }
    fn confirm(&mut self, d: &Dialog) {
        self.card([X + 39., 139., PW - 78., 365.]);
        self.c.circle(X + 375., 202., 33., TINT);
        self.c.icon(Icon::Headset, X + 356., 183., 38., BLUE);
        self.center([X + 54., 246., 642., 45.], self.t(d.title), 23., 650, INK);
        self.para([X + 89., 314., 572., 65.], self.t(d.body), 16., INK);
        if !d.detail.is_empty() {
            self.c.rect([X + 87., 371., 576., 43.], 9., BG);
            self.center([X + 95., 371., 560., 43.], &d.detail, 14., 600, INK);
        }
        if d.command.is_some() {
            self.button(
                [X + 191., 435., 178., 43.],
                K::Cancel,
                Action::Cancel,
                false,
            );
            self.button(
                [X + 381., 435., 178., 43.],
                K::Confirm,
                Action::Confirm,
                true,
            );
        } else {
            self.button([X + 285., 435., 180., 43.], K::Done, Action::Cancel, true);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{Device, Metrics};

    fn default_panel() -> Panel {
        let mut p = Panel::new(Language::En);
        let video = Video::from_session(&stream_profiles::default_session(), None);
        p.update(
            State {
                video: video.clone(),
                original: video,
                ..State::default()
            },
            false,
        );
        p
    }

    #[test]
    fn confirm_once_and_block_duplicate_commands() {
        let mut p = default_panel();
        for action in [
            Action::Register,
            Action::Unregister,
            Action::Restart,
            Action::Stop,
        ] {
            assert!(matches!(p.click(action), Effect::Idle));
            assert!(p.dialog.is_some());
            assert!(matches!(p.click(Action::Launch), Effect::Idle));
            assert!(matches!(p.click(Action::Cancel), Effect::Idle));
            assert!(p.dialog.is_none());
            assert!(!p.busy);
        }
        p.click(Action::Register);
        assert!(matches!(
            p.click(Action::Confirm),
            Effect::Run(Command::Register)
        ));
        assert!(matches!(p.click(Action::Confirm), Effect::Idle));
        assert!(matches!(p.click(Action::Refresh), Effect::Idle));
    }

    #[test]
    fn pairing_binds_hostname_if_list_reorders_during_confirmation() {
        let mut p = default_panel();
        let row = |name: &str| Device {
            name: name.into(),
            ..Device::default()
        };
        p.state.devices = vec![row("known"), row("other")];
        p.click(Action::Device(0));
        p.state.devices.swap(0, 1);
        assert_eq!(p.dialog.as_ref().unwrap().detail, "known");
        assert!(matches!(p.click(Action::Confirm), Effect::Run(Command::Trust(s)) if s == "known"));
    }

    #[test]
    fn profile_preview_is_reversible_and_custom_values_survive_reopening() {
        let mut p = default_panel();
        p.go(K::Quality);
        p.click(Action::Select(Choice::Balanced));
        p.click(Action::Adjust(1, 1));
        p.click(Action::Adjust(3, 1));
        assert_eq!(p.preview.choice, Choice::Custom);
        assert_eq!(p.preview.width, Some(1888));
        assert_eq!(p.preview.mbps, Some(70));
        assert_eq!(p.state.video.choice, Choice::Original);
        p.click(Action::Select(Choice::Original));
        assert!(!p.dirty);
        p.click(Action::Select(Choice::Quality));
        p.click(Action::Adjust(1, -1));
        p.click(Action::Apply);
        let Effect::Run(Command::Tune(Some(t))) = p.click(Action::Confirm) else {
            panic!("Expected a confirmed tuning edit");
        };
        let mut s = stream_profiles::default_session();
        let v = s["session_settings"]["video"].clone();
        stream_profiles::apply(&mut s, t).unwrap();
        let mut reopened = default_panel();
        reopened.state.video = Video::from_session(&s, Some(&v));
        reopened.go(K::Quality);
        assert_eq!(reopened.preview.choice, Choice::Custom);
        assert_eq!(reopened.preview.width, Some(2112));
        reopened.click(Action::Adjust(3, -1));
        assert_eq!(reopened.preview.width, Some(2112));
        assert_eq!(reopened.preview.mbps, Some(95));
        assert!(reopened.dirty);
        reopened.click(Action::Adjust(3, 1));
        assert!(!reopened.dirty);
        reopened.click(Action::Adjust(1, 1));
        assert_eq!(reopened.preview.choice, Choice::Quality);
    }

    #[test]
    fn metrics_window_has_gaps_and_resets_on_next_connection() {
        let mut p = default_panel();
        let mut s = State {
            online: true,
            devices: vec![Device {
                connection_state: "Streaming".to_owned(),
                ..Default::default()
            }],
            ..Default::default()
        };
        for i in 1..=100 {
            let mut m = Metrics::default();
            m.summary.total_latency_ms = i as f32;
            s.metrics = Some(m);
            p.update(s.clone(), true);
        }
        assert_eq!(p.history.len(), 90);
        assert_eq!(p.history.latency().next(), Some(Some(11.)));
        s.metrics = None;
        p.update(s.clone(), true);
        assert_eq!(p.history.latency().next_back(), Some(None));
        p.update(State::default(), true);
        assert!(p.history.available());
        p.update(s, false);
        assert!(p.history.is_empty());
    }

    #[test]
    fn language_changes_without_restarting_the_window() {
        let mut p = default_panel();
        for l in [Language::Zh, Language::Ja, Language::En, Language::Auto] {
            assert!(matches!(p.click(Action::Lang(l)), Effect::Save(s) if s == l));
            assert_eq!(p.lang, l.resolve());
        }
    }
}
