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

//! Scheduler (D308 plus page templates D306/D307): queue tree on the
//! left, a two-tab property sheet ("Schedule" / "Files in the queue") on
//! the right, New/Delete/Start now/Stop/Help/Apply/Close on the edges.
//!
//! The tree opens Download Limits directly and creates the synchronization
//! queue on demand. Queue commands go through AppCore.

use std::{collections::HashMap, rc::Rc};

use wdm::appcore::AppCore;
use wdm::layouts::{self, K};
use wdm::model::Queue;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, LocalDateTime, TvItem};
use crate::dlgrt::{TCN_SELCHANGE, TVN_SELCHANGEDA, TVN_SELCHANGEDW};

use super::prompt::Prompt;

pub const TEMPLATE: u32 = 308;
/// D308's own controls. The tab control, page templates and tree nodes are
/// created by the logic, so they stay out of the parity manifest.
pub const WIRED: &[i32] = &[
    1675, 1678, 1232, 1233, 1171, 1089, 1079, 1683, 1682, 1676, 1684,
];

/// The spawned tab id (0x9100) over the 1676 frame rect.
const TAB: i32 = 0x9100;
const WAKE_FOR_START: i32 = 0x9101;
const DIALUP_SETTINGS: i32 = 0x9102;

/// Periodic-only row on the Schedule page — dlg.rs `periodic_ids`.
const PERIODIC: &[i32] = &[1595, 1596, 1597, 1040, 1598];
/// Weekday checkboxes in template order (Sunday first).
const DAYS: &[i32] = &[1062, 1057, 1066, 1069, 1222, 1223, 1224];
const SHUTDOWN: &[&str] = &["Shut down", "Restart", "Stand by", "Hibernate"];

/// Unix secs -> LOCAL wall-clock fields (what the picker shows), using the
/// platform's UTC offset at that instant.
pub(crate) fn ldt_from_secs(core: &AppCore, secs: u64) -> LocalDateTime {
    let local = secs as i64 + core.platform().local_offset_secs(secs);
    let days = local.div_euclid(86_400);
    let tod = local.rem_euclid(86_400) as u32;
    // days -> civil date (Hinnant's algorithm).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    LocalDateTime {
        y: y as i32,
        mo,
        d,
        h: tod / 3600,
        mi: (tod % 3600) / 60,
        s: tod % 60,
    }
}

/// LOCAL wall-clock fields -> unix secs. The UTC offset depends on the
/// instant (DST), so the guess is refined once with the offset that
/// actually applies there.
pub(crate) fn secs_from_ldt(core: &AppCore, l: &LocalDateTime) -> u64 {
    let mut y = l.y as i64;
    let m = l.mo as i64;
    y -= if m <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + l.d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let local = days * 86_400 + l.h as i64 * 3600 + l.mi as i64 * 60 + l.s as i64;
    let guess = (local - core.platform().local_offset_secs(wdm::util::now_ts())).max(0);
    (local - core.platform().local_offset_secs(guess as u64)).max(0) as u64
}

/// Field enablement mirrors the gating checkboxes. The template authors
/// every dependent control disabled, so each load/toggle re-derives who is
/// editable.
fn apply_gates(v: &mut crate::dlgrt::ScopeView<'_>) {
    v.enable(1216, v.chk(1218)); // "start at" picker
                                 // Weekdays apply in both modes: a ticked day turns a one-time start
                                 // into "Daily", and masks the periodic repeat.
    let dated = !v.chk(1584) && v.chk(1219);
    v.show(1219, !v.chk(1584));
    v.show(1220, !v.chk(1584));
    v.enable(1219, v.chk(1218));
    v.enable(1220, dated && v.chk(1218));
    for &id in DAYS {
        v.enable(id, !dated);
    }
    v.enable(1226, v.chk(1225)); // "stop at" picker
    v.enable(1681, v.chk(1680)); // retries field
    let open_file = v.chk(1590);
    v.enable(1591, open_file);
    v.enable(1592, open_file);
    let shut_down = v.chk(1228);
    v.enable(1443, shut_down);
    v.enable(1235, shut_down);
}

/// The scheduler dialog; `open_scheduler` passes the menu path's tab and
/// queue hints through.
pub struct Scheduler {
    /// Page scopes in add order: [Schedule, Files in the queue].
    pages: Vec<usize>,
    /// (TvItem, queue id) pairs the tree last rendered; sentinel ids are
    /// u64::MAX-1 / u64::MAX.
    items: Vec<(TvItem, u64)>,
    /// Queue count the tree was built from; the tick refills when a child
    /// dialog (the New-queue prompt) appends one.
    built_count: usize,
    /// Currently displayed queue (matches dlg.rs `cur_q`).
    cur_q: u64,
    tab: usize,
    want_q: Option<u64>,
    loaded: Option<Queue>,
    files_revision: u64,
    /// File picker, injectable for tests.
    pick_file: Rc<dyn Fn() -> Option<String>>,
}

impl Scheduler {
    pub fn new(tab: usize, want_q: Option<u64>) -> Self {
        Scheduler {
            pages: vec![],
            items: vec![],
            built_count: 0,
            cur_q: 0,
            tab,
            want_q,
            loaded: None,
            files_revision: 0,
            pick_file: Rc::new(|| {
                rfd::FileDialog::new()
                    .set_title("Choose file to open")
                    .pick_file()
                    .map(|p| p.to_string_lossy().into_owned())
            }),
        }
    }

    /// Queue nodes plus the two fixed tail sentinels; returns the first
    /// queue's item.
    fn fill_tree(&mut self, d: &mut DlgCtx, core: &AppCore) -> Option<TvItem> {
        d.tv_del_all(1682);
        self.items.clear();
        let mut first = None;
        for q in core.queues.iter() {
            let it = d.tv_add(1682, None, &q.name, q.id as isize);
            d.tv_image(1682, it, 6);
            self.items.push((it, q.id));
            if first.is_none() {
                first = Some(it);
            }
        }
        if core.synchronization_queue().is_none() {
            let sync = d.tv_add(1682, None, "Synchronization queue", (u64::MAX - 1) as isize);
            d.tv_image(1682, sync, 6);
            self.items.push((sync, u64::MAX - 1));
        }
        let lim = d.tv_add(1682, None, "Download limits", u64::MAX as isize);
        d.tv_image(1682, lim, 7);
        self.items.push((lim, u64::MAX));
        d.tree_drop_targets.insert(
            (0, 1682),
            self.items
                .iter()
                .copied()
                .filter(|(_, qid)| *qid != u64::MAX)
                .collect(),
        );
        self.built_count = core.queues.len();
        first
    }

    /// `load_sched` — write the queue's schedule fields onto the
    /// Schedule page, then re-derive gate enablement.
    fn load_sched(&self, d: &mut DlgCtx, core: &AppCore, q: &Queue) {
        let mut v = d.at(self.pages[0]);
        v.set_chk(1679, !q.periodic);
        v.set_chk(1584, q.periodic);
        v.set_chk(1729, q.start_on_launch);
        v.set_chk(WAKE_FOR_START, q.wake_for_start);
        for &id in PERIODIC {
            v.show(id, q.periodic);
        }
        // Both ticks follow THIS queue — they used to stay set from the
        // previously shown queue and Apply saved its times onto this one.
        v.set_chk(1218, q.at.is_some());
        let start = ldt_from_secs(core, q.at.unwrap_or_else(wdm::util::now_ts));
        v.dtp_set(1216, &start);
        v.dtp_set(1220, &start);
        v.set_chk(
            1219,
            q.at.is_some() && !q.periodic && !q.days.iter().any(|day| *day),
        );
        v.set_chk(1595, q.repeat_secs() > 0);
        v.set_txt(1596, &q.every_hours.to_string());
        v.set_txt(1040, &q.every_mins.to_string());
        for (i, &id) in DAYS.iter().enumerate() {
            v.set_chk(id, q.days.get(i).copied().unwrap_or(false));
        }
        v.set_chk(1225, q.stop_at.is_some());
        if let Some(t) = q.stop_at {
            v.dtp_set(1226, &ldt_from_secs(core, t));
        }
        v.set_chk(1680, q.retries.is_some());
        if let Some(r) = q.retries {
            v.set_txt(1681, &r.to_string());
        }
        v.set_chk(1590, !q.open_file.is_empty());
        v.set_txt(1591, &q.open_file);
        v.set_chk(1227, q.hang_up);
        v.set_chk(1271, q.exit_when_done);
        v.set_chk(1228, q.shutdown_when_done);
        v.set_chk(1235, q.force_shutdown);
        v.combo_sel(1443, q.power_action.min(3) as i32);
        apply_gates(&mut v);
    }

    /// Refresh the queue's item rows without discarding pending settings.
    fn load_files(&mut self, d: &mut DlgCtx, core: &AppCore, q: &Queue) {
        self.files_revision = core.download_list_revision();
        let scope = self.pages[1];
        let focus = d.at(scope).lv_sel(1025) as usize;
        let rows = d.draggable_rows.entry((scope, 1025)).or_default();
        let focused_id = rows.ids.get(focus).copied();
        let items: Vec<_> = if q.items.is_empty() {
            Vec::new()
        } else {
            let by_id: HashMap<_, _> = core.items.iter().map(|item| (item.id, item)).collect();
            q.items
                .iter()
                .filter_map(|id| by_id.get(id).copied())
                .collect()
        };
        rows.ids = items.iter().map(|item| item.id).collect();
        rows.selected.retain(|id| rows.ids.contains(id));
        let focus = rows.ids.iter().position(|id| Some(*id) == focused_id);
        let mut v = d.at(scope);
        v.lv_clear(1025);
        for (i, it) in items.into_iter().enumerate() {
            v.lv_row(1025, i as i32, &[it.disp_name(), &it.status]);
        }
        if let Some(index) = focus {
            d.focus_lv_row(scope, 1025, index as i32);
        }
    }

    fn save(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let Some(before) = self.loaded.as_ref() else {
            return;
        };
        let mut q = before.clone();
        let now = wdm::util::now_ts();
        let next = |l: LocalDateTime, original: Option<u64>| {
            if let Some(t) = original {
                let old = ldt_from_secs(core, t);
                if (old.h, old.mi, old.s) == (l.h, l.mi, l.s) {
                    return t;
                }
            }
            core.next_local_time(u64::from(l.h * 3600 + l.mi * 60 + l.s), now)
        };
        {
            let v = d.at(self.pages[0]);
            let dated = !v.chk(1584) && v.chk(1219);
            let at = v.chk(1218).then(|| {
                let time = v.dtp_get(1216);
                if dated {
                    let local = LocalDateTime {
                        h: time.h,
                        mi: time.mi,
                        s: time.s,
                        ..v.dtp_get(1220)
                    };
                    before
                        .at
                        .filter(|&t| ldt_from_secs(core, t) == local)
                        .unwrap_or_else(|| secs_from_ldt(core, &local))
                } else {
                    next(time, before.at)
                }
            });
            let stop_at = v.chk(1225).then(|| next(v.dtp_get(1226), before.stop_at));
            q.periodic = v.chk(1584);
            q.start_on_launch = v.chk(1729);
            if core.platform().supports_wake_alarm() {
                q.wake_for_start = v.chk(WAKE_FOR_START);
            }
            q.at = at;
            let num = |id: i32| v.txt(id).trim().parse().unwrap_or(0);
            (q.every_hours, q.every_mins) = if v.chk(1595) {
                (num(1596), num(1040))
            } else {
                (0, 0)
            };
            for (i, &cid) in DAYS.iter().enumerate() {
                q.days[i] = !dated && v.chk(cid);
            }
            q.stop_at = stop_at;
            q.retries = if v.chk(1680) {
                Some(v.txt(1681).parse().unwrap_or(1))
            } else {
                None
            };
            q.open_file = if v.chk(1590) {
                v.txt(1591)
            } else {
                String::new()
            };
            q.hang_up = v.chk(1227);
            q.exit_when_done = v.chk(1271);
            q.shutdown_when_done = v.chk(1228);
            // Force-terminate is a sub-option of
            // shutdown: clearing the parent clears
            // it too (WDM-002).
            q.force_shutdown = q.shutdown_when_done && v.chk(1235);
            q.power_action = v.combo_cur(1443).clamp(0, 3) as u8;
        }
        q.concurrent = d
            .at(self.pages[1])
            .txt(1036)
            .parse()
            .unwrap_or(4)
            .clamp(1, 16);
        core.apply_queue_schedule(before, &q);
        if let Some(current) = core.queues.iter().find(|queue| queue.id == q.id) {
            q.concurrent = current.concurrent;
            d.at(self.pages[1]).set_txt(1036, &q.concurrent.to_string());
            self.load_files(d, core, current);
        }
        self.loaded = Some(q);
    }

    /// Load both pages + the caption for `qid` (dlg.rs' initial block
    /// and the tree-select arm share this).
    fn load_queue(&mut self, d: &mut DlgCtx, core: &AppCore, qid: u64) {
        if let Some(q) = core.queues.iter().find(|q| q.id == qid) {
            self.loaded = Some(q.clone());
            d.set_txt(1683, &q.name);
            self.load_sched(d, core, q);
            d.at(self.pages[1]).set_txt(1036, &q.concurrent.to_string());
            self.load_files(d, core, q);
        }
    }
}

impl DialogLogic for Scheduler {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        // The 1676 frame static shares the tab's rect and would blank
        // the pages — dlg.rs hides it outright.
        d.show(1676, false);
        d.enable(1089, true); // Apply — template authors it dead
        d.spawn_ctl(0, K::Tabs, TAB, 142, 14, 285, 248, 0x50000000);
        d.tab_add(TAB, "Schedule");
        d.tab_add(TAB, "Files in the queue");
        self.pages = vec![
            d.add_page_stretched(TAB, &layouts::D306),
            d.add_page_stretched(TAB, &layouts::D307),
        ];
        if core.platform().supports_wake_alarm() {
            let page = self.pages[0];
            d.spawn_ctl(
                page,
                K::AutoCheck,
                WAKE_FOR_START,
                209,
                98,
                67,
                10,
                0x50010003,
            );
            d.at(page).set_txt(WAKE_FOR_START, "Wake to start");
        }
        if core.platform().supports_dialup() {
            let page = self.pages[0];
            d.spawn_ctl(page, K::Push, DIALUP_SETTINGS, 193, 117, 81, 14, 0x50010000);
            d.at(page).set_txt(DIALUP_SETTINGS, "Dial-up / VPN...");
        }
        let sel = self.tab.min(self.pages.len() - 1);
        d.tab_set_sel(TAB, sel as i32);
        d.select_page(sel);

        {
            let mut v = d.at(self.pages[0]);
            for s in SHUTDOWN {
                v.combo_add(1443, s);
            }
            v.combo_sel(1443, 0);
        }
        // Periodic-only controls start hidden until a queue load says
        // otherwise (dlg.rs hides them via set_periodic_vis on load).
        {
            let mut v = d.at(self.pages[0]);
            for &id in PERIODIC {
                v.show(id, false);
            }
        }
        // Files-in-queue list columns + the concurrent spin range.
        {
            let mut v = d.at(self.pages[1]);
            v.lv_col(1025, 0, "File name", 200);
            v.lv_col(1025, 1, "Status", -2);
            v.ud_range(1214, 1, 16);
        }

        // The queue tree defaults to the first queue unless the caller selects one.
        d.tv_set_image_list(1682, 0);
        let first_it = self.fill_tree(d, core);
        let want_it = self.want_q.and_then(|wq| {
            self.items
                .iter()
                .find(|(_, qid)| *qid == wq)
                .map(|(h, _)| *h)
        });
        if let Some(it) = want_it.or(first_it) {
            d.tv_select(1682, it);
        }
        self.cur_q = self
            .want_q
            .filter(|wq| core.queues.iter().any(|q| q.id == *wq))
            .or_else(|| core.queues.first().map(|q| q.id))
            .unwrap_or(0);
        self.load_queue(d, core, self.cur_q);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Notify { scope, id, code } => {
                if code == crate::dlgrt::ROW_DROPPED {
                    if let Some((item, target)) = d.row_drop.take() {
                        let Some(rows) = d.draggable_rows.get(&(self.pages[1], 1025)) else {
                            return Act::None;
                        };
                        let ids = if rows.selected.contains(&item) {
                            rows.selected_ids()
                        } else {
                            vec![item]
                        };
                        if scope == self.pages[1] && id == 1025 {
                            core.drop_queue_items(self.cur_q, &ids, item, target);
                        } else if scope == 0 && id == 1682 {
                            let destination = if target == u64::MAX - 1 {
                                core.ensure_synchronization_queue()
                            } else {
                                target
                            };
                            core.assign_queue_from_ui(&ids, destination);
                        }
                        if let Some(q) = core.queues.iter().find(|q| q.id == self.cur_q) {
                            self.load_files(d, core, q);
                        }
                    }
                    return Act::None;
                }

                if scope == 0 && id == 1682 && (code == TVN_SELCHANGEDW || code == TVN_SELCHANGEDA)
                {
                    let qid = self
                        .items
                        .iter()
                        .find(|(h, _)| h.0 == d.tv_sel(1682))
                        .map(|(_, qid)| *qid)
                        .unwrap_or(0);
                    if qid == 0 {
                        return Act::None;
                    }
                    if qid == u64::MAX {
                        if let Some((item, _)) = self.items.iter().find(|(_, id)| *id == self.cur_q)
                        {
                            d.tv_select(1682, *item);
                        }
                        return Act::Open {
                            tpl: &layouts::D194,
                            title: "Download limits".into(),
                            modal: true,
                            logic: Box::new(super::download_limits::DownloadLimits),
                        };
                    }
                    if qid == self.cur_q {
                        return Act::None;
                    }
                    self.save(d, core);
                    self.cur_q = if qid == u64::MAX - 1 {
                        let sync = core.ensure_synchronization_queue();
                        self.fill_tree(d, core);
                        if let Some((item, _)) = self.items.iter().find(|(_, id)| *id == sync) {
                            d.tv_select(1682, *item);
                        }
                        sync
                    } else {
                        qid
                    };
                    self.load_queue(d, core, self.cur_q);
                }
                if scope == 0 && id == TAB && code == TCN_SELCHANGE {
                    d.select_page(d.tab_sel(TAB) as usize);
                }
                Act::None
            }
            DEvent::Cmd { scope, id } => {
                if scope == self.pages[0] {
                    match id {
                        DIALUP_SETTINGS => {
                            return Act::Open {
                                tpl: &DIALUP,
                                title: "Queue Dial-up / VPN".into(),
                                modal: true,
                                logic: Box::new(DialupSettings {
                                    queue: self.cur_q,
                                    entries: Vec::new(),
                                }),
                            };
                        }
                        1679 | 1584 => {
                            let mut v = d.at(self.pages[0]);
                            let periodic = id == 1584;
                            for &c in PERIODIC {
                                v.show(c, periodic);
                            }
                            apply_gates(&mut v);
                        }
                        1218 | 1219 | 1225 | 1680 | 1590 | 1228 => {
                            apply_gates(&mut d.at(self.pages[0]));
                        }
                        1592 => {
                            // "Open the following file when done" picker.
                            if let Some(f) = (self.pick_file)() {
                                d.at(self.pages[0]).set_txt(1591, &f);
                            }
                        }
                        _ => {}
                    }
                    return Act::None;
                }
                if scope == self.pages[1] {
                    self.files_cmd(d, core, id);
                    return Act::None;
                }
                match id {
                    1079 | 2 => {
                        self.save(d, core);
                        Act::Close
                    }
                    1675 => {
                        // New queue → "Enter queue name"; the tick's
                        // count-watch refills the tree after the child
                        // pushes the queue.
                        Act::Open {
                            tpl: &layouts::D310,
                            title: "Enter queue name".into(),
                            modal: false,
                            logic: Box::new(Prompt::new(
                                "Enter a name for the new queue that will be displayed in the list of queues",
                                "Additional download queue",
                                |core, name| {
                                    core.create_queue(&name);
                                },
                            )),
                        }
                    }
                    1678 => {
                        // Delete selected queue (the main queue id=1
                        // can't go, like Win32's `qid > 1`).
                        let qid = self.cur_q;
                        if core.delete_queue(qid) {
                            let sel = self.fill_tree(d, core);
                            if let Some(it) = sel {
                                d.tv_select(1682, it);
                            }
                            self.cur_q = 1;
                            self.load_queue(d, core, 1);
                        }
                        Act::None
                    }
                    1232 => {
                        self.save(d, core);
                        core.queue_start(self.cur_q);
                        Act::None
                    }
                    1233 => {
                        core.queue_stop(self.cur_q);
                        Act::None
                    }
                    1171 => Act::Open {
                        tpl: &layouts::D332,
                        title: "WDM Queues".into(),
                        modal: false,
                        logic: Box::new(super::queues_info::QueuesInfo),
                    },
                    1089 => {
                        self.save(d, core);
                        Act::None
                    }
                    _ => Act::None,
                }
            }
        }
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        // The New-queue prompt pushed a queue behind our back: refill the
        // tree.
        if core.queues.len() != self.built_count {
            let first = self.fill_tree(d, core);
            if let Some((item, _)) = self.items.iter().find(|(_, id)| *id == self.cur_q) {
                d.tv_select(1682, *item);
            } else if let Some(item) = first {
                d.tv_select(1682, item);
                self.cur_q = self.items[0].1;
                self.load_queue(d, core, self.cur_q);
            }
        }
        if d.tab_sel(TAB) == 1 && self.files_revision != core.download_list_revision() {
            if let Some(queue) = core.queues.iter().find(|queue| queue.id == self.cur_q) {
                self.load_files(d, core, queue);
            }
        }
        Act::None
    }
}

static DIALUP: layouts::Dlg = layouts::Dlg {
    id: 0x9102,
    cap: "Queue Dial-up / VPN",
    w: 226,
    h: 92,
    font: "Tahoma",
    ctls: &[
        layouts::Ctl {
            k: K::Text,
            id: 100,
            x: 8,
            y: 7,
            w: 210,
            h: 10,
            t: "Connect using this Windows network profile:",
            st: 0x50020000,
        },
        layouts::Ctl {
            k: K::ComboList,
            id: 101,
            x: 8,
            y: 21,
            w: 210,
            h: 67,
            t: "",
            st: 0x50010003,
        },
        layouts::Ctl {
            k: K::Text,
            id: 102,
            x: 8,
            y: 40,
            w: 210,
            h: 22,
            t: "The queue waits for the connection. Windows supplies the saved credentials.",
            st: 0x50020000,
        },
        layouts::Ctl {
            k: K::DefPush,
            id: 1,
            x: 114,
            y: 70,
            w: 50,
            h: 14,
            t: "OK",
            st: 0x50010001,
        },
        layouts::Ctl {
            k: K::Push,
            id: 2,
            x: 168,
            y: 70,
            w: 50,
            h: 14,
            t: "Cancel",
            st: 0x50010000,
        },
    ],
};

struct DialupSettings {
    queue: u64,
    entries: Vec<String>,
}

impl DialogLogic for DialupSettings {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        self.entries.push(String::new());
        match core.platform().dialup_entries() {
            Ok(entries) if entries.is_empty() => {
                d.set_txt(
                    102,
                    "Create a profile in Windows Network & internet settings first.",
                );
            }
            Ok(entries) => self.entries.extend(entries),
            Err(error) => d.set_txt(102, &error),
        }
        d.combo_add(101, "Do not dial");
        for entry in self.entries.iter().skip(1) {
            d.combo_add(101, entry);
        }
        let mut selected = 0;
        if let Some(q) = core.queues.iter().find(|q| q.id == self.queue) {
            selected = self
                .entries
                .iter()
                .position(|entry| *entry == q.dialup_entry)
                .unwrap_or_else(|| {
                    d.combo_add(101, &format!("{} (unavailable)", q.dialup_entry));
                    self.entries.push(q.dialup_entry.clone());
                    self.entries.len() - 1
                });
        }
        d.combo_sel(101, selected as i32);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                if let Some(entry) = self.entries.get(d.combo_cur(101) as usize) {
                    core.set_queue_dialup_entry(self.queue, entry);
                }
                Act::Close
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}

impl Scheduler {
    /// Files-in-queue commands: Move Up/Down swap in `q.items` (queue order
    /// is download order); Remove detaches the item.
    fn files_cmd(&mut self, d: &mut DlgCtx, core: &mut AppCore, id: i32) {
        let qid = self.cur_q;
        let Some(rows) = d.draggable_rows.get(&(self.pages[1], 1025)) else {
            return;
        };
        let ids = rows.selected_ids();
        if ids.is_empty() {
            return;
        }
        match id {
            1229 | 1230 => core.shift_queue_items(qid, &ids, id == 1230),
            1231 => core.remove_from_queue(&ids),
            _ => return,
        }
        if let Some(q) = core.queues.iter().find(|q| q.id == qid) {
            self.load_files(d, core, q);
        }
    }
}

/// dlg.rs `scheduler_q(app, tab, want_q)` — open the D308 window.
pub fn open_scheduler(
    sh: &mut crate::shell::ShellState,
    core: &mut AppCore,
    tab: usize,
    want_q: Option<u64>,
) {
    // open_sc: the client is exactly du(w) x du(h), template at 0,0, with
    // none of open()'s (10,12)du margins.
    sh.dlgs.open_edge(
        &layouts::D308,
        "Scheduler",
        false,
        false,
        Box::new(Scheduler::new(tab, want_q)),
        core,
    );
}
