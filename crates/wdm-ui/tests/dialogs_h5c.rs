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

//! H5c — the Options property sheet (dlg.rs options_at). Same headless
//! contract as dialogs_h5a/h5b: real `DialogManager`, real `AppCore` on
//! NullPlatform + MemPersist, events fed as `DEvent`s. OS seams
//! (pickers, autostart, host install, system proxy, sound) are injected
//! through `options::SysOps` — nothing touches the registry, the home
//! dir, or real dialogs.

use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{ProxyMode, Queue, Settings, SiteConn, SiteLogin, Sounds};
use wdm::quota::Quota;
use wdm_ui::dialogs;
use wdm_ui::dialogs::options::{self, pg, Options, SysOps};
use wdm_ui::dlgrt::{CtlOps, DEvent, DialogLogic, DialogManager, ScopeView};

// ------------------------------------------------------------ fixture

/// Fixture settings — two logins, two site-conn rows, two sound paths.
fn fixture() -> Settings {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_h5c_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    st.site_logins = vec![
        SiteLogin {
            host: "ex.com".into(),
            user: "u1".into(),
            pass: "p".into(),
            path: "/files".into(),
        },
        SiteLogin {
            host: "cdn.ex.com".into(),
            user: "u2".into(),
            pass: "q".into(),
            path: String::new(),
        },
    ];
    st.site_conn = vec![
        SiteConn {
            pattern: "*.ex.com".into(),
            max: 4,
        },
        SiteConn {
            pattern: "cdn.site.org".into(),
            max: 2,
        },
    ];
    st.sounds = Sounds {
        complete: "C:\\snd\\done.wav".into(),
        failed: String::new(),
        queue_done: "C:\\snd\\q.wav".into(),
    };
    st
}

fn core_with() -> AppCore {
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        fixture(),
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(MemPersist::new()),
    )
}

fn core_and_persist() -> (AppCore, Arc<MemPersist>) {
    let persist = Arc::new(MemPersist::new());
    let (tx, rx) = std::sync::mpsc::channel();
    (
        AppCore::new(
            fixture(),
            vec![],
            vec![Queue::main()],
            Engine::new(tx, 0, false, Quota::disabled()),
            rx,
            Box::new(NullPlatform),
            Box::new(persist.clone()),
        ),
        persist,
    )
}

fn open(logic: impl DialogLogic + 'static, core: &mut AppCore) -> (u64, DialogManager) {
    let mut m = DialogManager::new();
    let uid = m.open(
        &options::OPTS,
        "WDM - Web Download Manager Configuration",
        false,
        Box::new(logic),
        core,
    );
    (uid, m)
}

fn open_silent(core: &mut AppCore) -> (u64, DialogManager) {
    open(Options::with_ops(0, SysOps::silent()), core)
}

/// Page scope — pages are added in pg order after scope 0.
fn sc(page: usize) -> usize {
    Options::page_scope(page)
}

/// Bound view of a page's controls (mut + read ops).
fn pv<'a>(m: &'a mut DialogManager, uid: u64, page: usize) -> ScopeView<'a> {
    m.stack_test_mut(uid).at(sc(page))
}

fn cmd(scope: usize, id: i32) -> DEvent {
    DEvent::Cmd { scope, id }
}

fn notify(scope: usize, id: i32, code: i32) -> DEvent {
    DEvent::Notify { scope, id, code }
}

/// Settings-only save count: one `save_state` persists downloads, queues
/// AND settings, so the raw `save_count` moves in threes.
fn settings_saves(persist: &MemPersist) -> usize {
    persist.settings.lock().unwrap().len()
}

/// Apply/Cancel are enabled exactly while an unapplied change exists;
/// OK is always available.
fn assert_pending(m: &mut DialogManager, uid: u64, pending: bool) {
    let d = m.stack_test_mut(uid);
    assert_eq!(d.is_enabled(options::APPLY), pending, "Apply");
    assert_eq!(d.is_enabled(options::CANCEL), pending, "Cancel");
    assert_eq!(d.is_enabled(options::OK), !pending, "OK");
}

const TCN_SELCHANGE: i32 = wdm_ui::dlgrt::TCN_SELCHANGE;
const LVN_ITEMCHANGED: i32 = wdm_ui::dlgrt::LVN_ITEMCHANGED;
const NM_DBLCLK: i32 = wdm_ui::dlgrt::NM_DBLCLK;
const CBN_SELCHANGE: i32 = wdm_ui::dlgrt::CBN_SELCHANGE;

// ------------------------------------------------------------- init

#[test]
fn options_init_fills_every_page_from_settings() {
    let mut core = core_with();
    core.settings.launch_on_startup = true;
    core.settings.monitor_clipboard = true;
    core.settings.browsers = vec!["Google Chrome".into(), "Opera".into()];
    core.settings.max_conn_per_server = 16;
    core.settings.retries = 7;
    core.settings.remote_file_ops = true;
    core.settings.confirm_delete = false;
    core.settings.user_agent = "WDM-Test/9.9".into();
    core.settings.dup_action = 3;
    core.settings.proxy.mode = ProxyMode::Manual;
    core.settings.proxy.main = wdm::model::Endpoint {
        host: "10.0.0.1".into(),
        port: 3128,
        user: "pu".into(),
        pass: "pp".into(),
    };
    core.settings.proxy.bypass = vec!["local.test".into(), "<local>".into()];
    let (uid, mut m) = open_silent(&mut core);
    {
        let d = m.stack_test_mut(uid);
        // tab strip: 8 items, page 0 shown
        assert_eq!(d.tab_sel(options::TAB), 0);
        assert_eq!(d.current_page(), Some(0));
    }

    // General
    assert!(pv(&mut m, uid, pg::GENERAL).chk(1056));
    assert!(pv(&mut m, uid, pg::GENERAL).chk(1061));
    assert_eq!(pv(&mut m, uid, pg::GENERAL).lv_count(1351), 8);
    assert_eq!(
        pv(&mut m, uid, pg::GENERAL).lv_text(1351, 0, 0),
        "Google Chrome"
    );
    assert_eq!(
        pv(&mut m, uid, pg::GENERAL).lv_text(1351, 7, 0),
        "WDM Extension (Native Messaging)"
    );
    assert!(pv(&mut m, uid, pg::GENERAL).lv_checked(1351, 0));
    assert!(pv(&mut m, uid, pg::GENERAL).lv_checked(1351, 5));
    assert!(!pv(&mut m, uid, pg::GENERAL).lv_checked(1351, 1));

    // File types — 1071 has ES_UPPERCASE, so GetWindowText returns
    // the extensions in caps.
    assert_eq!(
        pv(&mut m, uid, pg::FILETYPES).txt(1071),
        core.settings.file_types.join(" ").to_uppercase()
    );
    assert_eq!(
        pv(&mut m, uid, pg::FILETYPES).txt(1447),
        core.settings.min_capture_kb.to_string()
    );

    // Connection
    assert_eq!(pv(&mut m, uid, pg::CONN).lv_count(1023), 2);
    assert_eq!(pv(&mut m, uid, pg::CONN).lv_text(1023, 0, 0), "*.ex.com");
    assert_eq!(pv(&mut m, uid, pg::CONN).lv_text(1023, 1, 1), "2");
    assert_eq!(pv(&mut m, uid, pg::CONN).txt(1206), "16");
    assert_eq!(pv(&mut m, uid, pg::CONN).txt(1445), "7");
    assert!(pv(&mut m, uid, pg::CONN).chk(1446));
    assert!(!pv(&mut m, uid, pg::CONN).chk(1450));
    assert!(!pv(&mut m, uid, pg::CONN).is_enabled(1345));
    assert!(!pv(&mut m, uid, pg::CONN).is_enabled(1346));

    // Save to — first category
    assert_eq!(pv(&mut m, uid, pg::SAVETO).combo_cur(1282), 0);
    let c0 = &core.settings.categories[0];
    assert_eq!(pv(&mut m, uid, pg::SAVETO).txt(1038), c0.exts.join(" "));
    assert_eq!(
        pv(&mut m, uid, pg::SAVETO).txt(1136),
        format!("Default download directory for \"{}\" category", c0.name)
    );
    assert_eq!(
        pv(&mut m, uid, pg::SAVETO).txt(1448),
        core.settings.download_dir.to_string_lossy()
    );
    assert_eq!(
        pv(&mut m, uid, pg::SAVETO).txt(1217),
        core.settings.temp_dir.to_string_lossy()
    );

    // Downloads — the 1059/1862 interlock
    assert!(pv(&mut m, uid, pg::DOWNLOADS).chk(1059));
    assert_eq!(
        pv(&mut m, uid, pg::DOWNLOADS).is_enabled(1862),
        core.settings.show_add_dialog
    );
    assert_eq!(pv(&mut m, uid, pg::DOWNLOADS).txt(1840), "WDM-Test/9.9");
    assert_eq!(pv(&mut m, uid, pg::DOWNLOADS).combo_cur(1443), 3);
    assert_eq!(
        pv(&mut m, uid, pg::DOWNLOADS).combo_item_text(1443, 4),
        "Resume the existing download / show complete"
    );

    // Proxy
    assert!(pv(&mut m, uid, pg::PROXY).chk(1823));
    assert!(!pv(&mut m, uid, pg::PROXY).chk(1825));
    assert!(!pv(&mut m, uid, pg::PROXY).chk(1826));
    assert_eq!(pv(&mut m, uid, pg::PROXY).txt(1103), "10.0.0.1");
    assert_eq!(pv(&mut m, uid, pg::PROXY).txt(1104), "3128");
    assert_eq!(pv(&mut m, uid, pg::PROXY).txt(1105), "pu");
    assert_eq!(pv(&mut m, uid, pg::PROXY).txt(1106), "pp");
    assert_eq!(pv(&mut m, uid, pg::PROXY).txt(1376), "local.test <local>");

    // Logins
    assert_eq!(pv(&mut m, uid, pg::LOGINS).lv_count(1024), 2);
    assert_eq!(
        pv(&mut m, uid, pg::LOGINS).lv_text(1024, 1, 0),
        "cdn.ex.com"
    );
    assert_eq!(pv(&mut m, uid, pg::LOGINS).lv_text(1024, 1, 1), "u2");
    assert!(!pv(&mut m, uid, pg::LOGINS).is_enabled(1196));
    assert!(!pv(&mut m, uid, pg::LOGINS).is_enabled(1050));

    // Sounds
    assert_eq!(pv(&mut m, uid, pg::SOUNDS).lv_count(1028), 3);
    assert_eq!(
        pv(&mut m, uid, pg::SOUNDS).lv_text(1028, 0, 0),
        "Download complete"
    );
    assert_eq!(
        pv(&mut m, uid, pg::SOUNDS).lv_text(1028, 0, 1),
        "C:\\snd\\done.wav"
    );
    assert_eq!(
        pv(&mut m, uid, pg::SOUNDS).lv_text(1028, 1, 0),
        "Download failed"
    );
    assert_eq!(
        pv(&mut m, uid, pg::SOUNDS).lv_text(1028, 2, 0),
        "Queue finished"
    );
    assert!(!pv(&mut m, uid, pg::SOUNDS).is_enabled(1172));
    assert!(!pv(&mut m, uid, pg::SOUNDS).is_enabled(1092));
    assert!(!pv(&mut m, uid, pg::SOUNDS).is_enabled(1091));
}

#[test]
fn options_preselects_page_via_options_at_tab() {
    let mut core = core_with();
    let (uid, mut m) = open(Options::with_ops(5, SysOps::silent()), &mut core);
    let d = m.stack_test_mut(uid);
    assert_eq!(d.tab_sel(options::TAB), 5);
    assert_eq!(d.current_page(), Some(pg::PROXY));
}

#[test]
fn options_tcn_selchange_switches_page() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    m.stack_test_mut(uid).tab_set_sel(options::TAB, 7);
    m.send_event(uid, notify(0, options::TAB, TCN_SELCHANGE), &mut core);
    assert_eq!(m.stack_test_mut(uid).current_page(), Some(pg::SOUNDS));
    m.stack_test_mut(uid).tab_set_sel(options::TAB, 1);
    m.send_event(uid, notify(0, options::TAB, TCN_SELCHANGE), &mut core);
    assert_eq!(m.stack_test_mut(uid).current_page(), Some(pg::FILETYPES));
}

// ------------------------------------------------------- apply/cancel

#[test]
fn options_apply_commits_all_pages_and_saves() {
    let (mut core, persist) = core_and_persist();
    let installed: Arc<std::cell::RefCell<Vec<Vec<String>>>> = Arc::default();
    let autostart: Arc<std::cell::RefCell<Vec<bool>>> = Arc::default();
    let (i, a) = (installed.clone(), autostart.clone());
    let (uid, mut m) = open(
        Options::with_ops(
            0,
            SysOps {
                install_all: Rc::new(move |b| {
                    i.borrow_mut().push(b.to_vec());
                    Ok(())
                }),
                set_autostart: Rc::new(move |v| a.borrow_mut().push(v)),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    {
        pv(&mut m, uid, pg::GENERAL).lv_check(1351, 0, false);
        pv(&mut m, uid, pg::GENERAL).set_chk(1056, true);
        pv(&mut m, uid, pg::GENERAL).set_chk(1061, true);
        pv(&mut m, uid, pg::FILETYPES).set_txt(1071, "zip rar");
        pv(&mut m, uid, pg::FILETYPES).set_txt(1031, "ads.test");
        pv(&mut m, uid, pg::FILETYPES).set_txt(1447, "512");
        pv(&mut m, uid, pg::CONN).set_txt(1206, "24");
        pv(&mut m, uid, pg::CONN).set_txt(1445, "120"); // clamps to 99
        pv(&mut m, uid, pg::CONN).set_chk(1446, true);
        pv(&mut m, uid, pg::CONN).set_chk(1450, false);
        pv(&mut m, uid, pg::SAVETO).set_txt(1217, "C:\\t");
        pv(&mut m, uid, pg::SAVETO).set_chk(1795, true);
        pv(&mut m, uid, pg::SAVETO).set_chk(1796, true);
        pv(&mut m, uid, pg::SAVETO).set_txt(1448, "C:\\dl2");
        pv(&mut m, uid, pg::DOWNLOADS).set_chk(1059, false);
        pv(&mut m, uid, pg::DOWNLOADS).set_chk(1236, false);
        pv(&mut m, uid, pg::DOWNLOADS).combo_sel(1443, 2);
        pv(&mut m, uid, pg::DOWNLOADS).set_txt(1840, "UA/1.0");
        // AutoRadio click semantics: picking Manual clears System (the
        // fixture's init state) — a click would do it via the group.
        pv(&mut m, uid, pg::PROXY).set_chk(1823, true);
        pv(&mut m, uid, pg::PROXY).set_chk(1825, false);
        pv(&mut m, uid, pg::PROXY).set_txt(1103, " h1 ");
        pv(&mut m, uid, pg::PROXY).set_txt(1104, "8080");
        pv(&mut m, uid, pg::PROXY).set_txt(1105, "u");
        pv(&mut m, uid, pg::PROXY).set_txt(1106, "p");
        pv(&mut m, uid, pg::PROXY).set_chk(1782, false);
        pv(&mut m, uid, pg::PROXY).set_chk(1783, true);
        pv(&mut m, uid, pg::PROXY).set_txt(1376, "a b <local>");
    }
    let before = persist.save_count();
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(m.top().map(|t| t.uid), Some(uid), "Apply keeps the sheet open");
    assert_pending(&mut m, uid, false);
    assert!(persist.save_count() > before, "save_state persisted");
    let st = &core.settings;
    assert!(st.launch_on_startup && st.monitor_clipboard);
    assert_eq!(st.file_types, vec!["zip", "rar"]);
    assert_eq!(st.dont_take_over, vec!["ads.test"]);
    assert_eq!(st.min_capture_kb, 512);
    assert_eq!(st.max_conn_per_server, 24);
    assert_eq!(st.retries, 99, "clamped 0..=99");
    assert!(st.remote_file_ops && !st.confirm_delete);
    assert_eq!(st.temp_dir, PathBuf::from("C:\\t"));
    assert!(st.use_server_time && st.parts_in_temp);
    assert_eq!(st.download_dir, PathBuf::from("C:\\dl2"));
    assert!(!st.show_add_dialog && !st.show_complete_dialog);
    assert_eq!(st.dup_action, 2);
    assert_eq!(st.user_agent, "UA/1.0");
    assert_eq!(st.proxy.mode, ProxyMode::Manual);
    assert_eq!(st.proxy.main.host, "h1", "host trimmed");
    assert_eq!(st.proxy.main.port, 8080);
    assert_eq!(st.proxy.bypass, vec!["a", "b", "<local>"]);
    assert!(!st.proxy.use_for_http && st.proxy.use_for_https);
    // side effects — autostart + install_all fired once each
    assert_eq!(*autostart.borrow(), vec![true]);
    assert_eq!(installed.borrow().len(), 1);
}

#[test]
fn options_cancel_drops_every_edit() {
    let (mut core, persist) = core_and_persist();
    let snap = core.settings.clone();
    let (uid, mut m) = open_silent(&mut core);
    // Switch to File types through the real tab-strip notification.
    m.stack_test_mut(uid).tab_set_sel(options::TAB, pg::FILETYPES as i32);
    m.send_event(uid, notify(0, options::TAB, TCN_SELCHANGE), &mut core);
    assert_eq!(
        m.stack_test_mut(uid).current_page(),
        Some(pg::FILETYPES),
        "tab notify switched the page"
    );
    pv(&mut m, uid, pg::GENERAL).set_chk(1056, !snap.launch_on_startup);
    pv(&mut m, uid, pg::FILETYPES).set_txt(1071, "zzz");
    pv(&mut m, uid, pg::CONN).set_txt(1206, "99");
    pv(&mut m, uid, pg::DOWNLOADS).combo_sel(1443, 0);
    // Mutually exclusive radio state, like a real group click.
    pv(&mut m, uid, pg::PROXY).set_chk(1826, true);
    pv(&mut m, uid, pg::PROXY).set_chk(1825, false);
    // working-copy edits too: delete a login
    pv(&mut m, uid, pg::LOGINS).lv_set_sel(1024, 0);
    m.send_event(
        uid,
        notify(sc(pg::LOGINS), 1024, LVN_ITEMCHANGED),
        &mut core,
    );
    m.send_event(uid, cmd(sc(pg::LOGINS), 1050), &mut core);
    assert_eq!(
        pv(&mut m, uid, pg::LOGINS).lv_count(1024),
        1,
        "working copy row removed"
    );
    assert_pending(&mut m, uid, true);
    m.send_event(uid, cmd(0, options::CANCEL), &mut core);
    // In place: same sheet, clean footer, every control restored.
    assert_eq!(
        m.top().map(|t| t.uid),
        Some(uid),
        "Cancel discards in place, sheet stays open"
    );
    assert_eq!(m.stack_test_mut(uid).current_page(), Some(pg::FILETYPES));
    assert_pending(&mut m, uid, false);
    assert_eq!(settings_saves(&persist), 0, "Cancel persisted nothing");
    assert_eq!(
        pv(&mut m, uid, pg::GENERAL).chk(1056),
        snap.launch_on_startup,
        "checkbox restored"
    );
    assert_eq!(
        pv(&mut m, uid, pg::FILETYPES).txt(1071),
        snap.file_types.join(" ").to_uppercase(),
        "file types restored (1071 is ES_UPPERCASE)"
    );
    assert_eq!(
        pv(&mut m, uid, pg::CONN).txt(1206),
        snap.max_conn_per_server.to_string(),
        "conn combo restored"
    );
    assert_eq!(
        pv(&mut m, uid, pg::DOWNLOADS).combo_cur(1443),
        wdm::model::dup_mode(snap.dup_action) as i32,
        "dup combo restored"
    );
    assert!(pv(&mut m, uid, pg::PROXY).chk(1825), "System radio restored");
    assert!(!pv(&mut m, uid, pg::PROXY).chk(1826), "None radio cleared");
    assert_eq!(
        pv(&mut m, uid, pg::LOGINS).lv_count(1024),
        snap.site_logins.len() as i32,
        "list rows restored"
    );
    assert!(
        !pv(&mut m, uid, pg::LOGINS).is_enabled(1050),
        "Delete disabled with nothing selected"
    );
    // core was untouched throughout
    assert_eq!(
        core.settings.site_logins.len(),
        snap.site_logins.len(),
        "delete was buffered"
    );
    assert_eq!(core.settings.max_conn_per_server, snap.max_conn_per_server);
    assert_eq!(core.settings.file_types, snap.file_types);
    assert_eq!(core.settings.dup_action, snap.dup_action);
    assert_eq!(core.settings.proxy.mode, snap.proxy.mode);
    assert_eq!(
        core.settings.launch_on_startup, snap.launch_on_startup,
        "checkbox flipped but not committed"
    );
}

#[test]
fn options_apply_keeps_open_and_can_repeat() {
    let (mut core, persist) = core_and_persist();
    let (uid, mut m) = open_silent(&mut core);
    // A fresh sheet has nothing to apply or discard.
    assert_pending(&mut m, uid, false);
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert!(m.top().is_some(), "clean Apply is a no-op");
    m.send_event(uid, cmd(0, options::CANCEL), &mut core);
    assert!(m.top().is_some(), "clean Cancel cannot close");
    assert_eq!(settings_saves(&persist), 0, "nothing saved");
    let orig = pv(&mut m, uid, pg::DOWNLOADS).txt(1840);
    // An edit dirties the sheet; the committed value is unchanged yet.
    // A dirty OK in the SAME frame as the edit — before any notification
    // refreshed the footer — still cannot close or commit.
    pv(&mut m, uid, pg::DOWNLOADS).set_txt(1840, "UA-X");
    m.send_event(uid, cmd(0, options::OK), &mut core);
    assert_eq!(m.top().map(|t| t.uid), Some(uid), "dirty OK cannot close");
    assert_eq!(core.settings.user_agent, orig);
    assert_eq!(settings_saves(&persist), 0);
    assert_pending(&mut m, uid, true);
    m.send_event(
        uid,
        notify(sc(pg::DOWNLOADS), 1840, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    assert_pending(&mut m, uid, true);
    assert_eq!(core.settings.user_agent, orig);
    // A dirty OK after the notification is a no-op too: the draft text
    // is untouched and nothing commits.
    m.send_event(uid, cmd(0, options::OK), &mut core);
    assert_eq!(m.top().map(|t| t.uid), Some(uid), "notified dirty OK cannot close");
    assert_pending(&mut m, uid, true);
    assert_eq!(pv(&mut m, uid, pg::DOWNLOADS).txt(1840), "UA-X");
    assert_eq!(core.settings.user_agent, orig);
    assert_eq!(settings_saves(&persist), 0);
    // Reverting the edit cleans the sheet again.
    pv(&mut m, uid, pg::DOWNLOADS).set_txt(1840, &orig);
    m.send_event(
        uid,
        notify(sc(pg::DOWNLOADS), 1840, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    assert_pending(&mut m, uid, false);
    // Apply commits and re-cleans.
    pv(&mut m, uid, pg::DOWNLOADS).set_txt(1840, "UA-A");
    m.send_event(
        uid,
        notify(sc(pg::DOWNLOADS), 1840, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert!(m.top().is_some(), "Apply keeps the sheet open");
    assert_eq!(core.settings.user_agent, "UA-A");
    assert_pending(&mut m, uid, false);
    assert_eq!(settings_saves(&persist), 1);
    // A second Apply re-reads fresh edits.
    pv(&mut m, uid, pg::DOWNLOADS).set_txt(1840, "UA-B");
    m.send_event(
        uid,
        notify(sc(pg::DOWNLOADS), 1840, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.user_agent, "UA-B", "second Apply re-reads");
    assert_pending(&mut m, uid, false);
    // Only a PENDING edit gives Cancel something to discard — in place.
    pv(&mut m, uid, pg::DOWNLOADS).set_txt(1840, "UA-C");
    m.send_event(
        uid,
        notify(sc(pg::DOWNLOADS), 1840, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    assert_pending(&mut m, uid, true);
    m.send_event(uid, cmd(0, options::CANCEL), &mut core);
    assert_eq!(
        m.top().map(|t| t.uid),
        Some(uid),
        "Cancel discards in place, sheet stays open"
    );
    assert_pending(&mut m, uid, false);
    assert_eq!(
        pv(&mut m, uid, pg::DOWNLOADS).txt(1840),
        "UA-B",
        "controls reset to the last applied draft"
    );
    assert_eq!(
        core.settings.user_agent, "UA-B",
        "Cancel after Apply keeps the applied values"
    );
    assert_eq!(settings_saves(&persist), 2, "Cancel saves nothing");
    // A clean OK on the same dialog closes without saving.
    m.send_event(uid, cmd(0, options::OK), &mut core);
    assert!(m.top().is_none(), "clean OK closes");
    assert_eq!(settings_saves(&persist), 2, "no-op OK saves nothing");
}

#[test]
fn options_category_navigation_and_unchanged_child_stay_clean() {
    let (mut core, _persist) = core_and_persist();
    // The first category inherits (dir None); give the second a legacy
    // uppercase ext — normalization must not count as an edit.
    core.settings.categories[1].exts[0] = "DOC".into();
    let root0 = core.settings.download_dir.clone();
    let (uid, mut m) = open_silent(&mut core);
    assert_pending(&mut m, uid, false);
    // Switching 0 -> 1 -> 0 is pure navigation: nothing to apply.
    pv(&mut m, uid, pg::SAVETO).combo_sel(1282, 1);
    m.send_event(uid, notify(sc(pg::SAVETO), 1282, CBN_SELCHANGE), &mut core);
    pv(&mut m, uid, pg::SAVETO).combo_sel(1282, 0);
    m.send_event(uid, notify(sc(pg::SAVETO), 1282, CBN_SELCHANGE), &mut core);
    assert_pending(&mut m, uid, false);
    // An unchanged category-editor OK commits nothing new either.
    m.send_event(uid, cmd(sc(pg::SAVETO), 1346), &mut core);
    let tuid = m.top().unwrap().uid;
    assert_ne!(tuid, uid, "category editor open");
    m.send_event(tuid, cmd(0, 1), &mut core);
    m.tick_top(&mut core);
    assert_pending(&mut m, uid, false);
    // Type a different category folder, navigate away and back, then
    // retype the original visible path: the inherited None is restored,
    // not a Some() of the displayed path.
    pv(&mut m, uid, pg::SAVETO).set_txt(1032, &root0.join("tmpcat").to_string_lossy());
    m.send_event(
        uid,
        notify(sc(pg::SAVETO), 1032, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    pv(&mut m, uid, pg::SAVETO).combo_sel(1282, 1);
    m.send_event(uid, notify(sc(pg::SAVETO), 1282, CBN_SELCHANGE), &mut core);
    pv(&mut m, uid, pg::SAVETO).combo_sel(1282, 0);
    m.send_event(uid, notify(sc(pg::SAVETO), 1282, CBN_SELCHANGE), &mut core);
    assert_pending(&mut m, uid, true);
    let original_dir = root0.join("Compressed").to_string_lossy().to_string();
    pv(&mut m, uid, pg::SAVETO).set_txt(1032, &original_dir);
    m.send_event(
        uid,
        notify(sc(pg::SAVETO), 1032, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    assert_pending(&mut m, uid, false);
    // Editing the default folder is a real change.
    let newroot = root0.join("other");
    pv(&mut m, uid, pg::SAVETO).set_txt(1448, &newroot.to_string_lossy());
    m.send_event(
        uid,
        notify(sc(pg::SAVETO), 1448, wdm_ui::dlgrt::EN_CHANGE),
        &mut core,
    );
    assert_pending(&mut m, uid, true);
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_pending(&mut m, uid, false);
    // Navigation after the commit doesn't phantom-dirty the re-rendered
    // category fields.
    pv(&mut m, uid, pg::SAVETO).combo_sel(1282, 1);
    m.send_event(uid, notify(sc(pg::SAVETO), 1282, CBN_SELCHANGE), &mut core);
    pv(&mut m, uid, pg::SAVETO).combo_sel(1282, 0);
    m.send_event(uid, notify(sc(pg::SAVETO), 1282, CBN_SELCHANGE), &mut core);
    assert_pending(&mut m, uid, false);
    // The inherited category now resolves off the NEW root, but stays
    // inherited in the committed settings.
    assert_eq!(
        pv(&mut m, uid, pg::SAVETO).txt(1032),
        newroot.join("Compressed").to_string_lossy().as_ref()
    );
    assert_eq!(core.settings.categories[0].dir, None);
}

#[test]
fn options_child_edit_marks_pending_and_cancel_discards() {
    let (mut core, persist) = core_and_persist();
    let (uid, mut m) = open_silent(&mut core);
    assert_pending(&mut m, uid, false);
    // Edit an existing Site Login through its child editor.
    pv(&mut m, uid, pg::LOGINS).lv_set_sel(1024, 0);
    m.send_event(
        uid,
        notify(sc(pg::LOGINS), 1024, LVN_ITEMCHANGED),
        &mut core,
    );
    m.send_event(uid, cmd(sc(pg::LOGINS), 1196), &mut core);
    let tuid = m.top().unwrap().uid;
    assert_ne!(tuid, uid, "login editor open");
    m.stack_test_mut(tuid).set_txt(1042, "edited-user");
    m.send_event(tuid, cmd(0, 1), &mut core);
    assert_eq!(m.top().unwrap().uid, uid, "child closed back to Options");
    m.tick_top(&mut core);
    assert_pending(&mut m, uid, true);
    assert_eq!(
        core.settings.site_logins[0].user, "u1",
        "core untouched before Apply"
    );
    m.send_event(uid, cmd(0, options::CANCEL), &mut core);
    assert_eq!(
        m.top().map(|t| t.uid),
        Some(uid),
        "Cancel discards in place, sheet stays open"
    );
    assert_pending(&mut m, uid, false);
    assert_eq!(
        pv(&mut m, uid, pg::LOGINS).lv_text(1024, 0, 1),
        "u1",
        "login row restored"
    );
    assert_eq!(
        core.settings.site_logins[0].user, "u1",
        "Cancel discards the child edit"
    );
    assert_eq!(settings_saves(&persist), 0);
}

#[test]
fn options_apply_keeps_concurrent_settings_outside_the_edits() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    let show = core.settings.show_complete_dialog;
    core.settings.show_complete_dialog = !show;
    pv(&mut m, uid, pg::DOWNLOADS).set_txt(1840, "Updated user agent");
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.user_agent, "Updated user agent");
    assert_eq!(core.settings.show_complete_dialog, !show);
}

// ------------------------------------------------------- page details

#[test]
fn options_dup_action_combo_maps_index_verbatim() {
    let mut core = core_with();
    // Unknown stored values show the default Ask choice.
    core.settings.dup_action = 9;
    let (uid, mut m) = open_silent(&mut core);
    assert_eq!(pv(&mut m, uid, pg::DOWNLOADS).combo_cur(1443), 1);
    for want in 0..=i32::from(wdm::model::DUP_NUMBERED) {
        pv(&mut m, uid, pg::DOWNLOADS).combo_sel(1443, want);
        m.send_event(uid, cmd(0, options::APPLY), &mut core);
        assert_eq!(core.settings.dup_action, want as u8, "index {want}");
    }
}

#[test]
fn options_conn_selection_interlocks_and_delete() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    // select row 1 -> Edit/Delete enable
    pv(&mut m, uid, pg::CONN).lv_set_sel(1023, 1);
    m.send_event(uid, notify(sc(pg::CONN), 1023, LVN_ITEMCHANGED), &mut core);
    assert!(pv(&mut m, uid, pg::CONN).is_enabled(1346));
    assert!(pv(&mut m, uid, pg::CONN).is_enabled(1345));
    // Delete removes from the WORKING COPY only
    m.send_event(uid, cmd(sc(pg::CONN), 1345), &mut core);
    assert_eq!(pv(&mut m, uid, pg::CONN).lv_count(1023), 1);
    assert_eq!(pv(&mut m, uid, pg::CONN).lv_text(1023, 0, 0), "*.ex.com");
    assert!(!pv(&mut m, uid, pg::CONN).is_enabled(1345));
    assert_eq!(
        core.settings.site_conn.len(),
        2,
        "settings untouched until Apply"
    );
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.site_conn.len(), 1);
    assert_eq!(core.settings.site_conn[0].pattern, "*.ex.com");
}

#[test]
fn options_conn_blank_maxconn_keeps_current() {
    let mut core = core_with();
    core.settings.max_conn_per_server = 12;
    let (uid, mut m) = open_silent(&mut core);
    pv(&mut m, uid, pg::CONN).set_txt(1206, "");
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(
        core.settings.max_conn_per_server, 12,
        "blank combo keeps the setting"
    );
    pv(&mut m, uid, pg::CONN).set_txt(1206, "999");
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.max_conn_per_server, 32, "clamped 1..=32");
}


/// 1268 is "Warn before stopping downloads" — not the quota warning
/// it was miswired to. Init reflects the setting, OK commits the edit,
/// and quota_warn is untouched by the Connection page.
#[test]
fn options_conn_warn_before_stop_roundtrips() {
    let mut core = core_with();
    core.settings.warn_before_stop = true;
    core.settings.quota_warn = true;
    let (uid, mut m) = open_silent(&mut core);
    assert!(pv(&mut m, uid, pg::CONN).chk(1268), "init from settings");
    pv(&mut m, uid, pg::CONN).set_chk(1268, false);
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert!(!core.settings.warn_before_stop, "Apply commits the edit");
    assert!(core.settings.quota_warn, "quota warning not on this page");
}

#[test]
fn options_saveto_switch_commits_prev_category() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    assert!(core.settings.categories.len() >= 2, "fixture has 2+ cats");
    pv(&mut m, uid, pg::SAVETO).set_txt(1038, "zzz yyy");
    pv(&mut m, uid, pg::SAVETO).set_txt(1032, "D:\\cat0");
    pv(&mut m, uid, pg::SAVETO).set_chk(1190, false);
    pv(&mut m, uid, pg::SAVETO).combo_sel(1282, 1);
    m.send_event(uid, notify(sc(pg::SAVETO), 1282, CBN_SELCHANGE), &mut core);
    let c1 = core.settings.categories[1].clone();
    assert_eq!(pv(&mut m, uid, pg::SAVETO).txt(1038), c1.exts.join(" "));
    assert_eq!(
        pv(&mut m, uid, pg::SAVETO).txt(1624),
        format!(
            "Automatically put in \"{}\" category the following file types:",
            c1.name
        )
    );
    // apply: cat0's edits were committed to the working copy on switch
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.categories[0].exts, vec!["zzz", "yyy"]);
    assert_eq!(
        core.settings.categories[0].dir.as_deref(),
        Some(std::path::Path::new("D:\\cat0"))
    );
    assert!(!core.settings.categories[0].remember_dir);
}

#[test]
fn options_saveto_browse_writes_mapped_field() {
    let mut core = core_with();
    let (uid, mut m) = open(
        Options::with_ops(
            0,
            SysOps {
                pick_folder: Rc::new(|_| Some(PathBuf::from("X:\\picked"))),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    for (btn, edit) in [(1049, 1032), (1054, 1217), (1449, 1448)] {
        m.send_event(uid, cmd(sc(pg::SAVETO), btn), &mut core);
        assert_eq!(
            pv(&mut m, uid, pg::SAVETO).txt(edit),
            "X:\\picked",
            "button {btn} -> edit {edit}"
        );
    }
}

#[test]
fn options_downloads_1059_gates_1862() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    pv(&mut m, uid, pg::DOWNLOADS).set_chk(1059, false);
    m.send_event(uid, cmd(sc(pg::DOWNLOADS), 1059), &mut core);
    assert!(!pv(&mut m, uid, pg::DOWNLOADS).is_enabled(1862));
    pv(&mut m, uid, pg::DOWNLOADS).set_chk(1059, true);
    m.send_event(uid, cmd(sc(pg::DOWNLOADS), 1059), &mut core);
    assert!(pv(&mut m, uid, pg::DOWNLOADS).is_enabled(1862));
}

#[test]
fn options_filetypes_defaults_buttons() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    m.send_event(uid, cmd(sc(pg::FILETYPES), 1077), &mut core);
    assert_eq!(
        pv(&mut m, uid, pg::FILETYPES).txt(1071),
        options::DEFAULT_EXTS
    );
    pv(&mut m, uid, pg::FILETYPES).set_txt(1031, "a b c");
    m.send_event(uid, cmd(sc(pg::FILETYPES), 1629), &mut core);
    assert_eq!(pv(&mut m, uid, pg::FILETYPES).txt(1031), "");
}

#[test]
fn options_proxy_get_system_fills_manual_fields() {
    let mut core = core_with();
    let sys = wdm::net::SystemProxy {
        http: Some(wdm::model::Endpoint {
            host: "sys.local".into(),
            port: 8888,
            ..Default::default()
        }),
        bypass: vec!["<local>".into()],
        ..Default::default()
    };
    let (uid, mut m) = open(
        Options::with_ops(
            0,
            SysOps {
                system_proxy: Rc::new(move || sys.clone()),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    m.send_event(uid, cmd(sc(pg::PROXY), 1863), &mut core);
    assert_eq!(pv(&mut m, uid, pg::PROXY).txt(1103), "sys.local");
    assert_eq!(pv(&mut m, uid, pg::PROXY).txt(1104), "8888");
    assert!(
        pv(&mut m, uid, pg::PROXY).chk(1823),
        "Manual radio selected"
    );
    // buffered: adv_http holds the system endpoint until Apply
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(
        core.settings
            .proxy
            .adv_http
            .as_ref()
            .map(|e| e.host.as_str()),
        Some("sys.local")
    );
    // wc.bypass got sys.bypass, but apply_proxy then reads field 1376 —
    // the field text wins (dlg.rs:3004-3007 verbatim shadowing: the
    // wc.bypass write at dlg.rs:2696 is unreachable through apply).
    assert_eq!(core.settings.proxy.bypass, Vec::<String>::new());
    assert_eq!(core.settings.proxy.mode, ProxyMode::Manual);
}

#[test]
fn options_proxy_mode_priority_and_port_zero() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    {
        let mut v = pv(&mut m, uid, pg::PROXY);
        // 1826 (None) wins over System/Manual when multiple are set
        v.set_chk(1826, true);
        v.set_chk(1825, true);
        v.set_chk(1823, true);
        v.set_txt(1103, "p.local");
        v.set_txt(1104, "0"); // port 0 -> endpoint cleared
    }
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.proxy.mode, ProxyMode::None, "1826 wins");
    assert!(
        !core.settings.proxy.main.is_set(),
        "port 0 clears the endpoint"
    );
}

#[test]
fn options_logins_remove_and_selection_interlocks() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    pv(&mut m, uid, pg::LOGINS).lv_set_sel(1024, 0);
    m.send_event(
        uid,
        notify(sc(pg::LOGINS), 1024, LVN_ITEMCHANGED),
        &mut core,
    );
    assert!(pv(&mut m, uid, pg::LOGINS).is_enabled(1196));
    assert!(pv(&mut m, uid, pg::LOGINS).is_enabled(1050));
    m.send_event(uid, cmd(sc(pg::LOGINS), 1050), &mut core);
    assert_eq!(pv(&mut m, uid, pg::LOGINS).lv_count(1024), 1);
    assert_eq!(
        pv(&mut m, uid, pg::LOGINS).lv_text(1024, 0, 0),
        "cdn.ex.com"
    );
    assert!(!pv(&mut m, uid, pg::LOGINS).is_enabled(1196));
    assert!(!pv(&mut m, uid, pg::LOGINS).is_enabled(1050));
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.site_logins.len(), 1);
    assert_eq!(core.settings.site_logins[0].host, "cdn.ex.com");
}

#[test]
fn options_sounds_browse_clear_play() {
    let mut core = core_with();
    let played: Arc<std::cell::RefCell<Vec<String>>> = Arc::default();
    let beeps: std::rc::Rc<std::cell::Cell<u32>> = std::rc::Rc::new(std::cell::Cell::new(0));
    let (pl, bp) = (played.clone(), beeps.clone());
    let (uid, mut m) = open(
        Options::with_ops(
            0,
            SysOps {
                pick_file: Rc::new(|t, _l, _e| {
                    if t == "Choose sound" {
                        Some(PathBuf::from("C:\\new\\ding.wav"))
                    } else {
                        None
                    }
                }),
                play_sound: Rc::new(move |p| {
                    pl.borrow_mut().push(p.to_string());
                    !p.is_empty() // empty path -> beep like Win32
                }),
                beep: Rc::new(move || bp.set(bp.get() + 1)),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    // select row 1 (Download failed, empty path)
    pv(&mut m, uid, pg::SOUNDS).lv_set_sel(1028, 1);
    m.send_event(
        uid,
        notify(sc(pg::SOUNDS), 1028, LVN_ITEMCHANGED),
        &mut core,
    );
    assert!(pv(&mut m, uid, pg::SOUNDS).is_enabled(1172));
    assert!(pv(&mut m, uid, pg::SOUNDS).is_enabled(1092));
    assert!(pv(&mut m, uid, pg::SOUNDS).is_enabled(1091));
    // Browse -> row text + working copy (replaced in place, not duped)
    m.send_event(uid, cmd(sc(pg::SOUNDS), 1172), &mut core);
    assert_eq!(
        pv(&mut m, uid, pg::SOUNDS).lv_text(1028, 1, 0),
        "Download failed"
    );
    assert_eq!(
        pv(&mut m, uid, pg::SOUNDS).lv_text(1028, 1, 1),
        "C:\\new\\ding.wav"
    );
    assert_eq!(
        pv(&mut m, uid, pg::SOUNDS).lv_count(1028),
        3,
        "row replaced, not duplicated"
    );
    // Play -> play_sound called with the row's path, no beep
    m.send_event(uid, cmd(sc(pg::SOUNDS), 1091), &mut core);
    assert_eq!(&*played.borrow(), &["C:\\new\\ding.wav".to_string()]);
    assert_eq!(beeps.get(), 0);
    // Clear -> path emptied; Play then beeps
    m.send_event(uid, cmd(sc(pg::SOUNDS), 1092), &mut core);
    assert_eq!(pv(&mut m, uid, pg::SOUNDS).lv_text(1028, 1, 1), "");
    m.send_event(uid, cmd(sc(pg::SOUNDS), 1091), &mut core);
    assert_eq!(beeps.get(), 1);
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(core.settings.sounds.failed, "");
    assert_eq!(core.settings.sounds.complete, "C:\\snd\\done.wav");
}

#[cfg(windows)]
#[test]
fn connection_options_open_the_windows_phonebook_on_request() {
    let mut core = core_with();
    let (uid, mut m) = open(
        Options::with_ops(
            pg::CONN,
            SysOps {
                open_dialup: Rc::new(|| Err("Phone book unavailable".into())),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    m.send_event(uid, cmd(sc(pg::CONN), 3901), &mut core);
    assert!(core
        .take_effects()
        .iter()
        .any(|e| matches!(e,wdm::appcore::Effect::Tip(s) if s=="Phone book unavailable")));
}

#[test]
fn options_1866_re_registers_and_labels() {
    let mut core = core_with();
    core.settings.browsers = vec!["Opera".into()];
    let installed: Arc<std::cell::RefCell<Vec<Vec<String>>>> = Arc::default();
    let i = installed.clone();
    let (uid, mut m) = open(
        Options::with_ops(
            0,
            SysOps {
                install_all: Rc::new(move |b| {
                    i.borrow_mut().push(b.to_vec());
                    Ok(())
                }),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    m.send_event(uid, cmd(sc(pg::GENERAL), 1866), &mut core);
    assert_eq!(installed.borrow()[0], vec!["Opera".to_string()]);
    assert_eq!(
        pv(&mut m, uid, pg::GENERAL).txt(1865),
        "Restart the browser to finish"
    );
}

#[test]
fn registration_failure_reaches_the_options_status_and_detail_dialog() {
    let (mut core, _) = core_and_persist();
    let (uid, mut m) = open(
        Options::with_ops(
            0,
            SysOps {
                install_all: Rc::new(|_| Err("Cannot write host manifest".into())),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    m.send_event(uid, cmd(sc(pg::GENERAL), 1866), &mut core);
    assert_eq!(
        pv(&mut m, uid, pg::GENERAL).txt(1865),
        "Registration failed"
    );
    assert!(core
        .take_effects()
        .iter()
        .any(|e| matches!(e,wdm::appcore::Effect::Tip(t) if t.contains("host manifest"))));
}

#[test]
fn options_1633_add_browser_checks_row() {
    let mut core = core_with();
    let name = if cfg!(windows) { "watson.exe" } else { "watson" };
    let (uid, mut m) = open(
        Options::with_ops(
            0,
            SysOps {
                pick_file: Rc::new(move |t, l, e| {
                    assert_eq!(t, "Choose browser executable");
                    assert_eq!(l, "Programs");
                    let expected: &[&str] = if cfg!(windows) { &["exe"] } else { &[] };
                    assert_eq!(e, expected);
                    let dir = if cfg!(windows) { "C:\\browsers" } else { "/browsers" };
                    Some(PathBuf::from(dir).join(name))
                }),
                ..SysOps::silent()
            },
        ),
        &mut core,
    );
    m.send_event(uid, cmd(sc(pg::GENERAL), 1633), &mut core);
    assert_eq!(pv(&mut m, uid, pg::GENERAL).lv_count(1351), 9);
    assert_eq!(
        pv(&mut m, uid, pg::GENERAL).lv_text(1351, 8, 0),
        name
    );
    assert!(
        pv(&mut m, uid, pg::GENERAL).lv_checked(1351, 8),
        "new row pre-checked so apply_general keeps it"
    );
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert!(
        core.settings.browsers.iter().any(|b| b == name),
        "checked row committed"
    );
}

#[test]
fn options_general_checks_collect_into_browsers() {
    let mut core = core_with();
    core.settings.browsers = vec!["Opera".into(), "Vivaldi".into()];
    let (uid, mut m) = open_silent(&mut core);
    // rows: 0 Chrome, 4 Vivaldi, 5 Opera
    pv(&mut m, uid, pg::GENERAL).lv_check(1351, 0, true); // Chrome on
    pv(&mut m, uid, pg::GENERAL).lv_check(1351, 4, false); // Vivaldi off
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert_eq!(
        core.settings.browsers,
        vec!["Google Chrome".to_string(), "Opera".to_string()],
        "checked set only, in row order"
    );
    assert!(
        core.settings.browsers_set,
        "a changed list is a saved choice"
    );
}

#[test]
fn options_default_captures_every_browser() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    let n = options::BROWSERS.len() as i32;
    assert_eq!(pv(&mut m, uid, pg::GENERAL).lv_count(1351), n);
    for i in 0..n {
        assert!(
            pv(&mut m, uid, pg::GENERAL).lv_checked(1351, i),
            "row {i} checked by default"
        );
    }
    // OK on the untouched list keeps following the default.
    m.send_event(uid, cmd(0, options::OK), &mut core);
    assert_eq!(core.settings.browsers, wdm::model::browsers_default());
    assert!(!core.settings.browsers_set);
}

#[test]
fn options_unticking_every_browser_sticks() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    for i in 0..options::BROWSERS.len() as i32 {
        pv(&mut m, uid, pg::GENERAL).lv_check(1351, i, false);
    }
    m.send_event(uid, cmd(0, options::APPLY), &mut core);
    assert!(core.settings.browsers.is_empty());
    assert!(core.settings.browsers_set);
    // The load-time default leaves a saved "none" alone.
    let mut st = core.settings.clone();
    st.apply_browser_default();
    assert!(st.browsers.is_empty());
}

#[test]
fn options_custom_browser_row_survives_reopen() {
    let mut core = core_with();
    core.settings.browsers = vec!["Opera".into(), "watson.exe".into()];
    let (uid, mut m) = open_silent(&mut core);
    let n = options::BROWSERS.len() as i32;
    assert_eq!(pv(&mut m, uid, pg::GENERAL).lv_count(1351), n + 1);
    assert_eq!(
        pv(&mut m, uid, pg::GENERAL).lv_text(1351, n, 0),
        "watson.exe"
    );
    assert!(pv(&mut m, uid, pg::GENERAL).lv_checked(1351, n));
    m.send_event(uid, cmd(0, options::OK), &mut core);
    assert_eq!(
        core.settings.browsers,
        vec!["Opera".to_string(), "watson.exe".to_string()],
        "an untouched reopen keeps the added browser"
    );
}

// ------------------------------------------------------------ stubs

#[test]
fn options_child_buttons_open_labelled_stubs() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    let cases: &[((usize, i32), u32, &str)] = &[
        ((pg::FILETYPES, 1656), 303, "The list of address exceptions"),
        ((pg::DOWNLOADS, 1841), 494, "Virus checking"),
        ((pg::PROXY, 1777), 369, "Advanced proxy settings"),
        (
            (pg::CONN, 1344),
            226,
            "Max. connections number for a server",
        ),
        ((pg::SAVETO, 1344), 204, "WDM categories"),
        ((pg::LOGINS, 1087), 146, "Site login"),
    ];
    for &((page, id), tpl_id, title) in cases {
        m.send_event(uid, cmd(sc(page), id), &mut core);
        let top = m.top().unwrap();
        assert_ne!(top.uid, uid, "{id} opened a child");
        assert_eq!(top.tpl.id, tpl_id, "{id} template");
        assert_eq!(top.title, title, "{id} label");
        // close the stub (Cmd 2 auto-closes unhandled)
        let tuid = top.uid;
        m.send_event(tuid, cmd(0, 2), &mut core);
        assert_eq!(m.top().unwrap().uid, uid, "back to Options");
    }
    // CONN 1346 with a selection -> the "Edit" title variant
    pv(&mut m, uid, pg::CONN).lv_set_sel(1023, 0);
    m.send_event(uid, cmd(sc(pg::CONN), 1346), &mut core);
    {
        let top = m.top().unwrap();
        assert_eq!(top.tpl.id, 226);
        assert_eq!(top.title, "Edit max. connections number");
        let tuid = top.uid;
        m.send_event(tuid, cmd(0, 2), &mut core);
    }
    // SAVETO 1346 -> categories editor
    m.send_event(uid, cmd(sc(pg::SAVETO), 1346), &mut core);
    {
        let top = m.top().unwrap();
        assert_eq!(top.tpl.id, 204);
        let tuid = top.uid;
        m.send_event(tuid, cmd(0, 2), &mut core);
    }
    // dbl-click a login row -> the real D146 editor
    pv(&mut m, uid, pg::LOGINS).lv_set_sel(1024, 0);
    m.send_event(uid, notify(sc(pg::LOGINS), 1024, NM_DBLCLK), &mut core);
    {
        let top = m.top().unwrap();
        assert_eq!(top.tpl.id, 146);
        assert_eq!(top.title, "Site login");
        let tuid = top.uid;
        m.send_event(tuid, cmd(0, 2), &mut core);
    }
    // dbl-click with NO selection -> nothing opens
    pv(&mut m, uid, pg::LOGINS).lv_set_sel(1024, -1);
    m.send_event(uid, notify(sc(pg::LOGINS), 1024, NM_DBLCLK), &mut core);
    assert_eq!(m.top().unwrap().uid, uid);
}

#[test]
fn options_1688_opens_real_customize_progress() {
    let mut core = core_with();
    let (uid, mut m) = open_silent(&mut core);
    m.send_event(uid, cmd(sc(pg::DOWNLOADS), 1688), &mut core);
    let top = m.top().unwrap();
    assert_eq!(top.tpl.id, 367);
    assert_eq!(top.title, "Customize download progress dialog");
    // its own OK commits its own settings (independent of Options)
    let tuid = top.uid;
    m.send_event(tuid, cmd(0, 1), &mut core);
    assert_eq!(m.top().unwrap().uid, uid);
}

#[test]
fn options_registry_covers_all_eight_pages() {
    let names: Vec<&str> = dialogs::registry()
        .iter()
        .map(|r| r.1)
        .filter(|n| n.starts_with("options_"))
        .collect();
    assert_eq!(
        names,
        vec![
            "options_general",
            "options_proxy",
            "options_conn",
            "options_saveto",
            "options_logins",
            "options_sounds",
            "options_downloads",
            "options_filetypes"
        ]
    );
}
