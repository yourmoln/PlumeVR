//! Small software-rendered vector layer. The landscape is cached per DPI.
//! Colors are specified as 0xRRGGBB. The native DIB expects blue first.
use tiny_skia::*;

pub const INK: u32 = 0x152640;
pub const MUTED: u32 = 0x586b82;
pub const BLUE: u32 = 0x265cdb;
pub const LINE: u32 = 0xdfe7f1;
pub const BG: u32 = 0xf3f6fa;
pub const TINT: u32 = 0xeaf1ff;
pub const WHITE: u32 = 0xffffff;
pub const GREEN: u32 = 0x08735a;

type Pt = (f32, f32);
pub type Box4 = [f32; 4];
fn color(c: u32, a: u8) -> Color {
    Color::from_rgba8(c as u8, (c >> 8) as u8, (c >> 16) as u8, a)
}
fn solid(c: u32, a: u8) -> Paint<'static> {
    Paint {
        shader: Shader::SolidColor(color(c, a)),
        anti_alias: true,
        ..Default::default()
    }
}
fn rounded([x, y, w, h]: Box4, r: f32) -> Path {
    let r = r.min(w / 2.).min(h / 2.);
    let d = r * 0.5522848;
    let right = x + w;
    let b = y + h;
    let mut v = PathBuilder::new();
    v.move_to(x + r, y);
    v.line_to(right - r, y);
    v.cubic_to(right - r + d, y, right, y + r - d, right, y + r);
    v.line_to(right, b - r);
    v.cubic_to(right, b - r + d, right - r + d, b, right - r, b);
    v.line_to(x + r, b);
    v.cubic_to(x + r - d, b, x, b - r + d, x, b - r);
    v.line_to(x, y + r);
    v.cubic_to(x, y + r - d, x + r - d, y, x + r, y);
    v.close();
    v.finish().unwrap()
}
fn polygon(p: &[Pt], close: bool) -> Path {
    let mut v = PathBuilder::new();
    v.move_to(p[0].0, p[0].1);
    for &(x, y) in &p[1..] {
        v.line_to(x, y);
    }
    if close {
        v.close();
    }
    v.finish().unwrap()
}
fn gradient(a: Pt, b: Pt, stops: &[(f32, u32, u8)]) -> Paint<'static> {
    let colors = stops
        .iter()
        .map(|&(p, c, t)| GradientStop::new(p, color(c, t)))
        .collect();
    Paint {
        shader: LinearGradient::new(
            Point::from_xy(a.0, a.1),
            Point::from_xy(b.0, b.1),
            colors,
            SpreadMode::Pad,
            Transform::identity(),
        )
        .unwrap(),
        anti_alias: true,
        ..Default::default()
    }
}

pub struct Canvas<'a> {
    pub map: PixmapMut<'a>,
    pub scale: f32,
}
impl Canvas<'_> {
    fn t(&self) -> Transform {
        Transform::from_scale(self.scale, self.scale)
    }
    pub fn bg(&mut self, c: u32) {
        self.map.fill(color(c, 255));
    }
    fn path(&mut self, p: &Path, paint: &Paint) {
        let t = self.t();
        self.map.fill_path(p, paint, FillRule::Winding, t, None);
    }
    fn outline(&mut self, p: &Path, w: f32, c: u32, a: u8) {
        let style = Stroke {
            width: w,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Default::default()
        };
        let t = self.t();
        self.map.stroke_path(p, &solid(c, a), &style, t, None);
    }
    pub fn rect(&mut self, b: Box4, r: f32, c: u32) {
        self.path(&rounded(b, r), &solid(c, 255));
    }
    pub fn border(&mut self, b: Box4, r: f32, w: f32, c: u32) {
        self.outline(&rounded(b, r), w, c, 255);
    }
    pub fn line(&mut self, p: &[Pt], w: f32, c: u32) {
        self.outline(&polygon(p, false), w, c, 255);
    }
    pub fn area(&mut self, p: &[Pt], top: f32, btm: f32, c: u32) {
        self.path(
            &polygon(p, true),
            &gradient((0., top), (0., btm), &[(0., c, 60), (1., c, 1)]),
        )
    }
    fn alpha_circle(&mut self, x: f32, y: f32, r: f32, c: u32, a: u8) {
        self.path(&PathBuilder::from_circle(x, y, r).unwrap(), &solid(c, a));
    }
    pub fn circle(&mut self, x: f32, y: f32, r: f32, c: u32) {
        self.alpha_circle(x, y, r, c, 255);
    }
    fn ring(&mut self, x: f32, y: f32, r: f32, w: f32, c: u32) {
        self.outline(&PathBuilder::from_circle(x, y, r).unwrap(), w, c, 255);
    }
    pub fn composite(&mut self, x: f32, y: f32, src: &Pixmap) {
        self.map.draw_pixmap(
            (x * self.scale).round() as i32,
            (y * self.scale).round() as i32,
            src.as_ref(),
            &PixmapPaint::default(),
            Transform::identity(),
            None,
        );
    }
    pub fn plume(&mut self, x: f32, y: f32, size: f32) {
        let mut v = PathBuilder::new();
        v.move_to(4., 29.);
        v.cubic_to(4., 12., 13., 3., 31., 2.);
        v.cubic_to(29., 9., 27., 13., 21., 15.);
        v.line_to(25., 15.);
        v.cubic_to(22., 20., 18., 22., 12., 22.);
        v.line_to(16., 23.);
        v.cubic_to(13., 26., 10., 27., 7., 27.);
        v.cubic_to(10., 20., 15., 14., 22., 9.);
        v.cubic_to(13., 14., 7., 21., 4., 29.);
        v.close();
        let s = size / 32.;
        let path = v
            .finish()
            .unwrap()
            .transform(Transform::from_row(s, 0., 0., s, x, y))
            .unwrap();
        self.path(
            &path,
            &gradient(
                (x, y + size),
                (x + size, y),
                &[
                    (0., 0x304acb, 255),
                    (0.5, 0x2974ed, 255),
                    (1., 0x20ccdc, 255),
                ],
            ),
        );
    }
}

#[derive(Copy, Clone)]
pub enum Icon {
    Home,
    Headset,
    Sliders,
    Pulse,
    Settings,
    Refresh,
    Arrow,
    Check,
    Clock,
    Chart,
    Chip,
    Globe,
    Chevron,
    Screen,
    Eye,
    Bolt,
    Back,
}

impl Canvas<'_> {
    pub fn icon(&mut self, kind: Icon, x: f32, y: f32, size: f32, c: u32) {
        use Icon::*;
        let s = size / 24.;
        let w = 1.85 * s;
        let coord = |p: &[Pt]| {
            p.iter()
                .map(|&(a, b)| (x + s * a, y + s * b))
                .collect::<Vec<_>>()
        };
        let mut line = |p: &[Pt]| self.line(&coord(p), w, c);
        match kind {
            Home => {
                line(&[
                    (2.5, 10.),
                    (12., 2.5),
                    (21.5, 10.),
                    (21.5, 19.5),
                    (20., 21.),
                    (15., 21.),
                    (15., 14.),
                    (9., 14.),
                    (9., 21.),
                    (4., 21.),
                    (2.5, 19.5),
                    (2.5, 10.),
                ]);
            }
            Headset => {
                let mut path = PathBuilder::new();
                path.move_to(2., 10.);
                path.cubic_to(2., 7., 4., 6., 7., 6.);
                path.line_to(17., 6.);
                path.cubic_to(20., 6., 22., 7., 22., 10.);
                path.line_to(22., 15.);
                path.cubic_to(22., 19., 18., 20., 15., 17.);
                path.cubic_to(13., 14.5, 11., 14.5, 9., 17.);
                path.cubic_to(6., 20., 2., 19., 2., 15.);
                path.close();
                self.outline(
                    &path
                        .finish()
                        .unwrap()
                        .transform(Transform::from_row(s, 0., 0., s, x, y))
                        .unwrap(),
                    w,
                    c,
                    255,
                );
                self.line(&coord(&[(7., 10.), (8., 10.)]), w, c);
            }
            Sliders => {
                for (a, b) in [(6., 9.), (12., 15.), (18., 7.)] {
                    self.line(&coord(&[(3., a), (b - 2., a)]), w, c);
                    self.line(&coord(&[(b + 2., a), (21., a)]), w, c);
                    self.ring(x + s * b, y + s * a, 2. * s, w, c);
                }
            }
            Pulse => line(&[
                (2., 13.),
                (6., 13.),
                (9., 4.),
                (14., 20.),
                (17., 10.),
                (19., 13.),
                (22., 13.),
            ]),
            Settings => {
                self.ring(x + 12. * s, y + 12. * s, 7.5 * s, w, c);
                self.ring(x + 12. * s, y + 12. * s, 3. * s, w, c);
                for a in 0..8 {
                    let t = a as f32 * std::f32::consts::FRAC_PI_4;
                    self.line(
                        &coord(&[
                            (12. + t.sin() * 7.8, 12. + t.cos() * 7.8),
                            (12. + t.sin() * 10., 12. + t.cos() * 10.),
                        ]),
                        w * 1.6,
                        c,
                    );
                }
            }
            Refresh => {
                let pts: Vec<_> = (0..30)
                    .map(|i| {
                        let a = 0.1 + i as f32 * 0.173;
                        (12. + 8. * a.cos(), 12. + 8. * a.sin())
                    })
                    .collect();
                line(&pts);
                line(&[(12., 7.), (16.7, 5.), (15., 1.)]);
            }
            Arrow => {
                line(&[(4., 12.), (20., 12.)]);
                line(&[(14., 6.), (20., 12.), (14., 18.)]);
            }
            Back => {
                line(&[(20., 12.), (4., 12.)]);
                line(&[(10., 6.), (4., 12.), (10., 18.)]);
            }
            Chevron => line(&[(9., 6.), (15., 12.), (9., 18.)]),
            Check => line(&[(4., 12.), (10., 18.), (20., 6.)]),
            Clock => {
                line(&[(12., 6.), (12., 12.), (16., 14.)]);
                self.ring(x + 12. * s, y + 12. * s, 9. * s, w, c);
            }
            Chart => {
                for (a, b) in [(5., 12.), (12., 5.), (19., 9.)] {
                    self.rect(
                        [x + a * s - 1.6 * s, y + b * s, 3.2 * s, (21. - b) * s],
                        1.4 * s,
                        c,
                    );
                }
            }
            Globe => {
                line(&[(3., 12.), (21., 12.)]);
                self.ring(x + 12. * s, y + 12. * s, 9. * s, w, c);
                self.outline(
                    &PathBuilder::from_oval(
                        Rect::from_xywh(x + 8. * s, y + 3. * s, 8. * s, 18. * s).unwrap(),
                    )
                    .unwrap(),
                    w,
                    c,
                    255,
                );
            }
            Chip => {
                for a in [8., 16.] {
                    line(&[(a, 2.), (a, 5.)]);
                    line(&[(a, 19.), (a, 22.)]);
                    line(&[(2., a), (5., a)]);
                    line(&[(19., a), (22., a)]);
                }
                self.border([x + 5. * s, y + 5. * s, 14. * s, 14. * s], 2. * s, w, c);
                self.rect([x + 9. * s, y + 9. * s, 6. * s, 6. * s], 1. * s, c);
            }
            Screen => {
                line(&[(7., 21.), (17., 21.)]);
                line(&[(12., 17.), (12., 21.)]);
                self.border([x + 2. * s, y + 3. * s, 20. * s, 14. * s], 2. * s, w, c);
            }
            Eye => {
                line(&[
                    (2., 12.),
                    (6., 7.),
                    (12., 5.),
                    (18., 7.),
                    (22., 12.),
                    (18., 17.),
                    (12., 19.),
                    (6., 17.),
                    (2., 12.),
                ]);
                self.ring(x + 12. * s, y + 12. * s, 3. * s, w, c);
            }
            Bolt => line(&[
                (14., 2.),
                (4., 14.),
                (11., 14.),
                (10., 22.),
                (20., 10.),
                (13., 10.),
                (14., 2.),
            ]),
        }
    }
}

pub const HERO_W: f32 = 750.;
pub const HERO_H: f32 = 233.;

pub fn horizon(scale: f32) -> Pixmap {
    let mut map = Pixmap::new(
        (HERO_W * scale).round() as u32,
        (HERO_H * scale).round() as u32,
    )
    .unwrap();
    let mut c = Canvas {
        map: map.as_mut(),
        scale,
    };
    let bounds = rounded([0., 0., HERO_W, HERO_H], 22.);
    c.path(
        &bounds,
        &gradient(
            (380., -5.),
            (426., 212.),
            &[
                (0., 0x385799, 255),
                (0.31, 0x6594cb, 255),
                (0.55, 0xf6c8aa, 255),
                (0.66, 0xf7ae8c, 255),
                (1., 0x42669e, 255),
            ],
        ),
    );
    let mut seed = 25u32;
    let mut r = || {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        (seed >> 12) as f32 / 1048576.
    };
    for _ in 0..122 {
        c.alpha_circle(
            298. + r() * 420.,
            8. + r() * 64.,
            0.3 + r() * 0.65,
            WHITE,
            (r() * 160.) as u8,
        );
    }
    // A warm glow over the lake.
    for i in (1..=40).rev() {
        c.alpha_circle(584., 116., i as f32 * 2.35, 0xffdfad, 5);
    }
    c.circle(584., 115., 32., 0xffefd1);
    for _ in 0..24 {
        let x = 363. + r() * 325.;
        let y = 63. + r() * 68.;
        let width = 10. + r() * 45.;
        let v = polygon(
            &[(x, y), (x + width * 0.63, y - 0.85 - r()), (x + width, y)],
            true,
        );
        c.path(&v, &solid(0xffebd3, 57));
    }
    // Layered ridgelines generated once. The text sits on the shaded western slope.
    let layers: &[(&[Pt], u32, u32)] = &[
        (
            &[
                (0., 111.),
                (264., 89.),
                (330., 118.),
                (396., 106.),
                (442., 85.),
                (463., 110.),
                (497., 125.),
                (535., 115.),
                (568., 137.),
                (599., 126.),
                (614., 132.),
                (661., 88.),
                (673., 94.),
                (688., 72.),
                (706., 92.),
                (750., 70.),
            ],
            0x777eab,
            0xe8afa2,
        ),
        (
            &[
                (0., 101.),
                (320., 135.),
                (412., 107.),
                (436., 128.),
                (460., 121.),
                (506., 144.),
                (539., 134.),
                (572., 149.),
                (625., 131.),
                (657., 102.),
                (676., 115.),
                (727., 80.),
                (750., 87.),
            ],
            0x4e699e,
            0x8f8bae,
        ),
        (
            &[
                (0., 105.),
                (300., 108.),
                (359., 89.),
                (405., 134.),
                (430., 129.),
                (484., 154.),
                (530., 165.),
                (563., 170.),
                (600., 161.),
                (652., 147.),
                (679., 125.),
                (693., 129.),
                (736., 99.),
                (750., 100.),
            ],
            0x324f82,
            0x6377a7,
        ),
        (
            &[
                (0., 148.),
                (281., 109.),
                (315., 128.),
                (354., 123.),
                (408., 157.),
                (435., 153.),
                (500., 183.),
                (563., 199.),
                (625., 187.),
                (655., 154.),
                (689., 145.),
                (714., 133.),
                (750., 128.),
            ],
            0x243d6b,
            0x3c6096,
        ),
    ];
    for &(points, a, b) in layers {
        let mut p = vec![];
        for pair in points.windows(2) {
            let (x0, y0) = pair[0];
            let (x1, y1) = pair[1];
            let n = ((x1 - x0) / 2.).ceil() as usize;
            for i in 0..n {
                let t = i as f32 / (n as f32);
                p.push((x0 + (x1 - x0) * t, y0 + (y1 - y0) * t + r() * 3.));
            }
        }
        p.extend([*points.last().unwrap(), (750., 233.), (0., 233.)]);
        c.path(
            &polygon(&p, true),
            &gradient((0., 98.), (0., 202.), &[(0., a, 255), (1., b, 255)]),
        );
    }
    let lake = polygon(
        &[(365., 169.), (658., 169.), (744., 233.), (285., 233.)],
        true,
    );
    c.path(
        &lake,
        &gradient(
            (0., 168.),
            (0., 233.),
            &[
                (0., 0xe4b3af, 255),
                (0.4, 0x93a9d2, 255),
                (1., 0x4171a0, 255),
            ],
        ),
    );
    for _ in 0..140 {
        let y = 170. + r() * 61.;
        let x = 578. + (r() - 0.5) * (y - 160.) * 1.2;
        c.outline(
            &polygon(&[(x, y), (x + 2. + r() * 12., y)], false),
            0.4 + r(),
            0xffebc7,
            (r() * 160.) as u8,
        );
    }
    for (pts, col) in [
        (
            &[
                (0., 76.),
                (330., 113.),
                (429., 146.),
                (454., 137.),
                (503., 169.),
                (548., 181.),
                (489., 190.),
                (551., 205.),
                (474., 223.),
                (503., 233.),
                (0., 233.),
            ][..],
            0x223861,
        ),
        (
            &[
                (606., 175.),
                (661., 143.),
                (694., 153.),
                (750., 112.),
                (750., 233.),
                (658., 233.),
                (606., 209.),
                (687., 183.),
            ][..],
            0x20385e,
        ),
        (
            &[
                (0., 99.),
                (364., 128.),
                (397., 151.),
                (458., 180.),
                (483., 192.),
                (427., 203.),
                (475., 216.),
                (515., 233.),
                (0., 233.),
            ][..],
            0x162e50,
        ),
        (
            &[
                (642., 226.),
                (695., 208.),
                (676., 200.),
                (750., 174.),
                (750., 233.),
                (631., 233.),
            ][..],
            0x122e50,
        ),
    ] {
        c.path(&polygon(pts, true), &solid(col, 255));
        for pair in pts.windows(2).take(6) {
            let [(x0, y0), (x1, y1)] = [pair[0], pair[1]];
            if x1 <= x0 || x1 < 320. || y1 > 225. {
                continue;
            }
            for i in 0..((x1 - x0) / 2.) as usize {
                let t = i as f32 * 2. / (x1 - x0);
                let x = x0 + (x1 - x0) * t;
                let y = y0 + (y1 - y0) * t + 0.8;
                let h = 1. + r().powi(3) * 10.;
                c.path(
                    &polygon(&[(x - h * 0.23, y), (x, y - h), (x + h * 0.23, y)], true),
                    &solid(col, 255),
                );
            }
        }
    }
    // Sweep of a folded paper glider, using the same angle as the Plume mark.
    let mut trail = PathBuilder::new();
    trail.move_to(255., 118.);
    trail.cubic_to(362., 78., 411., 91., 464., 79.);
    trail.cubic_to(530., 62., 500., 21., 462., 46.);
    trail.cubic_to(437., 66., 487., 87., 571., 58.);
    c.outline(&trail.finish().unwrap(), 1.35, 0xfff6e7, 162);
    for (p, col) in [
        ([(533., 44.), (654., 21.), (577., 57.)], 0xfffcf3),
        ([(577., 57.), (654., 21.), (582., 76.)], 0x9fbde0),
        ([(582., 76.), (654., 21.), (598., 58.)], 0x5973a0),
        ([(585., 54.), (654., 21.), (613., 70.)], 0xf7faff),
    ] {
        c.path(&polygon(&p, true), &solid(col, 255));
    }
    c.path(
        &bounds,
        &gradient(
            (50., 0.),
            (540., 0.),
            &[
                (0., 0x142d52, 255),
                (0.44, 0x163157, 236),
                (0.76, 0x1d3966, 126),
                (1., 0x354e79, 0),
            ],
        ),
    );
    // Clip the two lower ridges to the card without a full-size runtime mask.
    let mut mask = Mask::new(c.map.width(), c.map.height()).unwrap();
    mask.fill_path(&bounds, FillRule::Winding, true, c.t());
    c.map.apply_mask(&mask);
    map
}
