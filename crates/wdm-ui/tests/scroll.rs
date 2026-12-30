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

//! Scrolling regressions: the main list, the categories tree and the
//! dialog controls must follow the mouse wheel, the scrollbars and the
//! keyboard. Everything is headless — real egui frames with injected
//! pointer / wheel / key events, MemPersist, NullPlatform, no real data
//! dir or IPC endpoint.

use std::path::PathBuf;
use std::sync::Arc;

use eframe::egui::{
    self, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase,
};
use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{DLState, DownloadItem, Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::app::App;
use wdm_ui::win32m::{self, Geo};

fn test_core(items: Vec<DownloadItem>) -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_scroll_test_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    let _ = std::fs::create_dir_all(&st.download_dir);
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        st,
        items,
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(Arc::new(MemPersist::new())),
    )
}

fn item(id: u64) -> DownloadItem {
    let mut it = DownloadItem::new(
        id,
        format!("http://x/file{id}.bin"),
        PathBuf::from("C:\\dl"),
        "General".into(),
    );
    it.state = DLState::Complete;
    it.status = it.state.text().to_string();
    it
}

/// One mouse-wheel notch: `dy` lines (positive = wheel away = content
/// moves down = scroll up), `dx` columns.
fn wheel(dx: f32, dy: f32) -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: egui::vec2(dx, dy),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::NONE,
    }
}

struct H {
    ctx: egui::Context,
    app: App,
    t: f64,
    size: egui::Vec2,
}

impl H {
    fn new(rows: u64, w: f32, h: f32) -> H {
        let core = test_core((1..=rows).map(item).collect());
        let mut hh = H {
            ctx: egui::Context::default(),
            app: App::new(core, None, None, false),
            t: 0.0,
            size: egui::vec2(w, h),
        };
        // Lay out twice so the widget rects exist for hit-testing.
        hh.frame(vec![]);
        hh.frame(vec![]);
        hh
    }

    fn frame(&mut self, events: Vec<Event>) {
        self.frame_out(events);
    }

    /// One frame, returning the root viewport's requested repaint
    /// delay (Duration::ZERO = repaint next frame).
    fn frame_out(&mut self, events: Vec<Event>) -> std::time::Duration {
        self.app.step();
        let inp = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.t),
            events,
            ..egui::RawInput::default()
        };
        self.t += 0.05;
        let ctx = self.ctx.clone();
        let app = &mut self.app;
        let mut out = ctx.run_ui(inp, |ui| app.draw(ui));
        out.textures_delta.clear();
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.repaint_delay)
            .unwrap_or(std::time::Duration::MAX)
    }

    fn geo(&self) -> Geo {
        let view = egui::Rect::from_min_size(Pos2::ZERO, self.size);
        win32m::geo(
            &self.ctx,
            view,
            wdm_ui::theme::m(&self.ctx),
            &self.app.core.settings,
        )
    }

    /// Park the pointer at `p`, then deliver `events` in the next frame
    /// (hover is computed from the previous frame's widget rects).
    fn at(&mut self, p: Pos2, events: Vec<Event>) {
        self.frame(vec![Event::PointerMoved(p)]);
        self.frame(events);
        self.frame(vec![]);
    }

    fn list_body_point(&self) -> Pos2 {
        let g = self.geo();
        // Well inside the rows area, clear of header and bars.
        Pos2::new(g.list.min.x + 60.0, g.list.min.y + g.list.height() * 0.5)
    }
}

// ------------------------------------------------------------------
// shared input helpers
// ------------------------------------------------------------------

fn key_ev(k: egui::Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key: k,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

impl H {
    /// Press and release the primary button at the current pointer
    /// position `p` (parked the frame before).
    fn click(&mut self, p: Pos2) {
        self.frame(vec![Event::PointerMoved(p)]);
        self.frame(vec![Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        }]);
        self.frame(vec![Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        }]);
        self.frame(vec![]);
    }

    /// Press (and release) one key.
    fn key(&mut self, k: egui::Key) {
        self.keym(k, Modifiers::NONE);
    }

    fn keym(&mut self, k: egui::Key, m: Modifiers) {
        // winit delivers modifier state as ModifiersChanged events;
        // per-event `modifiers` on Key events do not move egui's
        // input.modifiers.
        self.frame(vec![Event::ModifiersChanged(m), key_ev(k, true, m)]);
        self.frame(vec![key_ev(k, false, m)]);
        self.frame(vec![Event::ModifiersChanged(Modifiers::NONE)]);
    }

    /// List control internals, recomputed exactly like list::draw so
    /// hit targets can be found without depending on paint order.
    fn list_metrics(&self) -> ListM {
        let g = self.geo();
        let face = wdm_ui::tree::chrome_face(&g);
        let s = g.s;
        let cell = wdm_ui::wintext::height(&self.ctx, &face);
        let hdr_h = cell + (4.67 * s).round();
        let row_h = cell.max(16.0) + (2.67 * s).round();
        let client = g.list.shrink(1.0);
        let cols = wdm_ui::list::col_layout(&self.app.core.settings);
        let total_w: f32 = cols.iter().map(|(_, w)| w).sum();
        let n = self.app.core.visible_items(self.app.sh.sel).len();
        let sb = g.sys.scroll;
        let rows_h = |hs: bool| client.height() - hdr_h - if hs { sb } else { 0.0 };
        let mut need_h = total_w > client.width();
        let mut need_v = n as f32 * row_h > rows_h(need_h);
        if need_v && !need_h {
            need_h = total_w > client.width() - sb;
        }
        if need_h && !need_v {
            need_v = n as f32 * row_h > rows_h(true);
        }
        let view_w = client.width() - if need_v { sb } else { 0.0 };
        let view = egui::Rect::from_min_size(
            egui::pos2(client.min.x, client.min.y + hdr_h),
            egui::vec2(view_w, rows_h(need_h)),
        );
        let per_page = (view.height() / row_h).floor().max(1.0) as usize;
        let vbar = egui::Rect::from_min_size(
            egui::pos2(view.max.x, client.min.y),
            egui::vec2(sb, view.max.y - client.min.y),
        );
        let hbar =
            egui::Rect::from_min_size(egui::pos2(client.min.x, view.max.y), egui::vec2(view_w, sb));
        ListM {
            vbar,
            hbar,
            per_page,
            sb,
            total_w,
            view_w,
            n,
        }
    }

    fn vbar_geo(&self) -> (ListM, win32m::BarGeo) {
        let m = self.list_metrics();
        let geo = win32m::bar_geo(
            m.vbar,
            false,
            m.sb,
            m.n as f32,
            m.per_page as f32,
            self.app.sh.list_top as f32,
            false,
        )
        .expect("bar geo");
        (m, geo)
    }
}

struct ListM {
    vbar: egui::Rect,
    hbar: egui::Rect,
    per_page: usize,
    sb: f32,
    total_w: f32,
    view_w: f32,
    n: usize,
}

#[test]
fn list_wheel_scrolls_down_and_up() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    assert_eq!(h.app.sh.list_top, 0, "starts at the top");
    let p = h.list_body_point();
    h.at(p, vec![wheel(0.0, -1.0)]);
    assert_eq!(
        h.app.sh.list_top, 3,
        "one wheel notch down scrolls three rows"
    );
    h.at(p, vec![wheel(0.0, -2.0)]);
    assert_eq!(h.app.sh.list_top, 9, "two more notches");
    h.at(p, vec![wheel(0.0, 1.0)]);
    assert_eq!(h.app.sh.list_top, 6, "wheel up scrolls back");
}

#[test]
fn list_wheel_stops_at_both_ends() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    let p = h.list_body_point();
    h.at(p, vec![wheel(0.0, 5.0)]);
    assert_eq!(h.app.sh.list_top, 0, "can't scroll above the first row");
    h.at(p, vec![wheel(0.0, -500.0)]);
    let end = h.app.sh.list_top;
    assert!(end > 0 && end < 150, "clamped to the last page, got {end}");
    h.at(p, vec![wheel(0.0, -1.0)]);
    assert_eq!(h.app.sh.list_top, end, "stays at the last page");
}

#[test]
fn list_wheel_works_over_the_header_too() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    let g = h.geo();
    // The header band is part of the list control: the wheel scrolls
    // the rows from there as well (Win32 sends WM_MOUSEWHEEL to the
    // control under the cursor, header included).
    let p = Pos2::new(g.list.min.x + 40.0, g.list.min.y + 6.0);
    h.at(p, vec![wheel(0.0, -1.0)]);
    assert_eq!(h.app.sh.list_top, 3);
}

#[test]
fn list_wheel_ignored_outside_the_list() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    let g = h.geo();
    // Over the toolbar band: the list must not move.
    h.at(
        Pos2::new(g.tb.center().x, g.tb.center().y),
        vec![wheel(0.0, -3.0)],
    );
    assert_eq!(h.app.sh.list_top, 0);
}

#[test]
fn list_shift_wheel_and_horizontal_wheel_scroll_sideways() {
    // Narrow window: the 12 columns overflow the list's width.
    let mut h = H::new(40, 640.0, 500.0);
    h.app.sh.list_top = 0;
    h.app.sh.list_scroll_x = 0.0;
    h.frame(vec![]);
    let p = h.list_body_point();

    // Horizontal wheel (tilt) — delta.x.
    h.at(p, vec![wheel(-1.0, 0.0)]);
    assert!(
        h.app.sh.list_scroll_x > 0.0,
        "horizontal wheel moved the view right"
    );
    let after_tilt = h.app.sh.list_scroll_x;
    h.at(p, vec![wheel(1.0, 0.0)]);
    assert!(h.app.sh.list_scroll_x < after_tilt, "and back left");

    // Shift + vertical wheel scrolls sideways, rows stay put.
    h.app.sh.list_scroll_x = 0.0;
    let top = h.app.sh.list_top;
    let ev = Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: egui::vec2(0.0, -1.0),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers: Modifiers::SHIFT,
    };
    h.at(p, vec![ev]);
    assert!(h.app.sh.list_scroll_x > 0.0, "shift+wheel scrolls sideways");
    assert_eq!(h.app.sh.list_top, top, "rows did not move");
}

#[test]
fn list_wheel_scrolls_when_cursor_is_over_a_selected_row() {
    // The selected/focused row has its own click widget — it must not
    // swallow the wheel.
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    let p = h.list_body_point();
    // Click a row to select it.
    h.frame(vec![Event::PointerMoved(p)]);
    h.frame(vec![
        Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: true,
            modifiers: Modifiers::NONE,
        },
        Event::PointerButton {
            pos: p,
            button: PointerButton::Primary,
            pressed: false,
            modifiers: Modifiers::NONE,
        },
    ]);
    h.frame(vec![]);
    assert!(!h.app.sh.sel_ids.is_empty(), "row got selected");
    h.at(p, vec![wheel(0.0, -1.0)]);
    assert_eq!(h.app.sh.list_top, 3);
}

// ------------------------------------------------------------------
// scrollbar interaction
// ------------------------------------------------------------------

#[test]
fn list_vbar_thumb_drag_scrolls_proportionally() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    let (m, geo) = h.vbar_geo();
    let thumb_c = geo.thumb.center();
    let track_mid = egui::pos2(thumb_c.x, (geo.track.min.y + geo.track.max.y) / 2.0);
    // Drag: press on the thumb, move in steps to the track middle.
    h.frame(vec![Event::PointerMoved(thumb_c)]);
    h.frame(vec![Event::PointerButton {
        pos: thumb_c,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    let steps = 6;
    for i in 1..=steps {
        let y = thumb_c.y + (track_mid.y - thumb_c.y) * i as f32 / steps as f32;
        h.frame(vec![Event::PointerMoved(egui::pos2(thumb_c.x, y))]);
    }
    let during = h.app.sh.list_top;
    h.frame(vec![Event::PointerButton {
        pos: track_mid,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    // Pointer ended at half the track: offset ~ half the range.
    let range = m.n - m.per_page;
    let expect = range as f32 / 2.0;
    let got = h.app.sh.list_top;
    assert!(
        (got as f32 - expect).abs() <= expect * 0.35 + 2.0,
        "thumb drag to mid-track lands near half the range ({expect}), got {got}"
    );
    assert!(during > 0, "rows moved while dragging");
    assert!(got > 0, "ended off the top");
}

#[test]
fn list_vbar_arrows_and_track_click() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 20;
    h.frame(vec![]);
    let (m, geo) = h.vbar_geo();

    // Up arrow: -1 row immediately on press.
    let up = geo.first.center();
    h.click(up);
    assert_eq!(h.app.sh.list_top, 19, "up arrow steps one row up");

    // Down arrow: +1 row.
    let (_, geo) = h.vbar_geo();
    let down = geo.last.center();
    h.click(down);
    assert_eq!(h.app.sh.list_top, 20, "down arrow steps one row down");

    // Track below the thumb: +per_page.
    let (_, geo) = h.vbar_geo();
    let below = egui::pos2(
        geo.track.center().x,
        (geo.thumb.max.y + geo.track.max.y) / 2.0,
    );
    assert!(below.y > geo.thumb.max.y, "test point is below the thumb");
    h.click(below);
    assert_eq!(h.app.sh.list_top, 20 + m.per_page, "track below pages down");

    // Track above the thumb: -per_page.
    let (_, geo) = h.vbar_geo();
    let above = egui::pos2(
        geo.track.center().x,
        (geo.track.min.y + geo.thumb.min.y) / 2.0,
    );
    assert!(above.y < geo.thumb.min.y, "test point is above the thumb");
    h.click(above);
    assert_eq!(h.app.sh.list_top, 20, "track above pages back up");
}

#[test]
fn list_vbar_arrow_hold_repeats() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 40;
    h.frame(vec![]);
    let (_, geo) = h.vbar_geo();
    let up = geo.first.center();
    // Press and HOLD the up arrow for ~0.8 s (16 frames at 0.05).
    h.frame(vec![Event::PointerMoved(up)]);
    h.frame(vec![Event::PointerButton {
        pos: up,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    let after_press = h.app.sh.list_top;
    assert_eq!(after_press, 39, "first step on press");
    for _ in 0..16 {
        h.frame(vec![Event::PointerMoved(up)]);
    }
    h.frame(vec![Event::PointerButton {
        pos: up,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    let end = h.app.sh.list_top;
    assert!(
        end < after_press - 5,
        "holding the arrow keeps stepping (39 -> {end})"
    );
}

#[test]
fn list_hbar_drag_and_arrows() {
    // Narrow window: columns overflow, horizontal bar active.
    let mut h = H::new(40, 640.0, 500.0);
    h.app.sh.list_scroll_x = 0.0;
    h.frame(vec![]);
    let m = h.list_metrics();
    let max_x = (m.total_w - m.view_w).max(0.0);
    assert!(max_x > 0.0, "columns overflow at 640px");
    let geo = win32m::bar_geo(
        m.hbar,
        true,
        m.sb,
        m.total_w,
        m.view_w,
        h.app.sh.list_scroll_x,
        false,
    )
    .expect("hbar geo");

    // Right arrow: +8*s px (the line step).
    h.click(geo.last.center());
    let step = h.app.sh.list_scroll_x;
    assert!(step > 0.0, "right arrow moved the view right, got {step}");

    // Thumb drag to the track end: scroll_x approaches max_x.
    let geo = win32m::bar_geo(
        m.hbar,
        true,
        m.sb,
        m.total_w,
        m.view_w,
        h.app.sh.list_scroll_x,
        false,
    )
    .expect("hbar geo");
    let thumb_c = geo.thumb.center();
    let target_x = geo.track.max.x - 2.0;
    h.frame(vec![Event::PointerMoved(thumb_c)]);
    h.frame(vec![Event::PointerButton {
        pos: thumb_c,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    let steps = 6;
    for i in 1..=steps {
        let x = thumb_c.x + (target_x - thumb_c.x) * i as f32 / steps as f32;
        h.frame(vec![Event::PointerMoved(egui::pos2(x, thumb_c.y))]);
    }
    h.frame(vec![Event::PointerButton {
        pos: egui::pos2(target_x, thumb_c.y),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    let end = h.app.sh.list_scroll_x;
    assert!(
        end > max_x * 0.6,
        "dragging the thumb to the track end scrolls most of the range ({max_x}), got {end}"
    );
}

// ------------------------------------------------------------------
// list keyboard navigation
// ------------------------------------------------------------------

fn row_index(h: &H) -> usize {
    h.app
        .sh
        .list_focus
        .and_then(|f| {
            h.app
                .core
                .visible_items(h.app.sh.sel)
                .iter()
                .position(|i| i.id == f)
        })
        .expect("a focused row")
}

#[test]
fn list_keyboard_arrows_pages_home_end() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    let m = h.list_metrics();

    // Down once: row 0 selected + focused.
    h.key(egui::Key::ArrowDown);
    assert_eq!(h.app.sh.sel_ids.len(), 1, "down selects the first row");
    assert_eq!(h.app.sh.list_top, 0);

    // Down past the page bottom: list_top follows the focus.
    for _ in 0..m.per_page + 2 {
        h.key(egui::Key::ArrowDown);
    }
    let fi = row_index(&h);
    assert!(
        fi >= m.per_page,
        "focus moved past the page, at row {fi} (per_page {})",
        m.per_page
    );
    assert!(
        h.app.sh.list_top > 0,
        "list_top follows the focus off the page"
    );

    // PageDown jumps per_page - 1 further.
    let before = fi;
    h.key(egui::Key::PageDown);
    let after = row_index(&h);
    assert!(
        after >= before + m.per_page - 1,
        "pagedown jumps a page ({before} -> {after})"
    );

    // End: focus on the last row, list_top at max_top.
    h.key(egui::Key::End);
    assert_eq!(row_index(&h), m.n - 1, "end focuses the last row");
    let max_top = m.n - m.per_page;
    assert_eq!(h.app.sh.list_top, max_top, "end pins the last page");

    // Home: back to the top.
    h.key(egui::Key::Home);
    assert_eq!(row_index(&h), 0);
    assert_eq!(h.app.sh.list_top, 0);

    // ArrowUp at row 0 stays.
    h.key(egui::Key::ArrowUp);
    assert_eq!(row_index(&h), 0, "up at the first row stays");

    // PageUp from deep in the list.
    h.key(egui::Key::End);
    let deep = row_index(&h);
    h.key(egui::Key::PageUp);
    let up = row_index(&h);
    assert!(
        deep - up >= m.per_page - 1,
        "pageup jumps back a page ({deep} -> {up})"
    );
}

#[test]
fn list_keyboard_shift_extends_selection() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 0;
    h.frame(vec![]);
    h.key(egui::Key::ArrowDown); // row 0 — anchor set
    assert_eq!(h.app.sh.sel_ids.len(), 1);
    h.keym(egui::Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(
        h.app.sh.sel_ids.len(),
        2,
        "shift+down extends from the anchor to two rows"
    );
    h.keym(egui::Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(h.app.sh.sel_ids.len(), 3);
}

// ------------------------------------------------------------------
// tree scrolling + keyboard
// ------------------------------------------------------------------

/// Tree metrics recomputed like tree::draw.
fn tree_metrics(h: &H) -> (egui::Rect, f32, f32) {
    let g = h.geo();
    let inner = g.tree.expect("tree");
    let face = wdm_ui::tree::chrome_face(&g);
    let cell = wdm_ui::wintext::height(&h.ctx, &face);
    let row_h = cell.max(16.0) + (2.0 * g.s).round();
    (inner, row_h, g.sys.scroll)
}

/// Mirror of tree::rows's length (visible rows incl. non-selectable).
fn count_tree_rows(sh: &wdm_ui::shell::ShellState, model: &[wdm::appcore::TreeNode]) -> usize {
    let mut n = 0;
    for (i, root) in model.iter().enumerate() {
        n += 1;
        if sh.tree_open[i] {
            n += root.children.len();
        }
    }
    n
}

#[test]
fn tree_wheel_scrolls_in_row_multiples() {
    // Squat window: the tree overflows.
    let mut h = H::new(40, 640.0, 400.0);
    h.frame(vec![]);
    // Open all roots so the tree is tall.
    h.app.sh.tree_open = [true; 5];
    h.frame(vec![]);
    let (inner, row_h, _sb) = tree_metrics(&h);
    let p = egui::pos2(inner.center().x, inner.min.y + inner.height() * 0.5);
    h.at(p, vec![wheel(0.0, -1.0)]);
    let scr = h.app.sh.tree_scroll;
    assert!(scr > 0.0, "wheel moved the tree");
    assert!(
        (scr / row_h - (scr / row_h).round()).abs() < 0.001,
        "tree scroll stays item-granular ({scr} vs row {row_h})"
    );
    h.at(p, vec![wheel(0.0, 1.0)]);
    assert_eq!(h.app.sh.tree_scroll, 0.0, "wheel back up to the top");
}

#[test]
fn tree_scrollbar_thumb_drag() {
    let mut h = H::new(40, 640.0, 400.0);
    h.app.sh.tree_open = [true; 5];
    h.frame(vec![]);
    h.frame(vec![]);
    let (inner, row_h, sb) = tree_metrics(&h);
    let model = h.app.core.tree_model();
    let rows_count = count_tree_rows(&h.app.sh, &model);
    let content_h = rows_count as f32 * row_h;
    assert!(
        content_h > inner.height(),
        "tree overflows in a 400px window ({content_h} vs {})",
        inner.height()
    );
    let view = egui::Rect::from_min_max(inner.min, egui::pos2(inner.max.x - sb, inner.max.y));
    let vbar = egui::Rect::from_min_max(egui::pos2(view.max.x, inner.min.y), inner.max);
    let page = (view.height() / row_h).floor();
    let off = (h.app.sh.tree_scroll / row_h).round();
    let geo = win32m::bar_geo(vbar, false, sb, rows_count as f32, page, off, false)
        .expect("tree bar geo");
    let thumb_c = geo.thumb.center();
    let target = geo.track.max.y - 2.0;
    h.frame(vec![Event::PointerMoved(thumb_c)]);
    h.frame(vec![Event::PointerButton {
        pos: thumb_c,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    for i in 1..=6 {
        let y = thumb_c.y + (target - thumb_c.y) * i as f32 / 6.0;
        h.frame(vec![Event::PointerMoved(egui::pos2(thumb_c.x, y))]);
    }
    h.frame(vec![Event::PointerButton {
        pos: egui::pos2(thumb_c.x, target),
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    assert!(
        h.app.sh.tree_scroll > row_h,
        "thumb drag scrolled the tree, got {}",
        h.app.sh.tree_scroll
    );
}

#[test]
fn tree_keyboard_navigation() {
    let mut h = H::new(40, 640.0, 400.0);
    h.app.sh.tree_focused = true;
    h.frame(vec![]);
    // Sel starts at the first row ("All Downloads"); Down moves into
    // the children (the root is open by default).
    assert_eq!(h.app.sh.sel, wdm::appcore::Sel::All);
    h.key(egui::Key::ArrowDown);
    assert!(
        matches!(h.app.sh.sel, wdm::appcore::Sel::AllCat(_)),
        "down moves into the children, got {:?}",
        h.app.sh.sel
    );
    // Up: back to the root.
    h.key(egui::Key::ArrowUp);
    assert_eq!(h.app.sh.sel, wdm::appcore::Sel::All);
    // Left collapses the focused root: children hidden.
    h.key(egui::Key::ArrowLeft);
    assert!(!h.app.sh.tree_open[0], "left collapses the root");
    // Right expands again.
    h.key(egui::Key::ArrowRight);
    assert!(h.app.sh.tree_open[0], "right expands the root");
    // End: last selectable row; Home: first.
    h.key(egui::Key::End);
    let at_end = h.app.sh.sel;
    h.key(egui::Key::Home);
    assert_eq!(
        h.app.sh.sel,
        wdm::appcore::Sel::All,
        "home returns to the top"
    );
    assert_ne!(
        at_end,
        wdm::appcore::Sel::All,
        "end moved away from the top"
    );
    // No wrap: Up at the top stays.
    h.key(egui::Key::ArrowUp);
    assert_eq!(h.app.sh.sel, wdm::appcore::Sel::All);
}

// ------------------------------------------------------------------
// scroll::wheel / take_whole units
// ------------------------------------------------------------------

fn wheel_unit(unit: MouseWheelUnit, dx: f32, dy: f32, modifiers: Modifiers) -> Event {
    Event::MouseWheel {
        unit,
        delta: egui::vec2(dx, dy),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers,
    }
}

/// Bare-context harness: one hover rect at `rect` (the "control"),
/// optionally with an interactable Foreground area on top of it.
fn bare_wheel(
    events: Vec<Event>,
    pointer: Option<Pos2>,
    rect: egui::Rect,
    overlay: bool,
) -> wdm_ui::scroll::Wheel {
    let ctx = egui::Context::default();
    let screen = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(800.0, 600.0));
    let draw = |ui: &mut egui::Ui| {
        ui.allocate_rect(rect, egui::Sense::hover());
        if overlay {
            egui::Area::new(egui::Id::unique("ov"))
                .order(egui::Order::Foreground)
                .interactable(true)
                .fixed_pos(rect.min)
                .show(ui.ctx(), |ui| {
                    ui.allocate_rect(rect, egui::Sense::click());
                });
        }
    };
    let frame = |events: Vec<Event>, t: f64| {
        
        egui::RawInput {
            screen_rect: Some(screen),
            time: Some(t),
            events,
            ..Default::default()
        }
    };
    // Frame 1: register rects. Frame 2: park the pointer. Frame 3:
    // the wheel events land and `wheel()` reads them.
    let mut out = wdm_ui::scroll::Wheel::default();
    let mut o = ctx.run_ui(frame(vec![], 0.0), |ui| draw(ui));
    o.textures_delta.clear();
    let mut park: Vec<Event> = vec![];
    if let Some(p) = pointer {
        park.push(Event::PointerMoved(p));
    }
    let mut o = ctx.run_ui(frame(park.clone(), 0.05), |ui| draw(ui));
    o.textures_delta.clear();
    let mut ev = park;
    ev.extend(events.iter().cloned());
    let mut o = ctx.run_ui(frame(ev, 0.1), |ui| {
        draw(ui);
        out = wdm_ui::scroll::wheel(ui.ctx(), ui.layer_id(), rect, 20.0, 10.0);
    });
    o.textures_delta.clear();
    out
}

#[test]
fn wheel_units_shift_ctrl_outside_overlay() {
    let rect = egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(400.0, 300.0));
    let inside = Pos2::new(200.0, 150.0);

    // Line: one notch down = +WHEEL_LINES rows; dx scrolls px.
    let w = bare_wheel(
        vec![wheel_unit(
            MouseWheelUnit::Line,
            -1.0,
            -1.0,
            Modifiers::NONE,
        )],
        Some(inside),
        rect,
        false,
    );
    assert_eq!(w.rows, 3.0, "one line notch = 3 rows");
    assert_eq!(w.px, 3.0 * 20.0, "horizontal line = 3 rows worth of px");

    // Point: direct px.
    let w = bare_wheel(
        vec![wheel_unit(
            MouseWheelUnit::Point,
            -60.0,
            -60.0,
            Modifiers::NONE,
        )],
        Some(inside),
        rect,
        false,
    );
    assert_eq!(w.rows, 3.0, "60pt / 20px rows = 3 rows");
    assert_eq!(w.px, 60.0, "point dx is direct px");

    // Page: page_rows per detent.
    let w = bare_wheel(
        vec![wheel_unit(MouseWheelUnit::Page, 0.0, -1.0, Modifiers::NONE)],
        Some(inside),
        rect,
        false,
    );
    assert_eq!(w.rows, 10.0, "one page notch = page_rows");

    // Shift turns the vertical component sideways.
    let w = bare_wheel(
        vec![wheel_unit(
            MouseWheelUnit::Line,
            0.0,
            -1.0,
            Modifiers::SHIFT,
        )],
        Some(inside),
        rect,
        false,
    );
    assert_eq!(w.rows, 0.0, "shift: no vertical rows");
    assert_eq!(w.px, 60.0, "shift: vertical becomes px");

    // Ctrl/Command events are ignored entirely.
    let w = bare_wheel(
        vec![wheel_unit(
            MouseWheelUnit::Line,
            -1.0,
            -1.0,
            Modifiers::CTRL,
        )],
        Some(inside),
        rect,
        false,
    );
    assert_eq!(w, wdm_ui::scroll::Wheel::default(), "ctrl+wheel ignored");

    // Pointer outside the rect: zero.
    let w = bare_wheel(
        vec![wheel_unit(MouseWheelUnit::Line, 0.0, -1.0, Modifiers::NONE)],
        Some(Pos2::new(700.0, 550.0)),
        rect,
        false,
    );
    assert_eq!(w, wdm_ui::scroll::Wheel::default(), "outside rect zeroes");

    // An interactable Foreground area above the control zeroes it too.
    let w = bare_wheel(
        vec![wheel_unit(MouseWheelUnit::Line, 0.0, -1.0, Modifiers::NONE)],
        Some(inside),
        rect,
        true,
    );
    assert_eq!(w, wdm_ui::scroll::Wheel::default(), "overlay layer zeroes");
}

#[test]
fn take_whole_accumulates_fractions() {
    let mut rem = 0.0f32;
    assert_eq!(wdm_ui::scroll::take_whole(&mut rem, 0.4), 0);
    assert_eq!(wdm_ui::scroll::take_whole(&mut rem, 0.4), 0);
    assert_eq!(
        wdm_ui::scroll::take_whole(&mut rem, 0.4),
        1,
        "fractions add up"
    );
    assert!((rem - 0.2).abs() < 0.001, "fraction kept, got {rem}");
    // Negative direction truncates toward zero the same way.
    rem = 0.0;
    assert_eq!(wdm_ui::scroll::take_whole(&mut rem, -2.7), -2);
    assert!((rem + 0.7).abs() < 0.001);
}

// ------------------------------------------------------------------
// D1: bar press semantics — a press must BEGIN on the bar
// ------------------------------------------------------------------

#[test]
fn bar_press_dragged_in_from_a_row_does_nothing() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.app.sh.list_top = 20;
    h.frame(vec![]);
    let (_, geo) = h.vbar_geo();
    let row_p = h.list_body_point();
    let arrow = geo.last.center();
    // Press on a ROW, then drag into the down-arrow cell with the
    // button still held — Win32 never starts a bar press this way.
    h.frame(vec![Event::PointerMoved(row_p)]);
    h.frame(vec![Event::PointerButton {
        pos: row_p,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    for i in 1..=4 {
        let p = egui::pos2(
            row_p.x + (arrow.x - row_p.x) * i as f32 / 4.0,
            row_p.y + (arrow.y - row_p.y) * i as f32 / 4.0,
        );
        h.frame(vec![Event::PointerMoved(p)]);
    }
    // Sit on the arrow cell, held, for ~0.6 s.
    for _ in 0..12 {
        h.frame(vec![Event::PointerMoved(arrow)]);
    }
    h.frame(vec![Event::PointerButton {
        pos: arrow,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    assert_eq!(
        h.app.sh.list_top, 20,
        "a press dragged in from outside the bar must never scroll it"
    );
}

/// Bare harness hosting scroll::bar directly, optionally with an
/// interactable Foreground area covering the bar.
struct BarH {
    ctx: egui::Context,
    t: f64,
    rect: egui::Rect,
    overlay: bool,
    offset: f32,
}

impl BarH {
    fn new(overlay: bool) -> BarH {
        BarH {
            ctx: egui::Context::default(),
            t: 0.0,
            rect: egui::Rect::from_min_size(Pos2::ZERO, egui::vec2(20.0, 300.0)),
            overlay,
            offset: 50.0,
        }
    }

    fn frame(&mut self, events: Vec<Event>) -> std::time::Duration {
        let inp = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                Pos2::ZERO,
                egui::vec2(200.0, 400.0),
            )),
            time: Some(self.t),
            events,
            ..egui::RawInput::default()
        };
        self.t += 0.05;
        let rect = self.rect;
        let overlay = self.overlay;
        let cur = self.offset;
        let mut applied = None;
        let mut out = self.ctx.run_ui(inp, |ui| {
            // Reserve the bar rect in the layout so the host widget
            // exists beneath it (like the list body does).
            ui.allocate_rect(rect, egui::Sense::hover());
            if let Some(v) = wdm_ui::scroll::bar(
                ui,
                egui::Id::unique("bar"),
                rect,
                false,
                20.0,
                200.0,
                10.0,
                cur,
                1.0,
                true,
                false,
            ) {
                applied = Some(v);
            }
            if overlay {
                egui::Area::new(egui::Id::unique("blocker"))
                    .order(egui::Order::Foreground)
                    .interactable(true)
                    .fixed_pos(rect.min)
                    .show(ui.ctx(), |ui| {
                        ui.allocate_rect(rect, egui::Sense::click());
                    });
            }
        });
        out.textures_delta.clear();
        if let Some(v) = applied {
            self.offset = v;
        }
        out.viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|vp| vp.repaint_delay)
            .unwrap_or(std::time::Duration::MAX)
    }
}

#[test]
fn bar_blocked_by_overlay_layer_does_nothing() {
    let mut h = BarH::new(true);
    // lay out twice so hit rects exist
    h.frame(vec![]);
    h.frame(vec![]);
    let arrow = egui::pos2(10.0, 290.0); // bottom arrow cell
    h.frame(vec![Event::PointerMoved(arrow)]);
    h.frame(vec![Event::PointerButton {
        pos: arrow,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    for _ in 0..12 {
        h.frame(vec![Event::PointerMoved(arrow)]);
    }
    h.frame(vec![Event::PointerButton {
        pos: arrow,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    assert_eq!(
        h.offset, 50.0,
        "an interactable layer above the bar must block its presses"
    );
}

#[test]
fn bar_unblocked_arrow_press_steps() {
    // Control for the overlay test: same press without the blocker works.
    let mut h = BarH::new(false);
    h.frame(vec![]);
    h.frame(vec![]);
    let arrow = egui::pos2(10.0, 290.0);
    h.frame(vec![Event::PointerMoved(arrow)]);
    h.frame(vec![Event::PointerButton {
        pos: arrow,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![Event::PointerButton {
        pos: arrow,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    assert_eq!(h.offset, 51.0, "plain arrow press steps +1");
}

#[test]
fn bar_slide_to_other_zone_does_not_fire_again() {
    let mut h = BarH::new(false);
    h.frame(vec![]);
    h.frame(vec![]);
    let up = egui::pos2(10.0, 10.0); // top arrow cell
    let down = egui::pos2(10.0, 290.0); // bottom arrow cell
    h.frame(vec![Event::PointerMoved(up)]);
    h.frame(vec![Event::PointerButton {
        pos: up,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]);
    // The initial press fired exactly one -1 step: 50 -> 49.
    assert_eq!(h.offset, 49.0, "initial arrow press fires once");
    // Slide to the OTHER arrow cell while held and sit there ~0.7 s.
    for i in 1..=4 {
        let p = egui::pos2(10.0, 10.0 + (280.0 * i as f32 / 4.0));
        h.frame(vec![Event::PointerMoved(p)]);
    }
    for _ in 0..14 {
        h.frame(vec![Event::PointerMoved(down)]);
    }
    h.frame(vec![Event::PointerButton {
        pos: down,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    h.frame(vec![]);
    assert_eq!(
        h.offset, 49.0,
        "sliding into another zone must not fire from it, got {}",
        h.offset
    );
}

#[test]
fn bar_hold_repeat_paces_repaint_every_frame() {
    let mut h = BarH::new(false);
    h.frame(vec![]);
    h.frame(vec![]);
    let up = egui::pos2(10.0, 10.0);
    h.frame(vec![Event::PointerMoved(up)]);
    let mut delays = vec![];
    delays.push(h.frame(vec![Event::PointerButton {
        pos: up,
        button: PointerButton::Primary,
        pressed: true,
        modifiers: Modifiers::NONE,
    }]));
    // Hold past the 0.4 s repeat threshold into repeat territory.
    for _ in 0..14 {
        delays.push(h.frame(vec![Event::PointerMoved(up)]));
    }
    h.frame(vec![Event::PointerButton {
        pos: up,
        button: PointerButton::Primary,
        pressed: false,
        modifiers: Modifiers::NONE,
    }]);
    assert!(
        h.offset < 49.0,
        "the repeat actually fired while held, offset {}",
        h.offset
    );
    for (i, d) in delays.iter().enumerate() {
        assert!(
            *d <= std::time::Duration::from_millis(60),
            "frame {i} of a held press must pace the next repeat, delay {d:?}"
        );
    }
}

// ------------------------------------------------------------------
// D3: keyboard navigation repaints immediately
// ------------------------------------------------------------------

#[test]
fn list_keyboard_nav_repaints_same_frame() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.frame(vec![]);
    let d = h.frame_out(vec![key_ev(egui::Key::ArrowDown, true, Modifiers::NONE)]);
    assert_eq!(
        d,
        std::time::Duration::ZERO,
        "list nav must schedule an immediate repaint"
    );
}

#[test]
fn tree_keyboard_nav_repaints_same_frame() {
    let mut h = H::new(40, 640.0, 400.0);
    h.app.sh.tree_focused = true;
    h.frame(vec![]);
    let d = h.frame_out(vec![key_ev(egui::Key::ArrowDown, true, Modifiers::NONE)]);
    assert_eq!(
        d,
        std::time::Duration::ZERO,
        "tree nav must schedule an immediate repaint"
    );
}

// ------------------------------------------------------------------
// D4: tree Left/Right semantics + item-granular visibility
// ------------------------------------------------------------------

#[test]
fn tree_left_right_semantics() {
    let mut h = H::new(40, 640.0, 400.0);
    h.app.sh.tree_focused = true;
    h.frame(vec![]);
    // Move into the first child.
    h.key(egui::Key::ArrowDown);
    assert!(matches!(h.app.sh.sel, wdm::appcore::Sel::AllCat(_)));
    // Left on a child selects its parent root.
    h.key(egui::Key::ArrowLeft);
    assert_eq!(
        h.app.sh.sel,
        wdm::appcore::Sel::All,
        "left on a child selects the parent"
    );
    assert!(h.app.sh.tree_open[0], "parent stays expanded");
    // Left on the expanded root collapses it.
    h.key(egui::Key::ArrowLeft);
    assert!(!h.app.sh.tree_open[0], "left collapses the expanded root");
    // Left on the collapsed root: nothing (still collapsed, same sel).
    h.key(egui::Key::ArrowLeft);
    assert!(!h.app.sh.tree_open[0], "left on collapsed root is a no-op");
    assert_eq!(h.app.sh.sel, wdm::appcore::Sel::All);
    // Right on the collapsed root expands it.
    h.key(egui::Key::ArrowRight);
    assert!(h.app.sh.tree_open[0], "right expands the collapsed root");
    assert_eq!(
        h.app.sh.sel,
        wdm::appcore::Sel::All,
        "expansion keeps the selection"
    );
    // Right on the expanded root enters the first selectable child.
    h.key(egui::Key::ArrowRight);
    assert!(
        matches!(h.app.sh.sel, wdm::appcore::Sel::AllCat(_)),
        "right enters the first child, got {:?}",
        h.app.sh.sel
    );
    // Right on a child: nothing.
    let before = h.app.sh.sel;
    h.key(egui::Key::ArrowRight);
    assert_eq!(h.app.sh.sel, before, "right on a child is a no-op");
}

#[test]
fn tree_scroll_into_view_is_item_granular() {
    let mut h = H::new(40, 640.0, 400.0);
    h.app.sh.tree_focused = true;
    h.app.sh.tree_open = [true; 5];
    h.frame(vec![]);
    h.frame(vec![]);
    let (_inner, row_h, _sb) = tree_metrics(&h);
    // Walk down to the last selectable row.
    h.key(egui::Key::End);
    let model_rows = {
        let model = h.app.core.tree_model();
        count_tree_rows(&h.app.sh, &model)
    };
    let g = h.geo();
    let inner = g.tree.unwrap();
    let view_h = inner.height();
    let page_rows = (view_h / row_h).floor().max(1.0);
    // The selected row index (visible-row index): find it.
    let sel_i = {
        // rebuild the visible rows the same way tree::rows does
        let model = h.app.core.tree_model();
        let mut idx = None;
        let mut n = 0usize;
        for (ri, root) in model.iter().enumerate() {
            if root.sel == Some(h.app.sh.sel) {
                idx = Some(n);
            }
            n += 1;
            if h.app.sh.tree_open[ri] {
                for c in root.children.iter() {
                    if c.sel == Some(h.app.sh.sel) {
                        idx = Some(n);
                    }
                    n += 1;
                }
            }
        }
        idx.expect("selected row is visible")
    };
    let scr = h.app.sh.tree_scroll;
    let top = sel_i as f32 * row_h;
    assert!(top >= scr - 0.001, "row top {top} not below scroll {scr}");
    assert!(
        top + row_h <= scr + page_rows * row_h + 0.001,
        "row bottom {} must be inside the whole-row page (scroll {scr}, page_rows {page_rows}, row_h {row_h})",
        top + row_h
    );
    // And the scroll offset is a whole number of rows.
    assert!(
        (scr / row_h - (scr / row_h).round()).abs() < 0.001,
        "tree scroll stays item-granular, got {scr}"
    );
    let _ = model_rows;
}

// ------------------------------------------------------------------
// D5: shift+arrow with no anchor behaves like a plain selection
// ------------------------------------------------------------------

#[test]
fn list_shift_arrow_without_anchor_selects_then_extends() {
    let mut h = H::new(150, 1200.0, 800.0);
    h.frame(vec![]);
    assert!(h.app.sh.anchor.is_none(), "fresh state has no anchor");
    // Shift+Down with no anchor: plain-select row 0 and set the anchor.
    h.keym(egui::Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(
        h.app.sh.sel_ids.len(),
        1,
        "shift+down with no anchor selects the row"
    );
    assert!(h.app.sh.anchor.is_some(), "the anchor is now set");
    // Shift+Down again: extends from the anchor.
    h.keym(egui::Key::ArrowDown, Modifiers::SHIFT);
    assert_eq!(h.app.sh.sel_ids.len(), 2, "second shift+down extends");
}

/// UI-1: a selection never outlives the tree view — rows the new view
/// doesn't show drop out, so Delete/Stop can't act on hidden downloads.
#[test]
fn tree_change_drops_hidden_rows_from_the_selection() {
    let mut h = H::new(5, 1200.0, 800.0);
    h.app.core.items[0].state = DLState::Downloading; // the one unfinished row
    h.app.sh.sel_ids = vec![1, 2, 3];
    h.app.sh.sel = wdm::appcore::Sel::Unfinished;
    h.frame(vec![]);
    assert_eq!(h.app.sh.sel_ids, vec![1], "hidden rows left the selection");
}
