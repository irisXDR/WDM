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

//! Main-window geometry and system metrics, reproduced from the Win32
//! shell (build_body/relayout plus what the common controls do with those
//! calls).
//!
//! The legacy client area starts *below* the menu bar (its menu lives in
//! the non-client area); egui draws the menu bar inside the viewport, so
//! every legacy client coordinate is offset by `menu_h`.
//!
//! Reference geometry at 144 dpi (client coords): toolbar 0,0 1020x87;
//! caption frame 0,87 308x33; tree 0,120 308x457; list 308,87 714x492
//! (set_size runs AdjustWindowRectEx, so the list is 2px wider/taller than
//! asked and its borders fall outside the client); status 0,570 1020x40
//! (font-driven height, docked to the bottom over tree and list).

use eframe::egui::{self, Pos2, Rect, Vec2};

use wdm::model::Settings;

/// A 96-dpi length at the shell's scale, rounded.
pub fn px(v: f32, s: f32) -> f32 {
    (v * s).round()
}

/// System metrics and font sizes. Queried from the OS on Windows (system
/// DPI: the legacy shell never rescales per monitor), derived from the
/// scale elsewhere.
#[derive(Clone, Copy, Debug)]
pub struct Sys {
    /// SM_CYMENU — the menu bar band, including its bottom line.
    pub menu_h: f32,
    /// lfMenuFont em (px).
    pub menu_em: i32,
    /// lfMessageFont em (px): toolbar labels, listview rows and header.
    pub msg_em: i32,
    /// CreateFont(0, .., "Segoe UI") em, nwg's global default: tree, status
    /// bar, caption label and its "x" button.
    pub default_em: i32,
    /// SM_CYHSCROLL / SM_CXVSCROLL.
    pub scroll: f32,
}

impl Sys {
    pub fn get(s: f32) -> Sys {
        #[cfg(windows)]
        if let Some(v) = os::query() {
            return v;
        }
        Sys {
            menu_h: (20.0 * s).round(),
            menu_em: (9.0 * 96.0 * s / 72.0).round() as i32,
            msg_em: (9.0 * 96.0 * s / 72.0).round() as i32,
            default_em: (10.0 * 96.0 * s / 72.0).round() as i32,
            scroll: (17.0 * s).round(),
        }
    }
}

#[cfg(windows)]
mod os {
    use super::Sys;
    use std::sync::OnceLock;

    pub(super) fn query() -> Option<Sys> {
        static V: OnceLock<Option<Sys>> = OnceLock::new();
        *V.get_or_init(|| unsafe { load() })
    }

    unsafe fn load() -> Option<Sys> {
        use winapi::um::wingdi::{
            CreateCompatibleDC, CreateFontW, DeleteDC, DeleteObject, GetTextMetricsW, SelectObject,
            TEXTMETRICW,
        };
        use winapi::um::winuser::{
            GetSystemMetrics, SystemParametersInfoW, NONCLIENTMETRICSW, SM_CYHSCROLL, SM_CYMENU,
            SPI_GETNONCLIENTMETRICS,
        };
        let mut ncm: NONCLIENTMETRICSW = std::mem::zeroed();
        ncm.cbSize = std::mem::size_of::<NONCLIENTMETRICSW>() as u32;
        if SystemParametersInfoW(
            SPI_GETNONCLIENTMETRICS,
            ncm.cbSize,
            &mut ncm as *mut _ as *mut _,
            0,
        ) == 0
        {
            return None;
        }
        // nwg's default font: Segoe UI at nHeight 0, where GDI picks the
        // default cell; its em is tmHeight - tmInternalLeading.
        let dc = CreateCompatibleDC(std::ptr::null_mut());
        let name: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
        let f = CreateFontW(0, 0, 0, 0, 400, 0, 0, 0, 1, 0, 0, 5, 2, name.as_ptr());
        let old = SelectObject(dc, f as *mut _);
        let mut tm: TEXTMETRICW = std::mem::zeroed();
        GetTextMetricsW(dc, &mut tm);
        SelectObject(dc, old);
        DeleteObject(f as *mut _);
        DeleteDC(dc);
        let default_em = (tm.tmHeight - tm.tmInternalLeading).max(8);
        Some(Sys {
            menu_h: GetSystemMetrics(SM_CYMENU) as f32,
            menu_em: ncm.lfMenuFont.lfHeight.abs().max(8),
            msg_em: ncm.lfMessageFont.lfHeight.abs().max(8),
            default_em,
            scroll: GetSystemMetrics(SM_CYHSCROLL) as f32,
        })
    }
}

/// Main-window constants in 96-dpi units.
pub const TB_H: f32 = 52.67;
pub const TB_H_SMALL: f32 = 36.0;
pub const CAP_H: f32 = 22.0;
pub const SB_H: f32 = 22.0;
pub const TREE_W: f32 = 205.0;

/// Every main-window rect, in egui screen coordinates.
#[derive(Clone, Copy, Debug)]
pub struct Geo {
    pub s: f32,
    pub sys: Sys,
    /// The whole viewport.
    pub view: Rect,
    /// Menu bar band (egui-drawn; legacy non-client).
    pub menu: Rect,
    /// The legacy client area (below the menu bar).
    pub client: Rect,
    pub tb: Rect,
    /// "Categories" caption frame (outer, including its WS_BORDER).
    pub cap: Option<Rect>,
    /// Tree control, outer rect (incl. WS_BORDER).
    pub tree: Option<Rect>,
    /// List control, outer rect (incl. its border).
    pub list: Rect,
    /// The Categories pane's 1px frame (the caption and borderless tree sit
    /// inside it).
    pub pane: Option<Rect>,
    pub status: Rect,
}

/// Lay the window out exactly like the Win32 `App::relayout`.
pub fn geo(ctx: &egui::Context, view: Rect, s: f32, st: &Settings) -> Geo {
    let sys = Sys::get(s);
    let menu_h = sys.menu_h;
    let menu = Rect::from_min_size(view.min, Vec2::new(view.width(), menu_h));
    let client = Rect::from_min_max(Pos2::new(view.min.x, view.min.y + menu_h), view.max);
    let (w, h) = (client.width(), client.height());
    let o = client.min;
    let at = |x: f32, y: f32, ww: f32, hh: f32| {
        Rect::from_min_size(Pos2::new(o.x + x, o.y + y), Vec2::new(ww, hh))
    };
    let tb_h = px(if st.toolbar_large { TB_H } else { TB_H_SMALL }, s);
    let cap_h = px(CAP_H, s);
    let sb_h = px(SB_H, s);
    let tree_w = px(TREE_W, s);
    // No status bar: the list runs to the bottom edge (the status rect
    // stays empty).
    let _ = (sb_h, ctx);
    let body_h = (h - tb_h).max(50.0);
    let status = at(0.0, h, w, 0.0);
    let tb = at(0.0, 0.0, w, tb_h);
    let _ = (cap_h, tree_w, body_h);
    let m = |v: f32| (v * s).round();
    let bottom = (h - m(3.34)).max(tb_h + 50.0);
    let pane_w = m(142.67).min((w * 0.40 - m(6.0)).max(m(50.0)));
    let list_l = if st.categories_visible {
        m(153.34) - (m(142.67) - pane_w)
    } else {
        m(6.0)
    };
    let list = at(
        list_l,
        tb_h + 1.0,
        (w - list_l - m(7.34)).max(50.0),
        (bottom - tb_h - 1.0).max(50.0),
    );
    if st.categories_visible {
        let pane = at(m(6.0), tb_h, pane_w, (bottom - tb_h).max(50.0));
        // Caption strip above the tree; the tree's white area is inset 2px
        // left, 5px right and 6px at the bottom.
        let cap = Rect::from_min_max(
            Pos2::new(pane.min.x + 1.0, pane.min.y + 1.0),
            Pos2::new(pane.max.x - 1.0, pane.min.y + m(18.0)),
        );
        let tree = Rect::from_min_max(
            Pos2::new(pane.min.x + m(1.34), pane.min.y + m(18.0)),
            Pos2::new(pane.max.x - m(3.34), pane.max.y - m(4.0)),
        );
        Geo {
            s,
            sys,
            view,
            menu,
            client,
            tb,
            cap: Some(cap),
            tree: Some(tree),
            list,
            pane: Some(pane),
            status,
        }
    } else {
        Geo {
            s,
            sys,
            view,
            menu,
            client,
            tb,
            cap: None,
            tree: None,
            list,
            pane: None,
            status,
        }
    }
}

/// Fill a pixel-aligned rect with an untessellated quad: no feather, no
/// thin-rect-to-line conversion (epaint draws a 1x1 rect as a degenerate
/// line that never shows).
pub fn fill(p: &egui::Painter, r: Rect, c: egui::Color32) {
    if r.width() <= 0.0 || r.height() <= 0.0 {
        return;
    }
    let mut m = egui::Mesh::default();
    m.add_colored_rect(r, c);
    p.add(egui::Shape::mesh(m));
}

/// `a` blended toward `b` by alpha `t` (0..=255).
fn mix(a: egui::Color32, b: egui::Color32, t: u8) -> egui::Color32 {
    let f = |x: u8, y: u8| ((x as u32 * (255 - t as u32) + y as u32 * t as u32 + 127) / 255) as u8;
    egui::Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

/// One device pixel.
pub fn dot(p: &egui::Painter, x: f32, y: f32, c: egui::Color32) {
    fill(p, Rect::from_min_size(Pos2::new(x, y), Vec2::splat(1.0)), c);
}

/// A 1px-tall line `[x0, x1)` at row `y`.
pub fn hline(p: &egui::Painter, x0: f32, x1: f32, y: f32, c: egui::Color32) {
    fill(
        p,
        Rect::from_min_max(Pos2::new(x0, y), Pos2::new(x1, y + 1.0)),
        c,
    );
}

/// A 1px-wide line `[y0, y1)` at column `x`.
pub fn vline(p: &egui::Painter, x: f32, y0: f32, y1: f32, c: egui::Color32) {
    fill(
        p,
        Rect::from_min_max(Pos2::new(x, y0), Pos2::new(x + 1.0, y1)),
        c,
    );
}

/// WS_BORDER: a 1px #646464 frame on the rect's outer pixels.
pub fn ws_border(p: &egui::Painter, r: Rect) {
    let c = BORDER;
    hline(p, r.min.x, r.max.x, r.min.y, c);
    hline(p, r.min.x, r.max.x, r.max.y - 1.0, c);
    vline(p, r.min.x, r.min.y, r.max.y, c);
    vline(p, r.max.x - 1.0, r.min.y, r.max.y, c);
}

/// WS_BORDER colour under the Win11 light theme.
pub const BORDER: egui::Color32 = egui::Color32::from_rgb(0x64, 0x64, 0x64);
/// The themed list-view border.
pub const LV_BORDER: egui::Color32 = egui::Color32::from_rgb(0x82, 0x87, 0x90);
/// The Categories pane frame (#DCDCDC).
pub const PANE_LINE: egui::Color32 = egui::Color32::from_rgb(0xDC, 0xDC, 0xDC);

/// A 1px rectangle outline in `c`.
pub fn outline(p: &egui::Painter, r: Rect, c: egui::Color32) {
    hline(p, r.min.x, r.max.x, r.min.y, c);
    hline(p, r.min.x, r.max.x, r.max.y - 1.0, c);
    vline(p, r.min.x, r.min.y, r.max.y, c);
    vline(p, r.max.x - 1.0, r.min.y, r.max.y, c);
}
/// COLOR_BTNFACE.
pub const FACE: egui::Color32 = egui::Color32::from_rgb(0xF0, 0xF0, 0xF0);
/// COLOR_WINDOWTEXT.
pub const TEXT: egui::Color32 = egui::Color32::BLACK;

/// Win11 thin scrollbar (comctl32 v6, not hovered) in its full
/// SM_CXVSCROLL/SM_CYHSCROLL rect `r`: a 1px window-colour line on the
/// content side, then the #F0F0F0 track, which still reserves both
/// arrow cells (`arrow` each), and a 5px #858585 pill thumb centred
/// across the track. `total`/`page`/`offset` are in scroll units (px
/// for a listview's horizontal bar, items for vertical ones).
pub fn scrollbar(
    p: &egui::Painter,
    r: Rect,
    horizontal: bool,
    arrow: f32,
    total: f32,
    page: f32,
    offset: f32,
) {
    scrollbar_ex(p, r, horizontal, arrow, total, page, offset, false);
}

/// Alpha rows of the Win11 disabled scroll arrow (up), 11x9 at 144 dpi,
/// x relative to the glyph's left.
const SB_ARROW_UP: [&[(u8, u8)]; 9] = [
    &[(4, 67), (5, 131), (6, 67)],
    &[(3, 81), (4, 255), (5, 255), (6, 255), (7, 81)],
    &[
        (2, 27),
        (3, 242),
        (4, 255),
        (5, 255),
        (6, 255),
        (7, 242),
        (8, 27),
    ],
    &[
        (1, 3),
        (2, 188),
        (3, 255),
        (4, 255),
        (5, 255),
        (6, 255),
        (7, 255),
        (8, 188),
        (9, 3),
    ],
    &[
        (1, 117),
        (2, 255),
        (3, 255),
        (4, 255),
        (5, 255),
        (6, 255),
        (7, 255),
        (8, 255),
        (9, 117),
    ],
    &[
        (0, 50),
        (1, 248),
        (2, 255),
        (3, 255),
        (4, 255),
        (5, 255),
        (6, 255),
        (7, 255),
        (8, 255),
        (9, 248),
        (10, 50),
    ],
    &[
        (0, 158),
        (1, 255),
        (2, 255),
        (3, 255),
        (4, 255),
        (5, 255),
        (6, 255),
        (7, 255),
        (8, 255),
        (9, 255),
        (10, 158),
    ],
    &[
        (0, 242),
        (1, 255),
        (2, 255),
        (3, 255),
        (4, 255),
        (5, 255),
        (6, 255),
        (7, 255),
        (8, 255),
        (9, 255),
        (10, 242),
    ],
    &[
        (0, 60),
        (1, 141),
        (2, 151),
        (3, 151),
        (4, 151),
        (5, 151),
        (6, 151),
        (7, 151),
        (8, 151),
        (9, 141),
        (10, 60),
    ],
];

/// The Win11 classic scrollbar as a WS_VSCROLL EDIT paints it: like
/// [`scrollbar`], but the pill is the thumb rect inset 1px at each end
/// (MulDiv-rounded length) and a bar with nothing to scroll shows the
/// two grey arrows.
#[allow(clippy::too_many_arguments)]
pub fn scrollbar_edit(p: &egui::Painter, r: Rect, arrow: f32, total: f32, page: f32, offset: f32) {
    scrollbar_ex(p, r, false, arrow, total, page, offset, true);
}

#[allow(clippy::too_many_arguments)]
fn scrollbar_ex(
    p: &egui::Painter,
    r: Rect,
    horizontal: bool,
    arrow: f32,
    total: f32,
    page: f32,
    offset: f32,
    edit: bool,
) {
    let (edge, r) = if horizontal {
        (
            Rect::from_min_max(r.min, Pos2::new(r.max.x, r.min.y + 1.0)),
            Rect::from_min_max(Pos2::new(r.min.x, r.min.y + 1.0), r.max),
        )
    } else {
        (
            Rect::from_min_max(r.min, Pos2::new(r.min.x + 1.0, r.max.y)),
            Rect::from_min_max(Pos2::new(r.min.x + 1.0, r.min.y), r.max),
        )
    };
    fill(p, edge, egui::Color32::WHITE);
    fill(p, r, FACE);
    if total <= page || total <= 0.0 {
        if edit && !horizontal {
            // Disabled: grey (#A4A4A4) arrows centred across the track,
            // 10px under the top / 8px over the bottom.
            let fg = egui::Color32::from_rgb(0xA4, 0xA4, 0xA4);
            let x0 = r.min.x + ((r.width() - 11.0) / 2.0).floor();
            let up = r.min.y + 10.0;
            let down = r.max.y - 8.0 - 9.0;
            for (j, row) in SB_ARROW_UP.iter().enumerate() {
                for &(i, a) in row.iter() {
                    let c = mix(FACE, fg, a);
                    dot(p, x0 + i as f32, up + j as f32, c);
                    dot(p, x0 + i as f32, down + (8 - j) as f32, c);
                }
            }
        }
        return;
    }
    // Thumb position/length come from `bar_geo` — the same math the
    // interactive half (`scroll::bar`) hit-tests, so what you drag is
    // exactly what you see. Axis coordinates are identical in the
    // original and edge-shrunk rects, so the geo's original-r thumb
    // maps 1:1 here. `thick` is the shrunk bar's cross size.
    let thick = if horizontal { r.height() } else { r.width() };
    let geo = bar_geo_full(r, horizontal, arrow, total, page, offset, edit);
    let len = if horizontal {
        geo.thumb.width()
    } else {
        geo.thumb.height()
    };
    let pos = if horizontal {
        geo.thumb.min.x - r.min.x
    } else {
        geo.thumb.min.y - r.min.y
    };
    let t = (thick * 5.0 / 26.0).round().max(2.0);
    let c0 = ((thick - t) / 2.0).floor();
    let (pos, len) = if edit {
        (pos + 1.0, len - 2.0)
    } else {
        (pos, len)
    };
    let thumb = if horizontal {
        Rect::from_min_size(Pos2::new(r.min.x + pos, r.min.y + c0), Vec2::new(len, t))
    } else {
        Rect::from_min_size(Pos2::new(r.min.x + c0, r.min.y + pos), Vec2::new(t, len))
    };
    p.rect_filled(thumb, t / 2.0, THUMB);
}

/// Hit-test geometry of a Win11 thin scrollbar, shared by the painter
/// and `scroll::bar`'s interactive half. Coordinates are absolute, in
/// the SAME rect `r` the caller passes to `scrollbar` (white edge
/// line included); the arrow cells reserve the first/last `arrow` px
/// along the axis. Returns `None` when the bar has nothing to scroll
/// (`total <= page`), exactly where the painter early-returns.
pub struct BarGeo {
    /// Up/left arrow cell, full bar thickness.
    pub first: Rect,
    /// Down/right arrow cell, full bar thickness.
    pub last: Rect,
    /// Track between the arrow cells, full bar thickness.
    pub track: Rect,
    /// Logical thumb (pos..pos+len BEFORE the edit-variant 1px inset
    /// and BEFORE the pill's cross-axis thinning), full bar thickness.
    pub thumb: Rect,
    /// Movable span of the thumb along the axis (area - len).
    pub span: f32,
}

/// Shared core: thumb length/position math in the coordinate system
/// of the rect passed in (shrunk or original — along the axis they
/// are identical because the white edge line eats cross-axis only).
fn bar_geo_full(
    r: Rect,
    horizontal: bool,
    arrow: f32,
    total: f32,
    page: f32,
    offset: f32,
    edit: bool,
) -> BarGeo {
    let s_len = if horizontal { r.width() } else { r.height() };
    let thick = if horizontal { r.height() } else { r.width() };
    let area = (s_len - 2.0 * arrow).max(0.0);
    let min_thumb = (thick * 0.6).round();
    // The pill's anti-aliased caps reach one px past the logical thumb
    // (321px painted for a 319.7px thumb on the live shell).
    // (356px for the 355.6px thumb of a vertical tree bar).
    let exact = area * page / total;
    let len = if edit {
        exact.round()
    } else if horizontal {
        exact.round() + 1.0
    } else {
        exact.ceil()
    }
    .max(min_thumb)
    .min(area);
    let range = (total - page).max(1.0);
    let pos = arrow + ((area - len) * (offset / range).clamp(0.0, 1.0)).round();
    let (first, last, track, thumb) = if horizontal {
        (
            Rect::from_min_max(r.min, Pos2::new(r.min.x + arrow, r.max.y)),
            Rect::from_min_max(Pos2::new(r.max.x - arrow, r.min.y), r.max),
            Rect::from_min_max(
                Pos2::new(r.min.x + arrow, r.min.y),
                Pos2::new(r.max.x - arrow, r.max.y),
            ),
            Rect::from_min_max(
                Pos2::new(r.min.x + pos, r.min.y),
                Pos2::new(r.min.x + pos + len, r.max.y),
            ),
        )
    } else {
        (
            Rect::from_min_max(r.min, Pos2::new(r.max.x, r.min.y + arrow)),
            Rect::from_min_max(Pos2::new(r.min.x, r.max.y - arrow), r.max),
            Rect::from_min_max(
                Pos2::new(r.min.x, r.min.y + arrow),
                Pos2::new(r.max.x, r.max.y - arrow),
            ),
            Rect::from_min_max(
                Pos2::new(r.min.x, r.min.y + pos),
                Pos2::new(r.max.x, r.min.y + pos + len),
            ),
        )
    };
    BarGeo {
        first,
        last,
        track,
        thumb,
        span: area - len,
    }
}

/// `bar_geo` in the caller-facing original-rect coordinate system —
/// see the struct docs. `thick` for the min-thumb is the bar's cross
/// size less the 1px edge line (the painter shrinks before measuring).
pub fn bar_geo(
    r: Rect,
    horizontal: bool,
    arrow: f32,
    total: f32,
    page: f32,
    offset: f32,
    edit: bool,
) -> Option<BarGeo> {
    if total <= page || total <= 0.0 {
        return None;
    }
    // The painter measures `thick` off the edge-shrunk rect; reproducing
    // it here keeps hit geometry pixel-aligned with the painted pill.
    let shrunk = if horizontal {
        Rect::from_min_max(Pos2::new(r.min.x, r.min.y + 1.0), r.max)
    } else {
        Rect::from_min_max(Pos2::new(r.min.x + 1.0, r.min.y), r.max)
    };
    let g = bar_geo_full(shrunk, horizontal, arrow, total, page, offset, edit);
    // Re-express in the original rect's cross axis (full thickness),
    // keeping the axis coordinates (identical pre/post shrink).
    let re = |a: Rect| {
        if horizontal {
            Rect::from_min_max(Pos2::new(a.min.x, r.min.y), Pos2::new(a.max.x, r.max.y))
        } else {
            Rect::from_min_max(Pos2::new(r.min.x, a.min.y), Pos2::new(r.max.x, a.max.y))
        }
    };
    Some(BarGeo {
        first: re(g.first),
        last: re(g.last),
        track: re(g.track),
        thumb: re(g.thumb),
        span: g.span,
    })
}

pub const THUMB: egui::Color32 = egui::Color32::from_rgb(0x85, 0x85, 0x85);
