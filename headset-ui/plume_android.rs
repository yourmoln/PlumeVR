//! Android system-font rasterization for the PlumeVR lobby only.
use crate::plume_hud::{write_rgba, Language, Notice};
use jni::{errors::Result, objects::JObject, JNIEnv, JavaVM};

// The transparent margins remain zero in the square ALVR texture. Only the
// center strip needs a Java bitmap. All dimensions are physical pixels.
const SIDE: usize = 1024;
const HEIGHT: usize = 640;
const ROWS: usize = 32;
const _: () = assert!(HEIGHT <= SIDE && HEIGHT % ROWS == 0);
const LEFT: f32 = 88.0;
const RIGHT: f32 = SIDE as f32 - LEFT;
const WIDTH: f32 = RIGHT - LEFT;
const WHITE: u32 = 0xfff5f9ff;
const MUTED: u32 = 0xffb8c8db;
const CYAN: u32 = 0xff65e4d3;
const AMBER: u32 = 0xffffc67a;

pub fn rasterize(vm: &JavaVM, notice: &Notice<'_>) -> Option<Vec<u8>> {
    let mut env = vm.attach_current_thread().ok()?;
    if env.exception_check().ok()? {
        return None;
    }
    // OpenXR runs on a permanently attached thread, not a Java native method
    // whose local refs would be automatically freed on return.
    let result = env.with_local_frame(96, |env| draw(env, notice));
    if env.exception_check().ok()? {
        let _ = env.exception_clear();
        return None;
    }
    result.ok()
}

fn system_language(env: &mut JNIEnv<'_>) -> Result<Language> {
    // Use the first *system* locale. The NativeActivity has no translated
    // values.xml files and its app resource selection can fall back to English.
    let system = env
        .call_static_method(
            "android/content/res/Resources",
            "getSystem",
            "()Landroid/content/res/Resources;",
            &[],
        )?
        .l()?;
    let config = env
        .call_method(
            system,
            "getConfiguration",
            "()Landroid/content/res/Configuration;",
            &[],
        )?
        .l()?;
    let locales = env
        .call_method(config, "getLocales", "()Landroid/os/LocaleList;", &[])?
        .l()?;
    let locale = env
        .call_method(locales, "get", "(I)Ljava/util/Locale;", &[0.into()])?
        .l()?;
    let code = env
        .call_method(locale, "getLanguage", "()Ljava/lang/String;", &[])?
        .l()?;
    let code: String = env.get_string((&code).into())?.into();
    Ok(Language::primary(&code))
}

fn set_locale(env: &mut JNIEnv<'_>, paint: &JObject<'_>, language: Language) -> Result<()> {
    let name = match language {
        Language::En => "ENGLISH",
        Language::Zh => "SIMPLIFIED_CHINESE",
        Language::Ja => "JAPANESE",
    };
    let locale = env
        .get_static_field("java/util/Locale", name, "Ljava/util/Locale;")?
        .l()?;
    env.call_method(
        paint,
        "setTextLocale",
        "(Ljava/util/Locale;)V",
        &[(&locale).into()],
    )?;
    Ok(())
}

fn supported_language(
    env: &mut JNIEnv<'_>,
    paint: &JObject<'_>,
    notice: &Notice<'_>,
) -> Result<Language> {
    let language = system_language(env)?;
    set_locale(env, paint, language)?;
    // Paint.hasGlyph accepts a single grapheme. Every non-ASCII character in
    // this catalog is one scalar. Check only the text that will actually show.
    for line in language
        .labels()
        .into_iter()
        .chain(language.lines(notice.status))
    {
        for ch in line.chars().filter(|c| !c.is_ascii()) {
            let glyph = env.auto_local(env.new_string(ch.encode_utf8(&mut [0; 4]))?);
            if !env
                .call_method(
                    paint,
                    "hasGlyph",
                    "(Ljava/lang/String;)Z",
                    &[(&*glyph).into()],
                )?
                .z()?
            {
                set_locale(env, paint, Language::En)?;
                return Ok(Language::En);
            }
        }
    }
    Ok(language)
}

struct Surface<'a, 'local> {
    env: &'a mut JNIEnv<'local>,
    paint: JObject<'local>,
    canvas: JObject<'local>,
}

impl Surface<'_, '_> {
    fn color(&mut self, argb: u32) -> Result<()> {
        self.env
            .call_method(&self.paint, "setColor", "(I)V", &[(argb as i32).into()])?;
        Ok(())
    }

    fn rect(&mut self, bounds: [f32; 4], radius: f32, argb: u32) -> Result<()> {
        let [x0, y0, x1, y1] = bounds;
        self.color(argb)?;
        self.env.call_method(
            &self.canvas,
            "drawRoundRect",
            "(FFFFFFLandroid/graphics/Paint;)V",
            &[
                x0.into(),
                y0.into(),
                x1.into(),
                y1.into(),
                radius.into(),
                radius.into(),
                (&self.paint).into(),
            ],
        )?;
        Ok(())
    }

    // A negative width right-aligns a value. Measure with the same Paint that
    // draws it, including Android's locale-specific fallback glyph selection.
    fn line(
        &mut self,
        text: &str,
        baseline: f32,
        width: f32,
        size: f32,
        color: u32,
        bold: bool,
    ) -> Result<()> {
        if text.is_empty() {
            return Ok(());
        }
        self.color(color)?;
        let env = &mut self.env;
        let paint = &self.paint;
        env.call_method(paint, "setFakeBoldText", "(Z)V", &[bold.into()])?;
        let text = env.new_string(text)?;
        let mut size = size;
        let mut measured = 0.0;
        for _ in 0..2 {
            env.call_method(paint, "setTextSize", "(F)V", &[size.into()])?;
            measured = env
                .call_method(
                    paint,
                    "measureText",
                    "(Ljava/lang/String;)F",
                    &[(&text).into()],
                )?
                .f()?;
            if measured <= width.abs() {
                break;
            }
            size *= (width.abs() - 2.0) / measured;
        }
        let x = if width < 0.0 { RIGHT - measured } else { LEFT };
        env.call_method(
            &self.canvas,
            "drawText",
            "(Ljava/lang/String;FFLandroid/graphics/Paint;)V",
            &[(&text).into(), x.into(), baseline.into(), paint.into()],
        )?;
        Ok(())
    }

    fn render(&mut self, notice: &Notice<'_>, language: Language) -> Result<()> {
        let [heading, first, second] = language.lines(notice.status);
        let [hostname, ip] = language.labels();
        let accent = if notice.status.is_warning() {
            AMBER
        } else {
            CYAN
        };
        self.rect([24.0, 16.0, 1000.0, 624.0], 44.0, 0xff111d30)?;
        self.line("PlumeVR", 104.0, 400.0, 46.0, CYAN, true)?;
        self.line(notice.version, 103.0, -414.0, 33.0, MUTED, false)?;
        self.rect([LEFT, 141.0, RIGHT, 144.0], 1.5, 0xff34465e)?;
        self.line(heading, 232.0, WIDTH, 60.0, WHITE, true)?;
        self.line(first, 308.0, WIDTH, 40.0, WHITE, false)?;
        self.line(second, 365.0, WIDTH, 40.0, WHITE, false)?;
        self.rect([LEFT, 414.0, RIGHT, 417.0], 1.5, 0xff34465e)?;
        self.line(hostname, 499.0, 272.0, 38.0, MUTED, false)?;
        self.line(notice.hostname, 499.0, -550.0, 51.0, accent, true)?;
        self.line(ip, 569.0, 272.0, 38.0, MUTED, false)?;
        self.line(notice.ip, 569.0, -550.0, 41.0, WHITE, false)
    }
}

fn draw(env: &mut JNIEnv<'_>, notice: &Notice<'_>) -> Result<Vec<u8>> {
    // ANTI_ALIAS_FLAG | SUBPIXEL_TEXT_FLAG. A software canvas needs no
    // Android view, window, GL context switch or OpenXR extension.
    let paint = env.new_object("android/graphics/Paint", "(I)V", &[0x81_i32.into()])?;
    let language = supported_language(env, &paint, notice)?;
    let config = env
        .get_static_field(
            "android/graphics/Bitmap$Config",
            "ARGB_8888",
            "Landroid/graphics/Bitmap$Config;",
        )?
        .l()?;
    let bitmap = env
        .call_static_method(
            "android/graphics/Bitmap",
            "createBitmap",
            "(IILandroid/graphics/Bitmap$Config;)Landroid/graphics/Bitmap;",
            &[
                (SIDE as i32).into(),
                (HEIGHT as i32).into(),
                (&config).into(),
            ],
        )?
        .l()?;
    let canvas = env.new_object(
        "android/graphics/Canvas",
        "(Landroid/graphics/Bitmap;)V",
        &[(&bitmap).into()],
    )?;
    Surface { env, paint, canvas }.render(notice, language)?;

    // getPixels returns straight-alpha ARGB integers. Raw bitmap bytes would
    // be premultiplied, causing the existing SrcAlpha blend to darken edges.
    let mut rgba = vec![0; SIDE * SIDE * 4];
    let mut tile = vec![0_i32; SIDE * ROWS];
    let pixels = env.new_int_array(tile.len() as i32)?;
    for y in (0..HEIGHT).step_by(ROWS) {
        env.call_method(
            &bitmap,
            "getPixels",
            "([IIIIIII)V",
            &[
                (&pixels).into(),
                0.into(),
                (SIDE as i32).into(),
                0.into(),
                (y as i32).into(),
                (SIDE as i32).into(),
                (ROWS as i32).into(),
            ],
        )?;
        env.get_int_array_region(&pixels, 0, &mut tile)?;
        let offset = ((SIDE - HEIGHT) / 2 + y) * SIDE * 4;
        write_rgba(&mut rgba[offset..offset + tile.len() * 4], &tile);
    }
    env.call_method(bitmap, "recycle", "()V", &[])?;
    Ok(rgba)
}
