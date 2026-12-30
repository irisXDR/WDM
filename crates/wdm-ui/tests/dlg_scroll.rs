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

//! Dialog-control scrolling regressions: the SysListView32, LISTBOX,
//! SysTreeView32 and multiline EDIT inside dlgrt-rendered dialogs must
//! follow the wheel, the scrollbars and the keyboard, with per-control
//! state persisting across frames. Real dialog layouts (D139's browser
//! list, D241's grabber tree), real rendering (`DialogManager::show`)
//! on ONE persistent egui::Context — headless, MemPersist,
//! NullPlatform, temp dirs only.

use std::sync::Arc;

use eframe::egui::{
    self, Event, Modifiers, MouseWheelSource, MouseWheelUnit, PointerButton, Pos2, TouchPhase,
};
use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DialogManager, TvItem};

fn core() -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_dlgscroll_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    let _ = std::fs::create_dir_all(&st.download_dir);
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        st,
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(Arc::new(MemPersist::new())),
    )
}

struct Probe;
impl DialogLogic for Probe {
    fn init(&mut self, _d: &mut wdm_ui::dlgrt::DlgCtx, _core: &mut AppCore) {}
    fn event(&mut self, _d: &mut wdm_ui::dlgrt::DlgCtx, _core: &mut AppCore, _ev: DEvent) -> Act {
        Act::None
    }
}

fn wheelm(dx: f32, dy: f32, modifiers: Modifiers) -> Event {
    Event::MouseWheel {
        unit: MouseWheelUnit::Line,
        delta: egui::vec2(dx, dy),
        phase: TouchPhase::Move,
        source: MouseWheelSource::Unknown,
        modifiers,
    }
}

fn key_ev(k: egui::Key, pressed: bool, modifiers: Modifiers) -> Event {
    Event::Key {
        key: k,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers,
    }
}

struct H {
    ctx: egui::Context,
    mgr: DialogManager,
    core: AppCore,
    uid: u64,
    t: f64,
    size: egui::Vec2,
}

impl H {
    fn open(tpl: &'static wdm::layouts::Dlg) -> H {
        Self::with_dialog(tpl, Probe, core())
    }

    fn with_dialog(
        tpl: &'static wdm::layouts::Dlg,
        logic: impl DialogLogic + 'static,
        mut core: AppCore,
    ) -> H {
        let mut mgr = DialogManager::new();
        let uid = mgr.open(tpl, "test", false, Box::new(logic), &mut core);
        let mut h = H {
            ctx: egui::Context::default(),
            mgr,
            core,
            uid,
            t: 0.0,
            size: egui::vec2(1400.0, 1000.0),
        };
        wdm_ui::theme::apply(&h.ctx);
        // Two settle frames: window positions itself, rects exist for
        // hit-testing.
        h.frame(vec![]);
        h.frame(vec![]);
        h
    }

    fn frame(&mut self, events: Vec<Event>) {
        let inp = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(Pos2::ZERO, self.size)),
            time: Some(self.t),
            events,
            ..egui::RawInput::default()
        };
        self.t += 0.05;
        let ctx = self.ctx.clone();
        let mgr = &mut self.mgr;
        let core = &mut self.core;
        let mut out = ctx.run_ui(inp, |ui| {
            let ctx = ui.ctx().clone();
            mgr.show(&ctx, core);
        });
        out.textures_delta.clear();
    }

    /// Park the pointer at `p`, then deliver `events`, then settle.
    fn at(&mut self, p: Pos2, events: Vec<Event>) {
        self.frame(vec![Event::PointerMoved(p)]);
        self.frame(events);
        self.frame(vec![]);
    }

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

    fn key(&mut self, k: egui::Key) {
        let m = Modifiers::NONE;
        self.frame(vec![Event::ModifiersChanged(m), key_ev(k, true, m)]);
        self.frame(vec![key_ev(k, false, m)]);
    }

    /// Dialog-space rect of a template control: `fitted` is keyed by
    /// control INDEX (statics share ids), so resolve id → index first.
    fn tpl_rect(&self, id: i32) -> egui::Rect {
        let d = self.mgr.top().expect("dialog open");
        let idx = d
            .tpl
            .ctls
            .iter()
            .position(|c| c.id == id)
            .unwrap_or_else(|| panic!("control {id} in template")) as i32;
        d.fitted[&(0, idx)]
    }

    /// Screen rect of a dialog-space rect: window pos + caption band.
    fn to_screen(&self, r: egui::Rect) -> egui::Rect {
        let d = self.mgr.top().expect("dialog open");
        let cap = wdm_ui::theme::caption_h(&self.ctx);
        let pos = d.pos.expect("window positioned");
        r.translate(egui::vec2(pos.x, pos.y + cap))
    }

    /// Center of template control `id` (scope 0) in screen coords.
    fn ctl_center(&self, id: i32) -> Pos2 {
        self.to_screen(self.tpl_rect(id)).center()
    }

    /// Screen rect of a spawned control, given its spawn_ctl template
    /// rect — the renderer uses the plain du conversion for those.
    fn spawned_rect(&self, x: i32, y: i32, w: i32, h: i32) -> egui::Rect {
        let r = egui::Rect::from_min_size(
            egui::pos2(
                wdm_ui::dlgrt::du_px_x(x) as f32,
                wdm_ui::dlgrt::du_px_y(y) as f32,
            ),
            egui::vec2(
                wdm_ui::dlgrt::du_px_x(w) as f32,
                wdm_ui::dlgrt::du_px_y(h) as f32,
            ),
        );
        self.to_screen(r)
    }

    fn scroll(&self, id: i32) -> (f32, f32) {
        self.mgr.top().unwrap().ctx.ctl_scroll_pos(0, id)
    }

    fn ctx(&mut self) -> &mut wdm_ui::dlgrt::DlgCtx {
        self.mgr.stack_test_mut(self.uid)
    }
}

// ------------------------------------------------------------- fixture

/// D139's browser list (SysListView32 id 1351, 241x75 du) with two
/// 110px columns and `rows` rows — vertical overflow guaranteed past
/// ~7 rows, horizontal overflow at 220px content over ~230px client.
fn fill_lv(h: &mut H, rows: i32) {
    let d = h.ctx();
    d.lv_col(1351, 0, "Browser", 110);
    d.lv_col(1351, 1, "Type", 110);
    for i in 0..rows {
        let a = format!("browser-{i:02}");
        d.lv_row(1351, i, &[&a, "x"]);
    }
}

// ------------------------------------------------------------- tests

#[test]
fn lv_wheel_scrolls_rows_and_clamps() {
    let mut h = H::open(&wdm::layouts::D139);
    fill_lv(&mut h, 30);
    h.frame(vec![]);
    assert_eq!(h.scroll(1351), (0.0, 0.0), "starts at rest");

    // One detent toward the user (delta.y < 0) = 3 rows down.
    let c = h.ctl_center(1351);
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    let (v, _) = h.scroll(1351);
    assert!(v >= 3.0, "one detent = 3 rows, got {v}");

    // Persistence: a frame with no input must not move the offset.
    h.frame(vec![]);
    assert_eq!(h.scroll(1351).0, v, "offset persists across frames");

    // Scrolling back up past the top clamps at exactly 0.
    for _ in 0..6 {
        h.at(c, vec![wheelm(0.0, 1.0, Modifiers::NONE)]);
    }
    assert_eq!(h.scroll(1351).0, 0.0, "clamped at top");

    // Scrolling far down clamps at the last whole-row page.
    for _ in 0..30 {
        h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    }
    let vend = h.scroll(1351).0;
    assert!(vend > 10.0, "reached the bottom region, got {vend}");
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    assert_eq!(h.scroll(1351).0, vend, "clamped at bottom");
}

#[test]
fn lv_shift_wheel_scrolls_columns_horizontally() {
    let mut h = H::open(&wdm::layouts::D139);
    fill_lv(&mut h, 30);
    h.frame(vec![]);
    let c = h.ctl_center(1351);
    // Shift+vertical wheel turns sideways (px-granular). Note the
    // listview's last column is LVSCW_AUTOSIZE_FILL, so the content
    // width is the client width and the horizontal range is exactly
    // the vertical bar's width once rows overflow.
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::SHIFT)]);
    let (v, x) = h.scroll(1351);
    assert!(x > 0.0, "shift-wheel moved horizontally, got x={x}");
    assert_eq!(v, 0.0, "no vertical movement from a shifted detent");
    // Back to the left edge, then the horizontal wheel component
    // moves it too.
    for _ in 0..20 {
        h.at(c, vec![wheelm(0.0, 1.0, Modifiers::SHIFT)]);
    }
    assert_eq!(h.scroll(1351).1, 0.0, "clamped at left");
    h.at(c, vec![wheelm(-1.0, 0.0, Modifiers::NONE)]);
    assert!(
        h.scroll(1351).1 > 0.0,
        "delta.x scrolls right, x={}",
        h.scroll(1351).1
    );
    // Far right clamps: more wheeling no longer moves it.
    for _ in 0..20 {
        h.at(c, vec![wheelm(0.0, -1.0, Modifiers::SHIFT)]);
    }
    let xmax = h.scroll(1351).1;
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::SHIFT)]);
    assert_eq!(h.scroll(1351).1, xmax, "clamped at the right edge");
}

#[test]
fn lv_keyboard_end_scrolls_selection_into_view() {
    let mut h = H::open(&wdm::layouts::D139);
    fill_lv(&mut h, 30);
    h.frame(vec![]);
    // Focus the list by clicking its first row, then End jumps to the
    // last row — user keyboard navigation ensures visibility (unlike
    // programmatic selection).
    let c = h.ctl_center(1351);
    let r = h.to_screen(h.tpl_rect(1351));
    let row0 = r.min + egui::vec2(20.0, 8.0);
    h.click(row0);
    assert_eq!(h.scroll(1351).0, 0.0, "click at top does not scroll");
    h.key(egui::Key::End);
    h.frame(vec![]);
    let v = h.scroll(1351).0;
    assert!(v > 10.0, "End scrolled the last row into view, v={v}");
    let sel = h.mgr.top().unwrap().ctx.lv_sel(1351);
    assert_eq!(sel, 29, "End selected the last row");
    // Home returns to the top.
    h.key(egui::Key::Home);
    h.frame(vec![]);
    assert_eq!(h.scroll(1351).0, 0.0, "Home scrolled back to the top");
    assert_eq!(h.mgr.top().unwrap().ctx.lv_sel(1351), 0);
    let _ = c;
}

#[test]
fn sorted_list_navigation_keeps_insertion_indices_and_stable_ties() {
    use wdm_ui::dlgrt::style::{LVS_SORTASCENDING, LVS_SORTDESCENDING};

    let id = 5000;
    for (sort, expected) in [
        (LVS_SORTASCENDING, [1, 2, 3, 0]),
        (LVS_SORTDESCENDING, [0, 3, 1, 2]),
    ] {
        let mut h = H::open(&wdm::layouts::D139);
        let d = h.ctx();
        d.show(1351, false);
        d.spawn_ctl(
            0,
            wdm::layouts::K::LvReport,
            id,
            8,
            24,
            128,
            48,
            0x50010001 | sort,
        );
        d.lv_col(id, 0, "Name", -2);
        for (i, name) in ["Zulu", "alpha", "ALPHA", "Beta"].into_iter().enumerate() {
            d.lv_row(id, i as i32, &[name]);
        }
        h.frame(vec![]);
        h.click(h.spawned_rect(8, 24, 128, 48).center());
        h.key(egui::Key::Home);
        assert_eq!(h.ctx().lv_sel(id), expected[0]);
        for index in &expected[1..] {
            h.key(egui::Key::ArrowDown);
            assert_eq!(h.ctx().lv_sel(id), *index);
        }
        h.key(egui::Key::End);
        assert_eq!(h.ctx().lv_sel(id), expected[3]);
    }
}

#[test]
fn lv_programmatic_selection_does_not_scroll() {
    let mut h = H::open(&wdm::layouts::D139);
    fill_lv(&mut h, 30);
    h.frame(vec![]);
    // Win32 listview: LVM_SETITEM selection never scrolls.
    h.ctx().lv_set_sel(1351, 29);
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(
        h.scroll(1351).0,
        0.0,
        "programmatic selection must not scroll a listview"
    );
}

#[test]
fn lv_scrollbar_arrow_steps_one_row() {
    let mut h = H::open(&wdm::layouts::D139);
    fill_lv(&mut h, 30);
    h.frame(vec![]);
    // The vertical bar hugs the control's right edge; the down arrow
    // is its bottom cell. One click = one row.
    let r = h.to_screen(h.tpl_rect(1351));
    let sbw = wdm_ui::win32m::Sys::get(wdm_ui::theme::m(&h.ctx)).scroll;
    // Bottom arrow cell of the vertical bar: the bar runs along the
    // right edge but stops above the horizontal bar.
    let arrow = egui::pos2(r.max.x - sbw * 0.5 - 1.0, r.max.y - sbw * 1.5 - 1.0);
    h.click(arrow);
    let v = h.scroll(1351).0;
    assert!(v >= 1.0, "arrow press stepped a row, v={v}");
}

#[test]
fn listbox_wheel_and_programmatic_ensure_visible() {
    let mut h = H::open(&wdm::layouts::D139);
    // A listbox spawned into the dialog exactly like the production
    // dialogs spawn theirs (queues_info / url_list use spawn_ctl).
    let list_id = 7701;
    {
        let d = h.ctx();
        d.spawn_ctl(
            0,
            wdm::layouts::K::ListBox,
            list_id,
            13,
            96,
            100,
            60,
            0x50000000,
        );
        for i in 0..40 {
            d.list_add(list_id, &format!("item-{i:02}"));
        }
    }
    h.frame(vec![]);
    h.frame(vec![]);
    let c = h.spawned_rect(13, 96, 100, 60).center();
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    assert!(h.scroll(list_id).0 >= 3.0, "wheel scrolled the listbox");
    // Win32 listbox: ANY selection change ensures visibility — the
    // programmatic LB_SETCURSEL case included.
    h.ctx().list_set_sel(list_id, 39);
    h.frame(vec![]);
    let v = h.scroll(list_id).0;
    assert!(v > 10.0, "programmatic selection ensured visibility, v={v}");
    // And keyboard nav from there: Home goes back to the top.
    let inside = h.spawned_rect(13, 96, 100, 60).center();
    h.click(inside);
    h.key(egui::Key::Home);
    h.frame(vec![]);
    assert_eq!(h.scroll(list_id).0, 0.0, "Home returned to the top");
    assert_eq!(h.mgr.top().unwrap().ctx.list_sel(list_id), 0);
}

#[test]
fn listbox_no_scroll_when_content_fits() {
    let mut h = H::open(&wdm::layouts::D139);
    let list_id = 7702;
    {
        let d = h.ctx();
        d.spawn_ctl(
            0,
            wdm::layouts::K::ListBox,
            list_id,
            13,
            96,
            100,
            60,
            0x50000000,
        );
        for i in 0..3 {
            d.list_add(list_id, &format!("i{i}"));
        }
    }
    h.frame(vec![]);
    h.frame(vec![]);
    let c = h.spawned_rect(13, 96, 100, 60).center();
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    assert_eq!(h.scroll(list_id).0, 0.0, "nothing to scroll when it fits");
}

#[test]
fn tree_wheel_arrows_and_keyboard() {
    let mut h = H::open(&wdm::layouts::D241);
    // D241's grabber tree (SysTreeView32 id 1431, 101x244 du): one
    // root per top-level node plus children under the first, so both
    // expansion and overflow are exercised.
    let tree = 1431;
    {
        let d = h.ctx();
        let root = d.tv_add(tree, None, "root", 0);
        for i in 0..30 {
            d.tv_add(tree, Some(root), &format!("child-{i:02}"), 0);
        }
        for i in 0..10 {
            d.tv_add(tree, None, &format!("top-{i:02}"), 0);
        }
        d.tv_expand(tree, root);
    }
    h.frame(vec![]);
    h.frame(vec![]);
    assert_eq!(h.scroll(tree), (0.0, 0.0), "starts at rest");

    let c = h.ctl_center(tree);
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    assert!(h.scroll(tree).0 >= 3.0, "wheel scrolled the tree");

    // Focus with a click on the root row, then keyboard: End ensures
    // the last visible row is in view, Home returns.
    let r = h.to_screen(h.tpl_rect(tree));
    let row0 = r.min + egui::vec2(30.0, 6.0);
    h.click(row0);
    h.key(egui::Key::End);
    h.frame(vec![]);
    assert!(
        h.scroll(tree).0 > 10.0,
        "End scrolled the tree selection into view"
    );
    h.key(egui::Key::Home);
    h.frame(vec![]);
    assert_eq!(h.scroll(tree).0, 0.0, "Home back to top");

    // Left/Right semantics: Right on the expanded root enters its
    // first child; Left on the child reselects the parent; Left on
    // the expanded parent collapses it.
    h.key(egui::Key::Home); // root selected
    h.frame(vec![]);
    h.key(egui::Key::ArrowRight);
    h.frame(vec![]);
    assert_eq!(
        h.mgr.top().unwrap().ctx.tv_sel(tree),
        2,
        "Right entered the first child"
    );
    h.key(egui::Key::ArrowLeft);
    h.frame(vec![]);
    assert_eq!(
        h.mgr.top().unwrap().ctx.tv_sel(tree),
        1,
        "Left on the child reselected the parent"
    );
    h.key(egui::Key::ArrowLeft);
    h.frame(vec![]);
    // Collapsed now: children hidden, so the row count shrinks — the
    // scroll offset re-clamps but stays valid.
    let _ = h.scroll(tree);
    // Right re-expands the collapsed root without moving the selection.
    h.key(egui::Key::ArrowRight);
    h.frame(vec![]);
    assert_eq!(
        h.mgr.top().unwrap().ctx.tv_sel(tree),
        1,
        "expansion does not move the selection"
    );
}

#[test]
fn tree_programmatic_selection_ensures_visible() {
    let mut h = H::open(&wdm::layouts::D241);
    let tree = 1431;
    let mut last = TvItem(0);
    {
        let d = h.ctx();
        for i in 0..40 {
            last = d.tv_add(tree, None, &format!("n-{i:02}"), 0);
        }
    }
    h.frame(vec![]);
    h.frame(vec![]);
    h.ctx().tv_select(tree, last);
    h.frame(vec![]);
    assert!(
        h.scroll(tree).0 > 10.0,
        "programmatic tree selection scrolled it into view, v={}",
        h.scroll(tree).0
    );
}

#[test]
fn edit_multiline_wheel_scrolls_lines() {
    let mut h = H::open(&wdm::layouts::D139);
    // A WS_VSCROLL multiline edit spawned like production spawns
    // controls; filled with more wrapped lines than the box shows.
    let edit_id = 7703;
    {
        let d = h.ctx();
        d.spawn_ctl(
            0,
            wdm::layouts::K::EditMulti,
            edit_id,
            13,
            96,
            120,
            40,
            0x50200004, // WS_VISIBLE|WS_CHILD multiline + WS_VSCROLL(0x200000)
        );
        let mut text = String::new();
        for i in 0..30 {
            text.push_str(&format!("line number {i:02} of the text\n"));
        }
        d.set_txt(edit_id, &text);
    }
    h.frame(vec![]);
    h.frame(vec![]);
    let c = h.spawned_rect(13, 96, 120, 40).center();
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    let v = h.scroll(edit_id).0;
    assert!(v >= 3.0, "wheel scrolled the unfocused edit, v={v}");
    // Clamp at the bottom.
    for _ in 0..20 {
        h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    }
    let vend = h.scroll(edit_id).0;
    h.at(c, vec![wheelm(0.0, -1.0, Modifiers::NONE)]);
    assert_eq!(h.scroll(edit_id).0, vend, "edit clamped at bottom");
}

#[test]
fn offline_help_can_be_scrolled_and_keeps_its_text_on_keypress() {
    let mut core = core();
    core.settings.desktop_language = wdm::model::DesktopLanguage::German;
    let mut h = H::with_dialog(
        &wdm_ui::dialogs::HELP_TOPIC,
        wdm_ui::dialogs::HelpTopic::Grabber,
        core,
    );
    let body = 1005;
    let help = h.ctx().txt(body);
    let long_help = help.repeat(4);
    h.ctx().set_txt(body, &long_help);
    h.frame(vec![]);
    let p = h.ctl_center(body);
    h.at(p, vec![wheelm(0.0, -3.0, Modifiers::NONE)]);
    assert!(h.scroll(body).0 > 0.0);
    h.click(p);
    h.frame(vec![Event::Text("changed".into())]);
    h.key(egui::Key::Backspace);
    assert_eq!(h.ctx().txt(body), long_help);
    h.click(h.ctl_center(1079));
    assert!(h.mgr.top().is_none());
}
