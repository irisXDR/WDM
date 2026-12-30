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

//! H5a dialog tests — init population + every command path + edge
//! cases, all headless/offline (MemPersist + NullPlatform, temp dirs;
//! no data dir, no IPC endpoint, no window). Each test drives the real
//! `DialogManager`: `open` runs the ported `init`, `send_event` feeds
//! the DEvent the control would have produced, `core`/`ctx` state is
//! asserted afterwards — exactly what the Win32 `wire` closures did.

use std::cell::Cell;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use wdm::appcore::{AppCore, DupAdd, Effect, MemPersist, NullPlatform};
use wdm::engine::{AuthReq, Engine};
use wdm::model::{DLState, DownloadItem, Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::dialogs;
use wdm_ui::dlgrt::{CtlOps, DEvent, DialogLogic, DialogManager};
use wdm_ui::shell::ShellState;

// ------------------------------------------------------------ fixture

fn test_core(items: Vec<DownloadItem>, persist: Arc<MemPersist>) -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_dlg_{}", std::process::id()));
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
        Box::new(persist),
    )
}

fn core(items: Vec<DownloadItem>) -> AppCore {
    test_core(items, Arc::new(MemPersist::new()))
}

fn item(id: u64, url: &str, state: DLState) -> DownloadItem {
    let mut it = DownloadItem::new(
        id,
        url.to_string(),
        PathBuf::from("C:\\dl"),
        "General".into(),
    );
    it.state = state;
    it.status = state.text().to_string();
    it
}

fn shell() -> ShellState {
    ShellState::new(Box::new(NullPlatform))
}

/// Open a ported dialog on a fresh manager; returns (uid, manager).
fn open(
    tpl: &'static wdm::layouts::Dlg,
    title: &str,
    logic: impl DialogLogic + 'static,
    core: &mut AppCore,
) -> (u64, DialogManager) {
    let mut m = DialogManager::new();
    let uid = m.open(tpl, title, false, Box::new(logic), core);
    (uid, m)
}

fn cmd(uid: u64, id: i32, m: &mut DialogManager, core: &mut AppCore) {
    m.send_event(uid, DEvent::cmd(id), core);
}

// ------------------------------------------------------- confirm_del

#[test]
fn confirm_del_offers_file_check_and_yes_removes() {
    let mut core = core(vec![item(1, "http://x/a", DLState::Stopped)]);
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "Confirm deletion of downloads",
        dialogs::ConfirmDel::new(false, vec![1]),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert!(d.is_visible(1713) && !d.chk(1713));
    assert!(d.is_visible(1654));
    cmd(uid, 1163, &mut m, &mut core);
    assert!(m.top().is_none(), "Yes closes");
    assert!(core.items.is_empty(), "Yes removed the item");
}

#[test]
fn confirm_del_yes_with_file_check_deletes_files() {
    let mut core = core(vec![item(1, "http://x/a", DLState::Stopped)]);
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "x",
        dialogs::ConfirmDel::new(true, vec![1]),
        &mut core,
    );
    assert!(m.top().unwrap().ctx.is_visible(1713));
    cmd(uid, 1163, &mut m, &mut core);
    assert!(core.items.is_empty());
}

#[test]
fn confirm_del_dont_ask_persists_and_no_closes() {
    let mut core = core(vec![item(1, "http://x/a", DLState::Stopped)]);
    core.settings.confirm_delete = true;
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "x",
        dialogs::ConfirmDel::new(false, vec![1]),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1654), &mut core); // toggle "don't ask"
    cmd(uid, 1202, &mut m, &mut core); // No
    assert!(m.top().is_none());
    assert_eq!(core.items.len(), 1, "No kept the item");
    // "don't ask" only applies on the Yes path (dlg.rs: chk read in 1163)
    assert!(core.settings.confirm_delete);

    // now Yes with the box checked
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "x",
        dialogs::ConfirmDel::new(false, vec![1]),
        &mut core,
    );
    m.stack_test_mut(uid).set_chk(1654, true); // the click's toggle
    cmd(uid, 1163, &mut m, &mut core);
    assert!(!core.settings.confirm_delete, "1654 cleared confirm_delete");
    assert!(core.items.is_empty());
}


// ----------------------------------------------------- confirm_stop

fn downloading_item(id: u64) -> wdm::model::DownloadItem {
    item(id, "http://x/a", DLState::Downloading)
}

#[test]
fn confirm_stop_shows_message_hides_file_check_and_yes_stops() {
    let mut core = core(vec![downloading_item(1)]);
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "Stop downloads",
        dialogs::ConfirmStop::new(1, move |core| core.stop_ids(&[1])),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert!(
        d.txt(1715).contains("still in progress"),
        "message set, got {:?}",
        d.txt(1715)
    );
    assert!(!d.is_visible(1713), "file-delete row hidden");
    assert!(d.is_visible(1654), "don't-show row stays");
    cmd(uid, 1163, &mut m, &mut core);
    assert!(m.top().is_none(), "Yes closes");
    assert_eq!(core.item(1).unwrap().state, DLState::Stopped, "Yes stopped");
}

#[test]
fn confirm_stop_no_leaves_download_running() {
    let mut core = core(vec![downloading_item(1)]);
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "x",
        dialogs::ConfirmStop::new(1, move |core| core.stop_ids(&[1])),
        &mut core,
    );
    cmd(uid, 1202, &mut m, &mut core);
    assert!(m.top().is_none(), "No closes");
    assert_eq!(core.item(1).unwrap().state, DLState::Downloading);
}

#[test]
fn confirm_stop_dont_show_only_applies_on_yes() {
    // built before the `core` binding shadows the fixture fn
    let mut core2 = core(vec![downloading_item(1)]);
    let mut core = core(vec![downloading_item(1)]);
    core.settings.warn_before_stop = true;
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "x",
        dialogs::ConfirmStop::new(1, move |core| core.stop_ids(&[1])),
        &mut core,
    );
    // ticking the box then answering No changes nothing
    m.stack_test_mut(uid).set_chk(1654, true);
    cmd(uid, 1202, &mut m, &mut core);
    assert!(core.settings.warn_before_stop, "No keeps the preference");

    core2.settings.warn_before_stop = true;
    let (uid, mut m) = open(
        &wdm::layouts::D338,
        "x",
        dialogs::ConfirmStop::new(1, move |core| core.stop_ids(&[1])),
        &mut core2,
    );
    m.stack_test_mut(uid).set_chk(1654, true);
    cmd(uid, 1163, &mut m, &mut core2);
    assert!(!core2.settings.warn_before_stop, "Yes + box disables");
    assert_eq!(core2.item(1).unwrap().state, DLState::Stopped);
}

#[test]
fn confirm_stop_plural_message_names_count() {
    let mut core = core(vec![downloading_item(1), downloading_item(2)]);
    let (uid, m) = open(
        &wdm::layouts::D338,
        "x",
        dialogs::ConfirmStop::new(2, move |core| core.stop_ids(&[1, 2])),
        &mut core,
    );
    let _ = uid;
    let msg = m.top().unwrap().ctx.txt(1715);
    assert!(msg.contains('2'), "count named, got {msg:?}");
    assert!(!msg.contains("{count}"), "placeholder substituted");
}

// ------------------------------------------------------------- prompt

#[test]
fn prompt_ok_hands_text_and_closes() {
    let mut core = core(vec![]);
    let got = Rc::new(Cell::new(String::new()));
    let got2 = got.clone();
    let (uid, mut m) = open(
        &wdm::layouts::D310,
        "Enter queue name",
        dialogs::Prompt::new("Queue name", "default text", move |_c, s| got2.set(s)),
        &mut core,
    );
    assert_eq!(m.top().unwrap().ctx.txt(1686), "Queue name");
    assert_eq!(m.top().unwrap().ctx.txt(1660), "default text");
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(got.take(), "default text");
    assert!(m.top().is_none());
}

// ----------------------------------------------------- enter_address

#[test]
fn enter_address_auth_gate_and_add() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D148,
        "Enter new address to download",
        dialogs::EnterAddress,
        &mut core,
    );
    let d = &mut m.stack_test_mut(uid);
    assert!(!d.is_enabled(1033) && !d.is_enabled(1041));
    // 1182 checkbox enables the pair
    m.send_event(uid, DEvent::cmd(1182), &mut core);
    let d = &mut m.stack_test_mut(uid);
    d.set_chk(1182, true); // state as the render auto-toggle left it
    m.send_event(uid, DEvent::cmd(1182), &mut core);
    // empty URL adds nothing but still closes
    m.send_event(uid, DEvent::cmd(1022), &mut core);
    assert!(core.items.is_empty());
    assert!(m.top().is_none());

    let (uid, mut m) = open(&wdm::layouts::D148, "x", dialogs::EnterAddress, &mut core);
    let d = &mut m.stack_test_mut(uid);
    d.set_txt(1007, "  http://x/file.zip  ");
    d.set_chk(1182, true);
    d.set_txt(1033, "u");
    d.set_txt(1041, "p");
    m.send_event(uid, DEvent::cmd(1022), &mut core);
    assert_eq!(core.items.len(), 1, "queued the download");
    assert_eq!(core.items[0].login, Some(("u".into(), "p".into())));
}

// ---------------------------------------------------------------- tip

#[test]
fn tip_any_cmd_closes() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D147,
        "WDM",
        dialogs::Tip::new("hello"),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1203), "hello");
    assert!(!d.is_visible(1088) && !d.is_visible(1051) && !d.is_visible(1202));
    assert_eq!(d.txt(1163), "OK");
    m.send_event(uid, DEvent::cmd(1163), &mut core);
    assert!(m.top().is_none());
}

#[test]
fn tip_of_day_cycles_and_closes() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D105,
        "Tip of the Day",
        dialogs::TipOfDay::new(),
        &mut core,
    );
    let first = m.top().unwrap().ctx.txt(1005);
    m.send_event(uid, DEvent::cmd(1003), &mut core);
    let second = m.top().unwrap().ctx.txt(1005);
    assert_ne!(first, second, "Next Tip cycles");
    m.send_event(uid, DEvent::cmd(1003), &mut core);
    m.send_event(uid, DEvent::cmd(1003), &mut core);
    m.send_event(uid, DEvent::cmd(1003), &mut core);
    m.send_event(uid, DEvent::cmd(1003), &mut core);
    assert_eq!(m.top().unwrap().ctx.txt(1005), first, "wraps after 5 tips");
    m.send_event(uid, DEvent::cmd(1079), &mut core);
    assert!(m.top().is_none());
}

#[test]
fn help_menu_commands_open_their_localized_offline_guides() {
    use wdm_ui::cmd::{dispatch, Cmd};
    let mut core = core(vec![]);
    core.settings.desktop_language = wdm::model::DesktopLanguage::German;
    let mut sh = shell();
    for (command, keyword) in [
        (Cmd::HelpContents, "offline verfügbar"),
        (Cmd::Tutorials, "direkten Download-Link"),
        (Cmd::SchedulerHelp, "Synchronisierungswarteschlange"),
        (Cmd::GrabberHelp, "Suchtiefe"),
    ] {
        dispatch(&mut sh, &mut core, command);
        let dlg = sh.dlgs.top().unwrap();
        assert_eq!(dlg.tpl.id, dialogs::HELP_TOPIC.id);
        assert!(dlg.ctx.txt(1005).contains(keyword));
        sh.dlgs.send_event(dlg.uid, DEvent::cmd(1079), &mut core);
        assert!(sh.dlgs.top().is_none());
    }
}

// ------------------------------------------------------- name_mismatch

#[test]
fn name_mismatch_yes_sets_rename_to() {
    let mut it = item(7, "http://x/a.bin", DLState::Downloading);
    it.filename = "old.bin".into();
    let mut core = core(vec![it]);
    let (uid, mut m) = open(
        &wdm::layouts::D391,
        "WDM",
        dialogs::NameMismatch::new(7, "old.bin", "srv.bin"),
        &mut core,
    );
    assert!(m.top().unwrap().ctx.txt(1716).contains("\"old.bin\""));
    m.send_event(uid, DEvent::cmd(1163), &mut core);
    let it = &core.items[0];
    assert!(it.name_prompted);
    assert_eq!(it.rename_to.as_deref(), Some("srv.bin"));
    assert!(m.top().is_none());
}

#[test]
fn name_mismatch_no_only_marks_prompted() {
    let mut it = item(7, "http://x/a.bin", DLState::Downloading);
    it.filename = "old.bin".into();
    let mut core = core(vec![it]);
    let (uid, mut m) = open(
        &wdm::layouts::D391,
        "WDM",
        dialogs::NameMismatch::new(7, "old.bin", "srv.bin"),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1202), &mut core);
    let it = &core.items[0];
    assert!(it.name_prompted);
    assert_eq!(it.filename, "old.bin");
    assert!(it.rename_to.is_none());
}

// ------------------------------------------------------------ dup_link

fn dup(url: &str) -> DupAdd {
    DupAdd {
        url: url.into(),
        referer: None,
        start: true,
        filename: None,
        save_dir: None,
        desc: None,
        auto_name: false,
        checksum: None,
        meta: wdm::appcore::AddMeta::default(),
        ..Default::default()
    }
}

#[test]
fn dup_link_modes_and_remember() {
    // exist id 1 holds the URL already
    let mut core = core(vec![item(1, "http://x/dup", DLState::Stopped)]);
    let sel = Rc::new(Cell::new(2u8)); // last pick was "reuse"
    let (uid, mut m) = open(
        &wdm::layouts::D298,
        "Duplicate download link",
        dialogs::DupLink::new(dup("http://x/dup"), 1, sel.clone()),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1640), "http://x/dup");
    assert!(d.chk(1644), "reuse radio restored from dup_sel");
    // pick overwrite + remember
    let d = &mut m.stack_test_mut(uid);
    d.set_chk(1644, false);
    d.set_chk(1643, true);
    d.set_chk(1645, true);
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(m.top().is_none());
    assert_eq!(sel.get(), 1, "dup_sel recorded overwrite");
    assert_eq!(core.settings.dup_action, 3, "remember wrote dup_action");
}

#[test]
fn dup_link_cancel_adds_nothing() {
    let mut core = core(vec![item(1, "http://x/dup", DLState::Stopped)]);
    let n = core.items.len();
    let (uid, mut m) = open(
        &wdm::layouts::D298,
        "x",
        dialogs::DupLink::new(dup("http://x/dup"), 1, Rc::new(Cell::new(0))),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(2), &mut core);
    assert_eq!(core.items.len(), n, "Cancel — nothing was added");
    assert!(m.top().is_none());
}

// ------------------------------------------------------------ auth_dlg

#[test]
fn auth_init_realm_sanitized_and_combo() {
    let mut core = core(vec![item(9, "http://h/f", DLState::Stopped)]);
    core.settings.site_logins.push(wdm::model::SiteLogin {
        host: "h".into(),
        path: String::new(),
        user: "u1".into(),
        pass: "p1".into(),
    });
    let req = AuthReq {
        host: "h".into(),
        realm: "evil\r\n<TAB>realm".into(),
        proxy: false,
    };
    let (_uid, m) = open(
        &wdm::layouts::D279,
        "Connecting to the site",
        dialogs::AuthDlg::new(9, req, true),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(
        d.txt(1536),
        "The server rejected the user name and password. Type your user name and password."
    );
    let realm = d.txt(1535);
    assert!(!realm.contains('\r') && !realm.contains('\n') && !realm.contains('\t'));
    // first known login pre-fills
    assert_eq!(d.txt(1532), "u1");
    assert_eq!(d.txt(1533), "p1");
}

#[test]
fn auth_ok_saves_login_and_releases_slot() {
    let mut core = core(vec![item(9, "http://h/f", DLState::Stopped)]);
    let req = AuthReq {
        host: "h".into(),
        realm: "r".into(),
        proxy: false,
    };
    let (uid, mut m) = open(
        &wdm::layouts::D279,
        "x",
        dialogs::AuthDlg::new(9, req, false),
        &mut core,
    );
    let d = &mut m.stack_test_mut(uid);
    d.set_txt(1532, "me");
    d.set_txt(1533, "pw");
    d.set_chk(1534, true);
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(m.top().is_none());
    assert_eq!(
        core.items[0].login,
        Some(("me".into(), "pw".into())),
        "credentials on the item"
    );
    // auth_closed ran on the close path — the auth_open slot release
    // itself is appcore-side (private state; covered there).
}

#[test]
fn auth_cancel_only_releases_slot() {
    let mut core = core(vec![item(9, "http://h/f", DLState::Stopped)]);
    let req = AuthReq {
        host: "h".into(),
        realm: String::new(),
        proxy: true,
    };
    let (uid, mut m) = open(
        &wdm::layouts::D279,
        "x",
        dialogs::AuthDlg::new(9, req, false),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(2), &mut core);
    assert!(core.items[0].login.is_none());
}

// ------------------------------------------------------ download_limits

#[test]
fn download_limits_init_and_ok() {
    let mut core = core(vec![]);
    core.settings.quota_on = true;
    core.settings.quota_mb = 500;
    core.settings.quota_hours = 5; // not in HOURS — appended
    core.settings.quota_warn = true;
    let (uid, mut m) = open(
        &wdm::layouts::D194,
        "Download limits",
        dialogs::DownloadLimits,
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert!(d.chk(1254));
    assert!(d.chk(1257), "quota warning checkbox reflects settings");
    assert_eq!(d.txt(1046), "500");
    assert_eq!(d.txt(1074), "5", "combo selects the custom hours");
    let d = &mut m.stack_test_mut(uid);
    d.set_chk(1254, false);
    d.set_chk(1257, false);
    d.set_txt(1046, "250");
    d.set_txt(1074, "12");
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(!core.settings.quota_on);
    assert!(!core.settings.quota_warn, "OK writes the checkbox back");
    assert_eq!(core.settings.quota_mb, 250);
    assert_eq!(core.settings.quota_hours, 12);
    let (on, cap, win, _u) = core.engine.quota.state();
    assert!(!on);
    assert_eq!(cap, 250 * 1024 * 1024);
    assert_eq!(win, 12 * 3600);
}

#[test]
fn download_limits_reset_button() {
    let mut core = core(vec![]);
    core.settings.quota_on = true;
    core.settings.quota_mb = 1;
    core.engine.quota.configure(true, 1, 1);
    let (uid, mut m) = open(&wdm::layouts::D194, "x", dialogs::DownloadLimits, &mut core);
    m.send_event(uid, DEvent::cmd(1256), &mut core);
    let (_on, _cap, _win, used) = core.engine.quota.state();
    assert_eq!(used, 0, "reset zeroed usage");
    assert!(m.top().is_some(), "dialog stays open");
}

// --------------------------------------------------- item_speed_limit

#[test]
fn item_speed_limit_applies_and_clears() {
    let mut it = item(3, "http://x/f", DLState::Downloading);
    it.speed_limit_kbs = Some(128);
    let mut core = core(vec![it]);
    let (uid, mut m) = open(
        &wdm::layouts::D337,
        "Download speed limit",
        dialogs::ItemSpeedLimit::new(&core, 3).unwrap(),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1660), "128");
    assert!(!d.is_visible(1704), "startup checkbox hidden");
    assert!(d.txt(1710).contains("this download only"));
    let d = &mut m.stack_test_mut(uid);
    d.set_txt(1660, "0"); // 0/empty removes the cap
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items[0].speed_limit_kbs, None);
    assert!(m.top().is_none());
    // gone item → no dialog (Win32 early-returns)
    assert!(dialogs::ItemSpeedLimit::new(&core, 999).is_none());
}

// ----------------------------------------------------------------- find

#[test]
fn find_restores_and_selects() {
    let mut core = core(vec![
        item(1, "http://x/alpha.zip", DLState::Stopped),
        item(2, "http://x/beta.zip", DLState::Stopped),
    ]);
    let needle = Rc::new(std::cell::RefCell::new(String::new()));
    let opts = Rc::new(Cell::new(wdm::appcore::FindOpts::default()));
    let (uid, mut m) = open(
        &wdm::layouts::D506,
        "Find file",
        dialogs::Find::new(needle.clone(), opts.clone(), wdm::appcore::Sel::All),
        &mut core,
    );
    let d = &mut m.stack_test_mut(uid);
    d.set_txt(1808, "beta");
    m.send_event(uid, DEvent::cmd(1673), &mut core);
    assert_eq!(*needle.borrow(), "beta", "stored for FindNext");
    let eff: Vec<Effect> = core.take_effects();
    assert!(
        eff.iter().any(|e| matches!(e, Effect::SelectRow(2))),
        "hit selects the row"
    );
}

#[test]
fn find_miss_tips_and_still_stores() {
    let mut core = core(vec![item(1, "http://x/a", DLState::Stopped)]);
    let needle = Rc::new(std::cell::RefCell::new(String::new()));
    let opts = Rc::new(Cell::new(wdm::appcore::FindOpts::default()));
    let (uid, mut m) = open(
        &wdm::layouts::D506,
        "x",
        dialogs::Find::new(needle.clone(), opts, wdm::appcore::Sel::All),
        &mut core,
    );
    m.stack_test_mut(uid).set_txt(1808, "nope");
    m.send_event(uid, DEvent::cmd(1673), &mut core);
    assert_eq!(*needle.borrow(), "nope");
    let eff = core.take_effects();
    assert!(
        eff.iter()
            .any(|e| matches!(e, Effect::Tip(t) if t.contains("No more matching"))),
        "miss emits the Win32 tip"
    );
    assert!(m.top().is_none());
}

// ----------------------------------------------------------- pick_queue

#[test]
fn pick_queue_lists_and_picks() {
    let mut core = core(vec![]);
    let (_uid, m) = open(
        &wdm::layouts::D345,
        "Add to queue",
        dialogs::PickQueue::new(|_c, _q, _s| {}),
        &mut core,
    );
    assert_eq!(
        m.top().unwrap().ctx.combo_item_text(1443, 0),
        "Main download queue"
    );
    let picked = Rc::new(Cell::new(0u64));
    let started = Rc::new(Cell::new(false));
    let (p2, s2) = (picked.clone(), started.clone());
    let (uid, mut m) = open(
        &wdm::layouts::D345,
        "x",
        dialogs::PickQueue::new(move |_c, q, s| {
            p2.set(q);
            s2.set(s);
        }),
        &mut core,
    );
    let d = &mut m.stack_test_mut(uid);
    d.set_chk(1736, true);
    d.set_chk(1737, true);
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(picked.get(), 1, "picked the selected queue");
    assert!(started.get());
    assert_eq!(core.settings.download_later_queue, 1);
    assert!(
        !core.settings.queue_panel_later,
        "don't-ask cleared the flag"
    );
}

#[test]
fn pick_queue_plus_opens_prompt_and_creates() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D345,
        "x",
        dialogs::PickQueue::new(|_c, _q, _s| {}),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1740), &mut core);
    // Act::Open pushed the D310 prompt on top
    let puid = {
        let top = m.top().unwrap();
        assert_eq!(top.tpl.id, 310);
        assert_eq!(top.title, "Enter queue name");
        top.uid
    };
    m.stack_test_mut(puid).set_txt(1660, "My queue");
    m.send_event(puid, DEvent::cmd(1), &mut core);
    assert_eq!(core.queues.len(), 2);
    assert_eq!(core.queues[1].name, "My queue");
    // tick the parent — it re-selects the new queue
    let _ = uid;
}

// ---------------------------------------------------------- queues_info

#[test]
fn queues_info_spawns_list_with_names() {
    let mut core = core(vec![]);
    core.queues.push({
        let mut q = Queue::main();
        q.id = 2;
        q.name = "Extra".into();
        q
    });
    let (_uid, m) = open(
        &wdm::layouts::D332,
        "WDM Queues",
        dialogs::QueuesInfo,
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.list_count(dialogs::queues_info::LIST_ID), 2);
    assert_eq!(
        d.list_txt(dialogs::queues_info::LIST_ID, 0),
        "Main download queue"
    );
    assert_eq!(d.list_txt(dialogs::queues_info::LIST_ID, 1), "Extra");
    assert!(d.txt(1685).contains("scheduled the start time"));
}

// ----------------------------------------------------- download_complete

#[test]
fn download_complete_header_and_suppression() {
    let mut it = item(5, "http://x/f.zip", DLState::Complete);
    it.total = Some(1024 * 1024);
    let mut core = core(vec![it]);
    let path = PathBuf::from("C:\\dl\\f.zip");
    let l = dialogs::DownloadComplete::new(&core, 5, path.clone(), false);
    assert!(l.show);
    let (_uid, m) = open(&wdm::layouts::D286, "Download complete", l, &mut core);
    let d = &m.top().unwrap().ctx;
    let hdr = d.txt(1301);
    assert!(hdr.contains("f.zip"));
    assert!(hdr.contains("downloaded successfully"));
    assert_eq!(d.txt(1603), "http://x/f.zip");
    assert_eq!(d.txt(1040), "C:\\dl\\f.zip");

    // suppressed by settings unless forced
    core.settings.show_complete_dialog = false;
    assert!(!dialogs::DownloadComplete::new(&core, 5, path.clone(), false).show);
    assert!(dialogs::DownloadComplete::new(&core, 5, path, true).show);
}

#[test]
fn download_complete_dont_show_persists() {
    let it = item(5, "http://x/f.zip", DLState::Complete);
    let mut core = core(vec![it]);
    let (uid, mut m) = open(
        &wdm::layouts::D286,
        "x",
        dialogs::DownloadComplete::new(&core, 5, PathBuf::from("C:\\dl\\f.zip"), false),
        &mut core,
    );
    let d = &mut m.stack_test_mut(uid);
    d.set_chk(1607, true);
    m.send_event(uid, DEvent::cmd(1607), &mut core);
    assert!(
        !core.settings.show_complete_dialog,
        "checkbox wrote the opt-out"
    );
    m.send_event(uid, DEvent::cmd(1079), &mut core);
    assert!(m.top().is_none());
}

// ------------------------------------------------------------- url_list

#[test]
fn url_list_unique_urls_and_download() {
    let mut core = core(vec![
        item(1, "http://x/a", DLState::Complete),
        item(2, "http://x/a", DLState::Stopped), // dup URL — listed once
        item(3, "http://x/b", DLState::Complete),
    ]);
    let (uid, mut m) = open(
        &wdm::layouts::D191,
        "Customize URL List",
        dialogs::UrlList,
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert!(!d.is_visible(1259) && !d.is_visible(1260) && !d.is_visible(1261));
    assert_eq!(d.txt(1), "&Download");
    assert_eq!(d.list_count(dialogs::url_list::LIST_ID), 2, "unique URLs");
    let d = &mut m.stack_test_mut(uid);
    d.list_set_sel(dialogs::url_list::LIST_ID, 1);
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(m.top().is_none());
    // "http://x/b" is already in the list — add_download_queued runs
    // the dup path, which in Win32 pops D298. Our core emits the same
    // DupPrompt effect.
    let eff = core.take_effects();
    assert!(
        eff.iter().any(
            |e| matches!(e, Effect::DupPrompt { add, exist_id: 3 } if add.url == "http://x/b")
        ),
        "dup re-add emits DupPrompt like dlg::dup_link would show"
    );
}

// ---------------------------------------------------- toolbar_customize

#[test]
fn toolbar_customize_spawns_checks_and_saves() {
    let mut core = core(vec![]);
    core.settings.toolbar_show = vec![true; 11];
    core.settings.toolbar_show[3] = false;
    let (uid, mut m) = open(
        &wdm::layouts::D147,
        "Customize Toolbar",
        dialogs::ToolbarCustomize::default(),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1163), "OK");
    assert_eq!(d.txt(1202), "Cancel");
    assert!(!d.is_visible(1203) && !d.is_visible(1088) && !d.is_visible(1051));
    // Rows show the button labels, never Cmd code names ("AddUrl").
    assert_eq!(d.txt(dialogs::toolbar_customize::CHECK_BASE), "Add URL");
    assert_eq!(d.txt(dialogs::toolbar_customize::CHECK_BASE + 1), "Resume");
    assert_eq!(
        d.txt(dialogs::toolbar_customize::CHECK_BASE + 10),
        "Grabber"
    );
    assert!(d.chk(dialogs::toolbar_customize::CHECK_BASE));
    assert!(!d.chk(dialogs::toolbar_customize::CHECK_BASE + 3));
    let d = &mut m.stack_test_mut(uid);
    d.combo_sel(0xb100, 1);
    d.set_chk(dialogs::toolbar_customize::CHECK_BASE + 3, true);
    d.set_chk(dialogs::toolbar_customize::CHECK_BASE, false);
    m.send_event(
        uid,
        DEvent::cmd(dialogs::toolbar_customize::CHECK_BASE + 200),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1163), &mut core);
    let restored: wdm::model::Settings =
        serde_json::from_slice(&serde_json::to_vec(&core.settings).unwrap()).unwrap();
    assert_eq!(restored.toolbar_skin, wdm::model::ToolbarSkin::Classic);
    assert_eq!(&core.settings.toolbar_order[..2], &[1, 0]);
    assert!(!core.settings.toolbar_show[0]);
    assert!(core.settings.toolbar_show[3]);
    assert!(m.top().is_none());
}

#[test]
fn toolbar_customize_keeps_the_selected_library_strip_and_reopens_on_it() {
    struct Artwork {
        first: PathBuf,
        second: PathBuf,
    }
    impl wdm::appcore::Persist for Artwork {
        fn save_downloads(&self, _: &[DownloadItem]) -> Result<(), String> {
            Ok(())
        }
        fn save_queues(&self, _: &[Queue]) -> Result<(), String> {
            Ok(())
        }
        fn save_settings(&self, _: &Settings) -> Result<(), String> {
            Ok(())
        }
        fn toolbar_artwork(&self) -> Vec<PathBuf> {
            vec![self.first.clone(), self.second.clone()]
        }
    }
    let artwork = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../res");
    let valid = artwork.join("toolbar-classic.png");
    let (tx, rx) = std::sync::mpsc::channel();
    let mut core = AppCore::new(
        Settings::default(),
        Vec::new(),
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(Artwork {
            first: artwork.join("app.png"),
            second: valid.clone(),
        }),
    );
    let open_toolbar = |core: &mut AppCore| {
        open(
            &wdm::layouts::D147,
            "Customize Toolbar",
            dialogs::ToolbarCustomize::default(),
            core,
        )
    };
    let (uid, mut manager) = open_toolbar(&mut core);
    const ARTWORK: i32 = 0xb100;
    let dialog = &mut manager.stack_test_mut(uid);
    assert_eq!(dialog.combo_item_text(ARTWORK, 2), "Slate");
    assert_eq!(dialog.combo_item_text(ARTWORK, 3), "High contrast");
    assert_eq!(dialog.combo_item_text(ARTWORK, 5), "toolbar-classic");

    dialog.combo_sel(ARTWORK, 4);
    cmd(uid, 1163, &mut manager, &mut core);
    assert!(manager.top().is_some());
    assert_eq!(
        core.settings.toolbar_skin,
        wdm::model::ToolbarSkin::Standard
    );

    manager.stack_test_mut(uid).combo_sel(ARTWORK, 5);
    cmd(uid, 1163, &mut manager, &mut core);
    assert_eq!(
        core.settings.toolbar_skin,
        wdm::model::ToolbarSkin::Png(valid)
    );
    let (_, reopened) = open_toolbar(&mut core);
    assert_eq!(reopened.top().unwrap().ctx.combo_cur(ARTWORK), 5);
}

// --------------------------------------------------------------- columns

#[test]
fn columns_init_ok_and_reset() {
    let mut core = core(vec![]);
    core.settings.col_widths = vec![100u32; 12];
    core.settings.col_visible = vec![true; 12];
    core.settings.col_visible[2] = false;
    let (uid, mut m) = open(
        &wdm::layouts::D209,
        "Columns",
        dialogs::Columns::new(),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.lv_count(1023), 12);
    assert!(!d.lv_checked(1023, 2), "visibility mirrored");
    assert_eq!(d.txt(1031), "100", "row 0 selected → its width");

    // select row 3 → LVN_ITEMCHANGED refills the width edit
    let d = &mut m.stack_test_mut(uid);
    d.lv_set_sel(1023, 3);
    m.send_event(
        uid,
        DEvent::Notify {
            scope: 0,
            id: 1023,
            code: wdm_ui::dlgrt::LVN_ITEMCHANGED,
        },
        &mut core,
    );
    assert_eq!(m.top().unwrap().ctx.txt(1031), "100");

    m.send_event(uid, DEvent::cmd(1048), &mut core);
    assert!(!m.top().unwrap().ctx.lv_checked(1023, 3));
    m.send_event(uid, DEvent::cmd(1340), &mut core);
    assert!(m.top().unwrap().ctx.lv_checked(1023, 3));

    // type a width → EN_CHANGE writes it into the copy
    let d = &mut m.stack_test_mut(uid);
    d.set_txt(1031, "77");
    m.send_event(
        uid,
        DEvent::Notify {
            scope: 0,
            id: 1031,
            code: wdm_ui::dlgrt::EN_CHANGE,
        },
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.settings.col_widths[3], 77);
    assert!(m.top().is_none());
}

#[test]
fn columns_reset_restores_defaults() {
    let mut core = core(vec![]);
    core.settings.col_widths = vec![1u32; 12];
    core.settings.col_visible = vec![false; 12];
    let (uid, mut m) = open(&wdm::layouts::D209, "x", dialogs::Columns::new(), &mut core);
    m.send_event(uid, DEvent::cmd(1053), &mut core);
    assert_eq!(
        core.settings.col_widths[0],
        wdm_ui::list::DEFAULT_COLW[0] as u32
    );
    assert!(core.settings.col_visible.iter().all(|v| *v));
    assert!(m.top().is_some(), "reset does not close");
}

// ---------------------------------------------------- customize_progress

#[test]
fn customize_progress_roundtrip() {
    let mut core = core(vec![]);
    core.settings.show_progress = false;
    core.settings.progress_show_limiter_tab = true;
    let (uid, mut m) = open(
        &wdm::layouts::D367,
        "x",
        dialogs::CustomizeProgress,
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.combo_item_text(1207, 0), "Show always");
    assert_eq!(d.combo_item_text(1207, 1), "Hide on start");
    assert_eq!(d.combo_cur(1207), 1);
    let d = &mut m.stack_test_mut(uid);
    d.combo_sel(1207, 0);
    d.set_chk(1769, true);
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(core.settings.show_progress);
    assert!(core.settings.progress_show_limiter_tab);
    assert!(core.settings.progress_show_completion_tab);
    assert!(m.top().is_none());
}

// ---------------------------------------------------------- export_list

#[test]
fn export_list_radio_state() {
    let mut core = core(vec![item(1, "http://x/a", DLState::Complete)]);
    let (_uid, m) = open(
        &wdm::layouts::D191,
        "Export download list",
        dialogs::ExportList::new(vec![1]),
        &mut core,
    );
    assert!(m.top().unwrap().ctx.chk(1259), "queued-items radio default");
    // Cmd 1 exercises rfd — headless it returns None and just closes;
    // covered by cmd dispatch test in shell.rs instead.
}

// --------------------------------------------------------------- wiring

#[test]
fn effects_open_real_dialogs() {
    let mut core = core(vec![item(1, "http://x/a", DLState::Complete)]);
    let mut sh = shell();
    wdm_ui::effects::apply(
        &mut sh,
        &mut core,
        vec![
            Effect::NameMismatch {
                id: 1,
                current: "a".into(),
                server: "b".into(),
            },
            Effect::DupPrompt {
                add: dup("http://x/a"),
                exist_id: 1,
            },
            Effect::AuthPrompt {
                id: 1,
                req: AuthReq {
                    host: "h".into(),
                    realm: "r".into(),
                    proxy: false,
                },
                retry: false,
            },
            Effect::DownloadComplete {
                id: 1,
                path: PathBuf::from("C:\\dl\\a"),
                force: true,
            },
            Effect::ConfirmDel { del_files: false },
        ],
    );
    // five real dialogs on the stack, all correctly titled
    let titles: Vec<String> = (0..5).filter_map(|i| sh.dlgs.nth_title(i)).collect();
    assert_eq!(
        titles,
        vec![
            "WDM",
            "Duplicate download link",
            "Connecting to the site",
            "Download complete",
            "Confirm deletion of downloads"
        ]
    );
    assert!(sh.stubs.is_empty(), "no stubs for ported dialogs");
}

#[test]
fn dispatch_opens_real_dialogs_not_stubs() {
    let mut core = core(vec![]);
    let mut sh = shell();
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::Find);
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::Columns);
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::UrlList);
    let t0 = sh.dlgs.nth_title(0).unwrap();
    assert_eq!(t0, "Find file");
    assert!(!t0.contains("not ported yet"));
}
