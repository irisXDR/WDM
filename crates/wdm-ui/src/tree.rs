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

//! Category and queue tree rendering and interaction.

use wdm::appcore::{AppCore, Sel, TreeNode};

use crate::cmd::{self, Cmd};
use crate::menus::{CtxKind, TreeHit};
use crate::shell::ShellState;
use crate::theme;
use crate::win32m::Geo;
use crate::wintext::{self, Face};
use eframe::egui::{self, Color32};

/// Category icons; `tree_model`'s image indices map 1:1 onto this array.
pub const CAT_ICONS: &[egui::ImageSource<'static>] = &[
    egui::include_image!("../../../res/icons/cat_all.png"),
    egui::include_image!("../../../res/icons/cat_zip.png"),
    egui::include_image!("../../../res/icons/cat_doc.png"),
    egui::include_image!("../../../res/icons/cat_music.png"),
    egui::include_image!("../../../res/icons/cat_prog.png"),
    egui::include_image!("../../../res/icons/cat_video.png"),
    egui::include_image!("../../../res/icons/cat_queue.png"),
    egui::include_image!("../../../res/icons/cat_unfinished.png"),
    egui::include_image!("../../../res/icons/grabber.png"),
];

/// Pane width in px (205 dialog units, ~308px at 144dpi).
pub const TREE_W: f32 = crate::win32m::TREE_W;

/// TreeView geometry, measured at 144 dpi: 30px items, 27px indent, a 13px
/// expander box centred on the connector row, dotted #6D6D6D connectors,
/// 24px image, label rect = text + 2px each side.
struct Tv {
    row_h: f32,
    indent: f32,
    box_sz: f32,
    icon: f32,
    /// Connector/box centre line below the row top.
    line_y: f32,
    /// Root connector column (tree-client x).
    root_x: f32,
}

fn tv(ctx: &egui::Context, g: &Geo, face: &Face) -> Tv {
    let s = g.s;
    let cell = wintext::height(ctx, face);
    // 16px icons at every DPI; rows are the text cell + 3 (Tahoma 8: 22px
    // at 144 dpi).
    let icon = 16.0;
    let row_h = cell.max(icon) + (2.0 * s).round();
    Tv {
        row_h,
        indent: (18.0 * s).round(),
        box_sz: (8.67 * s).round(),
        icon,
        line_y: (row_h / 2.0).round() + 1.0,
        root_x: (10.0 * s).round(),
    }
}

pub fn chrome_face(g: &Geo) -> Face {
    Face {
        name: "Tahoma".into(),
        em: (8.0 * 96.0 * g.s / 72.0).round() as i32,
        weight: 400,
        italic: false,
        chooser_charset: None,
    }
}

/// The face the tree and list draw in: the "Choose Font" pick or Tahoma 8.
pub fn tree_face(g: &Geo, st: &wdm::model::Settings) -> Face {
    if !st.font_name.is_empty() && theme::ui_font_installed() {
        let em = if st.font_size_pt > 0 {
            (st.font_size_pt as f32 * 96.0 * g.s / 72.0).round() as i32
        } else {
            g.sys.default_em
        };
        Face {
            name: st.font_name.clone(),
            em,
            weight: if st.font_style.contains("Bold") {
                700
            } else {
                400
            },
            italic: st.font_style.contains("Italic"),
            chooser_charset: Some(crate::dialogs::font::charset(&st.font_script)),
        }
    } else {
        chrome_face(g)
    }
}

const DOTS: Color32 = Color32::from_rgb(0x6D, 0x6D, 0x6D);
const BOX_LINE: Color32 = Color32::from_rgb(0x91, 0x91, 0x91);
const BOX_CORNER: Color32 = Color32::from_rgb(0xBA, 0xBB, 0xBC);
const GLYPH_H: Color32 = Color32::from_rgb(0x4B, 0x63, 0xA7);
const GLYPH_V: Color32 = Color32::from_rgb(0x29, 0x42, 0x72);
const SEL_FOCUS: Color32 = Color32::from_rgb(0x00, 0x78, 0xD7);

/// One visible tree row.
struct Row {
    depth: usize,
    /// Root index (0..5) for roots; parent root for children.
    root: usize,
    child: Option<usize>,
    icon: usize,
    label: String,
    sel: Option<Sel>,
    expandable: bool,
    open: bool,
    last_sibling: bool,
    /// The parent root is the last root (no pass-through line).
    parent_last: bool,
}

fn rows(sh: &ShellState, model: &[TreeNode]) -> Vec<Row> {
    let mut out = Vec::new();
    let n = model.len();
    for (i, root) in model.iter().enumerate() {
        let ri = i.min(4);
        let open = sh.tree_open[ri] && !root.children.is_empty();
        out.push(Row {
            depth: 0,
            root: ri,
            child: None,
            icon: root.icon,
            label: root.label.clone(),
            sel: root.sel,
            expandable: !root.children.is_empty(),
            open: sh.tree_open[ri],
            last_sibling: i + 1 == n,
            parent_last: false,
        });
        if open {
            let k = root.children.len();
            for (j, c) in root.children.iter().enumerate() {
                out.push(Row {
                    depth: 1,
                    root: ri,
                    child: Some(j),
                    icon: c.icon,
                    label: c.label.clone(),
                    sel: c.sel,
                    expandable: false,
                    open: false,
                    last_sibling: j + 1 == k,
                    parent_last: i + 1 == n,
                });
            }
        }
    }
    out
}

/// Dotted vertical connector: on-pixels at even tree-client y.
fn dots_v(p: &egui::Painter, x: f32, y0: f32, y1: f32, origin_y: f32) {
    let mut y = y0;
    if ((y - origin_y) as i64).rem_euclid(2) == 1 {
        y += 1.0;
    }
    while y < y1 {
        crate::win32m::dot(p, x, y, DOTS);
        y += 2.0;
    }
}

/// Dotted horizontal connector: on-pixels from `x0` every 2px.
fn dots_h(p: &egui::Painter, x0: f32, x1: f32, y: f32) {
    let mut x = x0;
    while x < x1 {
        crate::win32m::dot(p, x, y, DOTS);
        x += 2.0;
    }
}

/// The themed TreeView expander: #919191 frame with #BABBBC corners and a
/// top-light gradient, #4B63A7 minus, #294272 plus stem, at the live 13px
/// box.
fn expander(p: &egui::Painter, r: egui::Rect, open: bool) {
    let n = r.width();
    let interior = [
        0xFC, 0xFC, 0xFC, 0xFC, 0xFB, 0xFB, 0xED, 0xE3, 0xE3, 0xE3, 0xE3,
    ];
    let inner_h = (n - 2.0).max(1.0) as usize;
    for k in 0..inner_h {
        let v = interior[(k * interior.len() / inner_h).min(interior.len() - 1)];
        let (r8, g8, b8) = match v {
            0xFB => (0xFB, 0xFC, 0xFC),
            0xED => (0xED, 0xED, 0xEC),
            x => (x, x, x),
        };
        crate::win32m::hline(
            p,
            r.min.x + 1.0,
            r.max.x - 1.0,
            r.min.y + 1.0 + k as f32,
            Color32::from_rgb(r8, g8, b8),
        );
    }
    crate::win32m::hline(p, r.min.x + 1.0, r.max.x - 1.0, r.min.y, BOX_LINE);
    crate::win32m::hline(p, r.min.x + 1.0, r.max.x - 1.0, r.max.y - 1.0, BOX_LINE);
    crate::win32m::vline(p, r.min.x, r.min.y + 1.0, r.max.y - 1.0, BOX_LINE);
    crate::win32m::vline(p, r.max.x - 1.0, r.min.y + 1.0, r.max.y - 1.0, BOX_LINE);
    for (x, y) in [
        (r.min.x, r.min.y),
        (r.max.x - 1.0, r.min.y),
        (r.min.x, r.max.y - 1.0),
        (r.max.x - 1.0, r.max.y - 1.0),
    ] {
        crate::win32m::dot(p, x, y, BOX_CORNER);
    }
    let c = ((n - 1.0) / 2.0).floor();
    let arm = c - 2.0;
    let cy = r.min.y + c;
    let cx = r.min.x + c;
    if !open {
        crate::win32m::vline(p, cx, cy - arm, cy + arm + 1.0, GLYPH_V);
    }
    crate::win32m::hline(p, cx - arm, cx + arm + 1.0, cy, GLYPH_H);
}

/// The Categories pane header: "Categories" and a flat "x" close glyph
/// (no button frame) near the right edge.
fn caption(ui: &mut egui::Ui, g: &Geo, cap: egui::Rect, face: &Face) -> bool {
    let s = g.s;
    let ctx = ui.ctx().clone();
    let p = ui.painter_at(g.client);
    let cell = wintext::height(&ctx, face);
    let ty = cap.min.y + ((cap.height() - cell) / 2.0).floor() + (1.34 * s).round();
    // The "x": two 1px diagonals, 8px square at 144 dpi, 18px in from the
    // right edge.
    let n = (5.34 * s).round();
    let cx = cap.max.x - (11.67 * s).round();
    let cy = cap.min.y + ((cap.height() - n) / 2.0).floor();
    let hit = egui::Rect::from_center_size(
        egui::pos2(cx + n / 2.0, cy + n / 2.0),
        egui::vec2(n + (6.0 * s).round(), n + (6.0 * s).round()),
    );
    let left = cap.min.x + (5.34 * s).round();
    let text_rect = egui::Rect::from_min_max(
        egui::pos2(left, cap.min.y),
        egui::pos2((hit.left() - 2.0 * s).max(left), cap.max.y),
    );
    let label = crate::language::text(crate::language::current(&ctx), "Categories");
    wintext::paint_on(
        &ui.painter_at(text_rect),
        face,
        egui::pos2(left, ty),
        &wintext::ellipsize(&ctx, face, label, text_rect.width()),
        crate::win32m::TEXT,
        crate::win32m::FACE,
    );
    let resp = ui.interact(hit, ui.scope_id().with("cap_x"), egui::Sense::click());
    let col = if resp.hovered() {
        Color32::from_rgb(0x00, 0x00, 0x00)
    } else {
        Color32::from_rgb(0x1E, 0x1E, 0x1E)
    };
    for k in 0..n as i32 {
        let k = k as f32;
        for w in 0..2 {
            let w = w as f32;
            crate::win32m::dot(&p, cx + k + w, cy + k, col);
            crate::win32m::dot(&p, cx + n - 1.0 - k + w, cy + k, col);
        }
    }
    resp.clicked()
}

/// The whole pane: caption strip + tree control.
pub fn draw(ui: &mut egui::Ui, g: &Geo, sh: &mut ShellState, core: &mut AppCore) {
    let (Some(cap), Some(tree)) = (g.cap, g.tree) else {
        return;
    };
    let ctx = ui.ctx().clone();
    let face = tree_face(g, &core.settings);
    let p0 = ui.painter_at(g.client);
    if let Some(pane) = g.pane {
        p0.rect_filled(pane, 0.0, crate::win32m::FACE);
        crate::win32m::outline(&p0, pane, crate::win32m::PANE_LINE);
    }
    if caption(ui, g, cap, &chrome_face(g)) {
        cmd::dispatch(sh, core, Cmd::HideCats);
    }

    // ---- the TreeView (borderless inside the pane) --------
    let inner = tree;
    p0.rect_filled(inner, 0.0, Color32::WHITE);
    let t = tv(&ctx, g, &face);
    let mut model = core.tree_model();
    for root in &mut model {
        root.label = crate::language::text(core.settings.desktop_language, &root.label).to_owned();
    }
    let rows = rows(sh, &model);
    let content_h = rows.len() as f32 * t.row_h;
    let need_v = content_h > inner.height();
    let view = if need_v {
        egui::Rect::from_min_max(
            inner.min,
            egui::pos2(inner.max.x - g.sys.scroll, inner.max.y),
        )
    } else {
        inner
    };
    // Wheel: position + layer hit-testing, never widget hover — the
    // rows' click widgets register after any hover widget and win the
    // hover search, so hover-gating never fires. Item-granular like
    // WM_VSCROLL SB_LINEDOWN, fractional accumulation for trackpads.
    let max_scroll = (content_h - view.height()).max(0.0);
    let page_rows = (view.height() / t.row_h).floor().max(1.0);
    let w = crate::scroll::wheel(&ctx, ui.layer_id(), inner, t.row_h, page_rows);
    if w.rows != 0.0 {
        let n = crate::scroll::take_whole(&mut sh.tree_wheel_rem, w.rows);
        if n != 0 {
            let max_item = (max_scroll / t.row_h).ceil() * t.row_h;
            let want = sh.tree_scroll + n as f32 * t.row_h;
            let got = want.clamp(0.0, max_item);
            if (got - want).abs() > 0.001 {
                // The clamp stopped the movement: drop the fraction.
                sh.tree_wheel_rem = 0.0;
            }
            sh.tree_scroll = got;
        }
    }

    // Interactive scrollbar — before the rows paint so the new offset
    // applies this frame (no one-frame thumb lag). TVS scrolling
    // counts items: page = fully visible rows.
    let vbar = egui::Rect::from_min_max(egui::pos2(view.max.x, inner.min.y), inner.max);
    if need_v {
        if let Some(n) = crate::scroll::bar(
            ui,
            ui.scope_id().with("tree_vbar"),
            vbar,
            false,
            g.sys.scroll,
            rows.len() as f32,
            page_rows,
            (sh.tree_scroll / t.row_h).round(),
            1.0,
            true,
            false,
        ) {
            sh.tree_scroll = n * t.row_h;
        }
    }
    sh.tree_scroll = (sh.tree_scroll / t.row_h).round() * t.row_h;
    sh.tree_scroll = sh
        .tree_scroll
        .clamp(0.0, (max_scroll / t.row_h).ceil() * t.row_h);
    let p = ui.painter_at(view);
    let origin = egui::pos2(view.min.x, view.min.y - sh.tree_scroll);
    let (sel_bg, sel_fg) = if sh.tree_focused {
        (SEL_FOCUS, Color32::WHITE)
    } else {
        (crate::win32m::FACE, crate::win32m::TEXT)
    };
    let mut clicked_row: Option<(usize, u8)> = None;
    for (ri, row) in rows.iter().enumerate() {
        let top = origin.y + ri as f32 * t.row_h;
        if top > view.max.y || top + t.row_h < view.min.y {
            continue;
        }
        let ly = top + t.line_y;
        let lx = origin.x + t.root_x + row.depth as f32 * t.indent;
        let icon_x = origin.x + t.indent * (row.depth as f32 + 1.0) + (2.0 * g.s).round();
        // Connectors.
        if row.depth == 0 {
            let first = ri == 0;
            let last = row.last_sibling;
            if !first {
                dots_v(&p, origin.x + t.root_x, top, ly, origin.y);
            }
            if !last {
                dots_v(&p, origin.x + t.root_x, ly, top + t.row_h, origin.y);
            }
            dots_h(&p, origin.x + t.root_x, icon_x, ly);
        } else {
            // Pass-through of the root column for non-last roots.
            if !row.parent_last {
                dots_v(&p, origin.x + t.root_x, top, top + t.row_h, origin.y);
            }
            let end = if row.last_sibling {
                ly + 1.0
            } else {
                top + t.row_h
            };
            dots_v(&p, lx, top, end, origin.y);
            dots_h(&p, lx, icon_x, ly);
        }
        // Expander box.
        let mut box_hit = false;
        if row.expandable {
            let half = ((t.box_sz - 1.0) / 2.0).floor();
            let br = egui::Rect::from_min_size(
                egui::pos2(lx - half, ly - half),
                egui::vec2(t.box_sz, t.box_sz),
            );
            expander(&p, br, row.open);
            let bresp = ui.interact(
                br.expand(2.0).intersect(view),
                ui.scope_id().with(("treebox", ri, &row.label)),
                egui::Sense::click(),
            );
            if bresp.clicked() {
                box_hit = true;
            }
        }
        // Image — nwg never sets iSelectedImage, so the selected item
        // shows image 0 (the "All Downloads" folder) like the Win32 tree.
        let selected = row.sel.is_some_and(|s| s == sh.sel);
        let img = if selected { 0 } else { row.icon };
        if let Some(src) = CAT_ICONS.get(img.min(CAT_ICONS.len() - 1)) {
            crate::icons::paint(
                &p,
                src,
                egui::pos2(icon_x, top + ((t.row_h - t.icon) / 2.0).floor()),
                t.icon as u32,
                false,
            );
        }
        // Label.
        let tw = wintext::width(&ctx, &face, &row.label);
        let pad = (1.34 * g.s).round();
        let lr = egui::Rect::from_min_size(
            egui::pos2(icon_x + t.icon + (2.0 * g.s).round(), top),
            egui::vec2(tw + 2.0 * pad, t.row_h),
        );
        if selected {
            crate::win32m::fill(&p, lr, sel_bg);
        }
        let cell = wintext::height(&ctx, &face);
        wintext::paint_on(
            &ui.painter_at(lr.intersect(view)),
            &face,
            egui::pos2(lr.min.x + pad, top + ((t.row_h - cell) / 2.0).floor()),
            &row.label,
            if selected {
                sel_fg
            } else {
                crate::win32m::TEXT
            },
            if selected { sel_bg } else { Color32::WHITE },
        );
        if selected && sh.tree_focused {
            crate::list::focus_ring(&p, lr, g.client.min, sel_bg, Some(Color32::BLACK));
        }
        // TVM_HITTEST: box + icon + label, not the row tail.
        let hit =
            egui::Rect::from_min_max(egui::pos2(icon_x, top), egui::pos2(lr.max.x, top + t.row_h))
                .intersect(view);
        let resp = ui.interact(
            hit,
            ui.scope_id().with(("treerow", ri, &row.label)),
            egui::Sense::click(),
        );
        if resp.secondary_clicked() {
            // The node's menu at the cursor; selection unchanged.
            let hit = match row.sel {
                Some(Sel::AllCat(i) | Sel::UnfCat(i) | Sel::FinCat(i)) => TreeHit::Category(i),
                Some(Sel::Queue(q)) => TreeHit::Queue(q),
                Some(Sel::All | Sel::Unfinished | Sel::Finished) => TreeHit::Root,
                Some(Sel::Grabber | Sel::GrabProject(_)) => TreeHit::Grabber,
                None if row.depth == 0 => TreeHit::QueuesRoot,
                None => TreeHit::Grabber,
            };
            sh.ctx_open = ctx.input(|i| i.pointer.interact_pos());
            sh.ctx_state = Default::default();
            sh.ctx_kind = CtxKind::Tree(hit);
        }
        if box_hit {
            clicked_row = Some((ri, 0));
        } else if resp.double_clicked() {
            clicked_row = Some((ri, 2));
        } else if resp.clicked() {
            clicked_row = Some((ri, 1));
        }
    }
    if let Some((ri, kind)) = clicked_row {
        let row = &rows[ri];
        sh.tree_focused = true;
        if ctx.input(|i| i.pointer.primary_clicked()) {
            ctx.memory_mut(|m| m.stop_text_input());
            // Selecting a row in the owner of a floating wizard must also give
            // it the keyboard; a double-click opens the project instead.
            if kind != 2
                && !ctx.embed_viewports()
                && !ctx.input(|i| i.viewport().focused.unwrap_or(i.focused))
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
            }
        }
        let toggle = match (kind, row.sel) {
            (0, _) => true,
            (_, None) => true,
            (2, Some(_)) => row.expandable,
            _ => false,
        };
        if kind != 0 {
            if let Some(s) = row.sel {
                sh.sel = s;
            }
        }
        if toggle && row.depth == 0 {
            sh.tree_open[row.root] = !sh.tree_open[row.root];
        }
        if kind == 2 && matches!(row.sel, Some(Sel::GrabProject(_))) {
            crate::dialogs::grabber::open_saved_project(sh, core, &row.label);
        }
    }
    // Keyboard navigation, gated like the list: no egui widget holds focus,
    // the tree holds the shell focus, and no menu or dialog floats above.
    let focused_w = ctx.memory(|m| m.focused().is_some());
    if !focused_w
        && sh.tree_focused
        && sh.ctx_open.is_none()
        && sh.dlgs.root_keyboard_available(&ctx)
        && sh.menu_shown.is_none()
        && sh.tb_drop.is_none()
    {
        for (k, modifiers) in crate::scroll::pressed_keys(&ctx) {
            if modifiers.ctrl || modifiers.command || modifiers.alt {
                continue;
            }
            let sel_idx = rows.iter().position(|r| r.sel == Some(sh.sel));
            let n = rows.len();
            let mut moved: Option<usize> = None;
            match k {
                egui::Key::ArrowDown | egui::Key::ArrowUp => {
                    let dir: i64 = if k == egui::Key::ArrowDown { 1 } else { -1 };
                    // From the selection in `dir`, skipping non-selectable
                    // rows; with no selection, the first or last one.
                    let mut i: i64 = match sel_idx {
                        Some(i) => i as i64,
                        None => {
                            if dir > 0 {
                                -1
                            } else {
                                n as i64
                            }
                        }
                    };
                    loop {
                        i += dir;
                        if i < 0 || i >= n as i64 {
                            break;
                        }
                        if rows[i as usize].sel.is_some() {
                            moved = Some(i as usize);
                            break;
                        }
                    }
                }
                egui::Key::Enter => {
                    if let Some(row) = sel_idx
                        .map(|i| &rows[i])
                        .filter(|r| matches!(r.sel, Some(Sel::GrabProject(_))))
                    {
                        crate::dialogs::grabber::open_saved_project(sh, core, &row.label);
                    }
                }
                egui::Key::Home => {
                    moved = rows.iter().position(|r| r.sel.is_some());
                }
                egui::Key::End => {
                    moved = rows.iter().rposition(|r| r.sel.is_some());
                }
                egui::Key::ArrowLeft => {
                    // TVM-key semantics: on a child, Left selects its parent
                    // (when selectable); on an expanded root it collapses; on a
                    // collapsed root it does nothing.
                    if let Some(i) = sel_idx {
                        let row = &rows[i];
                        if row.child.is_some() {
                            if let Some(pi) =
                                rows.iter().position(|r| r.depth == 0 && r.root == row.root)
                            {
                                if rows[pi].sel.is_some() {
                                    moved = Some(pi);
                                }
                            }
                        } else if row.expandable && sh.tree_open[row.root] {
                            sh.tree_open[row.root] = false;
                            ctx.request_repaint();
                        }
                    }
                }
                egui::Key::ArrowRight => {
                    // On a collapsed root: expand; on an expanded root: enter
                    // the first selectable child; on a child: nothing.
                    if let Some(i) = sel_idx {
                        let row = &rows[i];
                        if row.child.is_none() && row.expandable {
                            if !sh.tree_open[row.root] {
                                sh.tree_open[row.root] = true;
                                ctx.request_repaint();
                            } else {
                                for (j, row) in rows.iter().enumerate().skip(i + 1) {
                                    if row.depth == 0 {
                                        break;
                                    }
                                    if row.sel.is_some() {
                                        moved = Some(j);
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
                _ => {}
            }
            if let Some(i) = moved {
                if let Some(s) = rows[i].sel {
                    sh.sel = s;
                }
                // TVN-key scroll, item-granular: the target row must end
                // fully inside the page.
                let max_scroll = (rows.len() as f32 - page_rows).max(0.0) * t.row_h;
                let top = i as f32 * t.row_h;
                if top < sh.tree_scroll {
                    sh.tree_scroll = top.clamp(0.0, max_scroll);
                } else if top + t.row_h > sh.tree_scroll + page_rows * t.row_h {
                    sh.tree_scroll =
                        (((i + 1) as f32 - page_rows) * t.row_h).clamp(0.0, max_scroll);
                }
                ctx.request_repaint();
            }
        }
    }

    if need_v {
        crate::win32m::scrollbar(
            &p0,
            vbar,
            false,
            g.sys.scroll,
            rows.len() as f32,
            page_rows,
            (sh.tree_scroll / t.row_h).round(),
        );
    }
}
