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

//! H5b dialog tests — D130 add_url / D130Z zip_list / D280 batch /
//! D228 grab_list / batch-clipboard. Same headless contract as
//! dialogs_h5a: real `DialogManager`, real `AppCore` on NullPlatform +
//! MemPersist, events fed as `DEvent`s. The ZIP preview fetch is
//! injected (`AddUrl::with_fetch`) — no network in tests.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use wdm::appcore::{AddMeta, AppCore, Effect, MemPersist, NewDownload, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{DLState, DownloadItem, Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::dialogs;
use wdm_ui::dlgrt::{CtlOps, DEvent, DialogLogic, DialogManager, LVN_ITEMCHANGED};
use wdm_ui::shell::ShellState;

// ------------------------------------------------------------ fixture

fn core(items: Vec<DownloadItem>) -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_h5b_{}", std::process::id()));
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
        Box::new(MemPersist::new()),
    )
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

fn nd(url: &str) -> NewDownload {
    NewDownload {
        url: url.into(),
        referer: None,
        filename: None,
        start: true,
        meta: AddMeta::default(),
        ..Default::default()
    }
}

fn shell() -> ShellState {
    ShellState::new(Box::new(NullPlatform))
}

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

fn notify(uid: u64, id: i32, code: i32, m: &mut DialogManager, core: &mut AppCore) {
    m.send_event(uid, DEvent::Notify { scope: 0, id, code }, core);
}

const EN_CHANGE: i32 = wdm_ui::dlgrt::EN_CHANGE;
const CBN_SELCHANGE: i32 = wdm_ui::dlgrt::CBN_SELCHANGE;
const CBN_EDITCHANGE: i32 = wdm_ui::dlgrt::CBN_EDITCHANGE;

/// dir + components the way the dialog renders them — OS separator
/// ('\' on Windows, '/' on Linux).
fn j(dir: &str, a: &str, b: Option<&str>) -> String {
    let mut p = PathBuf::from(dir);
    p.push(a);
    if let Some(b) = b {
        p.push(b);
    }
    p.to_string_lossy().to_string()
}

// ------------------------------------------------------------- add_url

#[test]
fn add_url_clipboard_prefill_is_editable_and_does_not_queue() {
    let mut core = core(vec![]);
    core.settings.monitor_clipboard = false;
    let mut sh = shell();
    sh.clipboard = None;
    let url = "https://downloads.example.test/archive.zip?token=A%2Bb";
    sh.clipboard_in = Some(format!("  {url}\r\n"));
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::AddUrl);
    let top = sh.dlgs.top().unwrap();
    let uid = top.uid;
    assert_eq!(top.tpl.id, 130);
    assert_eq!(top.ctx.txt(1007), url);
    assert!(top.ctx.txt(1008).ends_with("archive.zip"));
    assert!(sh.clipboard_in.is_none());
    assert!(core.items.is_empty());

    sh.dlgs.stack_test_mut(uid).set_txt(1007, "https://downloads.example.test/report.pdf");
    notify(uid, 1007, EN_CHANGE, &mut sh.dlgs, &mut core);
    assert!(sh.dlgs.top().unwrap().ctx.txt(1008).ends_with("report.pdf"));
    assert!(core.items.is_empty());
}

#[test]
fn add_url_clipboard_ignores_invalid_or_multiple_addresses() {
    for text in [None, Some(""), Some("copy https://example.test/archive.zip"),
        Some("https://example.test/a.zip\nhttps://example.test/b.zip"),
        Some("https://example.test/a\t.zip"), Some("file:///tmp/archive.zip"), Some("https://")]
    {
        let mut core = core(vec![]);
        let mut sh = shell();
        sh.clipboard = None;
        sh.clipboard_in = text.map(str::to_owned);
        wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::AddUrl);
        assert_eq!(sh.dlgs.top().unwrap().ctx.txt(1007), "", "input: {text:?}");
        assert!(core.items.is_empty());
    }
}

#[test]
fn add_url_init_prefills_category_dir_save_as() {
    let mut core = core(vec![]);
    let (_uid, m) = open(
        &wdm::layouts::D130,
        "Download File Info",
        dialogs::AddUrl::new(Some(NewDownload {
            url: "http://x/photo.zip".into(),
            referer: Some("http://x/page".into()),
            filename: None,
            start: true,
            meta: AddMeta {
                size: Some(5 * 1024 * 1024),
                ..Default::default()
            },
            ..Default::default()
        })),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1007), "http://x/photo.zip");
    // .zip → Compressed (first category); dir = <dl>\Compressed
    assert_eq!(d.combo_item_text(1209, 0), "Compressed");
    assert_eq!(d.combo_cur(1209), 0);
    let dl = core.settings.download_dir.to_string_lossy().to_string();
    assert_eq!(d.txt(1815), j(&dl, "Compressed", None));
    assert_eq!(d.txt(1008), j(&dl, "Compressed", Some("photo.zip")));
    // Save-As combo offers every category dir with the same filename.
    assert_eq!(
        d.combo_item_text(1008, 0),
        j(&dl, "Compressed", Some("photo.zip"))
    );
    // Remember unchecked, dir greyed, caption names the category.
    assert!(!d.chk(1609));
    assert!(!d.is_enabled(1815));
    assert_eq!(
        d.txt(1609),
        "Remember this path for \"Compressed\" category"
    );
    assert_eq!(
        d.txt(1299),
        "5.00 MB",
        "browser Content-Length under the icon"
    );
    assert_eq!(d.txt(1006), "&Start Download");
}

#[test]
fn switching_language_keeps_the_chosen_category_and_updates_its_caption() {
    let mut core = core(vec![]);
    core.settings.categories[0].name = "Work & Home".into();
    core.settings.start_while_choosing = false;
    let (_, mut dialogs) = open(
        &wdm::layouts::D130,
        "Download File Info",
        dialogs::AddUrl::new(Some(nd("http://x/photo.zip"))),
        &mut core,
    );
    core.set_desktop_language(wdm::model::DesktopLanguage::German);
    dialogs.tick_top(&mut core);
    let ctx = &dialogs.top().unwrap().ctx;
    assert_eq!(
        ctx.combo_item_text(1209, ctx.combo_cur(1209)),
        "Work & Home"
    );
    assert_eq!(ctx.txt(1609), "Diesen Pfad für „Work && Home“ merken");
}

#[test]
fn add_url_empty_url_no_filename_guess() {
    let mut core = core(vec![]);
    let (_uid, m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(None),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1007), "");
    // no phantom "index.html" before anything is entered — General picked
    let dl = core.settings.download_dir.to_string_lossy().to_string();
    assert_eq!(
        d.txt(1008),
        format!("{dl}{}", std::path::MAIN_SEPARATOR),
        "dir + empty name"
    );
}

#[test]
fn add_url_add_only_relabels_and_queues_start() {
    let mut core = core(vec![]);
    core.settings.add_only_queue = true;
    core.settings.queue_panel_later = false;
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/f.zip"))),
        &mut core,
    );
    assert_eq!(m.top().unwrap().ctx.txt(1006), "Add to &queue");
    m.send_event(uid, DEvent::cmd(1006), &mut core);
    assert_eq!(core.items.len(), 1);
    assert_eq!(
        core.items[0].queue,
        Some(1),
        "add_only parks it on the queue"
    );
    assert!(m.top().is_none(), "dialog closed after the add");
}

#[test]
fn add_url_empty_url_commit_stays_open() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(None),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1006), &mut core);
    assert!(core.items.is_empty());
    assert!(m.top().is_some(), "empty URL keeps the dialog open");
}

#[test]
fn add_url_start_adds_with_desc_dir_name_category() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(NewDownload {
            url: "http://x/photo.zip".into(),
            referer: Some("http://x/page".into()),
            filename: None,
            start: true,
            meta: AddMeta {
                cookies: Some("s=1".into()),
                user_agent: Some("UA".into()),
                ..Default::default()
            },
            ..Default::default()
        })),
        &mut core,
    );
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_txt(1008, "C:\\out\\renamed.bin");
        d.set_txt(1009, "my description");
    }
    m.send_event(uid, DEvent::cmd(1006), &mut core);
    assert_eq!(core.items.len(), 1);
    let it = &core.items[0];
    assert_eq!(it.filename, "renamed.bin");
    assert_eq!(it.save_dir, PathBuf::from("C:\\out"));
    assert_eq!(it.desc, "my description");
    assert_eq!(it.referer.as_deref(), Some("http://x/page"));
    assert_eq!(it.cookies.as_deref(), Some("s=1"));
    assert_eq!(it.user_agent.as_deref(), Some("UA"));
    assert_eq!(it.category, "Compressed", "manual combo pick lands");
    assert_eq!(it.queue, None, "started downloads aren't queued");
    assert!(m.top().is_none());
}

#[test]
fn add_url_download_later_opens_pick_queue() {
    let mut core = core(vec![]);
    // queue_panel_later defaults to true → D345 replaces D130.
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/f.zip"))),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1004), &mut core);
    let tuid = {
        let top = m.top().unwrap();
        assert_eq!(top.tpl.id, 345, "D345 queue picker replaced D130");
        assert_eq!(top.title, "Add to queue");
        assert_ne!(top.uid, uid, "CloseThenOpen produced a new uid");
        top.uid
    };
    assert!(
        core.items.is_empty(),
        "wait for queue confirmation before adding"
    );
    // pick the queue + start processing
    {
        let d = &mut m.stack_test_mut(tuid);
        d.set_chk(1736, true);
        d.set_chk(1737, true);
    }
    m.send_event(tuid, DEvent::cmd(1), &mut core);
    assert!(m.top().is_none());
    let it = &core.items[0];
    assert_eq!(it.queue, Some(1));
    assert_eq!(core.settings.download_later_queue, 1);
    assert!(!core.settings.queue_panel_later, "don't-ask persisted");
}

#[test]
fn add_url_later_without_panel_assigns_quietly() {
    let mut core = core(vec![]);
    core.settings.queue_panel_later = false;
    core.settings.download_later_queue = 1;
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/f.zip"))),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1004), &mut core);
    assert!(m.top().is_none());
    assert_eq!(core.items[0].queue, Some(1));
}

#[test]
fn cancelling_queue_picker_leaves_no_download() {
    let mut core = core(vec![]);
    let (uid, mut dialogs) = open(
        &wdm::layouts::D130,
        "Add download",
        dialogs::AddUrl::new(Some(nd("http://127.0.0.1:9/file.zip"))),
        &mut core,
    );
    dialogs.send_event(uid, DEvent::cmd(1004), &mut core);
    let picker = dialogs.top().unwrap().uid;
    dialogs.send_event(picker, DEvent::cmd(2), &mut core);
    assert!(core.items.is_empty());
    assert!(core.queues[0].items.is_empty());
}

#[test]
fn add_dialog_preserves_a_prefilled_path_and_queue() {
    let mut core = core(vec![]);
    let mut request = nd("http://127.0.0.1:9/file.zip");
    let dir = core.settings.temp_dir.join("chosen");
    request.save_dir = Some(dir.clone());
    request.queue = Some(1);
    request.start = false;
    request.description = Some("fixture".into());
    let (uid, mut dialogs) = open(
        &wdm::layouts::D130,
        "Add download",
        dialogs::AddUrl::new(Some(request)),
        &mut core,
    );
    assert_eq!(dialogs.top().unwrap().ctx.txt(1009), "fixture");
    dialogs.send_event(uid, DEvent::cmd(1006), &mut core);
    assert!(dialogs.top().is_none());
    assert_eq!(core.items[0].save_dir, dir);
    assert_eq!(core.items[0].queue, Some(1));
    assert_eq!(core.items[0].state, DLState::Queued);
}

#[test]
fn add_url_category_switch_updates_dir_and_save_as() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/photo.zip"))),
        &mut core,
    );
    let dl = core.settings.download_dir.to_string_lossy().to_string();
    // switch to Documents (index 1)
    m.stack_test_mut(uid).combo_sel(1209, 1);
    notify(uid, 1209, CBN_SELCHANGE, &mut m, &mut core);
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1815), j(&dl, "Documents", None));
    assert_eq!(d.txt(1008), j(&dl, "Documents", Some("photo.zip")));
    assert_eq!(d.txt(1609), "Remember this path for \"Documents\" category");
    assert!(!d.chk(1609) && !d.is_enabled(1815));
}

#[test]
fn add_url_save_as_dirty_stops_url_tracking() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/photo.zip"))),
        &mut core,
    );
    // hand-edit Save As → dirty; a category switch must NOT rewrite it
    m.stack_test_mut(uid).set_txt(1008, "C:\\custom\\keep.bin");
    notify(uid, 1008, CBN_EDITCHANGE, &mut m, &mut core);
    m.stack_test_mut(uid).combo_sel(1209, 1);
    notify(uid, 1209, CBN_SELCHANGE, &mut m, &mut core);
    let d = &m.top().unwrap().ctx;
    assert_eq!(
        d.txt(1815),
        j(
            core.settings.download_dir.to_string_lossy().as_ref(),
            "Documents",
            None
        )
    );
    assert_eq!(
        d.txt(1008),
        "C:\\custom\\keep.bin",
        "dirty save-as survives"
    );
}

#[test]
fn add_url_url_edit_repicks_category() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/photo.zip"))),
        &mut core,
    );
    let d = &mut m.stack_test_mut(uid);
    d.set_txt(1007, "http://x/report.pdf");
    notify(uid, 1007, EN_CHANGE, &mut m, &mut core);
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.combo_cur(1209), 1, ".pdf picks Documents");
    let dl = core.settings.download_dir.to_string_lossy().to_string();
    // The preset/initial name wins over re-deriving — Win32's def_name
    // is fixed at init ("photo.zip"), so the dir moves but the name
    // stays. That's the "keep the browser-supplied filename" rule.
    assert_eq!(d.txt(1008), j(&dl, "Documents", Some("photo.zip")));
}

#[test]
fn add_url_dir_edit_rewrites_save_as_and_remember_persists() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/photo.zip"))),
        &mut core,
    );
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_chk(1609, true);
    }
    m.send_event(uid, DEvent::cmd(1609), &mut core);
    assert!(m.top().unwrap().ctx.is_enabled(1815));
    // the enabled field was seeded from save-as's folder portion
    let dl = core.settings.download_dir.to_string_lossy().to_string();
    assert_eq!(m.top().unwrap().ctx.txt(1815), j(&dl, "Compressed", None));
    // user edits the dir → save-as folder follows
    let other = if cfg!(windows) {
        "D:\\other"
    } else {
        "/mnt/other"
    };
    m.stack_test_mut(uid).set_txt(1815, other);
    notify(uid, 1815, EN_CHANGE, &mut m, &mut core);
    assert_eq!(m.top().unwrap().ctx.txt(1008), j(other, "photo.zip", None));
    // commit with remember on → category 0 (Compressed) dir persisted
    m.send_event(uid, DEvent::cmd(1006), &mut core);
    assert_eq!(core.items.len(), 1);
    assert_eq!(core.items[0].save_dir, PathBuf::from(other));
    assert_eq!(
        core.settings.categories[0].dir.as_deref(),
        Some(std::path::Path::new(other))
    );
}

#[test]
fn add_url_dup_emits_prompt_effect() {
    let mut core = core(vec![item(7, "http://x/dup.zip", DLState::Stopped)]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/dup.zip"))),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1006), &mut core);
    assert_eq!(core.items.len(), 1, "dup add didn't insert a row");
    let eff = core.take_effects();
    assert!(
        eff.iter().any(
            |e| matches!(e, Effect::DupPrompt { add, exist_id: 7 } if add.url == "http://x/dup.zip")
        ),
        "same DupPrompt IPC/dup paths produce"
    );
    assert!(m.top().is_none(), "D130 closes; D298 handles the rest");
}

#[test]
fn add_url_cancel_adds_nothing() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::new(Some(nd("http://x/f.zip"))),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(2), &mut core);
    assert!(core.items.is_empty());
    assert!(m.top().is_none());
}

#[test]
fn add_url_preview_busy_then_zip_list() {
    let mut core = core(vec![]);
    let gate = std::sync::Arc::new(std::sync::Barrier::new(2));
    let g2 = gate.clone();
    let fetch = std::sync::Arc::new(move |_it: &DownloadItem, _o: &wdm::engine::EngOpts| {
        g2.wait(); // held until the test releases it
        Ok(vec![wdm::zip_preview::ZipEntry {
            name: "a.txt".into(),
            usize: 10,
            csize: 6,
            method: 8,
            is_dir: false,
            modified: "2024-01-01 00:00".into(),
        }])
    }) as dialogs::add_url::ZipFetch;
    let (uid, mut m) = open(
        &wdm::layouts::D130,
        "x",
        dialogs::AddUrl::with_fetch(Some(nd("http://x/f.zip")), fetch),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1173), &mut core);
    // busy: button disabled + relabelled, re-click is a no-op
    {
        let d = &m.top().unwrap().ctx;
        assert!(!d.is_enabled(1173));
        assert_eq!(d.txt(1173), "…");
    }
    gate.wait();
    // the worker posts into the channel; the next event drains it —
    // the Win32 build's PostMessageW(4242) wake
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        m.send_event(uid, DEvent::cmd(9999), &mut core);
        if m.top().map(|t| t.tpl.id) == Some(137) {
            break;
        }
        assert!(Instant::now() < deadline, "zip result never surfaced");
        std::thread::sleep(Duration::from_millis(5));
    }
    let top = m.top().unwrap();
    assert_eq!(top.title, "Archive contents");
    let d = &top.ctx;
    assert_eq!(d.txt(1394), "Contents of f.zip");
    assert_eq!(d.lv_count(1393), 1);
    assert_eq!(d.lv_text(1393, 0, 0), "a.txt");
    assert_eq!(d.txt(1395), "1 files, 10 B uncompressed");
}

#[test]
fn zip_list_error_row_and_close() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm::layouts::D130Z,
        "Archive contents",
        dialogs::ZipList::new(
            "http://x/notazip.bin".into(),
            Err("not a zip archive — no end-of-directory record".into()),
        ),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1394), "Contents of notazip.bin");
    assert_eq!(d.lv_count(1393), 1);
    assert!(d.lv_text(1393, 0, 0).contains("not a zip archive"));
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(m.top().is_none());
}

// ---------------------------------------------------------------- batch

#[test]
fn batch_init_defaults_and_auth_gate() {
    let mut core = core(vec![]);
    let (_uid, m) = open(
        &wdm::layouts::D280,
        "Batch download",
        dialogs::Batch,
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1007), "http://");
    assert_eq!(d.txt(1542), "1");
    assert_eq!(d.txt(1040), "10");
    assert_eq!(d.txt(1070), "1");
    assert!(d.chk(1540) && !d.chk(1541));
    assert!(!d.is_enabled(1033) && !d.is_enabled(1041));
}

#[test]
fn batch_preview_tracks_edits() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(&wdm::layouts::D280, "x", dialogs::Batch, &mut core);
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_txt(1007, "http://x/img*.jpg");
        d.set_txt(1070, "3");
    }
    notify(uid, 1070, EN_CHANGE, &mut m, &mut core);
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.txt(1548), "http://x/img001.jpg");
    assert_eq!(d.txt(1549), "http://x/img002.jpg");
    assert_eq!(d.txt(1550), "http://x/img010.jpg");
}

#[test]
fn batch_ok_expands_and_closes() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(&wdm::layouts::D280, "x", dialogs::Batch, &mut core);
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_txt(1007, "http://x/img*.jpg");
        d.set_txt(1542, "1");
        d.set_txt(1040, "3");
        d.set_chk(1182, true);
        d.set_txt(1033, "u");
        d.set_txt(1041, "p");
    }
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items.len(), 3);
    assert_eq!(core.items[0].url, "http://x/img1.jpg");
    assert_eq!(core.items[2].url, "http://x/img3.jpg");
    assert_eq!(core.items[0].login, Some(("u".into(), "p".into())));
    assert_eq!(core.items[0].queue, Some(1), "batch adds park on the queue");
    assert!(m.top().is_none());
}

#[test]
fn batch_bad_from_tips_and_stays() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(&wdm::layouts::D280, "x", dialogs::Batch, &mut core);
    m.stack_test_mut(uid).set_txt(1542, "-2");
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(core.items.is_empty());
    assert!(m.top().is_some(), "invalid From keeps the dialog open");
    let eff = core.take_effects();
    assert!(eff
        .iter()
        .any(|e| matches!(e, Effect::Tip(t) if t == "\"From\" must be a non-negative number.")));
}

#[test]
fn batch_letters_and_range_caps() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(&wdm::layouts::D280, "x", dialogs::Batch, &mut core);
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_txt(1007, "http://x/f*.zip");
        d.set_txt(1542, "0");
        d.set_txt(1040, "9999"); // capped to a+25 in letter mode
        d.set_chk(1540, false);
        d.set_chk(1541, true);
    }
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items.len(), 26, "letter range capped at 25 past From");
    assert_eq!(core.items[0].url, "http://x/fa.zip");
    assert_eq!(core.items[25].url, "http://x/fz.zip");
}

#[test]
fn batch_queue_panel_effect_when_enabled() {
    let mut core = core(vec![]);
    core.settings.queue_panel_batch = true;
    let (uid, mut m) = open(&wdm::layouts::D280, "x", dialogs::Batch, &mut core);
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_txt(1007, "http://x/f*.zip");
        d.set_txt(1542, "1");
        d.set_txt(1040, "2");
    }
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items.len(), 2);
    let eff = core.take_effects();
    assert!(eff.iter().any(|e| matches!(
        e,
        Effect::SchedulerQueue {
            tab: 1,
            queue: Some(1)
        }
    )));
}

#[test]
fn batch_auth_toggle_enables_login() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(&wdm::layouts::D280, "x", dialogs::Batch, &mut core);
    m.stack_test_mut(uid).set_chk(1182, true);
    m.send_event(uid, DEvent::cmd(1182), &mut core);
    let d = &m.top().unwrap().ctx;
    assert!(d.is_enabled(1033) && d.is_enabled(1041));
}

// ------------------------------------------------------------ grab_list

fn grab(urls: &[&str]) -> dialogs::GrabList {
    dialogs::GrabList::new(
        urls.iter().map(|s| s.to_string()).collect(),
        Some("http://x/page".into()),
        Some("http://x/page".into()),
        AddMeta::default(),
    )
}

#[test]
fn grab_list_init_filters_dedups_sorts() {
    let mut core = core(vec![]);
    let (_uid, m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "Download All Links with WDM",
        grab(&[
            "http://b/second.zip",
            "javascript:void(0)",
            "http://a/first.zip",
            "HTTP://A/first.zip", // normalized dup
            "file:///etc/passwd",
            "ftp://f/third.bin",
        ]),
        &mut core,
    );
    let d = &m.top().unwrap().ctx;
    assert_eq!(d.lv_count(1392), 3, "scheme filter + dedup");
    // sorted
    assert_eq!(d.lv_text(1392, 0, 2), "ftp://f/third.bin");
    assert_eq!(d.lv_text(1392, 1, 2), "http://a/first.zip");
    assert_eq!(d.lv_text(1392, 2, 2), "http://b/second.zip");
    assert!(d.lv_checked(1392, 0) && d.lv_checked(1392, 1));
    assert_eq!(d.lv_text(1392, 0, 1), "bin", "ext column");
    assert_eq!(d.lv_text(1392, 0, 0), "third.bin", "file column");
    assert_eq!(d.combo_item_text(1213, 0), "Immediately");
    assert_eq!(
        d.combo_item_text(1213, 1),
        "Add to queue: Main download queue"
    );
    assert_eq!(d.combo_cur(1213), 0);
}

#[test]
fn grab_list_hide_filters_preserve_checks() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&[
            "http://x/keep.zip",
            "http://x/page.html",
            "http://x/pic.png",
            "http://x/off.zip",
        ]),
        &mut core,
    );
    // uncheck off.zip, then toggle Hide images — checks must survive
    // sorted: keep.zip, off.zip, page.html, pic.png → rows 0..3
    m.stack_test_mut(uid).lv_check(1392, 1, false);
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_chk(1385, true); // hide images
    }
    m.send_event(uid, DEvent::cmd(1385), &mut core);
    {
        let d = &m.top().unwrap().ctx;
        assert_eq!(d.lv_count(1392), 3, "png hidden");
        assert!(d.lv_checked(1392, 0), "keep.zip still checked");
        assert!(!d.lv_checked(1392, 1), "off.zip stayed unchecked");
    }
    // hide html too — page.html goes
    {
        let d = &mut m.stack_test_mut(uid);
        d.set_chk(1055, true);
    }
    m.send_event(uid, DEvent::cmd(1055), &mut core);
    assert_eq!(m.top().unwrap().ctx.lv_count(1392), 2);
}

#[test]
fn grab_list_check_uncheck_all_and_ok_immediate() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&["http://x/a.zip", "http://x/b.zip", "http://x/c.zip"]),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1354), &mut core);
    assert!((0..3).all(|i| !m.top().unwrap().ctx.lv_checked(1392, i)));
    m.send_event(uid, DEvent::cmd(1353), &mut core);
    assert!((0..3).all(|i| m.top().unwrap().ctx.lv_checked(1392, i)));
    // uncheck middle, then OK → only the checked rows are added
    m.stack_test_mut(uid).lv_check(1392, 1, false);
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items.len(), 2);
    assert_eq!(core.items[0].url, "http://x/a.zip");
    assert_eq!(core.items[1].url, "http://x/c.zip");
    assert_eq!(core.items[0].referer.as_deref(), Some("http://x/page"));
    assert_eq!(
        core.items[0].parent_page.as_deref(),
        Some("http://x/page"),
        "page metadata landed"
    );
    assert_eq!(core.items[0].queue, None, "immediate = not parked");
    assert!(m.top().is_none());
}

#[test]
fn grab_list_queue_mode_parks() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&["http://x/a.zip"])
            .with_descriptions([("http://x/a.zip".into(), "Release notes".into())].into()),
        &mut core,
    );
    m.stack_test_mut(uid).combo_sel(1213, 1); // "Add to queue: Main…"
    let folder = std::env::temp_dir().join("wdm-batch-selected");
    {
        let d = m.stack_test_mut(uid);
        d.set_chk(1357, false);
        d.set_chk(1359, true); // "All files to one directory"
    }
    m.send_event(uid, DEvent::cmd(1359), &mut core);
    {
        let d = &m.top().unwrap().ctx;
        assert!(d.is_enabled(1031) && d.is_enabled(1360), "folder inputs enable");
        assert!(!d.is_enabled(1204), "category combo stays disabled");
    }
    {
        let d = m.stack_test_mut(uid);
        d.set_txt(1031, &folder.to_string_lossy());
        d.set_chk(1234, true);
    }
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items[0].save_dir, folder);
    assert_eq!(core.items[0].desc, "Release notes");
    assert_eq!(core.items.len(), 1);
    assert_eq!(core.items[0].queue, Some(1));
    assert!(m.top().is_none());
}

#[test]
fn grab_list_empty_picks_closes_no_add() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&["http://x/a.zip"]),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1354), &mut core); // uncheck all
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(core.items.is_empty());
    assert!(m.top().is_none());
}

#[test]
fn grab_list_save_to_radios_and_category_add() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&["http://x/pack.zip"]),
        &mut core,
    );
    // default: the per-category radio is on and every dependent
    // control is disabled.
    {
        let d = &m.top().unwrap().ctx;
        assert!(d.chk(1357), "default radio");
        assert!(!d.chk(1358) && !d.chk(1359));
        assert!(!d.is_enabled(1204) && !d.is_enabled(1031) && !d.is_enabled(1360));
    }
    // "All files to one category" enables just the category combo.
    {
        let d = m.stack_test_mut(uid);
        d.set_chk(1357, false);
        d.set_chk(1358, true);
    }
    m.send_event(uid, DEvent::cmd(1358), &mut core);
    {
        let d = &m.top().unwrap().ctx;
        assert!(d.is_enabled(1204));
        assert!(!d.is_enabled(1031) && !d.is_enabled(1360));
    }
    {
        let d = m.stack_test_mut(uid);
        d.combo_select_text(1204, "Documents");
        d.combo_sel(1213, 1); // park into queue 1
    }
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items.len(), 1);
    let it = &core.items[0];
    assert_eq!(it.category, "Documents");
    assert!(it.category_pinned);
    let cat = core
        .settings
        .categories
        .iter()
        .find(|c| c.name == "Documents")
        .unwrap();
    assert_eq!(
        it.save_dir,
        cat.dir_or(&core.settings.download_dir),
        "appcore derived the pinned category's dir"
    );
    assert_eq!(it.parent_page.as_deref(), Some("http://x/page"));
    assert_eq!(it.queue, Some(1));
}

#[test]
fn grab_list_relative_folder_tips_and_stays() {
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&["http://x/a.zip"]),
        &mut core,
    );
    {
        let d = m.stack_test_mut(uid);
        d.set_chk(1357, false);
        d.set_chk(1359, true);
        d.set_txt(1031, "relative/dir");
    }
    m.send_event(uid, DEvent::cmd(1359), &mut core);
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert!(core.items.is_empty());
    assert!(m.top().is_some(), "rejected folder keeps the dialog open");
    let eff = core.take_effects();
    assert!(eff
        .iter()
        .any(|e| matches!(e, Effect::Tip(t) if t.contains("absolute"))));
}

#[test]
fn grab_list_link_editor_commits_only_checked_overrides() {
    use wdm_ui::dialogs::grab_list::{
        LINK_DEFAULT_DESC, LINK_DESC, LINK_ERROR, LINK_FOLDER, LINK_NAME, LINK_URL,
    };
    let mut core = core(vec![]);
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&["http://x/a.zip", "http://x/b.zip"]),
        &mut core,
    );
    // park into queue 1 so nothing touches the network
    m.stack_test_mut(uid).combo_sel(1213, 1);
    // A unchecked, B checked; select B and open the editor
    m.stack_test_mut(uid).lv_check(1392, 0, false);
    m.stack_test_mut(uid).lv_set_sel(1392, 1);
    notify(uid, 1392, LVN_ITEMCHANGED, &mut m, &mut core);
    m.send_event(uid, DEvent::cmd(1352), &mut core);
    let puid = m.top().unwrap().uid;
    assert_ne!(puid, uid, "editor opens as a modal child");
    {
        let d = &m.top().unwrap().ctx;
        assert_eq!(d.txt(LINK_URL), "http://x/b.zip");
        assert!(d.chk(LINK_DEFAULT_DESC), "batch desc default checked");
        assert!(!d.is_enabled(LINK_DESC));
    }
    // edit the address, name, a RELATIVE folder and a description
    {
        let d = m.stack_test_mut(puid);
        d.set_txt(LINK_URL, "http://x/b-moved.html");
        d.set_txt(LINK_NAME, "renamed.pdf");
        d.set_txt(LINK_FOLDER, "relative/dir");
        d.set_chk(LINK_DEFAULT_DESC, false);
    }
    m.send_event(puid, DEvent::cmd(LINK_DEFAULT_DESC), &mut core);
    assert!(m.top().unwrap().ctx.is_enabled(LINK_DESC));
    m.stack_test_mut(puid).set_txt(LINK_DESC, "Editor notes");
    // invalid folder: stays open with the error text
    m.send_event(puid, DEvent::cmd(1), &mut core);
    assert_eq!(m.top().unwrap().uid, puid, "invalid OK keeps the editor");
    assert!(m.top().unwrap().ctx.txt(LINK_ERROR).contains("absolute"));
    // fix the folder — OK closes and the parent applies on tick
    let folder = std::env::temp_dir().join("wdm-link-editor");
    m.stack_test_mut(puid)
        .set_txt(LINK_FOLDER, &folder.to_string_lossy());
    m.send_event(puid, DEvent::cmd(1), &mut core);
    assert_eq!(m.top().unwrap().uid, uid, "valid OK closes back");
    m.tick_top(&mut core);
    {
        let d = &m.top().unwrap().ctx;
        assert_eq!(d.lv_text(1392, 1, 0), "renamed.pdf");
        assert_eq!(d.lv_text(1392, 1, 1), "pdf", "ext from displayed name");
        assert_eq!(d.lv_text(1392, 1, 2), "http://x/b-moved.html");
        assert_eq!(d.lv_sel(1392), 1, "selection restored by original key");
    }
    // the hide-html filter looks at the edited ADDRESS, not the .pdf
    // display name — the row vanishes and returns with state intact
    m.stack_test_mut(uid).set_chk(1055, true);
    m.send_event(uid, DEvent::cmd(1055), &mut core);
    assert_eq!(
        m.top().unwrap().ctx.lv_count(1392),
        1,
        "edited .html address hides despite .pdf name"
    );
    m.stack_test_mut(uid).set_chk(1055, false);
    m.send_event(uid, DEvent::cmd(1055), &mut core);
    {
        let d = &m.top().unwrap().ctx;
        assert_eq!(d.lv_count(1392), 2);
        assert!(!d.lv_checked(1392, 0), "A stayed unchecked");
        assert!(d.lv_checked(1392, 1), "B stayed checked");
    }
    // reopen, change something, Cancel — nothing mutates
    m.stack_test_mut(uid).lv_set_sel(1392, 1);
    notify(uid, 1392, LVN_ITEMCHANGED, &mut m, &mut core);
    m.send_event(uid, DEvent::cmd(1352), &mut core);
    let puid2 = m.top().unwrap().uid;
    {
        let d = &m.top().unwrap().ctx;
        assert_eq!(d.txt(LINK_URL), "http://x/b-moved.html", "edit persisted");
        assert_eq!(d.txt(LINK_NAME), "renamed.pdf");
        assert!(!d.chk(LINK_DEFAULT_DESC), "explicit desc persists");
    }
    m.stack_test_mut(puid2).set_txt(LINK_NAME, "other.pdf");
    m.send_event(puid2, DEvent::cmd(2), &mut core);
    m.tick_top(&mut core);
    assert_eq!(
        m.top().unwrap().ctx.lv_text(1392, 1, 0),
        "renamed.pdf",
        "Cancel writes nothing"
    );
    // commit: batch defaults + queue; only the checked row lands, with
    // the edit applied on top
    m.send_event(uid, DEvent::cmd(1), &mut core);
    assert_eq!(core.items.len(), 1, "unchecked row not committed");
    let it = &core.items[0];
    assert_eq!(it.url, "http://x/b-moved.html");
    assert_eq!(it.filename, "renamed.pdf");
    assert_eq!(it.desc, "Editor notes");
    assert_eq!(it.save_dir, folder, "editor folder overrides the batch");
    assert_eq!(it.parent_page.as_deref(), Some("http://x/page"));
    assert_eq!(it.queue, Some(1));
}

#[test]
fn grab_list_checks_only_selected_link_details_without_starting_download() {
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::{Arc, RwLock};
    use wdm::model::{ProxyCfg, ProxyMode};
    use wdm_ui::dialogs::grab_list::{SCAN_BTN, SCAN_STATUS};

    // bounded loopback serving exactly one request: HEAD /b.pdf
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(10);
        while Instant::now() < deadline {
            match listener.accept() {
                Ok((stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
                    let mut reader = BufReader::new(stream.try_clone().unwrap());
                    let mut raw = String::new();
                    loop {
                        let mut line = String::new();
                        if reader.read_line(&mut line).unwrap_or(0) == 0 {
                            break;
                        }
                        raw.push_str(&line);
                        if line == "\r\n" {
                            break;
                        }
                    }
                    assert!(raw.starts_with("HEAD /b.pdf "), "probe is a metadata HEAD: {raw}");
                    let mut s = stream;
                    s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 128\r\nContent-Type: application/pdf\r\nConnection: close\r\n\r\n").unwrap();
                    s.flush().unwrap();
                    return raw;
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                }
                Err(_) => break,
            }
        }
        panic!("probe never arrived");
    });

    let mut core = core(vec![]);
    // isolated direct proxy — no registry/system lookups in tests
    core.engine.proxy = Arc::new(RwLock::new(wdm::net::ProxySnapshot {
        cfg: ProxyCfg {
            mode: ProxyMode::None,
            ..ProxyCfg::default()
        },
        sys: wdm::net::SystemProxy::default(),
        pac: None,
    }));
    let base = format!("http://127.0.0.1:{port}");
    let a = format!("{base}/a.zip");
    let b = format!("{base}/b.pdf");
    let (uid, mut m) = open(
        &wdm_ui::dialogs::grab_list::LAYOUT,
        "x",
        grab(&[a.as_str(), b.as_str()]),
        &mut core,
    );
    // row 0 (a.zip) unchecked, row 1 (b.pdf) checked + selected
    m.stack_test_mut(uid).lv_check(1392, 0, false);
    m.stack_test_mut(uid).lv_set_sel(1392, 1);
    {
        let d = &m.top().unwrap().ctx;
        assert_eq!(d.lv_text(1392, 1, 3), "", "size blank before any check");
        assert_eq!(d.lv_text(1392, 1, 4), "", "type blank before any check");
    }
    assert!(core.items.is_empty(), "no tasks before the explicit button");
    m.send_event(uid, DEvent::cmd(SCAN_BTN), &mut core);
    // poll until the result lands AND the scan-close drained (the
    // button resets when the handle disconnects)
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        m.tick_top(&mut core);
        let done = {
            let d = &m.top().unwrap().ctx;
            d.lv_text(1392, 1, 3) == "128 B" && d.txt(SCAN_BTN) == "Check file details"
        };
        if done {
            break;
        }
        assert!(Instant::now() < deadline, "scan result never painted");
        std::thread::sleep(Duration::from_millis(5));
    }
    // final frame after the closing drain — the paint-pending tick
    m.tick_top(&mut core);
    {
        let d = &m.top().unwrap().ctx;
        assert_eq!(d.lv_text(1392, 1, 4), "application/pdf");
        assert_eq!(d.txt(SCAN_STATUS), "File details checked");
        assert_eq!(d.lv_text(1392, 0, 3), "", "unchecked row never probed");
        assert_eq!(d.lv_text(1392, 0, 4), "");
        assert_eq!(d.lv_sel(1392), 1, "selection intact");
        assert!(!d.lv_checked(1392, 0));
        assert!(d.lv_checked(1392, 1));
    }
    assert!(core.items.is_empty(), "metadata check must not start downloads");
    server.join().unwrap();
}

// -------------------------------------------------------- batch clipboard

#[test]
fn add_batch_clipboard_imports_dedups_and_tips() {
    let mut core = core(vec![item(1, "http://x/already", DLState::Complete)]);
    let mut sh = shell();
    sh.clipboard_in =
        Some("http://x/new1\nhttp://x/new2\nhttp://x/already\nnot a url\n".to_string());
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::AddBatchClip);
    let urls: Vec<&str> = core.items.iter().map(|i| i.url.as_str()).collect();
    assert!(urls.contains(&"http://x/new1"));
    assert!(urls.contains(&"http://x/new2"));
    assert_eq!(
        urls.iter().filter(|u| **u == "http://x/already").count(),
        1,
        "existing/normalized dup skipped"
    );
    // the tip is the real D147 dialog
    assert_eq!(sh.dlgs.nth_title(0).as_deref(), Some("WDM"));
    let top = sh.dlgs.top().unwrap();
    assert!(top.ctx.txt(1203).contains("Added 2 download(s)"));
    assert_eq!(core.items[1].queue, Some(1), "clipboard adds park");
}

#[test]
fn add_batch_clipboard_empty_is_headless_safe() {
    let mut core = core(vec![]);
    let mut sh = shell();
    sh.clipboard = None; // no OS clipboard — must not panic
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::AddBatchClip);
    assert!(core.items.is_empty());
    assert!(sh.dlgs.top().unwrap().ctx.txt(1203).contains("Added 0"));
}

// ---------------------------------------------------------------- wiring

#[test]
fn effects_open_real_add_and_grab_dialogs() {
    let mut core = core(vec![]);
    let mut sh = shell();
    wdm_ui::effects::apply(
        &mut sh,
        &mut core,
        vec![
            Effect::ShowAddDialog(NewDownload {
                url: "http://x/f.zip".into(),
                referer: Some("http://x/r".into()),
                filename: None,
                start: true,
                meta: AddMeta::default(),
                ..Default::default()
            }),
            Effect::ShowGrabList {
                descriptions: Default::default(),
                urls: vec!["http://x/a.zip".into()],
                referer: None,
                page: None,
                meta: AddMeta::default(),
            },
        ],
    );
    assert_eq!(
        sh.dlgs.nth_title(0).as_deref(),
        Some("Download File Info"),
        "not a stub"
    );
    assert_eq!(
        sh.dlgs.nth_title(1).as_deref(),
        Some("Download All Links with WDM")
    );
    // preset data flowed into D130 (apply_add parity)
    let top = sh.dlgs.top().unwrap(); // grab list on top; D130 beneath
    assert_eq!(top.tpl.id, 228);
    assert!(sh.stubs.is_empty());
}

#[test]
fn cmd_add_url_and_batch_open_real_dialogs() {
    let mut core = core(vec![]);
    let mut sh = shell();
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::AddUrl);
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::AddBatch);
    assert_eq!(sh.dlgs.nth_title(0).as_deref(), Some("Download File Info"));
    assert_eq!(sh.dlgs.nth_title(1).as_deref(), Some("Batch download"));
    assert!(sh.stubs.is_empty());
}

#[test]
fn dup_prompt_from_add_url_reaches_d298() {
    // End-to-end: D130's commit → DupPrompt → effects::apply → D298.
    let mut core = core(vec![item(9, "http://x/dup.zip", DLState::Stopped)]);
    let mut sh = shell();
    dialogs::open_add_url(&mut sh, &mut core, Some(nd("http://x/dup.zip")));
    let uid = sh.dlgs.top().unwrap().uid;
    sh.dlgs.send_event(uid, DEvent::cmd(1006), &mut core);
    let eff = core.take_effects();
    wdm_ui::effects::apply(&mut sh, &mut core, eff);
    let top = sh.dlgs.top().unwrap();
    assert_eq!(top.tpl.id, 298);
    assert_eq!(top.title, "Duplicate download link");
}
