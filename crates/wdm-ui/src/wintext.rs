//  WDM - Web Download Manager, an open sourced
//  multi platform Download Manager written in RUST
//
//  Copyright (C) 2026-present irisXDR <https://github.com/irisXDR>
//
//  This file is part of WDM.
//
//  WDM is free software: you can redistribute it and/or modify
//  it under the terms of the GNU Affero General Public License v3.0 as published
//  by the Free Software Foundation, either version 3 of the License, or
//  (at your option) any later version.
//
//  WDM is distributed in the hope that it will be useful,
//  but WITHOUT ANY WARRANTY; without even the implied warranty of
//  MERCHANTABILITY or FITNESS FOR A PARTICULAR PURPOSE.  See the
//  GNU Affero General Public License v3.0 for more details.
//
//  WDM is inspired from IDM
//
//  You should have received a copy of the GNU Affero General Public License v3.0
//  along with WDM.  If not, see <http://www.gnu.org/licenses/>.

//! Win32 text layout for the shell chrome.
//!
//! Win32 controls draw with `DrawText`: per-character hinted integer
//! advances plus GDI kerning pairs, baseline at `tmAscent` below the cell
//! top. egui's own layout uses fractional unhinted advances, drifting 1-3px
//! per word and moving every ellipsis cut, column fit and button width.
//!
//! So text here is laid out with GDI's metrics (queried from GDI on
//! Windows, cached per face and size) and each glyph is painted by egui at
//! the GDI pen position. Off Windows the metrics fall back to egui's font.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};

use eframe::egui::{self, Color32, FontFamily, FontId, Painter, Pos2};

/// A font as Win32 `CreateFont(-em, ..., face)` would build it: `em` is
/// the em height in physical px (negative lfHeight).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct Face {
    pub name: String,
    pub em: i32,
    /// LOGFONT lfWeight (400 regular). GDI synthesizes bold for faces
    /// without a matching weight: Tahoma at 600 is the regular face smeared
    /// 1 px.
    pub weight: i32,
    pub italic: bool,
    pub chooser_charset: Option<u32>,
}

impl Face {
    pub fn segoe(em: i32) -> Face {
        Face {
            name: "Segoe UI".into(),
            em,
            weight: 400,
            italic: false,
            chooser_charset: None,
        }
    }
}

/// Off Windows there is no GDI to embolden: weights >= 600 draw twice, one
/// px apart, with one extra px of advance (GDI's simulated bold,
/// tmOverhang = 1).
fn synth_bold(face: &Face) -> bool {
    face.weight >= 600 && face.chooser_charset.is_none()
}

/// GDI's view of a face: integer advances, kerning pairs, ascent.
#[derive(Default)]
struct Metrics {
    ascent: i32,
    height: i32,
    #[cfg_attr(not(windows), allow(dead_code))]
    widths: HashMap<char, i32>,
    #[cfg_attr(not(windows), allow(dead_code))]
    kern: HashMap<(char, char), i32>,
    /// Off Windows: metrics come from egui, nothing to query.
    from_gdi: bool,
}

static CACHE: OnceLock<Mutex<HashMap<Face, Arc<Mutex<Metrics>>>>> = OnceLock::new();

fn metrics(face: &Face) -> Arc<Mutex<Metrics>> {
    let cache = CACHE.get_or_init(Default::default);
    let mut c = cache.lock().unwrap();
    c.entry(face.clone())
        .or_insert_with(|| Arc::new(Mutex::new(gdi::load(face))))
        .clone()
}

/// The egui family a Win32 face name paints with: Segoe UI is the chrome
/// family, anything else the "Choose Font" pick.
pub fn family(face: &Face) -> FontFamily {
    if face.chooser_charset.is_some() {
        return FontFamily::Name(crate::theme::UI_FAMILY.into());
    }
    if face.name.eq_ignore_ascii_case("Segoe UI") {
        FontFamily::Name(crate::theme::SEGOE_FAMILY.into())
    } else if face.name.eq_ignore_ascii_case("Tahoma") || !crate::theme::ui_font_installed() {
        // Proportional leads with Tahoma (theme::install_fonts).
        FontFamily::Proportional
    } else {
        FontFamily::Name(crate::theme::UI_FAMILY_NAME.into())
    }
}

fn font_id(face: &Face) -> FontId {
    FontId::new(face.em as f32, family(face))
}

/// tmAscent: baseline offset below the GDI cell top.
pub fn ascent(ctx: &egui::Context, face: &Face) -> f32 {
    let m = metrics(face);
    let m = m.lock().unwrap();
    if m.from_gdi {
        m.ascent as f32
    } else {
        drop(m);
        baseline_of(ctx, face, 'H')
    }
}

/// tmHeight: the GDI cell height.
pub fn height(ctx: &egui::Context, face: &Face) -> f32 {
    let m = metrics(face);
    let m = m.lock().unwrap();
    if m.from_gdi {
        m.height as f32
    } else {
        drop(m);
        ctx.fonts_mut(|f| f.row_height(&font_id(face)))
    }
}

type Layout = Arc<(Vec<f32>, f32)>;
static LAYOUTS: OnceLock<Mutex<HashMap<(Face, String), Layout>>> = OnceLock::new();

/// Pen x of every char (relative to the text origin) plus the total
/// advance: DrawText's own layout. On Windows each pen position is read
/// back from DrawText (`DT_CALCRECT` of the prefix through that char,
/// minus its advance), because DrawText kerns with GPOS pairs that
/// `GetKerningPairs` does not list ("St" is one).
pub fn layout(ctx: &egui::Context, face: &Face, text: &str) -> (Vec<f32>, f32) {
    let m = metrics(face);
    let from_gdi = m.lock().unwrap().from_gdi;
    if from_gdi {
        let cache = LAYOUTS.get_or_init(Default::default);
        let key = (face.clone(), text.to_string());
        if let Some(l) = cache.lock().unwrap().get(&key) {
            return (l.0.clone(), l.1);
        }
        let l = {
            let mut m = m.lock().unwrap();
            gdi::layout(&mut m, face, text)
        };
        let mut c = cache.lock().unwrap();
        if c.len() > 8192 {
            c.clear();
        }
        c.insert(key, Arc::new(l.clone()));
        return l;
    }
    let mut xs = Vec::with_capacity(text.len());
    {
        drop(m);
        let fid = font_id(face);
        let mut x = 0.0f32;
        let extra = if synth_bold(face) { 1.0 } else { 0.0 };
        ctx.fonts_mut(|f| {
            for ch in text.chars() {
                xs.push(x.round());
                x += f.glyph_width(&fid, ch) + extra;
            }
        });
        (xs, x.round())
    }
}

#[cfg(windows)]
static WIDTHS: OnceLock<Mutex<HashMap<(Face, String), f32>>> = OnceLock::new();

/// DrawText(DT_CALCRECT) width. The layout prefix loop's final total is
/// exactly the whole-string measure, so a single DT_CALCRECT of the
/// full text produces the identical number in O(1) GDI calls instead of
/// O(n): callers that only need the width (ellipsize above all, which
/// probes many candidate lengths) must not pay the positions pass.
pub fn width(ctx: &egui::Context, face: &Face, text: &str) -> f32 {
    let m = metrics(face);
    let from_gdi = m.lock().unwrap().from_gdi;
    if from_gdi {
        #[cfg(windows)]
        {
            let cache = WIDTHS.get_or_init(Default::default);
            let key = (face.clone(), text.to_string());
            if let Some(w) = cache.lock().unwrap().get(&key) {
                return *w;
            }
            let w = {
                let mut m = m.lock().unwrap();
                gdi::width(&mut m, face, text)
            };
            let mut c = cache.lock().unwrap();
            if c.len() > 8192 {
                c.clear();
            }
            c.insert(key, w);
            return w;
        }
    }
    layout(ctx, face, text).1
}

/// Baseline offset of a one-char galley: where egui puts the glyph
/// relative to the galley top.
fn baseline_of(ctx: &egui::Context, face: &Face, ch: char) -> f32 {
    let g = ctx.fonts_mut(|f| f.layout_no_wrap(ch.to_string(), font_id(face), Color32::BLACK));
    g.rows
        .first()
        .and_then(|r| r.glyphs.first())
        .map(|g| g.pos.y)
        .unwrap_or(face.em as f32)
}

/// Paint `text` with its GDI cell's top-left at `pos` (TextOut semantics:
/// the baseline lands `tmAscent` below `pos.y`).
pub fn paint(painter: &Painter, face: &Face, pos: Pos2, text: &str, color: Color32) {
    if text.is_empty() {
        return;
    }
    let ctx = painter.ctx().clone();
    let (xs, _) = layout(&ctx, face, text);
    let asc = ascent(&ctx, face);
    let fid = font_id(face);
    let base_y = (pos.y + asc).round();
    let x0 = pos.x.round();
    let clip = painter.clip_rect();
    let overhang = (face.em.max(1) * 2) as f32;
    for (ch, x) in text.chars().zip(xs) {
        if ch == ' ' {
            continue;
        }
        // Widths need not be monotonic (kerning, shaping), so skip rather
        // than break once a glyph sits outside the clip.
        let x = x0 + x;
        if x < clip.min.x - overhang || x > clip.max.x + overhang {
            continue;
        }
        let g = ctx.fonts_mut(|f| f.layout_no_wrap(ch.to_string(), fid.clone(), color));
        let bl = g
            .rows
            .first()
            .and_then(|r| r.glyphs.first())
            .map(|g| g.pos.y)
            .unwrap_or(asc);
        if synth_bold(face) {
            painter.galley(Pos2::new(x + 1.0, base_y - bl), g.clone(), color);
        }
        painter.galley(Pos2::new(x, base_y - bl), g, color);
    }
}

/// How GDI should rasterize: ClearType (every enabled control) or aliased
/// (comctl32's greyed toolbar labels draw without AA).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Aa {
    ClearType,
    None,
    /// ClearType, `&` mnemonics processed, underline hidden
    /// (DT_HIDEPREFIX, mouse-opened menus).
    PrefixHidden,
    /// ClearType, `&` mnemonics processed and underlined (keyboard cues).
    PrefixShown,
    /// A disabled plain STATIC: DrawState(DSS_DISABLED), aliased text in
    /// COLOR_3DSHADOW over a COLOR_3DHILIGHT copy one px down-right. `fg`
    /// is ignored. `Option<bool>`: no prefix / hidden / shown underline.
    Embossed(Option<bool>),
}

/// Paint `text` over a known solid background `bg`. On Windows GDI
/// rasterizes the string (ClearType included) into an opaque bitmap filled
/// with `bg`, exactly what the Win32 controls draw; elsewhere it falls
/// back to `paint`.
pub fn paint_on(
    painter: &Painter,
    face: &Face,
    pos: Pos2,
    text: &str,
    color: Color32,
    bg: Color32,
) {
    paint_aa(painter, face, pos, text, color, bg, Aa::ClearType)
}

pub fn paint_aa(
    painter: &Painter,
    face: &Face,
    pos: Pos2,
    text: &str,
    color: Color32,
    bg: Color32,
    aa: Aa,
) {
    if text.is_empty() {
        return;
    }
    #[cfg(windows)]
    if let Some((tex, pad)) = bitmaps::get(
        painter.ctx(),
        face,
        text,
        crate::theme::text_color(painter.ctx(), color),
        crate::theme::text_color(painter.ctx(), bg),
        aa,
    ) {
        let size = tex.resolution_vec2();
        let r = egui::Rect::from_min_size(Pos2::new(pos.x.round() - pad, pos.y.round()), size);
        painter.image(
            tex.id(),
            r,
            egui::Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        return;
    }
    let _ = (bg, aa);
    if matches!(
        aa,
        Aa::PrefixHidden | Aa::PrefixShown | Aa::Embossed(Some(_))
    ) {
        return paint(painter, face, pos, &crate::winmenu::strip(text), color);
    }
    paint(painter, face, pos, text, color)
}

#[cfg(windows)]
mod bitmaps {
    //! GDI-rasterized text bitmaps, cached per (face, text, colours).
    use super::{Aa, Face};
    use eframe::egui::{self, Color32, TextureHandle};
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    use winapi::shared::windef::RECT;
    use winapi::um::wingdi::{
        CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC, DeleteObject, GetTextMetricsW,
        SelectObject, SetBkMode, SetTextColor, BITMAPINFO, BITMAPINFOHEADER, BI_RGB,
        CLEARTYPE_QUALITY, DIB_RGB_COLORS, NONANTIALIASED_QUALITY, RGB, TEXTMETRICW, TRANSPARENT,
    };
    use winapi::um::winuser::{DrawTextW, FillRect, DT_NOPREFIX, DT_SINGLELINE};

    type Key = (Face, String, [u8; 3], [u8; 3], Aa);
    struct Entry {
        tex: TextureHandle,
        pad: f32,
        used: u64,
    }
    static CACHE: OnceLock<Mutex<HashMap<Key, Entry>>> = OnceLock::new();

    pub(super) fn get(
        ctx: &egui::Context,
        face: &Face,
        text: &str,
        fg: Color32,
        bg: Color32,
        aa: Aa,
    ) -> Option<(TextureHandle, f32)> {
        let key: Key = (
            face.clone(),
            text.to_string(),
            [fg.r(), fg.g(), fg.b()],
            [bg.r(), bg.g(), bg.b()],
            aa,
        );
        let frame = ctx.cumulative_pass_nr();
        let limit = ctx.input(|i| i.max_texture_side);
        let cache = CACHE.get_or_init(Default::default);
        {
            let mut c = cache.lock().unwrap();
            if let Some(e) = c
                .get_mut(&key)
                .filter(|e| e.tex.resolution().into_iter().all(|side| side <= limit))
            {
                e.used = frame;
                return Some((e.tex.clone(), e.pad));
            }
        }
        let (w, h, pad, px) = unsafe { render(face, text, fg, bg, aa, limit)? };
        let tex = ctx.load_texture(
            format!("gdi-text:{}:{}:{text}", face.name, face.em),
            egui::ColorImage::new([w, h], px),
            egui::TextureOptions::NEAREST,
        );
        let mut c = cache.lock().unwrap();
        if c.len() > 3000 {
            // Drop whatever hasn't been painted for a few seconds.
            c.retain(|_, e| frame.saturating_sub(e.used) < 600);
        }
        c.insert(
            key,
            Entry {
                tex: tex.clone(),
                pad,
                used: frame,
            },
        );
        Some((tex, pad))
    }

    /// DrawText into a top-down 32bpp DIB pre-filled with `bg`.
    unsafe fn render(
        face: &Face,
        text: &str,
        fg: Color32,
        bg: Color32,
        aa: Aa,
        limit: usize,
    ) -> Option<(usize, usize, f32, Vec<Color32>)> {
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        if dc.is_null() {
            return None;
        }
        let name: Vec<u16> = face.name.encode_utf16().chain(Some(0)).collect();
        let quality = match aa {
            Aa::None | Aa::Embossed(_) => NONANTIALIASED_QUALITY,
            _ => CLEARTYPE_QUALITY,
        };
        let prefix = match aa {
            Aa::PrefixHidden | Aa::Embossed(Some(false)) => winapi::um::winuser::DT_HIDEPREFIX,
            Aa::PrefixShown | Aa::Embossed(Some(true)) => 0,
            _ => DT_NOPREFIX,
        };
        let emboss = matches!(aa, Aa::Embossed(_));
        let font = CreateFontW(
            -face.em,
            0,
            0,
            0,
            face.weight,
            u32::from(face.italic),
            0,
            0,
            face.chooser_charset.unwrap_or(1),
            0,
            0,
            quality,
            2,
            name.as_ptr(),
        );
        let old_font = SelectObject(dc, font as *mut _);
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        GetTextMetricsW(dc, &mut tm);
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut calc: RECT = std::mem::zeroed();
        DrawTextW(
            dc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut calc,
            winapi::um::winuser::DT_CALCRECT | DT_SINGLELINE | prefix,
        );
        // Room for glyph overhang on both sides (italic-free faces stay
        // well inside em/3).
        let pad = (face.em / 3).max(2);
        let w = (calc.right + 2 * pad).max(1) as usize;
        let h = (tm.tmHeight + emboss as i32).max(1) as usize;
        if w > limit || h > limit {
            // Beyond what the egui backend can upload: skip the bitmap and
            // let the fallback painter clip instead.
            SelectObject(dc, old_font);
            DeleteObject(font as *mut _);
            DeleteDC(dc);
            return None;
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w as i32;
        bmi.bmiHeader.biHeight = -(h as i32);
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut winapi::ctypes::c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, std::ptr::null_mut(), 0);
        if bmp.is_null() || bits.is_null() {
            SelectObject(dc, old_font);
            DeleteObject(font as *mut _);
            DeleteDC(dc);
            return None;
        }
        let old_bmp = SelectObject(dc, bmp as *mut _);
        let brush = winapi::um::wingdi::CreateSolidBrush(RGB(bg.r(), bg.g(), bg.b()));
        let full = RECT {
            left: 0,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        FillRect(dc, &full, brush);
        DeleteObject(brush as *mut _);
        SetBkMode(dc, TRANSPARENT as i32);
        if emboss {
            SetTextColor(dc, RGB(0xFF, 0xFF, 0xFF));
            let mut hi = RECT {
                left: pad + 1,
                top: 1,
                right: w as i32,
                bottom: h as i32,
            };
            DrawTextW(
                dc,
                wide.as_ptr(),
                wide.len() as i32,
                &mut hi,
                DT_SINGLELINE | prefix,
            );
        }
        let fg = if emboss { Color32::from_gray(0xA0) } else { fg };
        SetTextColor(dc, RGB(fg.r(), fg.g(), fg.b()));
        let mut rc = RECT {
            left: pad,
            top: 0,
            right: w as i32,
            bottom: h as i32,
        };
        DrawTextW(
            dc,
            wide.as_ptr(),
            wide.len() as i32,
            &mut rc,
            DT_SINGLELINE | prefix,
        );
        winapi::um::wingdi::GdiFlush();
        let src = std::slice::from_raw_parts(bits as *const u8, w * h * 4);
        // Leave the already-painted control visible between glyphs.
        let bgc = [bg.b(), bg.g(), bg.r()];
        let px: Vec<Color32> = src
            .as_chunks::<4>().0.iter()
            .map(|p| {
                if p[..3] == bgc {
                    Color32::TRANSPARENT
                } else {
                    Color32::from_rgb(p[2], p[1], p[0])
                }
            })
            .collect();
        SelectObject(dc, old_bmp);
        SelectObject(dc, old_font);
        DeleteObject(bmp as *mut _);
        DeleteObject(font as *mut _);
        DeleteDC(dc);
        Some((w, h, pad as f32, px))
    }
}

/// DT_END_ELLIPSIS: the longest prefix that fits `max_w` with "..."
/// appended (the whole text when it fits, "" when not even the ellipsis
/// does).
pub fn ellipsize(ctx: &egui::Context, face: &Face, text: &str, max_w: f32) -> String {
    if width(ctx, face, text) <= max_w {
        return text.to_string();
    }
    let ell = width(ctx, face, "...");
    if ell > max_w {
        return String::new();
    }
    // Binary search the longest fitting prefix: widths are monotonic
    // in length, so O(log n) probes suffice — the naive one-char-at-a-
    // time shrink is O(n) probes and, with per-probe measurement cost,
    // took seconds-to-minutes on long URLs (a signed redirect URL is
    // hundreds of chars).
    let chars: Vec<char> = text.chars().collect();
    let (mut lo, mut hi) = (0usize, chars.len());
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let s: String = chars[..mid].iter().collect::<String>() + "...";
        if width(ctx, face, &s) <= max_w {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }
    if lo == 0 {
        "...".to_string()
    } else {
        chars[..lo].iter().collect::<String>() + "..."
    }
}

#[cfg(windows)]
mod gdi {
    use super::{Face, Metrics};
    use winapi::shared::windef::{HDC, HFONT};
    use winapi::um::wingdi::{
        CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject, GetCharWidth32W, GetKerningPairsW,
        GetTextExtentExPointW, GetTextMetricsW, SelectObject, CLEARTYPE_QUALITY, CLIP_DEFAULT_PRECIS,
        DEFAULT_CHARSET, KERNINGPAIR, OUT_DEFAULT_PRECIS, TEXTMETRICW, VARIABLE_PITCH,
    };

    /// Below this byte length the exact per-prefix DrawText layout (kerning,
    /// hit-testing) is cheap enough to keep; longer texts use one
    /// GetTextExtentExPointW call instead of O(n) prefix measures.
    const EXACT_LAYOUT_MAX_BYTES: usize = 128;

    /// A memory DC with the face selected. GDI metrics are DPI-free once
    /// the height is given in px.
    struct Dc {
        dc: HDC,
        font: HFONT,
        old: *mut winapi::ctypes::c_void,
    }

    impl Dc {
        fn new(face: &Face) -> Option<Dc> {
            unsafe {
                let dc = CreateCompatibleDC(std::ptr::null_mut());
                if dc.is_null() {
                    return None;
                }
                let name: Vec<u16> = face.name.encode_utf16().chain(Some(0)).collect();
                let font = CreateFontW(
                    -face.em,
                    0,
                    0,
                    0,
                    face.weight,
                    u32::from(face.italic),
                    0,
                    0,
                    face.chooser_charset.unwrap_or(DEFAULT_CHARSET),
                    OUT_DEFAULT_PRECIS,
                    CLIP_DEFAULT_PRECIS,
                    CLEARTYPE_QUALITY,
                    VARIABLE_PITCH,
                    name.as_ptr(),
                );
                if font.is_null() {
                    DeleteDC(dc);
                    return None;
                }
                let old = SelectObject(dc, font as *mut _);
                Some(Dc { dc, font, old })
            }
        }
    }

    impl Drop for Dc {
        fn drop(&mut self) {
            unsafe {
                SelectObject(self.dc, self.old);
                DeleteObject(self.font as *mut _);
                DeleteDC(self.dc);
            }
        }
    }

    /// DrawText pen positions: for each char, the DT_CALCRECT width of the
    /// prefix through it minus its own advance.
    /// Whole-string DT_CALCRECT width in one call: identical to the
    /// layout loop's final total without the per-char positions.
    pub(super) fn width(_m: &mut Metrics, face: &Face, text: &str) -> f32 {
        use winapi::shared::windef::RECT;
        use winapi::um::winuser::{DrawTextW, DT_CALCRECT, DT_NOPREFIX, DT_SINGLELINE};
        let Some(dc) = Dc::new(face) else {
            return 0.0;
        };
        let buf: Vec<u16> = text.encode_utf16().collect();
        if buf.is_empty() {
            return 0.0;
        }
        let mut rc: RECT = unsafe { std::mem::zeroed() };
        unsafe {
            DrawTextW(
                dc.dc,
                buf.as_ptr(),
                buf.len() as i32,
                &mut rc,
                DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
            );
        }
        rc.right as f32
    }

    /// One GetTextExtentExPointW measure for long texts: cumulative
    /// UTF-16 offsets converted to Unicode-scalar pen positions.
    fn layout_long(face: &Face, text: &str) -> (Vec<f32>, f32) {
        let wide: Vec<u16> = text.encode_utf16().collect();
        let mut dx = vec![0_i32; wide.len()];
        let mut size = winapi::shared::windef::SIZE { cx: 0, cy: 0 };
        let measured = Dc::new(face).is_some_and(|dc| {
            let Ok(len) = i32::try_from(wide.len()) else {
                return false;
            };
            unsafe {
                GetTextExtentExPointW(
                    dc.dc,
                    wide.as_ptr(),
                    len,
                    i32::MAX,
                    std::ptr::null_mut(),
                    dx.as_mut_ptr(),
                    &mut size,
                ) != 0
            }
        });
        if !measured {
            let advance = (face.em / 2).max(1) as f32;
            let n = text.chars().count();
            return ((0..n).map(|i| i as f32 * advance).collect(), n as f32 * advance);
        }
        // GDI returns cumulative offsets indexed by UTF-16 units; edit
        // selection uses Unicode scalars.
        let mut units = 0;
        let mut last = 0;
        let total = size.cx.max(0);
        let xs = text
            .chars()
            .map(|ch| {
                let start = last;
                units += ch.len_utf16();
                last = dx[units - 1].clamp(last, total);
                start as f32
            })
            .collect();
        (xs, total as f32)
    }

    pub(super) fn layout(m: &mut Metrics, face: &Face, text: &str) -> (Vec<f32>, f32) {
        use winapi::shared::windef::RECT;
        use winapi::um::winuser::{DrawTextW, DT_CALCRECT, DT_NOPREFIX, DT_SINGLELINE};
        if text.len() > EXACT_LAYOUT_MAX_BYTES {
            return layout_long(face, text);
        }
        let chars: Vec<char> = text.chars().collect();
        let mut xs = Vec::with_capacity(chars.len());
        let Some(dc) = Dc::new(face) else {
            return (vec![0.0; chars.len()], 0.0);
        };
        let mut buf: Vec<u16> = Vec::with_capacity(text.len() * 2);
        let mut total = 0i32;
        for ch in &chars {
            let mut tmp = [0u16; 2];
            buf.extend_from_slice(ch.encode_utf16(&mut tmp));
            let mut rc: RECT = unsafe { std::mem::zeroed() };
            unsafe {
                DrawTextW(
                    dc.dc,
                    buf.as_ptr(),
                    buf.len() as i32,
                    &mut rc,
                    DT_CALCRECT | DT_SINGLELINE | DT_NOPREFIX,
                );
            }
            let adv = char_width(m, face, *ch);
            xs.push((rc.right - adv) as f32);
            total = rc.right;
        }
        (xs, total as f32)
    }

    pub(super) fn load(face: &Face) -> Metrics {
        let Some(dc) = Dc::new(face) else {
            return Metrics::default();
        };
        let mut m = Metrics {
            from_gdi: true,
            ..Default::default()
        };
        unsafe {
            let mut tm: TEXTMETRICW = std::mem::zeroed();
            GetTextMetricsW(dc.dc, &mut tm);
            m.ascent = tm.tmAscent;
            m.height = tm.tmHeight;
            let n = GetKerningPairsW(dc.dc, 0, std::ptr::null_mut());
            if n > 0 {
                let mut pairs: Vec<KERNINGPAIR> = vec![std::mem::zeroed(); n as usize];
                let got = GetKerningPairsW(dc.dc, n, pairs.as_mut_ptr());
                for p in pairs.iter().take(got as usize) {
                    if let (Some(a), Some(b)) = (
                        char::from_u32(p.wFirst as u32),
                        char::from_u32(p.wSecond as u32),
                    ) {
                        if p.iKernAmount != 0 {
                            m.kern.insert((a, b), p.iKernAmount);
                        }
                    }
                }
            }
        }
        // Printable ASCII up front; anything else is fetched lazily.
        for c in 0x20u32..0x7F {
            let mut w = 0i32;
            unsafe {
                GetCharWidth32W(dc.dc, c, c, &mut w);
            }
            if let Some(ch) = char::from_u32(c) {
                m.widths.insert(ch, w);
            }
        }
        m
    }

    pub(super) fn char_width(m: &mut Metrics, face: &Face, ch: char) -> i32 {
        if let Some(w) = m.widths.get(&ch) {
            return *w;
        }
        let mut w = 0i32;
        if let Some(dc) = Dc::new(face) {
            let c = ch as u32;
            // Astral chars aren't one UTF-16 unit; GDI can't size them per
            // char, so the em/2 fallback below applies.
            if c <= 0xFFFF {
                unsafe {
                    GetCharWidth32W(dc.dc, c, c, &mut w);
                }
            }
        }
        if w <= 0 {
            w = (face.em / 2).max(1);
        }
        m.widths.insert(ch, w);
        w
    }
}

#[cfg(not(windows))]
mod gdi {
    use super::{Face, Metrics};

    pub(super) fn load(_face: &Face) -> Metrics {
        Metrics::default()
    }

    pub(super) fn layout(_m: &mut Metrics, _face: &Face, text: &str) -> (Vec<f32>, f32) {
        (vec![0.0; text.chars().count()], 0.0)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ellipsis_keeps_fitting_text() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        // Fonts materialize inside Context::run, so drive one empty pass
        // first. It leaves the font-atlas upload queued; consume it so the
        // dropped delta doesn't trip its debug assertion.
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        let f = Face::segoe(18);
        let w = width(&ctx, &f, "File Name");
        assert!(w > 0.0);
        assert_eq!(ellipsize(&ctx, &f, "File Name", w), "File Name");
        let cut = ellipsize(&ctx, &f, "File Name", w - 1.0);
        assert!(cut.ends_with("...") && cut.len() < "File Name...".len());
        assert_eq!(ellipsize(&ctx, &f, "File Name", 1.0), "");
    }

    #[cfg(windows)]
    #[test]
    fn gdi_kerning_matches_drawtext() {
        // DrawText("Tasks") at -18px Segoe UI is 41px: 43 of advances minus
        // the T/a kerning pair (the menu bar sizes off this).
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        if std::path::Path::new(r"C:\Windows\Fonts\segoeui.ttf").exists() {
            assert_eq!(width(&ctx, &Face::segoe(18), "Tasks"), 41.0);
            assert_eq!(width(&ctx, &Face::segoe(18), "Add URL"), 70.0);
            // GPOS-only pair (S/t) that GetKerningPairs doesn't list.
            assert_eq!(width(&ctx, &Face::segoe(18), "Start Queue"), 93.0);
        }
    }
}

#[cfg(test)]
mod timing_tests {
    use super::*;

    /// The 24-second freeze reproduction: a 500-char signed redirect URL
    /// ellipsized into a 330px field must cost milliseconds, not seconds.
    #[test]
    fn long_url_ellipsize_is_fast() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        // Fonts materialize inside Context::run on Unix (no GDI fallback).
        let mut out = ctx.run_ui(egui::RawInput::default(), |_| {});
        out.textures_delta.clear();
        let face = Face::segoe(11);
        let url = format!(
            "https://release-assets.githubusercontent.com/github-production-release-asset/139808616/{}?X-Amz-Algorithm=AWS4-HMAC-SHA256&X-Amz-Credential={}&X-Amz-Signature={}&response-content-disposition=attachment%3B%20filename%3Dpdfcraft-0.23.2-windows-x64.msi",
            "a".repeat(120), "b".repeat(90), "c".repeat(120)
        );
        assert!(url.len() > 400, "test URL len {}", url.len());
        let t = std::time::Instant::now();
        let out = ellipsize(&ctx, &face, &url, 330.0);
        let el = t.elapsed();
        assert!(out.len() < url.len() + 3);
        assert!(out.ends_with("...") || out.is_empty());
        println!("ellipsize of {}-char URL took {:?} -> {} chars", url.len(), el, out.len());
        assert!(el.as_millis() < 500, "ellipsize took {:?} — the freeze is not fixed", el);
    }

    #[cfg(windows)]
    #[test]
    fn long_edit_layout_keeps_unicode_positions() {
        use std::time::{Duration, Instant};

        let text = format!(
            "https://example.test/{}\u{1f4e6}/tail",
            "Ab09-xyZ".repeat(1024)
        );
        let ctx = egui::Context::default();
        let face = Face::segoe(18);
        let start = Instant::now();
        let (xs, total) = layout(&ctx, &face, &text);
        assert_eq!(xs.len(), text.chars().count());
        assert_eq!(xs[0], 0.0);
        assert!(xs.windows(2).all(|x| x[0] <= x[1]));
        assert!(total > *xs.last().unwrap());
        assert!(start.elapsed() < Duration::from_secs(2));
    }

    #[cfg(windows)]
    #[test]
    fn oversized_text_bitmap_is_not_uploaded() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        // epaint asserts its font atlas is >= 1024, so 1024 is the smallest
        // cap a real pass can carry; it still rejects the 200-char bitmap.
        let input = egui::RawInput {
            max_texture_side: Some(1024),
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |_| {});
        out.textures_delta.clear();
        let face = Face::segoe(18);
        let short = bitmaps::get(
            &ctx,
            &face,
            "Short label",
            Color32::BLACK,
            Color32::WHITE,
            Aa::ClearType,
        );
        assert!(short.is_some());
        let wide = "W".repeat(200);
        let big = bitmaps::get(&ctx, &face, &wide, Color32::BLACK, Color32::WHITE, Aa::ClearType);
        assert!(big.is_none());
    }
}
