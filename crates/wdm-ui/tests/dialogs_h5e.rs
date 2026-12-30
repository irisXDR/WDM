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

//! H5e — the Scheduler window (dlg.rs scheduler_at_q, D308 + pages
//! D306/D307). Headless like the other H5 suites: `Scheduler` logic
//! driven directly on a `DlgCtx::new(&D308)` — no DialogManager, no
//! GUI. The queue tree, tab pages, gates and Apply all run against a
//! real `AppCore` on NullPlatform + MemPersist.

use std::sync::Arc;

use wdm::appcore::{AppCore, MemPersist, NullPlatform, RecordingPlatform};
use wdm::engine::{Engine, EngineEvent};
use wdm::model::{DLState, DownloadItem, Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::dialogs::Scheduler;
use wdm_ui::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, LocalDateTime, TvItem};

// ------------------------------------------------------------ fixture

fn item(id: u64, name: &str, queue: Option<u64>) -> DownloadItem {
    let mut it = DownloadItem::new(
        id,
        format!("http://x/{name}"),
        std::path::PathBuf::from("C:\\dl"),
        "General".into(),
    );
    it.filename = name.into();
    it.status = "Stopped".into();
    it.state = DLState::Stopped;
    it.queue = queue;
    it
}

fn core_with(items: Vec<DownloadItem>, queues: Vec<Queue>) -> AppCore {
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        Settings::default(),
        items,
        queues,
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(MemPersist::new()),
    )
}

fn two_queue_core() -> AppCore {
    let mut q2 = Queue::main();
    q2.id = 2;
    q2.name = "Night".into();
    q2.items = vec![10];
    core_with(vec![item(10, "a.bin", Some(2))], vec![Queue::main(), q2])
}

/// Scheduler's page scopes — scope 0 is the host window, pages are
/// added in order so Schedule = 1, Files = 2.
const SCHED: usize = 1;
const FILES: usize = 2;
/// The spawned tab control id (dlg.rs' 0x9100).
const TAB: i32 = 0x9100;

fn open(core: &mut AppCore) -> (DlgCtx, Scheduler) {
    let mut ctx = DlgCtx::new(&wdm::layouts::D308);
    let mut logic = Scheduler::new(0, None);
    logic.init(&mut ctx, core);
    (ctx, logic)
}

fn cmd(scope: usize, id: i32) -> DEvent {
    DEvent::Cmd { scope, id }
}

fn notify(scope: usize, id: i32, code: i32) -> DEvent {
    DEvent::Notify { scope, id, code }
}

const TVN_SELCHANGEDA: i32 = wdm_ui::dlgrt::TVN_SELCHANGEDA;
const TCN_SELCHANGE: i32 = wdm_ui::dlgrt::TCN_SELCHANGE;

// ------------------------------------------------------------- init

#[test]
fn scheduler_selects_and_saves_a_windows_network_profile() {
    let (tx, rx) = std::sync::mpsc::channel();
    let platform = RecordingPlatform::new(0);
    *platform.dial_results.lock().unwrap() = Some(Default::default());
    let mut core = AppCore::new(
        Settings::default(),
        Vec::new(),
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(platform),
        Box::new(MemPersist::new()),
    );
    let (mut scheduler, mut logic) = open(&mut core);
    assert_eq!(scheduler.at(SCHED).txt(0x9102), "Dial-up / VPN...");
    let Act::Open { tpl, mut logic, .. } =
        logic.event(&mut scheduler, &mut core, cmd(SCHED, 0x9102))
    else {
        panic!("expected the network profile dialog");
    };
    let mut profile = DlgCtx::new(tpl);
    logic.init(&mut profile, &mut core);
    assert_eq!(profile.combo_item_text(101, 0), "Do not dial");
    assert_eq!(profile.combo_item_text(101, 1), "Office VPN");
    profile.combo_sel(101, 1);
    assert!(matches!(
        logic.event(&mut profile, &mut core, cmd(0, 1)),
        Act::Close
    ));
    assert_eq!(core.queues[0].dialup_entry, "Office VPN");
}

#[test]
fn init_builds_tab_pages_and_tree() {
    let mut core = two_queue_core();
    let (mut ctx, _logic) = open(&mut core);
    assert_eq!(ctx.txt(1683), "Main download queue");
    // Two real queues + the two fixed sentinels — node `data` carries
    // the queue id (sentinels: MAX-1, MAX).
    assert_eq!(ctx.tv_param(1682, TvItem(1)), 1);
    assert_eq!(ctx.tv_param(1682, TvItem(2)), 2);
    assert_eq!(ctx.tv_param(1682, TvItem(3)), (u64::MAX - 1) as isize);
    assert_eq!(ctx.tv_param(1682, TvItem(4)), u64::MAX as isize);
    assert_eq!(ctx.tv_param(1682, TvItem(5)), 0, "no fifth node");
    // The 1676 frame static is hidden (it would blank the pages).
    assert!(!ctx.is_visible(1676));
    // Shutdown combo on the Schedule page is runtime-filled.
    let v = ctx.at(SCHED);
    assert_eq!(v.combo_item_text(1443, 0), "Shut down");
    assert_eq!(v.combo_item_text(1443, 1), "Restart");
    assert_eq!(v.combo_item_text(1443, 2), "Stand by");
    assert_eq!(v.combo_item_text(1443, 3), "Hibernate");
    assert_eq!(v.combo_cur(1443), 0);
}

#[test]
fn init_applies_gates_from_the_main_queue() {
    let mut core = two_queue_core();
    let (mut ctx, _logic) = open(&mut core);
    let v = ctx.at(SCHED);
    // All gates unchecked on Queue::main() → every dependent dead.
    assert!(!v.is_enabled(1216), "start-at picker gated by 1218");
    assert!(!v.is_enabled(1226), "stop-at picker gated by 1225");
    assert!(!v.is_enabled(1681), "retries field gated by 1680");
    assert!(!v.is_enabled(1591), "open-file edit gated by 1590");
    assert!(!v.is_enabled(1443), "shutdown combo gated by 1228");
    assert!(!v.is_enabled(1235), "force-terminate gated by 1228");
    // Daily mode → weekday checkboxes enabled.
    assert!(v.is_enabled(1062));
    // Periodic row hidden in one-time mode.
    assert!(!v.is_visible(1595));
    assert!(!v.is_visible(1596));
}

#[test]
fn tree_select_loads_that_queue() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    ctx.tv_select(1682, TvItem(2)); // "Night"
    logic.event(&mut ctx, &mut core, notify(0, 1682, TVN_SELCHANGEDA));
    assert_eq!(ctx.txt(1683), "Night");
    let v = ctx.at(FILES);
    assert_eq!(v.lv_count(1025), 1);
    assert_eq!(v.lv_text(1025, 0, 0), "a.bin");
}

#[test]
fn limits_tree_entry_opens_limits_without_replacing_the_selected_queue() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    ctx.tv_select(1682, TvItem(4)); // "Download limits"
    let action = logic.event(&mut ctx, &mut core, notify(0, 1682, TVN_SELCHANGEDA));
    assert!(matches!(action, Act::Open { tpl, .. } if tpl.id == 194));
    assert_eq!(ctx.tv_sel(1682), 1);
    assert_eq!(ctx.txt(1683), "Main download queue");
    assert_eq!(ctx.at(SCHED).txt(1596), "0");
}

#[test]
fn synchronization_tree_entry_uses_a_real_queue() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    ctx.tv_select(1682, TvItem(3));
    logic.event(&mut ctx, &mut core, notify(0, 1682, TVN_SELCHANGEDA));
    let sync_id = core.synchronization_queue().unwrap();
    assert_ne!(sync_id, 2, "queue 2 already belongs to Night");
    assert_eq!(ctx.txt(1683), "Synchronization queue");
    assert_eq!(
        ctx.tv_param(1682, TvItem(ctx.tv_sel(1682))),
        sync_id as isize
    );
    assert_eq!(core.ensure_synchronization_queue(), sync_id);
    assert_eq!(core.queues.len(), 3);
}

#[test]
fn periodic_radio_shows_the_row() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    ctx.at(SCHED).set_chk(1584, true); // the click toggles first
    logic.event(&mut ctx, &mut core, cmd(SCHED, 1584));
    let v = ctx.at(SCHED);
    assert!(v.is_visible(1595), "periodic row visible in sync mode");
    assert!(v.is_visible(1597));
    // The weekday mask applies to the periodic repeat too (CORE-6).
    assert!(v.is_enabled(1062), "weekdays editable in periodic mode");
}

#[test]
fn apply_writes_schedule_back_to_the_queue() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    {
        let mut v = ctx.at(SCHED);
        v.set_chk(1584, true); // periodic
        v.set_chk(1729, true); // start on launch
        v.set_chk(1218, true); // start at
        v.dtp_set(
            1216,
            &LocalDateTime {
                y: 2030,
                mo: 6,
                d: 15,
                h: 8,
                mi: 30,
                s: 0,
            },
        );
        v.set_chk(1595, true);
        v.set_txt(1596, "6");
        v.set_txt(1040, "30");
        v.set_chk(1680, true);
        v.set_txt(1681, "3");
        v.set_chk(1590, true);
        v.set_txt(1591, "C:\\done.txt");
        v.set_chk(1227, true);
        v.set_chk(1271, true);
        v.set_chk(1228, true);
        v.set_chk(1235, true);
    }
    ctx.at(FILES).set_txt(1036, "9");
    logic.event(&mut ctx, &mut core, cmd(0, 1089)); // Apply
    let q = &core.queues[0];
    assert!(q.periodic);
    assert!(q.start_on_launch);
    assert!(q.at.is_some(), "picked start time persisted");
    assert_eq!(q.every_hours, 6);
    assert_eq!(q.every_mins, 30, "the minutes field counts");
    assert_eq!(q.retries, Some(3));
    assert_eq!(q.open_file, "C:\\done.txt");
    assert!(q.hang_up && q.exit_when_done && q.shutdown_when_done);
    assert!(q.force_shutdown);
    assert_eq!(q.concurrent, 9);
}

#[test]
fn apply_refills_and_updates_the_files_list_of_a_running_queue() {
    let dir = std::env::temp_dir().join(format!("wdm_ui_sched_limit_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut first = item(10, "first.bin", Some(1));
    first.state = DLState::Downloading;
    first.status = "Downloading".into();
    let mut next = item(11, "next.bin", Some(1));
    next.state = DLState::Queued;
    next.status = "Queued".into();
    next.url = "http://127.0.0.1:9/next.bin".into();
    next.save_dir = dir.clone();
    let mut queue = Queue::main();
    queue.concurrent = 1;
    queue.running = true;
    queue.items = vec![10, 11];
    let mut core = core_with(vec![first, next], vec![queue]);
    core.settings.download_dir = dir.clone();
    core.settings.temp_dir = dir;
    let (mut ctx, mut logic) = open(&mut core);

    ctx.at(FILES).set_txt(1036, "2");
    logic.event(&mut ctx, &mut core, cmd(0, 1089));

    assert_eq!(core.queues[0].concurrent, 2);
    assert_eq!(core.item(11).unwrap().state, DLState::Resolving);
    assert_eq!(ctx.at(FILES).lv_text(1025, 1, 1), "Connecting");
}

#[test]
fn open_files_tab_tracks_download_updates_and_external_queue_edits() {
    let mut queue = Queue::main();
    queue.items = vec![10, 11];
    let mut core = core_with(
        vec![
            item(10, "first.bin", Some(1)),
            item(11, "second.bin", Some(1)),
            item(12, "third.bin", None),
        ],
        vec![queue],
    );
    let mut ctx = DlgCtx::new(&wdm::layouts::D308);
    let mut logic = Scheduler::new(1, None);
    logic.init(&mut ctx, &mut core);
    let mut files = ctx.at(FILES);
    assert_eq!(files.lv_text(1025, 1, 1), "Stopped");
    files.set_txt(1036, "3");
    files.lv_set_sel(1025, 1);

    core.on_engine_event(EngineEvent::State {
        id: 11,
        state: DLState::Downloading,
        status: "Downloading".into(),
    });
    let _ = core.take_effects();
    logic.tick(&mut ctx, &mut core);
    assert_eq!(ctx.at(FILES).lv_text(1025, 1, 1), "Downloading");

    core.on_engine_event(EngineEvent::Progress {
        id: 11,
        downloaded: 5,
        speed: 10,
        status: "Receiving data".into(),
        segs: Vec::new(),
    });
    logic.tick(&mut ctx, &mut core);
    assert_eq!(ctx.at(FILES).lv_text(1025, 1, 1), "Receiving data");

    core.remove_from_queue(&[10]);
    core.assign_queue(&[12], 1);
    let _ = core.take_effects();
    logic.tick(&mut ctx, &mut core);
    let files = ctx.at(FILES);
    assert_eq!(files.lv_count(1025), 2);
    assert_eq!(files.lv_text(1025, 0, 0), "second.bin");
    assert_eq!(files.lv_text(1025, 1, 0), "third.bin");
    assert_eq!(files.lv_sel(1025), 0);
    assert_eq!(files.txt(1036), "3");
    assert_eq!(core.queues[0].concurrent, 4);

    core.move_in_queue(&[12], true);
    logic.tick(&mut ctx, &mut core);
    let files = ctx.at(FILES);
    assert_eq!(files.lv_text(1025, 0, 0), "third.bin");
    assert_eq!(files.lv_sel(1025), 1);
}

#[test]
fn apply_force_shutdown_dies_with_its_parent() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    {
        let mut v = ctx.at(SCHED);
        v.set_chk(1228, false); // no shutdown
        v.set_chk(1235, true); // force on anyway (WDM-002)
    }
    logic.event(&mut ctx, &mut core, cmd(0, 1089));
    assert!(!core.queues[0].force_shutdown);
}

#[test]
fn apply_roundtrips_the_picked_start_time() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    {
        let mut v = ctx.at(SCHED);
        v.set_chk(1218, true);
        v.dtp_set(
            1216,
            &LocalDateTime {
                y: 2030,
                mo: 1,
                d: 1,
                h: 0,
                mi: 0,
                s: 0,
            },
        );
    }
    let now = wdm::util::now_ts();
    logic.event(&mut ctx, &mut core, cmd(0, 1089));
    let at = core.queues[0].at.unwrap();
    // The picker is time-only (CORE-3): the stored instant is the NEXT
    // midnight, whatever date the picker carried — never a past instant
    // the first tick would silently consume.
    assert!(
        at + 60 > now && at <= now + 86_400 + 3600,
        "next occurrence (at={at}, now={now})"
    );
    // Reload — the picked wall time must come back unchanged.
    let mut ctx2 = DlgCtx::new(&wdm::layouts::D308);
    let mut logic2 = Scheduler::new(0, None);
    logic2.init(&mut ctx2, &mut core);
    let back = ctx2.at(SCHED).dtp_get(1216);
    assert_eq!(
        (back.h, back.mi, back.s),
        (0, 0, 0),
        "the picked time of day survives the round trip (at={at})"
    );
}

#[test]
fn files_move_and_remove_mutate_queue_order() {
    let mut core = {
        let mut q2 = Queue::main();
        q2.id = 2;
        q2.items = vec![10, 11, 12];
        core_with(
            vec![
                item(10, "a", Some(2)),
                item(11, "b", Some(2)),
                item(12, "c", Some(2)),
            ],
            vec![Queue::main(), q2],
        )
    };
    let (mut ctx, mut logic) = open(&mut core);
    ctx.tv_select(1682, TvItem(2)); // "Night"
    logic.event(&mut ctx, &mut core, notify(0, 1682, TVN_SELCHANGEDA));
    assert_eq!(ctx.at(FILES).lv_count(1025), 3);
    ctx.at(FILES).set_txt(1036, "3");

    // Move row 0 down → [b, a, c].
    ctx.at(FILES).lv_set_sel(1025, 0);
    logic.event(&mut ctx, &mut core, cmd(FILES, 1230));
    assert_eq!(core.queues[1].items, vec![11, 10, 12]);

    // Move the same item up again → [a, b, c].
    ctx.at(FILES).lv_set_sel(1025, 1);
    logic.event(&mut ctx, &mut core, cmd(FILES, 1229));
    assert_eq!(core.queues[1].items, vec![10, 11, 12]);

    // Remove row 1 → detaches item 11 from the queue.
    ctx.at(FILES).lv_set_sel(1025, 1);
    logic.event(&mut ctx, &mut core, cmd(FILES, 1231));
    assert_eq!(core.queues[1].items, vec![10, 12]);
    assert_eq!(core.items.iter().find(|i| i.id == 11).unwrap().queue, None);
    assert_eq!(ctx.at(FILES).txt(1036), "3");
    assert_eq!(core.queues[1].concurrent, 4);
}

#[test]
fn delete_queue_retags_its_items() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    ctx.tv_select(1682, TvItem(2)); // "Night"
    logic.event(&mut ctx, &mut core, notify(0, 1682, TVN_SELCHANGEDA));
    logic.event(&mut ctx, &mut core, cmd(0, 1678)); // Delete
    assert_eq!(core.queues.len(), 1);
    assert_eq!(core.items[0].queue, None);
    // Tree rebuilt — only the main queue + sentinels.
    assert_eq!(ctx.tv_param(1682, TvItem(1)), 1);
    assert_eq!(ctx.tv_param(1682, TvItem(2)), (u64::MAX - 1) as isize);
    assert_eq!(ctx.tv_param(1682, TvItem(3)), u64::MAX as isize);
    assert_eq!(ctx.txt(1683), "Main download queue");
}

#[test]
fn main_queue_cannot_be_deleted() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    logic.event(&mut ctx, &mut core, cmd(0, 1678)); // Delete on queue 1
    assert_eq!(core.queues.len(), 2, "main queue survives Delete");
}

#[test]
fn new_queue_prompt_pushes_and_tick_refills() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    let act = logic.event(&mut ctx, &mut core, cmd(0, 1675)); // New queue
    let Act::Open {
        logic: mut child, ..
    } = act
    else {
        panic!("New queue should open the name prompt")
    };
    // Drive the prompt child like the manager would.
    let mut cctx = DlgCtx::new(&wdm::layouts::D310);
    child.init(&mut cctx, &mut core);
    cctx.set_txt(1660, "Mirror queue");
    child.event(&mut cctx, &mut core, DEvent::cmd(1));
    assert_eq!(core.queues.len(), 3);
    assert_eq!(core.queues[2].name, "Mirror queue");
    // Parent's tick sees the count change and rebuilds the tree.
    logic.tick(&mut ctx, &mut core);
    assert_eq!(ctx.tv_param(1682, TvItem(3)), 3);
    assert_eq!(ctx.tv_param(1682, TvItem(4)), (u64::MAX - 1) as isize);
    assert_eq!(
        ctx.tv_param(1682, TvItem(6)),
        0,
        "tree ends after sentinels"
    );
}

#[test]
fn start_stop_forward_to_appcore() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    logic.event(&mut ctx, &mut core, cmd(0, 1232)); // Start now
    assert!(core.queues[0].running);
    logic.event(&mut ctx, &mut core, cmd(0, 1233)); // Stop
    assert!(!core.queues[0].running);
}

#[test]
fn close_returns_act_close() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    assert!(matches!(
        logic.event(&mut ctx, &mut core, cmd(0, 1079)),
        Act::Close
    ));
}

#[test]
fn want_q_preselects_the_named_queue() {
    let mut core = two_queue_core();
    let mut ctx = DlgCtx::new(&wdm::layouts::D308);
    let mut logic = Scheduler::new(1, Some(2)); // files tab, "Night"
    logic.init(&mut ctx, &mut core);
    assert_eq!(ctx.txt(1683), "Night");
    assert_eq!(ctx.at(FILES).lv_count(1025), 1);
}

#[test]
fn tab_notify_switches_pages() {
    let mut core = two_queue_core();
    let (mut ctx, mut logic) = open(&mut core);
    ctx.tab_set_sel(TAB, 1);
    logic.event(&mut ctx, &mut core, notify(0, TAB, TCN_SELCHANGE));
    assert_eq!(ctx.current_page(), Some(1));
}

// ------------------------------------------------------ drop target

#[test]
fn drop_target_toggle_persists_like_win32() {
    let persist = Arc::new(wdm::appcore::MemPersist::new());
    let (tx, rx) = std::sync::mpsc::channel();
    let mut core = AppCore::new(
        Settings::default(),
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(persist.clone()),
    );
    let mut sh = wdm_ui::shell::ShellState::new(Box::new(NullPlatform));
    assert!(!sh.drop_open);
    // Tasks ▸ Show drop target → flag on + persisted (app.rs:4792).
    sh.toggle_drop_target(&mut core);
    assert!(sh.drop_open);
    assert!(core.settings.drop_target);
    // Toggle off → flag cleared like WM_DESTROY's persist arm.
    sh.toggle_drop_target(&mut core);
    assert!(!sh.drop_open);
    assert!(!core.settings.drop_target);
}

/// UI-3: the "Start download at" / "Stop download at" ticks follow the
/// queue shown — they used to stay set from the previous queue, and
/// Apply saved its times onto this one.
#[test]
fn tree_select_resets_start_and_stop_ticks() {
    let mut core = two_queue_core();
    let now = wdm::util::now_ts();
    core.queues[0].at = Some(now + 3600);
    core.queues[0].stop_at = Some(now + 7200);
    let (mut ctx, mut logic) = open(&mut core);
    assert!(ctx.at(SCHED).chk(1218) && ctx.at(SCHED).chk(1225));
    ctx.tv_select(1682, TvItem(2)); // "Night"
    logic.event(&mut ctx, &mut core, notify(0, 1682, TVN_SELCHANGEDA));
    assert!(!ctx.at(SCHED).chk(1218), "start tick follows Night");
    assert!(!ctx.at(SCHED).chk(1225), "stop tick follows Night");
    logic.event(&mut ctx, &mut core, cmd(0, 1089)); // Apply
    assert_eq!(core.queues[1].at, None);
    assert_eq!(core.queues[1].stop_at, None);
}

/// CORE-5/UI-2: a category added from the "+" button goes in before
/// "General", which stays the last row and the catch-all for unknown
/// types; Delete never removes "General".
#[test]
fn new_category_lands_before_general() {
    let mut core = core_with(vec![], vec![Queue::main()]);
    let pick: std::rc::Rc<dyn Fn(&str) -> Option<std::path::PathBuf>> =
        std::rc::Rc::new(|_: &str| None);
    let mut ctx = DlgCtx::new(&wdm::layouts::D204);
    let mut logic = wdm_ui::dialogs::CategoriesDlg::new_direct(usize::MAX, pick.clone());
    logic.init(&mut ctx, &mut core);
    ctx.set_txt(1075, "Books");
    ctx.set_txt(1038, "wdmbook");
    logic.event(&mut ctx, &mut core, cmd(0, 1));
    let names: Vec<String> = core
        .settings
        .categories
        .iter()
        .map(|c| c.name.clone())
        .collect();
    assert_eq!(
        names.last().map(String::as_str),
        Some("General"),
        "{names:?}"
    );
    assert!(names.iter().any(|n| n == "Books"));
    assert_eq!(core.settings.category_for("php").name, "General");
    assert_eq!(core.settings.category_for("wdmbook").name, "Books");
    // Delete on the General row (reachable by mnemonic) does nothing.
    let g = core.settings.categories.len() - 1;
    let mut ctx = DlgCtx::new(&wdm::layouts::D204);
    let mut logic = wdm_ui::dialogs::CategoriesDlg::new_direct(g, pick);
    logic.init(&mut ctx, &mut core);
    logic.event(&mut ctx, &mut core, cmd(0, 1836));
    assert!(core.settings.categories.iter().any(|c| c.name == "General"));
}

#[test]
fn switch_and_close_save_each_queue_and_the_selected_calendar_date() {
    let mut core = two_queue_core();
    let (mut d, mut logic) = open(&mut core);
    d.at(SCHED).set_chk(1729, true);
    d.at(SCHED).set_chk(1218, true);
    d.at(SCHED).set_chk(1219, true);
    let picked = LocalDateTime {
        y: 2032,
        mo: 2,
        d: 29,
        h: 9,
        mi: 12,
        s: 2,
    };
    d.at(SCHED).dtp_set(1220, &picked);
    d.at(SCHED).dtp_set(1216, &picked);
    d.tv_select(1682, TvItem(2));
    logic.event(&mut d, &mut core, notify(0, 1682, TVN_SELCHANGEDA));
    assert!(core.queues[0].start_on_launch);
    let scheduled = core.queues[0].at.unwrap();
    assert_eq!(scheduled, 1961658722);
    d.at(SCHED).set_chk(1729, true);
    assert!(matches!(
        logic.event(&mut d, &mut core, cmd(0, 1079)),
        Act::Close
    ));
    assert!(core.queues[1].start_on_launch);
    let (mut d, mut logic) = open(&mut core);
    assert_eq!(d.at(SCHED).dtp_get(1220), picked);
    core.queues[0].at = None; // schedule fired while the dialog remained open
    logic.event(&mut d, &mut core, cmd(0, 2));
    assert!(core.queues[0].at.is_none());
}
