//! Back buffer shared by the desktop window and the headless layout checks.
use crate::{
    art::Canvas,
    locale::Language,
    panel::{Hit, Panel},
};
use anyhow::{Result, ensure};
use std::{collections::HashMap, ffi::c_void, ptr::null_mut};
use windows_sys::Win32::{Foundation::RECT, Graphics::Gdi::*};

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

pub struct Dib {
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    pixels: *mut c_void,
    width: i32,
    height: i32,
    fonts: HashMap<(&'static str, i32, i32), HFONT>,
}

impl Dib {
    pub fn new(width: i32, height: i32) -> Result<Self> {
        ensure!(
            (1..=8192).contains(&width) && (1..=8192).contains(&height),
            "Invalid window bounds"
        );
        let mut pixels = null_mut();
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: width,
                biHeight: -height,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB,
                ..Default::default()
            },
            ..Default::default()
        };
        // Own both GDI objects and restore the original bitmap before either is released.
        unsafe {
            let dc = CreateCompatibleDC(null_mut());
            ensure!(!dc.is_null(), "Could not allocate a display context");
            let bitmap = CreateDIBSection(dc, &info, DIB_RGB_COLORS, &mut pixels, null_mut(), 0);
            if bitmap.is_null() || pixels.is_null() {
                DeleteDC(dc);
                anyhow::bail!("Could not allocate the panel bitmap");
            }
            let old = SelectObject(dc, bitmap);
            SetBkMode(dc, TRANSPARENT as i32);
            Ok(Self {
                dc,
                bitmap,
                old,
                pixels,
                width,
                height,
                fonts: HashMap::new(),
            })
        }
    }
    fn font(&mut self, family: &'static str, height: i32, weight: i32) -> HFONT {
        *self
            .fonts
            .entry((family, height, weight))
            .or_insert_with(|| unsafe {
                CreateFontW(
                    -height,
                    0,
                    0,
                    0,
                    weight,
                    0,
                    0,
                    0,
                    DEFAULT_CHARSET as u32,
                    OUT_DEFAULT_PRECIS as u32,
                    CLIP_DEFAULT_PRECIS as u32,
                    CLEARTYPE_QUALITY as u32,
                    DEFAULT_PITCH as u32,
                    wide(family).as_ptr(),
                )
            })
    }
    pub fn draw(
        &mut self,
        panel: &Panel,
        scale: f32,
        hero: &tiny_skia::Pixmap,
    ) -> (Vec<Hit>, usize) {
        let lang = panel.lang;
        let px = |v: f32| (v * scale).round() as i32;
        let mut clipped = 0;
        // One top-down 32-bit DIB, with no extra row padding. The UI thread
        // owns this bitmap exclusively. Flush pending GDI work before drawing
        // vectors and end the pixel borrow before calling GDI again.
        let (texts, hits) = {
            let data = unsafe {
                GdiFlush();
                std::slice::from_raw_parts_mut(
                    self.pixels.cast::<u8>(),
                    self.width as usize * self.height as usize * 4,
                )
            };
            let map = tiny_skia::PixmapMut::from_bytes(data, self.width as u32, self.height as u32)
                .expect("DIB dimensions checked at allocation");
            let frame = panel.render(Canvas { map, scale }, hero);
            (frame.texts, frame.hits)
        };
        unsafe {
            for label in &texts {
                let [x, y, w, h] = label.pos;
                let mut r = RECT {
                    left: px(x),
                    top: px(y),
                    right: px(x + w),
                    bottom: px(y + h),
                };
                let text = wide(&label.text);
                let n = (text.len() - 1) as i32;
                if n == 0 {
                    continue;
                }
                let c = label.color;
                SetTextColor(
                    self.dc,
                    ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff),
                );
                let family = if label.text == "日本語"
                    || lang == Language::Ja
                        && label.text.chars().any(|c| c as u32 >= 0x3000)
                        && label.text != "简体中文"
                {
                    "Yu Gothic UI"
                } else if label.text.chars().any(|c| c as u32 >= 0x3000) {
                    "Microsoft YaHei UI"
                } else {
                    "Segoe UI"
                };
                let weight = match label.weight {
                    0..=499 => 400,
                    500..=599 => {
                        if family == "Segoe UI" {
                            500
                        } else {
                            400
                        }
                    }
                    600..=649 => 600,
                    _ => 700,
                };
                let mut size = px(label.size);
                let min = (label.size * scale * 0.80).ceil().max(9.) as i32;
                let flags = DT_NOPREFIX
                    | match label.align {
                        1 => DT_CENTER,
                        2 => DT_RIGHT,
                        _ => DT_LEFT,
                    }
                    | if label.wrap {
                        DT_WORDBREAK
                    } else {
                        DT_SINGLELINE | DT_VCENTER
                    };
                loop {
                    let font = self.font(family, size, weight);
                    if font.is_null() {
                        clipped += 1;
                        break;
                    }
                    let old = SelectObject(self.dc, font);
                    let mut needed = r;
                    DrawTextW(self.dc, text.as_ptr(), n, &mut needed, flags | DT_CALCRECT);
                    let over = needed.right - needed.left > r.right - r.left + 1
                        || needed.bottom - needed.top > r.bottom - r.top + 1;
                    if over && size > min {
                        SelectObject(self.dc, old);
                        size -= 1;
                        continue;
                    }
                    if over {
                        clipped += 1;
                        #[cfg(feature = "preview")]
                        eprintln!(
                            "Layout overflow {:?}: {} / {}x{}, available {}x{}",
                            lang,
                            label.text,
                            needed.right - needed.left,
                            needed.bottom - needed.top,
                            r.right - r.left,
                            r.bottom - r.top
                        );
                    }
                    DrawTextW(self.dc, text.as_ptr(), n, &mut r, flags | DT_END_ELLIPSIS);
                    SelectObject(self.dc, old);
                    break;
                }
            }
            GdiFlush();
        }
        (hits, clipped)
    }
    pub fn blit(&self, dc: HDC) {
        unsafe {
            BitBlt(dc, 0, 0, self.width, self.height, self.dc, 0, 0, SRCCOPY);
        }
    }
    #[cfg(feature = "preview")]
    pub fn png(&self, path: &std::path::Path) -> Result<()> {
        let mut out = tiny_skia::Pixmap::new(self.width as u32, self.height as u32).unwrap();
        let bytes = out.data_mut();
        unsafe {
            GdiFlush();
            std::ptr::copy_nonoverlapping(
                self.pixels.cast::<u8>(),
                bytes.as_mut_ptr(),
                bytes.len(),
            );
        }
        for p in bytes.chunks_exact_mut(4) {
            p.swap(0, 2);
            p[3] = 255;
        }
        out.save_png(path)?;
        Ok(())
    }
}
impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.dc, self.old);
            for h in self.fonts.values() {
                DeleteObject(*h);
            }
            DeleteObject(self.bitmap);
            DeleteDC(self.dc);
        }
    }
}
