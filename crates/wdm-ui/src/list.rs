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

//! Download table rendering, column layout, and selection.

use wdm::appcore::{AppCore, FileKind};
use wdm::model::Settings;

use crate::cmd::{self, Accel, Cmd};

use crate::shell::ShellState;
use crate::theme;
use crate::win32m::Geo;
use crate::wintext::{self, Face};
use eframe::egui::{self, Color32};

/// The 12 ListView headers.
pub const COLUMNS: &[&str] = &[
    "File Name",
    "Q",
    "Size",
    "Status",
    "Time left",
    "Transfer rate",
    "Last Try Date",
    "Description",
    "Date Added",
    "Save To",
    "Referer",
    "Parent web page",
];

/// Default widths in pixels at 144 dpi.
pub const DEFAULT_COLW: &[i32] = &[225, 30, 113, 98, 113, 143, 98, 300, 120, 160, 140, 140];
pub const SHOW_COLS: usize = 12;

/// File icons; FileKind::index() maps onto this list.
pub const FILE_ICONS: &[egui::ImageSource<'static>] = &[
    egui::include_image!("../../../res/icons/f_gen.png"),
    egui::include_image!("../../../res/icons/f_doc.png"),
    egui::include_image!("../../../res/icons/f_zip.png"),
    egui::include_image!("../../../res/icons/f_prog.png"),
    egui::include_image!("../../../res/icons/f_music.png"),
    egui::include_image!("../../../res/icons/f_video.png"),
    egui::include_image!("../../../res/icons/f_img.png"),
    egui::include_image!("../../../res/icons/f_q.png"),
    egui::include_image!("../../../res/icons/f_done.png"),
];

/// Stored display order padded and normalized to exactly `n` positions
/// (position -> column index).
pub fn norm_col_order(stored: &[i32], n: usize) -> Vec<i32> {
    let mut used = vec![false; n];
    let mut out: Vec<i32> = Vec::with_capacity(n);
    for &c in stored {
        if c >= 0 && (c as usize) < n && !used[c as usize] {
            used[c as usize] = true;
            out.push(c);
        }
    }
    for (i, seen) in used.iter().enumerate() {
        if !seen {
            out.push(i as i32);
        }
    }
    out
}

/// Golden serialization: `name | width | vis | fmt` per column.
pub fn serialize(st: &Settings) -> String {
    let mut s = String::from("# name | default width | default visibility | alignment\n");
    for (i, name) in COLUMNS.iter().enumerate().take(SHOW_COLS) {
        s.push_str(&format!(
            "{} | {} | {} | left\n",
            name,
            DEFAULT_COLW[i],
            st.col_vis(i) as u8,
        ));
    }
    s
}

/// Display-order columns with their live pixel widths; hidden columns
/// are skipped. Widths are raw device px, used unscaled.
pub fn col_layout(st: &Settings) -> Vec<(usize, f32)> {
    norm_col_order(&st.col_order, SHOW_COLS)
        .iter()
        .filter_map(|&c| {
            let c = c as usize;
            if st.col_vis(c) {
                let w = st
                    .col_widths
                    .get(c)
                    .copied()
                    .unwrap_or(DEFAULT_COLW[c] as u32) as f32;
                Some((c, w.max(0.0)))
            } else {
                None
            }
        })
        .collect()
}

/// SysListView32 report-mode metrics at 144 dpi: header 31px (-18px
/// message font cell 25 + 6), rows 29px (24px image / 25px cell + 4)
/// with the #F0F0F0 grid line on each row's last pixel, item image at
/// +4/+2, item text at +30, sub-item text inset 6px.
struct Lv {
    hdr_h: f32,
    row_h: f32,
    icon: f32,
    cell: f32,
    icon_x: f32,
    text_x0: f32,
    margin: f32,
}

fn lv(ctx: &egui::Context, g: &Geo, face: &Face) -> Lv {
    let s = g.s;
    let cell = wintext::height(ctx, face);
    // 16px file icons at every DPI.
    let icon = 16.0;
    Lv {
        hdr_h: cell + (4.0 * s).round(),
        row_h: cell.max(icon) + (2.67 * s).round(),
        icon,
        cell,
        icon_x: (2.67 * s).round(),
        text_x0: (2.67 * s).round() + icon + (1.34 * s).round(),
        margin: (4.0 * s).round(),
    }
}

/// The list face: the "Choose Font" pick, else the system message font
/// (-18px Segoe UI at 144 dpi, never nwg's default).
fn list_face(g: &Geo, st: &Settings) -> Face {
    if !st.font_name.is_empty() && theme::ui_font_installed() {
        crate::tree::tree_face(g, st)
    } else {
        crate::tree::chrome_face(g)
    }
}

/// Row gridlines and header dividers.
const GRID: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0);
const HDR_SEP: Color32 = Color32::from_rgb(0xE5, 0xE5, 0xE5);
const HDR_HOT: Color32 = Color32::from_rgb(0xD9, 0xEB, 0xF9);
const HDR_DOWN: Color32 = Color32::from_rgb(0xBC, 0xDC, 0xF4);
const SEL_FOCUS: Color32 = Color32::from_rgb(0x00, 0x78, 0xD7);

/// The dotted focus rectangle: pixels where `(x + y)` relative to
/// `origin` is even get `base` inverted, the others keep `base` or `off`
/// where the control paints them.
pub fn focus_ring(
    p: &egui::Painter,
    r: egui::Rect,
    origin: egui::Pos2,
    base: Color32,
    off: Option<Color32>,
) {
    let inv = Color32::from_rgb(255 - base.r(), 255 - base.g(), 255 - base.b());
    let (x0, y0, x1, y1) = (r.min.x, r.min.y, r.max.x - 1.0, r.max.y - 1.0);
    let put = |x: f32, y: f32| {
        let on = ((x - origin.x) as i64 + (y - origin.y) as i64).rem_euclid(2) == 0;
        if on {
            crate::win32m::dot(p, x, y, inv);
        } else if let Some(c) = off {
            crate::win32m::dot(p, x, y, c);
        }
    };
    let mut x = x0;
    while x <= x1 {
        put(x, y0);
        put(x, y1);
        x += 1.0;
    }
    let mut y = y0 + 1.0;
    while y < y1 {
        put(x0, y);
        put(x1, y);
        y += 1.0;
    }
}

/// Draw the list control into `g.list`.
pub fn draw(ui: &mut egui::Ui, g: &Geo, sh: &mut ShellState, core: &mut AppCore) {
    let ctx = ui.ctx().clone();
    let face = list_face(g, &core.settings);
    // The header draws in the main form's Tahoma 8.
    let hface = crate::tree::chrome_face(g);
    let mut l = lv(&ctx, g, &face);
    // The header adds 7px at 144 dpi above the Tahoma line height.
    l.hdr_h = wintext::height(&ctx, &hface) + (4.67 * g.s).round();
    let outer = g.list;
    let p0 = ui.painter_at(g.client);
    let client = outer.shrink(1.0);
    p0.rect_filled(client, 0.0, Color32::WHITE);
    crate::win32m::outline(&p0, outer, crate::win32m::LV_BORDER);

    let cols = col_layout(&core.settings);
    let total_w: f32 = cols.iter().map(|(_, w)| w).sum();
    let items = core.visible_items(sh.sel);
    let rows: Vec<u64> = items.iter().map(|i| i.id).collect();
    // Commands act on the selection, so it never holds downloads this
    // view hides — after switching categories, Delete used to remove the
    // rows selected in the previous view.
    if sh.sel_ids.iter().any(|id| !rows.contains(id)) {
        let vis: std::collections::HashSet<u64> = rows.iter().copied().collect();
        sh.sel_ids.retain(|id| vis.contains(id));
    }
    let texts: Vec<(Vec<String>, usize)> = items
        .iter()
        .map(|it| {
            let mut cells = core.row_texts(it);
            if core.settings.desktop_language != wdm::model::DesktopLanguage::English {
                cells[3] =
                    crate::language::text(core.settings.desktop_language, &cells[3]).to_owned();
            }
            (cells, FileKind::of(it).index())
        })
        .collect();

    // Scrollbars: horizontal when the columns overflow the client,
    // vertical when the rows do (each shrinks the other's room).
    let sb = g.sys.scroll;
    let rows_h = |hs: bool| client.height() - l.hdr_h - if hs { sb } else { 0.0 };
    let mut need_h = total_w > client.width();
    let mut need_v = rows.len() as f32 * l.row_h > rows_h(need_h);
    if need_v && !need_h {
        need_h = total_w > client.width() - sb;
    }
    if need_h && !need_v {
        need_v = rows.len() as f32 * l.row_h > rows_h(true);
    }
    let view_w = client.width() - if need_v { sb } else { 0.0 };
    let view = egui::Rect::from_min_size(
        egui::pos2(client.min.x, client.min.y + l.hdr_h),
        egui::vec2(view_w, rows_h(need_h)),
    );
    // Page by complete rows, including each row's grid line.
    let per_page = (view.height() / l.row_h).floor().max(1.0) as usize;
    let max_top = rows.len().saturating_sub(per_page);
    let max_x = (total_w - view_w).max(0.0);

    // Wheel / scroll requests — position + layer hit-testing, never
    // widget hover (a hover-only widget loses the hover search to the
    // rows' click widgets registered after it, so it is never true).
    let w = crate::scroll::wheel(&ctx, ui.layer_id(), outer, l.row_h, per_page as f32);
    if w.rows != 0.0 {
        let n = crate::scroll::take_whole(&mut sh.list_wheel_rem, w.rows);
        if n != 0 {
            let want = sh.list_top as i64 + n as i64;
            let got = want.clamp(0, max_top as i64);
            if got != want {
                // The clamp stopped the movement: drop the fraction,
                // or it would store up and jump back later.
                sh.list_wheel_rem = 0.0;
            }
            sh.list_top = got as usize;
        }
    }
    if w.px != 0.0 {
        sh.list_scroll_x = (sh.list_scroll_x + w.px).clamp(0.0, max_x);
    }

    // Interactive scrollbars — hit-tested BEFORE the rows lay out so
    // the new offset applies this frame (no one-frame thumb lag); the
    // paint below uses the updated values, so idle pixels never change.
    let hbar =
        egui::Rect::from_min_size(egui::pos2(client.min.x, view.max.y), egui::vec2(view_w, sb));
    let vbar = egui::Rect::from_min_size(
        egui::pos2(view.max.x, client.min.y),
        egui::vec2(sb, view.max.y - client.min.y),
    );
    if need_v {
        if let Some(t) = crate::scroll::bar(
            ui,
            ui.scope_id().with("lv_vbar"),
            vbar,
            false,
            sb,
            rows.len() as f32,
            per_page as f32,
            sh.list_top as f32,
            1.0,
            true,
            false,
        ) {
            sh.list_top = t as usize;
        }
    }
    if need_h {
        if let Some(x) = crate::scroll::bar(
            ui,
            ui.scope_id().with("lv_hbar"),
            hbar,
            true,
            sb,
            total_w,
            view_w,
            sh.list_scroll_x,
            8.0 * g.s,
            false,
            false,
        ) {
            sh.list_scroll_x = x;
        }
    }
    // refresh_list's viewport rules (app.rs): the first tick opens on
    // the newest rows; ordered by addition, new rows reveal the newest
    // end; a view switch lands on the newest of that view (row 0 under
    // a column sort); a same-view rebuild keeps the user's place.
    let n = rows.len();
    let ensure = |top: &mut usize, r: usize| {
        if r < *top {
            *top = r;
        } else if r >= *top + per_page {
            *top = r + 1 - per_page;
        }
    };
    let by_addition = core.settings.sort_col == usize::MAX;
    let newest = if core.settings.sort_asc {
        n.saturating_sub(1)
    } else {
        0
    };
    let sel_changed = sh.list_prev_sel.replace(sh.sel) != Some(sh.sel);
    if n > 0 && sh.list_scroll_end_once {
        sh.list_scroll_end_once = false;
        ensure(&mut sh.list_top, n - 1);
    } else if n > 0 && n > sh.list_prev_rows && by_addition {
        ensure(&mut sh.list_top, newest);
    } else if n > 0 && sel_changed {
        let r = if by_addition { newest } else { 0 };
        ensure(&mut sh.list_top, r);
    }
    sh.list_prev_rows = n;
    if let Some(id) = sh.scroll_to.take() {
        if let Some(i) = rows.iter().position(|r| *r == id) {
            if i < sh.list_top {
                sh.list_top = i;
            } else if i >= sh.list_top + per_page {
                sh.list_top = i + 1 - per_page;
            }
        }
    }
    sh.list_top = sh.list_top.min(max_top);
    sh.list_scroll_x = sh.list_scroll_x.clamp(0.0, max_x);
    let ox = client.min.x - sh.list_scroll_x;

    // ---- header -------------------------------------------------------
    let hdr = egui::Rect::from_min_size(client.min, egui::vec2(client.width(), l.hdr_h));
    let hp = ui.painter_at(hdr.intersect(g.client));
    let mut x = ox;
    let pointer = ctx.input(|i| i.pointer.hover_pos());
    let down = ctx.input(|i| i.pointer.primary_down());
    for &(c, w) in &cols {
        let r = egui::Rect::from_min_size(egui::pos2(x, hdr.min.y), egui::vec2(w, l.hdr_h));
        let vis = r.intersect(hdr);
        if vis.width() > 0.0 {
            // Divider grab zone (both sides of the line) takes priority.
            let grip = egui::Rect::from_min_max(
                egui::pos2(r.max.x - (4.0 * g.s).round(), r.min.y),
                egui::pos2(r.max.x + (4.0 * g.s).round(), r.max.y),
            );
            let gresp = ui.interact(
                grip.intersect(hdr),
                ui.scope_id().with(("hdr_grip", c)),
                egui::Sense::drag(),
            );
            if gresp.hovered() || gresp.dragged() {
                ctx.set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
            }
            if gresp.drag_started() {
                if let Some(pp) = pointer {
                    sh.col_drag = Some((c, w, pp.x));
                }
            }
            let resp = ui.interact(
                vis.intersect(egui::Rect::from_min_max(
                    egui::pos2(vis.min.x, vis.min.y),
                    egui::pos2(grip.min.x.max(vis.min.x), vis.max.y),
                )),
                ui.scope_id().with(("hdr", c)),
                egui::Sense::click_and_drag(),
            );
            let hbg = if resp.is_pointer_button_down_on() {
                HDR_DOWN
            } else if resp.hovered() && !down {
                HDR_HOT
            } else {
                Color32::WHITE
            };
            if hbg != Color32::WHITE {
                hp.rect_filled(r, 0.0, hbg);
            }
            crate::win32m::vline(&hp, r.max.x - 1.0, r.min.y, r.max.y, HDR_SEP);
            let label = crate::language::text(core.settings.desktop_language, COLUMNS[c]);
            let shown = wintext::ellipsize(&ctx, &hface, label, w - 2.0 * l.margin);
            let tx = r.min.x + l.margin;
            let cell = wintext::height(&ctx, &hface);
            wintext::paint_on(
                &ui.painter_at(
                    egui::Rect::from_min_max(r.min, egui::pos2(r.max.x - 1.0, r.max.y))
                        .intersect(hdr),
                ),
                &hface,
                egui::pos2(tx, r.min.y + ((l.hdr_h - cell) / 2.0).floor()),
                &shown,
                crate::win32m::TEXT,
                hbg,
            );
            if resp.drag_stopped() {
                if let Some(p) = pointer.filter(|p| hdr.contains(*p)) {
                    let mut left = ox;
                    let target = cols.iter().find(|(_, width)| {
                        let contains = (left..left + *width).contains(&p.x);
                        left += *width;
                        contains
                    });
                    if let Some(&(dest, _)) = target.filter(|(dest, _)| *dest != c) {
                        let mut order = norm_col_order(&core.settings.col_order, SHOW_COLS);
                        let from = order.iter().position(|&i| i == c as i32).unwrap();
                        let to = order.iter().position(|&i| i == dest as i32).unwrap();
                        order.remove(from);
                        order.insert(to, c as i32);
                        core.settings.col_order = order;
                        core.save_state();
                    }
                }
            }
            if resp.clicked() {
                core.sort_by(c);
            }
            if resp.secondary_clicked() {
                sh.ctx_open = ctx.input(|i| i.pointer.interact_pos());
                sh.ctx_state = Default::default();
                sh.ctx_kind = crate::menus::CtxKind::Header;
            }
        }
        x += w;
    }
    // Live column resize (HDN_TRACK) — the width persists like
    // note_col_widths does after the drag.
    if let Some((c, w0, x0)) = sh.col_drag {
        if let Some(pp) = pointer {
            let nw = (w0 + pp.x - x0).max(0.0).round() as u32;
            let st = &mut core.settings;
            while st.col_widths.len() <= c {
                let k = st.col_widths.len();
                st.col_widths.push(DEFAULT_COLW[k] as u32);
            }
            st.col_widths[c] = nw;
        }
        if !down {
            sh.col_drag = None;
            core.save_state();
        }
    }

    // ---- rows ---------------------------------------------------------
    let rp = ui.painter_at(view.intersect(g.client));
    let focused = !sh.tree_focused;
    let (sel_bg, sel_fg) = if focused {
        (SEL_FOCUS, Color32::WHITE)
    } else {
        (crate::win32m::FACE, crate::win32m::TEXT)
    };
    let mut dbl = false;
    let mut row_menu = false;
    let end = (sh.list_top + per_page + 1).min(rows.len());
    // Registered before the rows so a row's own response wins where
    // they overlap; only the empty area below the rows lands here.
    let body = ui.interact(view, ui.scope_id().with("lv_body"), egui::Sense::click());
    for row in sh.list_top..end {
        let id = rows[row];
        let (cells, icon) = &texts[row];
        let top = view.min.y + (row - sh.list_top) as f32 * l.row_h;
        let rr = egui::Rect::from_min_size(
            egui::pos2(ox, top),
            egui::vec2(total_w.max(view_w), l.row_h),
        );
        let selected = sh.sel_ids.contains(&id);
        if selected {
            let selection = egui::Rect::from_min_max(
                rr.min,
                egui::pos2(rr.min.x + total_w, rr.min.y + l.row_h - 1.0),
            );
            crate::win32m::fill(&rp, selection, sel_bg);
        }
        let fg = if selected {
            sel_fg
        } else {
            crate::win32m::TEXT
        };
        let bg = if selected { sel_bg } else { Color32::WHITE };
        let ty = top + ((l.row_h - l.cell) / 2.0).floor();
        let mut cx = ox;
        for &(c, w) in &cols {
            let cr = egui::Rect::from_min_size(egui::pos2(cx, top), egui::vec2(w, l.row_h));
            if cr.max.x >= view.min.x && cr.min.x <= view.max.x {
                // Text bitmaps carry their background: keep them off
                // the grid lines (row's last px, next column's first).
                // Column 0's text bitmap must stay off the image column
                // (the selection highlight starts after it).
                let gx0 = if cx > ox {
                    cr.min.x + 1.0
                } else if c == 0 {
                    cr.min.x + l.icon_x + l.icon
                } else {
                    cr.min.x
                };
                let cp = ui.painter_at(
                    egui::Rect::from_min_max(
                        egui::pos2(gx0, cr.min.y),
                        egui::pos2(cr.max.x, cr.max.y - 1.0),
                    )
                    .intersect(view),
                );
                let has_icon = c == 0 || (c == 1 && cells[c] == "Q");
                if has_icon {
                    let src = if c == 0 {
                        FILE_ICONS.get(*icon)
                    } else {
                        FILE_ICONS.get(7)
                    };
                    // The item label runs to 2px short of the column
                    // edge (sub-items keep 6px each side). Text first:
                    // its bitmap's overhang pad must not cover the icon.
                    let avail = w - l.text_x0 - (1.34 * g.s).round();
                    let shown = wintext::ellipsize(&ctx, &face, &cells[c], avail);
                    wintext::paint_on(
                        &cp,
                        &face,
                        egui::pos2(cr.min.x + l.text_x0, ty),
                        &shown,
                        fg,
                        bg,
                    );
                    if let Some(src) = src {
                        // ILD_SELECTED (50% highlight) on a focused
                        // selection, ILD_BLEND25 on an unfocused one.
                        let mode = match (selected, focused) {
                            (true, true) => crate::icons::Mode::Blend([0x00, 0x78, 0xD7], 50),
                            (true, false) => crate::icons::Mode::Blend([0x00, 0x78, 0xD7], 25),
                            _ => crate::icons::Mode::Normal,
                        };
                        crate::icons::paint_mode(
                            &ui.painter_at(cr.intersect(view)),
                            src,
                            egui::pos2(
                                cr.min.x + l.icon_x,
                                top + ((l.row_h - l.icon) / 2.0).floor(),
                            ),
                            l.icon as u32,
                            mode,
                        );
                    }
                } else {
                    let shown = wintext::ellipsize(&ctx, &face, &cells[c], w - 2.0 * l.margin);
                    let tx = cr.min.x + l.margin;
                    wintext::paint_on(&cp, &face, egui::pos2(tx, ty), &shown, fg, bg);
                }
            }
            cx += w;
        }
        let hit = rr.intersect(view);
        if hit.height() <= 0.0 || hit.width() <= 0.0 {
            continue;
        }
        let resp = ui.interact(hit, ui.scope_id().with(("lvrow", id)), egui::Sense::click());
        if resp.double_clicked() {
            dbl = true;
        }
        if resp.clicked() {
            sh.tree_focused = false;
            sh.list_focus = Some(id);
            let m = ctx.input(|i| i.modifiers);
            apply_click(sh, &rows, row, id, m);
        }
        if resp.secondary_clicked() && !sh.sel_ids.contains(&id) {
            // Win32: right-click on an unselected row selects it.
            sh.sel_ids = vec![id];
            sh.anchor = Some(id);
            sh.tree_focused = false;
        }
        if resp.secondary_clicked() {
            // TrackPopupMenu at the cursor (top-left aligned).
            sh.ctx_open = ctx.input(|i| i.pointer.interact_pos());
            sh.ctx_state = Default::default();
            sh.ctx_kind = crate::menus::CtxKind::List;
            row_menu = true;
        }
        #[cfg(debug_assertions)]
        if row == 0 && std::env::var_os("WDM_DEV_CTX_MENU").is_some() {
            // Dev-only capture hook (no real pointer on a locked
            // desktop): open at the row once.
            static ONCE: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);
            if !ONCE.swap(true, std::sync::atomic::Ordering::Relaxed) {
                sh.ctx_open = Some(hit.center());
            }
        }
    }
    // DrawFocusRect on the focused item while the list has focus: every
    // other pixel inverted, the pattern aligned to the top-level client.
    if focused {
        if let Some(fi) = sh
            .list_focus
            .and_then(|f| rows.iter().position(|r| *r == f))
        {
            if fi >= sh.list_top && fi < end {
                let top = view.min.y + (fi - sh.list_top) as f32 * l.row_h;
                // The rect spans the grid row too; the grid then paints
                // over its bottom edge (as on the live control).
                let fr = egui::Rect::from_min_max(
                    egui::pos2(ox + l.icon_x + l.icon, top),
                    egui::pos2(ox + total_w, top + l.row_h),
                );
                let base = if sh.sel_ids.contains(&rows[fi]) {
                    sel_bg
                } else {
                    Color32::WHITE
                };
                focus_ring(&rp, fr, g.client.min, base, None);
            }
        }
    }
    // Grid: horizontal line on each row's last pixel, through the empty
    // space too; vertical lines at each column's right edge — painted
    // over the selection like the listview does.
    let mut gy = view.min.y + l.row_h - 1.0;
    while gy < view.max.y {
        crate::win32m::hline(&rp, view.min.x, view.max.x, gy, GRID);
        gy += l.row_h;
    }
    let mut gx = ox;
    for &(_, w) in &cols {
        gx += w;
        crate::win32m::vline(&rp, gx, view.min.y, view.max.y, GRID);
    }
    if dbl {
        // Double-click: a finished file follows List > "On Double
        // click" (Open / Properties); others resume.
        if let Some(&id) = sh.sel_ids.first() {
            let c = match core.dbl_click_action(id) {
                wdm::appcore::DblClick::Open => Some(Cmd::CtxOpen),
                wdm::appcore::DblClick::Properties => Some(Cmd::CtxProps),
                wdm::appcore::DblClick::Resume => Some(Cmd::CtxDownload),
                wdm::appcore::DblClick::Nothing => None,
            };
            if let Some(c) = c {
                cmd::dispatch(sh, core, c);
            }
        }
    }
    // Right-click below the rows: the list menu with nothing selected.
    if !row_menu
        && body.secondary_clicked() {
            sh.sel_ids.clear();
            sh.ctx_open = ctx.input(|i| i.pointer.interact_pos());
            sh.ctx_state = Default::default();
            sh.ctx_kind = crate::menus::CtxKind::List;
        }

    // ---- scrollbars ---------------------------------------------------
    if need_h {
        crate::win32m::scrollbar(&p0, hbar, true, sb, total_w, view_w, sh.list_scroll_x);
    }
    if need_v {
        // Report-mode vertical scrolling counts items.
        crate::win32m::scrollbar(
            &p0,
            vbar,
            false,
            sb,
            rows.len() as f32,
            per_page as f32,
            sh.list_top as f32,
        );
    }

    if need_h && need_v {
        // The size box where both bars meet.
        crate::win32m::fill(
            &p0,
            egui::Rect::from_min_max(egui::pos2(view.max.x, view.max.y), client.max),
            crate::win32m::FACE,
        );
    }

    // List accelerators, routed only when no widget holds focus.
    let focused_w = ctx.memory(|m| m.focused().is_some());
    if !focused_w
        && sh.ctx_open.is_none()
        && sh.menu_open.is_none()
        && sh.tb_drop.is_none()
        && sh.dlgs.root_keyboard_available(&ctx)
    {
        let nav_clear = sh.menu_shown.is_none() && !sh.tree_focused;
        for (k, m) in crate::scroll::pressed_keys(&ctx) {
            if m.alt {
                continue;
            }
            if let Some(a) = cmd::accel_key(k, m.ctrl || m.command, m.shift, !sh.tree_focused) {
                apply_accel(sh, core, &rows, a);
                continue;
            }
            // Arrow/Page/Home/End: LVM key handling on the focused item.
            // Ctrl+arrow is not ours; skip anything ctrlish.
            if !nav_clear || m.ctrl || m.command || rows.is_empty() {
                continue;
            }
            let cur = sh
                .list_focus
                .and_then(|f| rows.iter().position(|r| *r == f));
            let page_step = per_page.saturating_sub(1).max(1);
            let last = rows.len() - 1;
            let target = match k {
                egui::Key::ArrowDown => Some(match cur {
                    None => 0,
                    Some(c) => (c + 1).min(last),
                }),
                egui::Key::ArrowUp => Some(match cur {
                    None => last,
                    Some(c) => c.saturating_sub(1),
                }),
                egui::Key::PageDown => Some(match cur {
                    None => 0,
                    Some(c) => (c + page_step).min(last),
                }),
                egui::Key::PageUp => Some(match cur {
                    None => last,
                    Some(c) => c.saturating_sub(page_step),
                }),
                egui::Key::Home => Some(0),
                egui::Key::End => Some(last),
                _ => None,
            };
            if let Some(idx) = target {
                let id = rows[idx];
                let mm = if m.shift {
                    egui::Modifiers::SHIFT
                } else {
                    egui::Modifiers::NONE
                };
                apply_click(sh, &rows, idx, id, mm);
                sh.list_focus = Some(id);
                ensure(&mut sh.list_top, idx);
                // Nav state is custom, so egui won't repaint on its own.
                ctx.request_repaint();
            }
        }
    }
}

/// Apply an accelerator to the shell, factored out so selection tests can
/// drive it headless.
pub fn apply_accel(sh: &mut ShellState, core: &mut AppCore, rows: &[u64], a: Accel) {
    match a {
        Accel::Cmd(c) => cmd::dispatch(sh, core, c),
        Accel::SelectAll => sh.sel_ids = rows.to_vec(),
        // F5 = refresh in the Win32 shell; the egui list rebuilds from
        // `visible_items` every frame, so there is nothing stale to rebuild.
        Accel::Refresh => {}
    }
}

/// Click / Ctrl-click / Shift-click on row `idx`: a plain click selects
/// only that row and moves the anchor, Ctrl toggles keeping the anchor,
/// Shift selects the inclusive range from the anchor.
pub fn apply_click(sh: &mut ShellState, rows: &[u64], idx: usize, id: u64, m: egui::Modifiers) {
    if m.shift && sh.anchor.is_some() {
        if let Some(anchor) = sh.anchor {
            if let Some(a) = rows.iter().position(|r| *r == anchor) {
                let (lo, hi) = (a.min(idx), a.max(idx));
                sh.sel_ids = rows[lo..=hi].to_vec();
            }
        }
        return;
    }
    if m.ctrl || m.command {
        if let Some(p) = sh.sel_ids.iter().position(|x| *x == id) {
            sh.sel_ids.remove(p);
        } else {
            sh.sel_ids.push(id);
        }
        return;
    }
    sh.sel_ids = vec![id];
    sh.anchor = Some(id);
}
