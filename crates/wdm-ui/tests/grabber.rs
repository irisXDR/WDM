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

//! Site Grabber dialogs: the wizard's steps, templates and checks, the
//! Advanced half, finishing into the grabber window, the window's views,
//! checks and "add to main list", and the helper dialogs (filters,
//! settings, save / load, schedule). No network: projects carry sample
//! results.

use std::sync::Arc;

use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::grabber::{FileStatus, GrabFile, GrabPage, SaveMode};
use wdm::model::{Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::dialogs::grabber::{self as g, GrabExplorer, GrabWizard};
use wdm_ui::dialogs::grabber_dlgs as gd;
use wdm_ui::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, TvItem};

fn core() -> AppCore {
    let dir = std::env::temp_dir().join(format!(
        "wdm_ui_grab_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    let mut st = Settings {
        download_dir: dir.join("dl"),
        ..Settings::default()
    };
    for c in st.categories.iter_mut() {
        c.dir = None;
    }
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

fn cmd(scope: usize, id: i32) -> DEvent {
    DEvent::Cmd { scope, id }
}

fn notify(scope: usize, id: i32, code: i32) -> DEvent {
    DEvent::Notify { scope, id, code }
}

fn dialog_frame(
    ctx: &eframe::egui::Context,
    dialogs: &mut wdm_ui::dlgrt::DialogManager,
    core: &mut AppCore,
) {
    let mut out = ctx.run_ui(Default::default(), |ui| dialogs.show(ui.ctx(), core));
    out.textures_delta.clear();
}

/// Wizard pages are scopes 1..4 (added in step order).
const P1: usize = 1;
const P2: usize = 2;
const P3: usize = 3;
const P4: usize = 4;

fn wizard(core: &mut AppCore, start: &str) -> (DlgCtx, GrabWizard, g::Session) {
    let s = g::new_session(core, start);
    let mut w = GrabWizard::new(s.clone());
    let mut d = DlgCtx::new(&wdm::layouts::D239);
    w.init(&mut d, core);
    (d, w, s)
}

/// Run a child dialog an `Act::Open` returned: init it, then feed `ev`.
fn child(act: Act, core: &mut AppCore) -> (DlgCtx, Box<dyn DialogLogic>, u32) {
    let (tpl, mut l) = match act {
        Act::Open { tpl, logic, .. } | Act::CloseThenOpen { tpl, logic, .. } => (tpl, logic),
        _ => panic!("expected a dialog"),
    };
    let mut d = DlgCtx::new(tpl);
    l.init(&mut d, core);
    (d, l, tpl.id)
}

fn tip_text(act: Act, core: &mut AppCore) -> String {
    let (d, _, id) = child(act, core);
    assert_eq!(id, 147, "a tip");
    d.txt(1203)
}

#[test]
fn wizard_steps_titles_and_checks() {
    let mut core = core();
    let (mut d, mut w, s) = wizard(&mut core, "");
    assert_eq!(
        d.pending_title(),
        Some("WDM Site Grabber. Step 1 --- Set start page")
    );
    assert_eq!(d.at(P1).txt(1411), "project_1");
    assert_eq!(d.at(P1).combo_item_text(1443, 0), "Custom settings");
    assert_eq!(
        d.at(P1).combo_item_text(1443, 6),
        "Complete start page with all pictures, styles, and scripts for offline browsing"
    );
    assert!(!d.is_enabled(1429), "no Back on step 1");
    assert!(!d.at(P1).is_enabled(1033), "login off");
    // Next without a start page.
    let a = w.event(&mut d, &mut core, cmd(0, 1430));
    assert!(matches!(a, Act::Open { .. }));
    assert_eq!(s.borrow().step, 0);
    d.at(P1).set_txt(1402, "www.example.com/files/");
    d.at(P1).set_chk(1439, true);
    w.event(&mut d, &mut core, cmd(P1, 1439));
    assert!(d.at(P1).is_enabled(1033));
    let a = w.event(&mut d, &mut core, cmd(0, 1430));
    assert!(matches!(a, Act::Open { .. }), "login asked for");
    d.at(P1).set_chk(1439, false);
    w.event(&mut d, &mut core, cmd(0, 1430));
    assert_eq!(s.borrow().step, 1);
    assert_eq!(s.borrow().project.start, "http://www.example.com/files/");
    assert_eq!(
        d.pending_title(),
        Some("WDM Site Grabber. Step 2 --- Save files to")
    );
    assert!(d.at(P2).chk(1357), "by category by default");
    assert!(!d.at(P2).is_enabled(1031));
    w.event(&mut d, &mut core, cmd(0, 1430));
    assert_eq!(
        d.pending_title(),
        Some("WDM Site Grabber. Step 3 --- Set explorer filters")
    );
    assert_eq!(d.at(P3).txt(1406), "2");
    assert!(
        d.at(P3).chk(1493),
        "www. start: all sites within the main domain"
    );
    w.event(&mut d, &mut core, cmd(0, 1430));
    assert_eq!(
        d.pending_title(),
        Some("WDM Site Grabber. Step 4 --- Set file filters")
    );
    assert_eq!(d.at(P4).combo_item_text(1404, 0), "All Files  ( *.* )");
    assert_eq!(
        d.at(P4).combo_item_text(1420, 0),
        "Don't use exclude filter"
    );
    w.event(&mut d, &mut core, cmd(0, 1429));
    assert_eq!(s.borrow().step, 2, "Back");
}

#[test]
fn templates_fill_later_steps() {
    let mut core = core();
    let (mut d, mut w, s) = wizard(&mut core, "http://example.com/");
    d.at(P1).combo_sel(1443, 3);
    w.event(
        &mut d,
        &mut core,
        notify(P1, 1443, wdm_ui::dlgrt::CBN_SELCHANGE),
    );
    assert!(d.at(P2).chk(1358));
    assert!(d.at(P2).is_enabled(1204));
    assert_eq!(s.borrow().project.save.category, "Video");
    assert!(d.at(P3).chk(1435), "whole site");
    assert!(!d.at(P3).is_enabled(1406));
    assert!(d.at(P4).combo_cur(1404) == 2, "Video Files");
    assert!(!d.at(P4).is_enabled(1420), "exclude only with All Files");
    assert!(d.at(P4).chk(1437));
    assert_eq!(s.borrow().project.name, "project_1", "the name stays");
}

#[test]
fn advanced_half_opens_and_collapses() {
    let mut core = core();
    let (mut d, mut w, s) = wizard(&mut core, "http://example.com/");
    assert!(d.extra_h_px() < 0.0, "collapsed");
    assert_eq!(d.at(P1).txt(1485), "Advanced >>");
    w.event(&mut d, &mut core, cmd(P1, 1485));
    assert_eq!(d.extra_h_px(), 0.0);
    assert_eq!(d.at(P1).txt(1485), "Advanced <<");
    assert!(s.borrow().adv[0]);
    // Step 2 has no Advanced half: collapsed again.
    w.event(&mut d, &mut core, cmd(0, 1430));
    assert!(d.extra_h_px() < 0.0);
}

#[test]
fn finishing_opens_the_grabber_window() {
    let mut core = core();
    // Nothing listens on port 9: exploring ends at once.
    let (mut d, mut w, s) = wizard(&mut core, "http://127.0.0.1:9/");
    for _ in 0..3 {
        w.event(&mut d, &mut core, cmd(0, 1430));
    }
    let a = w.event(&mut d, &mut core, cmd(0, 1430));
    match a {
        Act::CloseThenOpen { tpl, .. } => assert_eq!(tpl.id, 241),
        _ => panic!("expected the grabber window"),
    }
    assert!(s.borrow().run.is_some());
    assert!(s.borrow().dirty);
}

fn demo(core: &mut AppCore) -> (DlgCtx, GrabExplorer) {
    let mut e = g::explorer_demo(core);
    let mut d = DlgCtx::new(&wdm::layouts::D241);
    e.init(&mut d, core);
    (d, e)
}

fn find_node(d: &DlgCtx, text: &str) -> TvItem {
    (1..=d.tv_count(1431) as isize)
        .map(TvItem)
        .find(|it| d.tv_text(1431, *it) == text)
        .unwrap_or_else(|| panic!("node {text}"))
}

#[test]
fn window_views_checks_and_main_list() {
    let mut core = core();
    let (mut d, mut e) = demo(&mut core);
    assert_eq!(d.tv_text(1431, TvItem(1)), "Thumbnails View");
    assert_eq!(d.tv_text(1431, TvItem(2)), "All Files");
    assert_eq!(d.lv_count(1023), 10, "All Files selected");
    assert_eq!(d.lv_text(1023, 3, 0), "a.zip");
    assert_eq!(d.lv_text(1023, 3, 2), "2.00  KB");
    assert_eq!(d.lv_text(1023, 3, 3), "Complete");
    assert_eq!(d.lv_text(1023, 3, 4), "Archive A");
    assert!(d.lv_checked(1023, 3));
    // Link View: page2.html lists its own links.
    let it = find_node(&d, "page2.html");
    d.tv_select(1431, it);
    e.event(
        &mut d,
        &mut core,
        notify(0, 1431, wdm_ui::dlgrt::TVN_SELCHANGEDW),
    );
    assert_eq!(d.lv_count(1023), 4);
    // Folder View: the files folder.
    let it = find_node(&d, "files");
    d.tv_select(1431, it);
    e.event(
        &mut d,
        &mut core,
        notify(0, 1431, wdm_ui::dlgrt::TVN_SELCHANGEDW),
    );
    assert_eq!(d.lv_count(1023), 5);
    assert!(find_node(&d, "*.example.com sites").0 > 0);
    // Thumbnails: nothing downloaded that is a picture.
    d.tv_select(1431, TvItem(1));
    e.event(
        &mut d,
        &mut core,
        notify(0, 1431, wdm_ui::dlgrt::TVN_SELCHANGEDW),
    );
    assert_eq!(d.lv_text(1023, 0, 0), "No downloaded files");
    // Check all in All Files, then add to the main list.
    d.tv_select(1431, TvItem(2));
    e.event(
        &mut d,
        &mut core,
        notify(0, 1431, wdm_ui::dlgrt::TVN_SELCHANGEDW),
    );
    e.event(&mut d, &mut core, cmd(0, g::TB_CHECK_ALL));
    e.tick(&mut d, &mut core);
    assert!((0..10).all(|i| d.lv_checked(1023, i)));
    let a = e.event(&mut d, &mut core, cmd(0, g::TB_ADD_MAIN));
    assert_eq!(
        tip_text(a, &mut core).trim(),
        "10 files were added to the main WDM list."
    );
    assert_eq!(core.items.len(), 10);
    let a = core
        .items
        .iter()
        .find(|i| i.url.ends_with("a.zip"))
        .unwrap();
    assert_eq!(a.desc, "Archive A");
    // Unchecking a row reaches the project.
    e.event(&mut d, &mut core, cmd(0, g::TB_UNCHECK_ALL));
    e.tick(&mut d, &mut core);
    d.lv_check(1023, 0, true);
    e.event(
        &mut d,
        &mut core,
        notify(0, 1023, wdm_ui::dlgrt::LVN_ITEMCHANGED),
    );
    let a = e.event(&mut d, &mut core, cmd(0, g::TB_ADD_MAIN));
    assert!(tip_text(a, &mut core).contains("1 files were added"));
}

#[test]
fn window_back_returns_to_step_four() {
    let mut core = core();
    let (mut d, mut e) = demo(&mut core);
    match e.event(&mut d, &mut core, cmd(0, 1429)) {
        Act::CloseThenOpen { tpl, .. } => assert_eq!(tpl.id, 239),
        _ => panic!("expected the wizard"),
    }
}

#[test]
fn reopening_grabber_and_switching_saved_projects_use_one_window() {
    use eframe::egui::{self, Event, Key, Modifiers, ViewportId};
    let mut core = core();
    for (name, url) in [("A", "http://a.test/"), ("B", "http://b.test/")] {
        let mut project = core.grab_new_project(url);
        project.name = name.into();
        core.grab_save_project(&mut project).unwrap();
    }
    let mut sh = wdm_ui::shell::ShellState::new(Box::new(NullPlatform));
    let ctx = eframe::egui::Context::default();
    wdm_ui::theme::apply(&ctx);
    let frame = |sh: &mut wdm_ui::shell::ShellState, core: &mut AppCore| {
        dialog_frame(&ctx, &mut sh.dlgs, core)
    };
    g::open_saved_project(&mut sh, &mut core, "A");
    frame(&mut sh, &mut core);
    let uid = sh.dlgs.top().unwrap().uid;
    let url = |sh: &mut wdm_ui::shell::ShellState| sh.dlgs.stack_test_mut(uid).at(P1).txt(1402);
    assert_eq!(url(&mut sh), "http://a.test/");
    g::open_grabber(&mut sh, &mut core);
    let root = egui::Context::default();
    root.set_embed_viewports(false);
    wdm_ui::theme::apply(&root);
    let tree_frame =
        |sh: &mut wdm_ui::shell::ShellState, core: &mut AppCore, events, cached, native| {
            let mut input = egui::RawInput {
                events,
                focused: cached,
                ..Default::default()
            };
            input.viewports.entry(ViewportId::ROOT).or_default().focused = Some(native);
            let mut first_project = None;
            let mut output = root.run_ui(input, |ui| {
                let geo = wdm_ui::win32m::geo(
                    &root,
                    ui.max_rect(),
                    wdm_ui::theme::m(&root),
                    &core.settings,
                );
                wdm_ui::tree::draw(ui, &geo, sh, core);
                // Only Grabber is expanded, so its first project follows the four root rows.
                let id = ui.scope_id().with(("treerow", 4_usize, "A"));
                first_project = root.read_response(id).map(|r| r.rect.center());
            });
            output.textures_delta.clear();
            (first_project.unwrap(), output)
        };
    let taps = |keys: &[Key]| -> Vec<Event> {
        keys.iter()
            .flat_map(|&key| {
                [true, false].map(|pressed| Event::Key {
                    key,
                    physical_key: None,
                    pressed,
                    repeat: false,
                    modifiers: Modifiers::NONE,
                })
            })
            .collect()
    };
    let nodes = &core.tree_model()[3].children;
    let project_row = |name| {
        nodes
            .iter()
            .find(|row| row.label == name)
            .unwrap()
            .sel
            .unwrap()
    };
    sh.tree_open = [false, false, false, true, false];
    let (pos, _) = tree_frame(&mut sh, &mut core, vec![], false, false);
    let button = |pressed| Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Modifiers::NONE,
    };
    tree_frame(
        &mut sh,
        &mut core,
        vec![Event::PointerMoved(pos), button(true)],
        false,
        false,
    );
    let (_, clicked) = tree_frame(&mut sh, &mut core, vec![button(false)], false, false);
    assert_eq!(sh.sel, project_row("A"));
    assert!(sh.tree_focused);
    tree_frame(&mut sh, &mut core, taps(&[Key::ArrowDown]), true, true);
    assert_eq!(sh.sel, project_row("B"));
    assert!(clicked.viewport_output[&ViewportId::ROOT]
        .commands
        .contains(&egui::ViewportCommand::Focus));
    // A key queued just before the wizard became key must not move the background tree.
    tree_frame(&mut sh, &mut core, taps(&[Key::ArrowUp]), true, false);
    assert_eq!(sh.sel, project_row("B"));
    // Native focus can return before the cached focus notification. Preserve key order.
    tree_frame(
        &mut sh,
        &mut core,
        taps(&[Key::Enter, Key::ArrowUp]),
        false,
        true,
    );
    assert_eq!(sh.sel, project_row("A"));
    frame(&mut sh, &mut core);
    assert_eq!(url(&mut sh), "http://b.test/");
    tree_frame(&mut sh, &mut core, taps(&[Key::ArrowDown]), true, true);
    assert_eq!(sh.sel, project_row("B"));
    assert_eq!(sh.dlgs.top().unwrap().uid, uid);
    assert!(sh.dlgs.nth_title(1).is_none());

    sh.dlgs.stack_test_mut(uid).at(P1).set_txt(1402, "draft");
    sh.dlgs
        .send_event(uid, notify(P1, 1402, wdm_ui::dlgrt::EN_CHANGE), &mut core);
    g::open_saved_project(&mut sh, &mut core, "b");
    frame(&mut sh, &mut core);
    assert_eq!(url(&mut sh), "draft");
    assert_eq!(sh.dlgs.top().unwrap().uid, uid);
    for (answer, expected) in [(1202, "draft"), (1163, "http://a.test/")] {
        g::open_saved_project(&mut sh, &mut core, "A");
        frame(&mut sh, &mut core);
        let prompt = sh.dlgs.top().unwrap();
        assert_eq!(prompt.tpl.id, 391);
        let prompt_uid = prompt.uid;
        tree_frame(&mut sh, &mut core, taps(&[Key::ArrowUp]), true, true);
        assert_eq!(sh.sel, project_row("B"));
        g::open_grabber(&mut sh, &mut core);
        g::open_saved_project(&mut sh, &mut core, "B");
        frame(&mut sh, &mut core);
        assert_eq!(sh.dlgs.top().unwrap().uid, prompt_uid);
        sh.dlgs.send_event(prompt_uid, cmd(0, answer), &mut core);
        frame(&mut sh, &mut core);
        assert_eq!(url(&mut sh), expected);
        assert_eq!(sh.dlgs.top().unwrap().uid, uid);
        assert!(sh.dlgs.nth_title(1).is_none());
    }
}

#[test]
fn closing_results_after_the_save_prompt_closes_statistics() {
    let mut core = core();
    let session = g::new_session(&core, "");
    session.borrow_mut().dirty = true;
    let mut dialogs = wdm_ui::dlgrt::DialogManager::new();
    let results = dialogs.open(
        &wdm::layouts::D241,
        "Results",
        false,
        Box::new(GrabExplorer::new(session)),
        &mut core,
    );
    let ctx = eframe::egui::Context::default();
    wdm_ui::theme::apply(&ctx);
    dialog_frame(&ctx, &mut dialogs, &mut core);
    assert!(dialogs.is_open(271));
    dialogs.send_event(results, cmd(0, 1079), &mut core);
    let prompt = dialogs.top().unwrap();
    assert_eq!(prompt.tpl.id, 391);
    dialogs.send_event(prompt.uid, cmd(0, 1202), &mut core);
    dialog_frame(&ctx, &mut dialogs, &mut core);
    assert!(!dialogs.any_open());
}

#[test]
fn stats_belong_to_one_results_window_and_can_be_reopened() {
    let mut core = core();
    let (mut d, mut results) = demo(&mut core);
    let (mut other_d, mut other) = demo(&mut core);
    let (mut stats_d, mut stats, id) = child(results.tick(&mut d, &mut core), &mut core);
    assert_eq!(id, 271);
    let (mut other_stats_d, mut other_stats, _) =
        child(other.tick(&mut other_d, &mut core), &mut core);
    assert!(matches!(
        results.event(&mut d, &mut core, cmd(0, g::TB_STATS)),
        Act::None
    ));
    assert!(matches!(
        stats.event(&mut stats_d, &mut core, cmd(0, 2)),
        Act::Close
    ));
    drop(stats);
    assert!(matches!(results.tick(&mut d, &mut core), Act::None));
    let (mut stats_d, mut stats, _) = child(
        results.event(&mut d, &mut core, cmd(0, g::TB_STATS)),
        &mut core,
    );
    let replacement = results.event(&mut d, &mut core, cmd(0, 1429));
    assert!(matches!(replacement, Act::CloseThenOpen { .. }));
    drop(results);
    assert!(matches!(stats.tick(&mut stats_d, &mut core), Act::Close));
    assert!(matches!(
        other_stats.tick(&mut other_stats_d, &mut core),
        Act::None
    ));
}

#[test]
fn filters_add_edit_and_reject_duplicates() {
    let mut core = core();
    let (mut d, mut l, _) = child(
        Act::Open {
            tpl: &wdm::layouts::D244,
            title: String::new(),
            modal: true,
            logic: Box::new(gd::FiltersDlg::new_direct(true)),
        },
        &mut core,
    );
    assert_eq!(d.lv_count(1023), 8);
    assert_eq!(d.lv_text(1023, 1, 0), "Images Files");
    let (mut fd, mut fl, id) = child(l.event(&mut d, &mut core, cmd(0, 1423)), &mut core);
    assert_eq!(id, 245);
    fd.set_txt(1428, "Fonts");
    fd.set_txt(1040, "*.ttf,*.otf");
    assert!(matches!(
        fl.event(&mut fd, &mut core, cmd(0, 1)),
        Act::Close
    ));
    l.tick(&mut d, &mut core);
    assert_eq!(d.lv_count(1023), 9);
    assert_eq!(
        core.settings.grabber.include_filters.last().unwrap().mask,
        "*.ttf,*.otf"
    );
    let (mut fd, mut fl, _) = child(l.event(&mut d, &mut core, cmd(0, 1423)), &mut core);
    fd.set_txt(1428, "fonts");
    fd.set_txt(1040, "*.woff");
    let a = fl.event(&mut fd, &mut core, cmd(0, 1));
    assert!(tip_text(a, &mut core).contains("already exists"));
}

#[test]
fn settings_dialog_checks_numbers() {
    let mut core = core();
    let mut l = gd::GrabSettings;
    let mut d = DlgCtx::new(&wdm::layouts::D262);
    l.init(&mut d, &mut core);
    assert_eq!(d.txt(1465), "4");
    assert!(!d.is_enabled(1573), "no IE cache");
    d.set_txt(1465, "11");
    let a = l.event(&mut d, &mut core, cmd(0, 1));
    assert!(tip_text(a, &mut core).starts_with("Invalid number of files explored"));
    d.set_txt(1465, "6");
    d.set_chk(1518, false);
    assert!(matches!(l.event(&mut d, &mut core, cmd(0, 1)), Act::Close));
    assert_eq!(core.settings.grabber.explore_n, 6);
    assert!(!core.settings.grabber.link_text_desc);
}

#[test]
fn save_load_and_schedule_a_project() {
    let mut core = core();
    let s = g::new_session(&core, "http://example.com/");
    s.borrow_mut().project.results.files = vec![GrabFile {
        url: "http://example.com/a.zip".into(),
        matched: true,
        explored: true,
        status: FileStatus::None,
        ..Default::default()
    }];
    s.borrow_mut().project.results.pages = vec![GrabPage {
        url: "http://example.com/".into(),
        ..Default::default()
    }];
    s.borrow_mut().project.save.mode = SaveMode::Folder;
    let mut sp = gd::SaveProject::new(s.clone());
    let mut d = DlgCtx::new(&wdm::layouts::D269);
    sp.init(&mut d, &mut core);
    assert_eq!(d.txt(1505), "project_1");
    d.set_txt(1505, "Example");
    assert!(matches!(sp.event(&mut d, &mut core, cmd(0, 1)), Act::Close));
    assert_eq!(core.grab_projects()[0].name, "Example");
    assert_eq!(
        core.grab_projects()[0].results.files.len(),
        1,
        "results saved"
    );
    // Load it into another session: it has results → grabber window.
    let s2 = g::new_session(&core, "");
    let mut lp = gd::LoadProject::new(s2.clone());
    let mut d = DlgCtx::new(&wdm::layouts::D270);
    lp.init(&mut d, &mut core);
    assert_eq!(d.lv_text(1023, 0, 0), "Example");
    d.lv_set_sel(1023, 0);
    assert!(matches!(lp.event(&mut d, &mut core, cmd(0, 1)), Act::Close));
    assert_eq!(s2.borrow().project.name, "Example");
    assert!(s2.borrow().open_explorer && s2.borrow().run.is_some());
    // Schedule: every 2 hours, explore only.
    let mut sc = gd::ScheduleDlg::new("Example".into(), Some(s2.clone()));
    let mut d = DlgCtx::new(&wdm::layouts::D284);
    sc.init(&mut d, &mut core);
    assert_eq!(d.txt(1594), "Example");
    assert!(!d.is_enabled(1596), "one-time by default");
    d.set_chk(1583, false);
    d.set_chk(1584, true);
    sc.event(&mut d, &mut core, cmd(0, 1584));
    d.set_chk(1595, true);
    sc.event(&mut d, &mut core, cmd(0, 1595));
    assert!(d.is_enabled(1596));
    d.set_txt(1596, "2");
    d.set_chk(1586, false);
    d.set_chk(1585, true);
    assert!(matches!(sc.event(&mut d, &mut core, cmd(0, 1)), Act::Close));
    let saved = core.grab_projects()[0].schedule.clone();
    assert!(saved.enabled && saved.periodic && saved.every_on);
    assert_eq!(saved.every_h, 2);
    assert_eq!(saved.action, wdm::grabber::GrabAction::ExploreOnly);
    assert_eq!(s2.borrow().project.schedule.every_h, 2);
}
