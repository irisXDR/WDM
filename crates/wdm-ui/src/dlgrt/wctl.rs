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

//! Win32 dialog controls under the Win11 theme, painted at the shell's
//! pixels (measured at 144 dpi on the reference dialogs).
//!
//! * dialog face #F9F9F9, text Tahoma `-(8*dpi+36)/72` px through GDI
//! * push button: 1px rounded (r=4) frame, #D0D0D0 / #BABABA bottom on
//!   #FDFDFD; default button #0078D4 / #006BBE
//! * static: DrawText at the rect top (SS_CENTERIMAGE centres one line)
//! * group box: square #DCDCDC frame, top at half the text cell, bottom
//!   2px above the rect bottom, caption 9px in with a 2px gap each side
//! * check box: 20px r=4 box, #626262 frame on #F3F3F3 or a solid
//!   #005FB8 fill with a white tick; label 24px right of the box
//! * edit: r=2 frame #ECECEC with a #838383 bottom line (2px #0067C0
//!   when focused) on white; disabled #F9F9F9 face
//! * drop-down combo: button-like r=2 frame #D2D2D2/#BCBCBC on #FDFDFD
//!   with an 11x6 chevron 18px from the right

use eframe::egui::{self, Color32, Pos2, Rect, Vec2};

use crate::win32m;
use crate::wintext::{self, Face};

pub const FACE_BG: Color32 = Color32::from_rgb(0xF9, 0xF9, 0xF9);
pub const TEXT: Color32 = Color32::BLACK;
pub const TEXT_DIS: Color32 = Color32::from_rgb(0x6D, 0x6D, 0x6D);
const ACCENT: Color32 = Color32::from_rgb(0x00, 0x5F, 0xB8);
const GROUP_LINE: Color32 = Color32::from_rgb(0xDC, 0xDC, 0xDC);

/// The dialog font (dlgb::dlg_font): Tahoma at -(8*dpi+36)/72 px.
pub fn face() -> Face {
    Face {
        name: "Tahoma".into(),
        em: crate::theme::dlg_font_px() as i32,
        weight: 400,
        italic: false,
        chooser_charset: None,
    }
}

/// A dialog-face font in DPI-independent terms, resolved to pixels at
/// paint time (the monitor scale isn't known yet when a dialog inits).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct FontSpec {
    pub pt: f32,
    pub weight: i32,
}

impl FontSpec {
    pub fn face(&self) -> Face {
        Face {
            name: "Tahoma".into(),
            em: crate::theme::dlg_px_for_pt(self.pt) as i32,
            weight: self.weight,
            italic: false,
            chooser_charset: None,
        }
    }
}

/// Options headings use GDI's synthesized semibold (600), not Bold (700).
pub const HEADING: FontSpec = FontSpec {
    pt: 9.0,
    weight: 600,
};

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// Supersampled coverage of a corner pixel by a rounded rect of radius
/// `r` and by its 1px-inset interior, reproducing the anti-aliased corners
/// (r=4 matches the push button within ±0.01).
fn corner_cov(r: f32, i: usize, j: usize) -> (f32, f32) {
    const SS: usize = 8;
    let (mut o, mut n) = (0usize, 0usize);
    for sy in 0..SS {
        for sx in 0..SS {
            let x = i as f32 + (sx as f32 + 0.5) / SS as f32;
            let y = j as f32 + (sy as f32 + 0.5) / SS as f32;
            let inside = |cx: f32, rr: f32, off: f32| {
                if x < off || y < off {
                    return false;
                }
                if x < cx && y < cx {
                    (x - cx).powi(2) + (y - cx).powi(2) <= rr * rr
                } else {
                    true
                }
            };
            if inside(r, r, 0.0) {
                o += 1;
                let r2 = (r - 1.0).max(0.0);
                if inside(1.0 + r2, r2, 1.0) {
                    n += 1;
                }
            }
        }
    }
    let oc = o as f32 / (SS * SS) as f32;
    let ic = if o > 0 { n as f32 / o as f32 } else { 0.0 };
    (oc, ic)
}

/// A 1px rounded frame and fill over `bg`, with per-side frame colours.
pub fn rounded(
    p: &egui::Painter,
    r: Rect,
    radius: f32,
    bg: Color32,
    top: Color32,
    side: Color32,
    bottom: Color32,
    fill: Color32,
) {
    let (x0, y0) = (r.min.x.round(), r.min.y.round());
    let (x1, y1) = (r.max.x.round(), r.max.y.round());
    if x1 - x0 < 2.0 || y1 - y0 < 2.0 {
        return;
    }
    let k = radius.ceil().max(1.0) as usize;
    win32m::fill(
        p,
        Rect::from_min_max(Pos2::new(x0 + 1.0, y0 + 1.0), Pos2::new(x1 - 1.0, y1 - 1.0)),
        fill,
    );
    let kf = k as f32;
    win32m::hline(p, x0 + kf, x1 - kf, y0, top);
    win32m::hline(p, x0 + kf, x1 - kf, y1 - 1.0, bottom);
    win32m::vline(p, x0, y0 + kf, y1 - kf, side);
    win32m::vline(p, x1 - 1.0, y0 + kf, y1 - kf, side);
    for j in 0..k {
        for i in 0..k {
            let (o, inn) = corner_cov(radius, i, j);
            let edge_t = if j == 0 { top } else { side };
            let edge_b = if j == 0 { bottom } else { side };
            let ct = mix(bg, mix(edge_t, fill, inn), o);
            let cb = mix(bg, mix(edge_b, fill, inn), o);
            let (fi, fj) = (i as f32, j as f32);
            win32m::dot(p, x0 + fi, y0 + fj, ct);
            win32m::dot(p, x1 - 1.0 - fi, y0 + fj, ct);
            win32m::dot(p, x0 + fi, y1 - 1.0 - fj, cb);
            win32m::dot(p, x1 - 1.0 - fi, y1 - 1.0 - fj, cb);
        }
    }
}

/// A solid rounded fill over `bg`, with no separate frame.
pub fn rounded_solid(p: &egui::Painter, r: Rect, radius: f32, bg: Color32, fill: Color32) {
    rounded(p, r, radius, bg, fill, fill, fill, fill)
}

/// Text cell height of the dialog font.
pub fn cell(ctx: &egui::Context) -> f32 {
    cell_f(ctx, &face())
}

pub fn cell_f(ctx: &egui::Context, f: &Face) -> f32 {
    wintext::height(ctx, f)
}

/// Paint one line over `bg` (`&` prefix processed or hidden).
pub fn line(p: &egui::Painter, pos: Pos2, text: &str, fg: Color32, bg: Color32, prefix: bool) {
    line_f(p, &face(), pos, text, fg, bg, prefix)
}

pub fn line_f(
    p: &egui::Painter,
    f: &Face,
    pos: Pos2,
    text: &str,
    fg: Color32,
    bg: Color32,
    prefix: bool,
) {
    wintext::paint_aa(
        p,
        f,
        pos,
        text,
        fg,
        bg,
        if !prefix {
            wintext::Aa::ClearType
        } else if crate::theme::kb_cues() {
            wintext::Aa::PrefixShown
        } else {
            wintext::Aa::PrefixHidden
        },
    );
}

/// DrawText width, with `&` mnemonics removed when `prefix`.
pub fn width(ctx: &egui::Context, text: &str, prefix: bool) -> f32 {
    width_f(ctx, &face(), text, prefix)
}

pub fn width_f(ctx: &egui::Context, f: &Face, text: &str, prefix: bool) -> f32 {
    if prefix {
        wintext::width(ctx, f, &crate::winmenu::strip(text))
    } else {
        wintext::width(ctx, f, text)
    }
}

/// Greedy DT_WORDBREAK line split at `max_w`.
pub fn wrap(ctx: &egui::Context, text: &str, max_w: f32, prefix: bool) -> Vec<String> {
    wrap_f(ctx, &face(), text, max_w, prefix)
}

pub fn wrap_f(ctx: &egui::Context, f: &Face, text: &str, max_w: f32, prefix: bool) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.split('\n') {
        let para = para.trim_end_matches('\r');
        let mut cur = String::new();
        for word in para.split(' ') {
            let cand = if cur.is_empty() {
                word.to_string()
            } else {
                format!("{cur} {word}")
            };
            if !cur.is_empty() && width_f(ctx, f, &cand, prefix) > max_w {
                out.push(std::mem::take(&mut cur));
                cur = word.to_string();
            } else {
                cur = cand;
            }
        }
        out.push(cur);
    }
    out
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

/// Draw a static label in the control font.
#[allow(clippy::too_many_arguments)]
pub fn static_text_f(
    ui: &egui::Ui,
    r: Rect,
    text: &str,
    align: Align,
    vcenter: bool,
    wrap_on: bool,
    enabled: bool,
    prefix: bool,
    bg: Color32,
    f: &Face,
) {
    static_text_off(
        ui, r, text, align, vcenter, wrap_on, enabled, prefix, bg, f, 0.0,
    )
}

/// `static_text_f` scrolled `line_off` whole lines down: the first painted
/// line sits at the rect top, clipped to `r`. At 0.0 it is bit-identical
/// to `static_text_f`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn static_text_off(
    ui: &egui::Ui,
    r: Rect,
    text: &str,
    align: Align,
    vcenter: bool,
    wrap_on: bool,
    enabled: bool,
    prefix: bool,
    bg: Color32,
    f: &Face,
    line_off: f32,
) {
    let ctx = ui.ctx().clone();
    let p = ui.painter_at(r);
    let fg = if enabled { TEXT } else { TEXT_DIS };
    let ch = cell_f(&ctx, f);
    let lines = if wrap_on {
        wrap_f(&ctx, f, text, r.width(), prefix)
    } else {
        vec![text.to_string()]
    };
    let mut y = if vcenter && lines.len() == 1 {
        r.min.y + ((r.height() - ch) / 2.0).floor()
    } else {
        r.min.y
    };
    y -= line_off * ch;
    for l in lines {
        let tw = width_f(&ctx, f, &l, prefix);
        let x = match align {
            Align::Left => r.min.x,
            Align::Center => r.min.x + ((r.width() - tw) / 2.0).floor(),
            Align::Right => r.max.x - tw,
        };
        if enabled {
            line_f(&p, f, Pos2::new(x, y), &l, fg, bg, prefix);
        } else {
            // A disabled STATIC paints through DrawState(DSS_DISABLED).
            wintext::paint_aa(
                &p,
                f,
                Pos2::new(x, y),
                &l,
                fg,
                bg,
                wintext::Aa::Embossed(prefix.then(crate::theme::kb_cues)),
            );
        }
        y += ch;
        if y >= r.max.y {
            break;
        }
    }
}

/// BS_GROUPBOX.
pub fn group_box(ui: &egui::Ui, r: Rect, caption: &str, bg: Color32) {
    let ctx = ui.ctx().clone();
    let s = crate::theme::m(&ctx);
    let p = ui.painter().clone();
    let ch = cell(&ctx);
    let top = r.min.y + (ch / 2.0).floor();
    let bottom = r.max.y - (1.34 * s).round();
    let (x0, x1) = (r.min.x, r.max.x - 1.0);
    let cx = r.min.x + (6.0 * s).round();
    let gap = (1.34 * s).round();
    let tw = if caption.is_empty() {
        0.0
    } else {
        width(&ctx, caption, true)
    };
    if caption.is_empty() {
        win32m::hline(&p, x0, x1 + 1.0, top, GROUP_LINE);
    } else {
        win32m::hline(&p, x0, cx - gap, top, GROUP_LINE);
        win32m::hline(&p, cx + tw + gap, x1 + 1.0, top, GROUP_LINE);
    }
    win32m::hline(&p, x0, x1 + 1.0, bottom, GROUP_LINE);
    win32m::vline(&p, x0, top, bottom + 1.0, GROUP_LINE);
    win32m::vline(&p, x1, top, bottom + 1.0, GROUP_LINE);
    if !caption.is_empty() {
        line(
            &ui.painter_at(r),
            Pos2::new(cx, r.min.y),
            caption,
            TEXT,
            bg,
            true,
        );
    }
}

/// Push-button state from the response.
pub fn btn_state(resp: &egui::Response, enabled: bool) -> crate::theme::BtnState {
    use crate::theme::BtnState;
    if !enabled {
        BtnState::Disabled
    } else if resp.is_pointer_button_down_on() {
        BtnState::Pressed
    } else if resp.hovered() {
        BtnState::Hot
    } else {
        BtnState::Normal
    }
}

/// Keep all painted lines inside the caption box. A shortened caption keeps
/// its full text on hover and the control's original mnemonic.
pub(super) fn button_lines(
    ctx: &egui::Context,
    caption: &str,
    width_px: f32,
    rows: usize,
    multiline: bool,
) -> (Vec<String>, bool) {
    let mut lines = if multiline && rows > 1 {
        wrap(ctx, caption, width_px, true)
    } else {
        vec![caption.split_whitespace().collect::<Vec<_>>().join(" ")]
    };
    let mut truncated = lines.len() > rows;
    if truncated {
        let tail = lines.split_off(rows.saturating_sub(1)).join(" ");
        lines.push(tail);
    }
    for line in &mut lines {
        if width(ctx, line, true) > width_px {
            *line = wintext::ellipsize(ctx, &face(), &crate::winmenu::strip(line), width_px)
                .replace('&', "&&");
            truncated = true;
        }
    }
    (lines, truncated)
}

/// BS_PUSHBUTTON / BS_DEFPUSHBUTTON (multi-line captions wrap).
pub fn push_button(
    ui: &egui::Ui,
    r: Rect,
    caption: &str,
    state: crate::theme::BtnState,
    default: bool,
    bg: Color32,
) -> bool {
    let ctx = ui.ctx().clone();
    let p = ui.painter().clone();
    crate::theme::push_button_on(&p, r, state, default, bg);
    let fill = crate::theme::push_button_fill(state);
    let fg = if state == crate::theme::BtnState::Disabled {
        Color32::from_rgb(0xA0, 0xA0, 0xA0)
    } else {
        TEXT
    };
    let ch = cell(&ctx);
    let inner = r.shrink(2.0);
    let rows = (inner.height() / ch).floor().max(1.0) as usize;
    let (lines, truncated) = button_lines(&ctx, caption, inner.width(), rows, true);
    let block = ch * lines.len() as f32;
    let mut y = r.min.y + ((r.height() - block) / 2.0).floor();
    let tp = ui.painter_at(inner);
    for l in lines {
        let tw = width(&ctx, &l, true);
        let x = r.min.x + ((r.width() - tw) / 2.0).floor();
        line(&tp, Pos2::new(x, y), &l, fg, fill, true);
        y += ch;
    }
    truncated
}

/// White tick of a checked Win11 check box (alpha over the accent),
/// box-relative at 144 dpi.
const TICK: [(u8, u8, u8); 19] = [
    (13, 7, 48),
    (14, 7, 207),
    (12, 8, 48),
    (13, 8, 223),
    (14, 8, 48),
    (11, 9, 48),
    (12, 9, 223),
    (13, 9, 48),
    (5, 10, 207),
    (6, 10, 48),
    (10, 10, 48),
    (11, 10, 223),
    (12, 10, 48),
    (5, 11, 48),
    (6, 11, 223),
    (7, 11, 48),
    (9, 11, 48),
    (10, 11, 223),
    (11, 11, 48),
];
const TICK2: [(u8, u8, u8); 6] = [
    (6, 12, 48),
    (7, 12, 223),
    (8, 12, 95),
    (9, 12, 223),
    (10, 12, 48),
    (7, 13, 48),
];
const TICK3: [(u8, u8, u8); 2] = [(8, 13, 223), (9, 13, 48)];

/// Check-box glyph (20px at 144 dpi) at `b.min`.
pub fn check_glyph(p: &egui::Painter, b: Rect, checked: bool, enabled: bool, bg: Color32) {
    check_glyph_reveal(p, b, checked, enabled, bg, 1.0);
}

/// The glyph with the tick swept in left to right by `tick` (0..1 cue
/// phase); the accent square itself appears immediately.
fn check_glyph_reveal(p: &egui::Painter, b: Rect, checked: bool, enabled: bool, bg: Color32, tick: f32) {
    if checked {
        let acc = if enabled {
            ACCENT
        } else {
            Color32::from_rgb(0xA0, 0xA0, 0xA0)
        };
        rounded_solid(p, b, 4.0, bg, acc);
        let sc = b.width() / 20.0;
        for &(x, y, a) in TICK.iter().chain(TICK2.iter()).chain(TICK3.iter()) {
            let reveal = (tick * 10.0 - f32::from(x - 5)).clamp(0.0, 1.0);
            if reveal == 0.0 { continue; }
            let c = mix(acc, Color32::WHITE, a as f32 * reveal / 255.0);
            win32m::dot(
                p,
                b.min.x + (x as f32 * sc).round(),
                b.min.y + (y as f32 * sc).round(),
                c,
            );
        }
    } else {
        let (edge, fill) = if enabled {
            (
                Color32::from_rgb(0x62, 0x62, 0x62),
                Color32::from_rgb(0xF3, 0xF3, 0xF3),
            )
        } else {
            (
                Color32::from_rgb(0xC5, 0xC5, 0xC5),
                Color32::from_rgb(0xF5, 0xF5, 0xF5),
            )
        };
        rounded(p, b, 4.0, bg, edge, edge, edge, fill);
    }
}

/// Radio glyph (20px at 144 dpi) at `b.min`.
pub fn radio_glyph(p: &egui::Painter, b: Rect, checked: bool, enabled: bool, bg: Color32) {
    let c = b.center();
    let rad = b.width() / 2.0;
    let edge = if enabled {
        Color32::from_rgb(0x62, 0x62, 0x62)
    } else {
        Color32::from_rgb(0xC5, 0xC5, 0xC5)
    };
    if checked {
        let acc = if enabled {
            ACCENT
        } else {
            Color32::from_rgb(0xA0, 0xA0, 0xA0)
        };
        p.circle_filled(c, rad - 0.5, acc);
        p.circle_filled(c, rad * 0.4, Color32::WHITE);
    } else {
        p.circle_filled(c, rad - 0.5, Color32::from_rgb(0xF3, 0xF3, 0xF3));
        p.circle_stroke(c, rad - 1.0, egui::Stroke::new(1.0, edge));
    }
    let _ = bg;
}

/// Check box / radio with its label; returns the glyph rect.
pub fn check_like(
    ui: &egui::Ui,
    r: Rect,
    caption: &str,
    checked: bool,
    enabled: bool,
    radio: bool,
    multiline: bool,
    top_align: bool,
    bg: Color32,
    tick: f32,
) -> bool {
    let ctx = ui.ctx().clone();
    let s = crate::theme::m(&ctx);
    // The glyph shrinks to a narrower button (a 17px glyph-only box draws
    // a 17px square).
    let gsz = (13.34 * s)
        .round()
        .min(r.width().min(r.height()).floor())
        .max(1.0);
    let ch = cell(&ctx);
    let gy = if top_align {
        r.min.y + (r.height() - gsz).clamp(0.0, 1.0)
    } else {
        r.min.y + ((r.height() - gsz) / 2.0).floor()
    };
    let b = Rect::from_min_size(Pos2::new(r.min.x, gy), Vec2::splat(gsz));
    let p = ui.painter().clone();
    // The button erases its whole client rect (WM_CTLCOLORBTN), which is
    // how a check box over a group box's top edge hides it.
    win32m::fill(&p, r, bg);
    if radio {
        radio_glyph(&p, b, checked, enabled, bg);
    } else {
        check_glyph_reveal(&p, b, checked, enabled, bg, tick);
    }
    if caption.is_empty() {
        return false;
    }
    let tx = r.min.x + gsz + (2.67 * s).round();
    let avail = (r.max.x - tx).max(1.0);
    let rows = (r.height() / ch).floor().max(1.0) as usize;
    let (lines, truncated) = button_lines(&ctx, caption, avail, rows, multiline);
    let block = ch * lines.len() as f32;
    // DT_VCENTER centres a box 1px taller than the text cell.
    let mut y = if top_align {
        r.min.y
    } else {
        r.min.y + ((r.height() - block - 1.0) / 2.0).floor()
    };
    let fg = if enabled { TEXT } else { TEXT_DIS };
    let tp = ui.painter_at(r);
    for l in lines {
        line(&tp, Pos2::new(tx, y), &l, fg, bg, true);
        y += ch;
    }
    truncated
}

/// Edit frame (WS_EX_CLIENTEDGE under the Win11 theme).
pub fn edit_frame(p: &egui::Painter, r: Rect, focused: bool, enabled: bool, bg: Color32) {
    let border = if !enabled {
        Color32::from_gray(0xD4)
    } else if focused {
        Color32::from_rgb(0x00, 0x67, 0xC0)
    } else {
        Color32::from_gray(0x96)
    };
    let fill = if enabled { Color32::WHITE } else { FACE_BG };
    rounded(p, r, 2.0, bg, border, border, border, fill);
}

/// Symmetric text inset for boxed values, in device pixels.
pub(super) fn field_padding(ctx: &egui::Context) -> f32 {
    (4.0 * crate::theme::m(ctx)).round()
}

pub(super) fn centered_line_y(r: Rect, line_height: f32) -> f32 {
    r.min.y + ((r.height() - line_height) / 2.0).floor()
}

pub fn edit_text_origin(ctx: &egui::Context, r: Rect) -> Pos2 {
    Pos2::new(r.min.x + field_padding(ctx), centered_line_y(r, cell(ctx)))
}

/// SS_ETCHEDHORZ / SS_ETCHEDVERT / SS_ETCHEDFRAME: the classic etch, a
/// #A0A0A0 shadow line with a white highlight after it.
pub fn etched(p: &egui::Painter, r: Rect, kind: u8) {
    let sh = Color32::from_rgb(0xA0, 0xA0, 0xA0);
    let hi = Color32::WHITE;
    let (x0, y0, x1, y1) = (
        r.min.x.round(),
        r.min.y.round(),
        r.max.x.round(),
        r.max.y.round(),
    );
    match kind {
        0 => {
            win32m::hline(p, x0, x1, y0, sh);
            win32m::hline(p, x0, x1, y0 + 1.0, hi);
        }
        1 => {
            win32m::vline(p, x0, y0, y1, sh);
            win32m::vline(p, x0 + 1.0, y0, y1, hi);
        }
        _ => {
            win32m::hline(p, x0, x1 - 1.0, y0, sh);
            win32m::vline(p, x0, y0, y1 - 1.0, sh);
            win32m::hline(p, x0 + 1.0, x1 - 2.0, y0 + 1.0, hi);
            win32m::vline(p, x0 + 1.0, y0 + 1.0, y1 - 2.0, hi);
            win32m::hline(p, x0 + 1.0, x1, y1 - 2.0, sh);
            win32m::vline(p, x1 - 2.0, y0 + 1.0, y1 - 1.0, sh);
            win32m::hline(p, x0, x1, y1 - 1.0, hi);
            win32m::vline(p, x1 - 1.0, y0, y1, hi);
        }
    }
}

/// Closed CBS_DROPDOWNLIST face (button-like) with the chevron.
pub fn combo_face(p: &egui::Painter, r: Rect, enabled: bool, bg: Color32) {
    let (e, b, f) = if enabled {
        (
            Color32::from_rgb(0xD2, 0xD2, 0xD2),
            Color32::from_rgb(0xBC, 0xBC, 0xBC),
            Color32::from_rgb(0xFD, 0xFD, 0xFD),
        )
    } else {
        (
            Color32::from_rgb(0xE5, 0xE5, 0xE5),
            Color32::from_rgb(0xE5, 0xE5, 0xE5),
            Color32::from_rgb(0xF5, 0xF5, 0xF5),
        )
    };
    rounded(p, r, 2.5, bg, e, e, b, f);
    chevron(p, r, enabled, f);
}

/// The combo's 11x6 chevron, 19px in from the right edge.
pub fn chevron(p: &egui::Painter, r: Rect, enabled: bool, bg: Color32) {
    // Alpha rows of the live glyph (x relative to the glyph's left).
    const ROWS: [&[(u8, u8)]; 6] = [
        &[(0, 144), (1, 27), (9, 99), (10, 75)],
        &[(0, 58), (1, 166), (2, 27), (8, 102), (9, 143), (10, 8)],
        &[(1, 58), (2, 166), (3, 27), (7, 102), (8, 143), (9, 8)],
        &[(2, 58), (3, 166), (4, 27), (6, 102), (7, 143), (8, 8)],
        &[(3, 58), (4, 166), (5, 114), (6, 143), (7, 8)],
        &[(4, 58), (5, 130), (6, 8)],
    ];
    let fg = if enabled {
        Color32::BLACK
    } else {
        Color32::from_rgb(0xA0, 0xA0, 0xA0)
    };
    let scale = crate::theme::m(p.ctx()) / 1.5;
    let x0 = r.max.x - 19.0 * scale;
    let y0 = r.center().y - 3.0 * scale;
    for (row, pixels) in ROWS.iter().enumerate() {
        for &(col, alpha) in *pixels {
            let x = x0 + f32::from(col) * scale;
            let y = y0 + row as f32 * scale;
            let rect = Rect::from_min_max(
                Pos2::new(x.round(), y.round()),
                Pos2::new((x + scale).round(), (y + scale).round()),
            );
            win32m::fill(p, rect, mix(bg, fg, f32::from(alpha) / 255.0));
        }
    }
}

/// Win32 caret blink (GetCaretBlinkTime default).
const BLINK_MS: u128 = 530;

/// A single-line edit: egui's TextEdit handles input and the caret model
/// (painted invisible); text, selection and caret are drawn with GDI
/// metrics so the field looks like the Win32 EDIT. Returns (changed,
/// has_focus).
#[allow(clippy::too_many_arguments)]
pub fn gdi_edit(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: Rect,
    text: &mut String,
    enabled: bool,
    password: bool,
    want_focus: bool,
    bg_on: Color32,
) -> (bool, bool) {
    let origin = edit_text_origin(ui.ctx(), r);
    // EC_USEFONTINFO margins are symmetric: the formatting rect ends as far
    // in from the right as the text starts from the left.
    let fmt_right = r.max.x - (origin.x - r.min.x);
    gdi_edit_impl(
        ui,
        id,
        r,
        text,
        enabled,
        password,
        want_focus,
        Some(bg_on),
        origin,
        fmt_right,
        0,
    )
}

/// [`gdi_edit`] with ES_LEFT/ES_CENTER/ES_RIGHT alignment (`align` = the
/// style's low two bits); the formatting rect keeps symmetric margins.
#[allow(clippy::too_many_arguments)]
pub fn gdi_edit_at(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: Rect,
    text: &mut String,
    enabled: bool,
    password: bool,
    want_focus: bool,
    bg_on: Color32,
    align: u8,
) -> (bool, bool) {
    let origin = edit_text_origin(ui.ctx(), r);
    let fmt_right = r.max.x - (origin.x - r.min.x);
    gdi_edit_impl(
        ui,
        id,
        r,
        text,
        enabled,
        password,
        want_focus,
        Some(bg_on),
        origin,
        fmt_right,
        align,
    )
}

/// Text field inside an editable combo. The combo paints the frame.
pub fn gdi_edit_bare(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: Rect,
    text: &mut String,
    enabled: bool,
    want_focus: bool,
) -> (bool, bool) {
    let origin = edit_text_origin(ui.ctx(), r);
    gdi_edit_impl(
        ui,
        id,
        r,
        text,
        enabled,
        false,
        want_focus,
        None,
        origin,
        r.max.x - field_padding(ui.ctx()),
        0,
    )
}

#[allow(clippy::too_many_arguments)]
fn gdi_edit_impl(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: Rect,
    text: &mut String,
    enabled: bool,
    password: bool,
    want_focus: bool,
    frame_bg: Option<Color32>,
    origin: Pos2,
    fmt_right: f32,
    align: u8,
) -> (bool, bool) {
    let interactive = enabled && ui.is_enabled();
    let ctx = ui.ctx().clone();
    let ch = cell(&ctx);
    let fg = if enabled { TEXT } else { TEXT_DIS };
    let face_bg = if enabled { Color32::WHITE } else { FACE_BG };
    let te_rect = Rect::from_min_max(
        Pos2::new(origin.x, r.min.y),
        Pos2::new(fmt_right.max(origin.x), r.max.y),
    );
    let horizontal = match align {
        1 => egui::Align::Center,
        2 => egui::Align::Max,
        _ => egui::Align::Min,
    };
    let before = text.clone();
    let previous_cursor = (interactive
        && ui.input(|i| i.pointer.primary_down() || i.pointer.primary_released()))
    .then(|| {
        egui::TextEdit::load_state(&ctx, id)
            .unwrap_or_default()
            .cursor
    });
    let out = ui.scope_builder(egui::UiBuilder::new().max_rect(te_rect), |ui| {
        let v = ui.visuals_mut();
        v.selection.bg_fill = Color32::TRANSPARENT;
        v.selection.stroke = egui::Stroke::NONE;
        v.text_cursor.stroke = egui::Stroke::NONE;
        let mut te = egui::TextEdit::singleline(text)
            .id(id)
            .font(crate::theme::dlg_font())
            .text_color(Color32::TRANSPARENT)
            .align(egui::Align2([horizontal, egui::Align::Center]))
            .desired_width(te_rect.width())
            .min_size(te_rect.size())
            .margin(egui::Margin::ZERO)
            .frame(egui::Frame::NONE)
            .interactive(interactive);
        if password {
            te = te.password(true);
        }
        te.show(ui)
    });
    let edit = out.inner;
    let resp = &edit.response;
    // Restore a dialog's remembered field after window activation. Once the
    // user clicks or tabs into another control, that control owns the caret.
    if want_focus
        && interactive
        && ctx.memory(|m| m.focused().is_none())
        && !ctx.input(|i| {
            i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|pos| !r.contains(pos))
        })
    {
        resp.request_focus();
    }
    let focused = resp.has_focus();
    if let Some(bg_on) = frame_bg {
        edit_frame(ui.painter(), r, focused, enabled, bg_on);
    }
    // Text (password: Win11's bullets), selection, caret.
    let shown: String = if password {
        "\u{25CF}".repeat(text.chars().count())
    } else {
        text.clone()
    };
    let f = face();
    let (xs, total) = wintext::layout(&ctx, &f, &shown);
    let n = shown.chars().count();
    let xat = |i: usize| -> f32 {
        if i >= n {
            total
        } else {
            xs[i]
        }
    };
    let clip = ui.painter_at(Rect::from_min_max(
        Pos2::new(r.min.x + 2.0, r.min.y + 2.0),
        Pos2::new(r.max.x - 2.0, r.max.y - 2.0),
    ));
    let fmt_w = (fmt_right - origin.x).max(0.0);
    let first_id = id.with("ich_first");
    let mut first = ctx
        .memory(|m| m.data.get_temp::<usize>(first_id))
        .unwrap_or(0)
        .min(n);
    let aligned_offset = |first| {
        let slack = if first == 0 {
            (fmt_w - total).max(0.0)
        } else {
            0.0
        };
        match align & 3 {
            1 => (slack / 2.0).floor(),
            2 => slack,
            _ => 0.0,
        }
    };
    let mut state = edit.state;
    // Use the painted glyph positions and whole-character scroll offset for
    // pointer selection; the invisible editor uses its own font and offset.
    if let (Some(mut cursor), Some(pos)) = (previous_cursor, resp.interact_pointer_pos()) {
        let x = pos.x - origin.x - aligned_offset(first) + xat(first);
        let hit = (0..n)
            .find(|&i| x < (xat(i) + xat(i + 1)) * 0.5)
            .unwrap_or(n);
        if *text == before
            && cursor.pointer_interaction(
                ui,
                resp,
                egui::text::CCursor::new(hit),
                &edit.galley,
                ui.is_being_dragged(id),
            )
        {
            state.cursor = cursor;
            state.clone().store(&ctx, id);
        }
    }
    let range = state.cursor.char_range().filter(|_| focused);
    let (sel_a, sel_b, caret) = match range {
        Some(cr) => {
            let (p0, s0) = (cr.primary.index.0, cr.secondary.index.0);
            let (a, b) = (p0.min(s0), p0.max(s0));
            (a.min(n), b.min(n), Some(p0.min(n)))
        }
        None => (0, 0, None),
    };
    // Single-line EDIT painting (SLDrawText): the line scrolls by whole
    // characters to keep the caret inside the formatting rect, and only
    // characters that fit completely are drawn; a partly visible last
    // character is left out, not clipped.
    match caret {
        Some(ci) if ci < first => first = ci,
        Some(ci) => {
            while first < ci && xat(ci) - xat(first) > fmt_w {
                first += 1;
            }
        }
        // Preserve the viewport on blur, clamped if the text shrank or the
        // field widened.
        None => first = first.min(xs.partition_point(|&x| total - x > fmt_w)),
    }
    ctx.memory_mut(|m| m.data.insert_temp(first_id, first));
    let off = xat(first);
    let mut last = first;
    while last < n && xat(last + 1) - off <= fmt_w {
        last += 1;
    }
    // ES_CENTER / ES_RIGHT place a line that fits inside the formatting
    // rect; one that overflows scrolls like ES_LEFT.
    let shift = aligned_offset(first);
    let ox = origin.x - off + shift;
    let tx = origin.x + shift;
    let seg = |a: usize, b: usize| -> String { shown.chars().skip(a).take(b - a).collect() };
    let (sa, sb) = (sel_a.clamp(first, last), sel_b.clamp(first, last));
    if sb > sa {
        let sel_bg = Color32::from_rgb(0x00, 0x78, 0xD7);
        let x0 = ox + xat(sa);
        let x1 = ox + xat(sb);
        win32m::fill(
            &clip,
            Rect::from_min_max(Pos2::new(x0, origin.y), Pos2::new(x1, origin.y + ch)),
            sel_bg,
        );
        line(
            &clip,
            Pos2::new(tx, origin.y),
            &seg(first, sa),
            fg,
            face_bg,
            false,
        );
        line(
            &clip,
            Pos2::new(x0, origin.y),
            &seg(sa, sb),
            Color32::WHITE,
            sel_bg,
            false,
        );
        line(
            &clip,
            Pos2::new(x1, origin.y),
            &seg(sb, last),
            fg,
            face_bg,
            false,
        );
    } else {
        line(
            &clip,
            Pos2::new(tx, origin.y),
            &seg(first, last),
            fg,
            face_bg,
            false,
        );
    }
    if let Some(ci) = caret {
        let t = ctx.input(|i| i.time);
        let since = ctx
            .memory(|m| m.data.get_temp::<f64>(id.with("focus_t")))
            .unwrap_or(t);
        if !ctx.memory(|m| {
            m.data
                .get_temp::<bool>(id.with("had_focus"))
                .unwrap_or(false)
        }) {
            ctx.memory_mut(|m| m.data.insert_temp(id.with("focus_t"), t));
        }
        let phase = (((t - since) * 1000.0) as u128 / BLINK_MS).is_multiple_of(2);
        if phase {
            let x = (ox + xat(ci)).round();
            win32m::vline(&clip, x, origin.y, origin.y + ch, TEXT);
        }
        ctx.request_repaint_after(std::time::Duration::from_millis(BLINK_MS as u64 / 2));
    }
    ctx.memory_mut(|m| m.data.insert_temp(id.with("had_focus"), focused));
    (*text != before, focused)
}

/// Width reserved for the dropdown arrow, including its padding.
pub fn combo_arrow_width(ctx: &egui::Context) -> f32 {
    (16.0 * crate::theme::m(ctx)).round()
}

/// The closed height of a drop combo: the font's cell plus 8 px at
/// 144 dpi (27px for Tahoma -16).
pub fn combo_h() -> f32 {
    let px = crate::theme::dlg_font_px();
    (px * 1.1875).round() + (px / 2.0).round()
}

/// CBS_DROPDOWN frame: a white field with a uniform #8D8D8D r=2 frame and
/// the drop chevron.
pub fn combo_edit_frame(p: &egui::Painter, r: Rect, enabled: bool, bg: Color32) {
    let (e, f) = if enabled {
        (Color32::from_rgb(0x8D, 0x8D, 0x8D), Color32::WHITE)
    } else {
        (Color32::from_rgb(0xE5, 0xE5, 0xE5), FACE_BG)
    };
    rounded(p, r, 2.0, bg, e, e, e, f);
    chevron(p, r, enabled, f);
}
