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

//! Per-download "Download progress" window (D103 plus pages D363/D365/
//! D364).
//!
//! Three tab pages are always constructed; unoffered ones stay hidden and
//! the tick writes into them harmlessly. "Hide tab" deletes a tab and
//! shrinks `alive`; the Customize flags persist the choice. A spawned
//! `K::OwnerDraw` strip shows per-segment progress; the tick rewrites
//! title, bar, status fields, limiter rate, strip and connection list in
//! place. "Hide details" collapses the list+strip by shrinking the client.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, EN_CHANGE, TCN_SELCHANGE};
use wdm::appcore::{AppCore, TransferCompletion};
use wdm::layouts;
use wdm::model::{seg_phase, DLState, Segment};
use wdm::util;

pub const TEMPLATE: u32 = 103;
/// D103's own controls. Page-template ids are wired in the same logic but
/// belong to their templates; the spawned 0x9500 strip is out by convention.
pub const WIRED: &[i32] = &[2, 1158, 1178, 1177, 1146, 1305, 0x9400];

const TAB: i32 = 0x9400;
const STRIP: i32 = 0x9500;

/// Status-page fields (D363 children).
mod st {
    pub const URL: i32 = 1156;
    pub const STATUS: i32 = 1030;
    pub const SIZE: i32 = 1154;
    pub const GOT: i32 = 1147;
    pub const RATE: i32 = 1151;
    pub const ETA: i32 = 1149;
    pub const RESUME: i32 = 1175;
}

/// The per-connection state-machine text.
fn seg_info(sg: &Segment) -> &'static str {
    match if sg.done() && sg.phase != seg_phase::CLOSED_ERR {
        seg_phase::DONE
    } else {
        sg.phase
    } {
        seg_phase::CONNECT => "Connect",
        seg_phase::SEND_GET => "Send GET",
        seg_phase::WAIT_RESP => "Waiting for response",
        seg_phase::RESP_OK => "Response OK",
        seg_phase::RECEIVING => "Receiving data",
        seg_phase::DONE => "Completed.",
        seg_phase::CLOSED_ERR => "Connection closed by server",
        _ => "Connection is closed",
    }
}

pub struct Transfer {
    /// The download this window follows.
    id: u64,
    /// Page scopes in add order: [status, limiter, completion].
    pages: [usize; 3],
    /// Page indices still in the tab strip; "Hide tab" removes entries so
    /// SELCHANGE indexes the shrinking list.
    alive: Vec<usize>,
    /// `transfer_at`'s preselected tab.
    tab: usize,
    /// Expanded (lv+strip visible) vs collapsed client.
    details: bool,
}

impl Transfer {
    /// `tab` is the preselected tab (`transfer` passes 0).
    pub fn new(id: u64, tab: usize) -> Self {
        Transfer {
            id,
            pages: [0; 3],
            alive: vec![],
            tab,
            details: true,
        }
    }

    fn update_limit(&self, d: &mut DlgCtx, core: &mut AppCore) {
        let v = d.at(self.pages[1]);
        if !v.chk(1707) {
            core.set_item_speed_limit(self.id, None);
        } else if let Ok(kbs) = v.txt(1764).trim().parse::<u64>() {
            core.set_item_speed_limit(self.id, (kbs > 0).then_some(kbs));
        }
    }

    fn update_completion(&self, d: &mut DlgCtx, core: &mut AppCore) {
        let v = d.at(self.pages[2]);
        core.set_transfer_completion(
            self.id,
            TransferCompletion {
                show_dialog: v.chk(1236),
                open_file: v.chk(1227),
                exit_after: v.chk(1271),
                power: v.chk(1228).then(|| (v.combo_cur(1443) as u8, v.chk(1235))),
            },
        );
    }
}

impl DialogLogic for Transfer {
    fn transfer_id(&self) -> Option<u64> {
        Some(self.id)
    }

    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        // Pad the template by 9du horizontally (centered) and 4du vertically.
        let pad_w = crate::dlgrt::du_px_x(9) as f32;
        d.set_client_pad(pad_w, (pad_w / 2.0).round(), 0.0);
        d.set_extra_h(crate::dlgrt::du_px_y(4) as f32);
        d.allow_minimize();
        d.start_minimized = core.settings.show_progress && core.settings.progress_start_minimized;
        // Per-mille range: the bar moves with the byte counter instead of
        // in whole-percent jumps (1% of a multi-GB file is seconds of
        // frozen bar followed by a visible teleport).
        d.pb_range(1146, 0, 1000);

        let (show_limiter_tab, show_compl_tab, show_hide_btns) = {
            let s = &core.settings;
            (
                s.progress_show_limiter_tab,
                s.progress_show_completion_tab,
                s.progress_show_hide_buttons,
            )
        };
        // The connection list under the pages.
        d.lv_col(1177, 0, "N.", 34);
        d.lv_col(1177, 1, "Downloaded", 110);
        d.lv_col(1177, 2, "Info", -2);

        d.tab_add(TAB, "Download status");
        if show_limiter_tab {
            d.tab_add(TAB, "Speed Limiter");
        }
        if show_compl_tab {
            d.tab_add(TAB, "Options on completion");
        }
        // Always build all three pages; tick writes are harmless on hidden
        // ones.
        let p_status = d.add_page_stretched(TAB, &layouts::D363);
        let p_limit = d.add_page_stretched(TAB, &layouts::D365);
        let p_compl = d.add_page_stretched(TAB, &layouts::D364);
        self.pages = [p_status, p_limit, p_compl];
        // `alive`: page index per offered tab.
        let mut alive = vec![0usize];
        if show_limiter_tab {
            alive.push(1);
        }
        if show_compl_tab {
            alive.push(2);
        }
        let tab = self.tab;
        self.alive = alive;
        // "Show 'Hide tab' buttons" off → suppress the 1772 controls.
        if !show_hide_btns {
            d.at(p_limit).show(1772, false);
            d.at(p_compl).show(1772, false);
        }
        let sel = tab.min(self.alive.len() - 1);
        d.tab_set_sel(TAB, sel as i32);
        d.select_page(self.alive[sel]);

        // The connections strip sits over the template's static 1179
        // (7,153,338,_)du, shifted by the client pad and 6.3du tall (the
        // component is shorter than the 10du static it replaces).
        {
            use crate::dlgrt::{du_px_x, du_px_y};
            let h = (crate::theme::du_sy() * 6.3).round() as i32;
            d.spawn_ctl_px(
                0,
                wdm::layouts::K::OwnerDraw,
                STRIP,
                du_px_x(7) + (pad_w / 2.0).round() as i32,
                du_px_y(153),
                du_px_x(338),
                h,
                0x5000_0000,
            );
        }

        // ----- Speed Limiter page init
        {
            let limit = core.item(self.id).and_then(|it| it.speed_limit_kbs);
            let mut v = d.at(p_limit);
            v.set_chk(1707, limit.is_some());
            v.set_chk(
                1765,
                core.item(self.id).is_some_and(|it| it.remember_speed_limit),
            );
            v.set_txt(
                1764,
                &limit.unwrap_or(core.settings.speed_limit_kbs).to_string(),
            );
            // KB/s field + labels follow the checkbox.
            for id in [1764i32, 1763, 1709] {
                v.enable(id, limit.is_some());
            }
        }
        // ----- Options on completion page init
        {
            for (id, label_id, x, y, w, text) in [
                (1227, 1846, 7, 40, 225, "&Open the file when done"),
                (
                    1271,
                    1847,
                    7,
                    51,
                    225,
                    "E&xit Web Download Manager when done",
                ),
                (1228, 1848, 7, 62, 149, "&Turn off computer when done"),
                (1235, 1845, 20, 72, 188, "&Force processes to terminate"),
            ] {
                d.move_ctl(p_compl, id, x, y, w, 10);
                let mut v = d.at(p_compl);
                v.set_txt(id, text);
                v.show(label_id, false);
            }
            let mut v = d.at(p_compl);
            let options = core.transfer_completion(self.id);
            v.set_chk(1236, options.show_dialog);
            v.set_chk(1227, options.open_file);
            v.set_chk(1271, options.exit_after);
            v.set_chk(1228, options.power.is_some());
            v.set_chk(1235, options.power.is_some_and(|(_, force)| force));
            // "Turn off computer when done" gates its combo + force box.
            let on = v.chk(1228);
            v.enable(1443, on);
            v.enable(1235, on);
            for s in ["Shut down", "Restart", "Stand by", "Hibernate"] {
                v.combo_add(1443, s);
            }
            v.combo_sel(1443, options.power.map_or(0, |(mode, _)| i32::from(mode)));
        }
        if let Some(it) = core.items.iter().find(|i| i.id == self.id) {
            let save_to = format!("Save To: {}", it.display_save_path().to_string_lossy());
            let url = it.final_url.clone().unwrap_or_else(|| it.url.clone());
            d.at(p_compl).set_txt(1759, &save_to);
            d.at(p_status).set_txt(st::URL, &url);
        }
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { scope, id } => match id {
                2 => {
                    // stop_ids marks the item Stopped and clears its rate;
                    // a bare engine.stop leaves the row "Downloading" forever.
                    core.stop_ids(&[self.id]);
                    d.seg_clear(STRIP);
                    return Act::Close;
                }
                1158 => match core.item(self.id).map(|it| it.state) {
                    Some(DLState::Paused | DLState::Error) => core.resume_one(self.id),
                    Some(DLState::Resolving | DLState::Downloading) => core.pause_ids(&[self.id]),
                    _ => {}
                },
                1178 => {
                    // "<< Hide details": collapse the list and strip.
                    let show = d.txt(1178) == "<< Hide details";
                    d.show(1177, !show);
                    d.show(1305, !show);
                    d.show(STRIP, !show);
                    // Client: 250du expanded / 140du collapsed, plus
                    // the du_y(18) strip allowance from open.
                    let du = if show { 140 } else { 250 };
                    d.set_extra_h(
                        crate::dlgrt::du_px_y(18) as f32 - crate::dlgrt::du_px_y(250 - du) as f32,
                    );
                    d.set_txt(
                        1178,
                        if show {
                            "Show details >>"
                        } else {
                            "<< Hide details"
                        },
                    );
                    self.details = !show;
                }
                1772 => {
                    // "Hide tab" (limiter/completion pages only): remove
                    // this dialog's tab and persist via the D367 flags.
                    if scope != self.pages[1] && scope != self.pages[2] {
                        return Act::None;
                    }
                    let sel = d.tab_sel(TAB) as usize;
                    if sel < self.alive.len() && self.alive.len() > 1 {
                        {
                            let st = &mut core.settings;
                            if self.alive[sel] == 1 {
                                st.progress_show_limiter_tab = false;
                            } else if self.alive[sel] == 2 {
                                st.progress_show_completion_tab = false;
                            }
                        }
                        core.save_state();
                        d.tab_del(TAB, sel as i32);
                        self.alive.remove(sel);
                        let cur = sel.saturating_sub(1).min(self.alive.len() - 1);
                        d.tab_set_sel(TAB, cur as i32);
                        d.select_page(self.alive[cur]);
                    }
                }
                1765 if scope == self.pages[1] => {
                    core.remember_item_speed_limit(self.id, d.at(scope).chk(1765));
                }
                1707 if scope == self.pages[1] => {
                    let mut v = d.at(self.pages[1]);
                    let on = v.chk(1707);
                    for cid in [1764i32, 1763, 1709] {
                        v.enable(cid, on);
                    }
                    self.update_limit(d, core);
                }
                1236 | 1227 | 1271 | 1235 if scope == self.pages[2] => {
                    self.update_completion(d, core);
                }
                1228 if scope == self.pages[2] => {
                    let mut v = d.at(self.pages[2]);
                    let on = v.chk(1228);
                    v.enable(1443, on);
                    v.enable(1235, on);
                    self.update_completion(d, core);
                }
                _ => {}
            },
            DEvent::Notify { scope, id, code } => {
                if id == TAB && code == TCN_SELCHANGE {
                    let sel = (d.tab_sel(TAB) as usize).min(self.alive.len().saturating_sub(1));
                    d.select_page(self.alive[sel]);
                }
                // limiter value edit: live-apply the cap
                if scope == self.pages[1] && id == 1764 && code == EN_CHANGE {
                    self.update_limit(d, core);
                }
                if scope == self.pages[2] && id == 1443 && code == crate::dlgrt::CBN_SELCHANGE {
                    self.update_completion(d, core);
                }
            }
        }
        Act::None
    }

    /// dlg.rs `transfers_tick` for this one window.
    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        let Some(it) = core.items.iter().find(|i| i.id == self.id).cloned() else {
            return Act::Close;
        };
        let pct = it
            .total
            .filter(|t| *t > 0)
            .map(|t| (it.downloaded * 100 / t) as i32)
            .unwrap_or(0);
        // title: "N% filename"
        d.set_title(&format!("{}% {}", pct, it.disp_name()));
        let permille = it
            .total
            .filter(|t| *t > 0)
            .map(|t| (it.downloaded.saturating_mul(1000) / t) as i32)
            .unwrap_or(0);
        d.pb_set(1146, permille.min(1000));

        let eta = if it.speed > 0 {
            it.total.map(|t| t.saturating_sub(it.downloaded) / it.speed)
        } else {
            None
        };
        // status page
        let st_text = match it.state {
            DLState::Downloading => "Receiving data...",
            DLState::Resolving => "Connecting...",
            _ => it.status.as_str(),
        };
        {
            let mut v = d.at(self.pages[0]);
            v.set_txt(st::URL, it.final_url.as_deref().unwrap_or(&it.url));
            v.set_txt(st::STATUS, st_text);
            v.set_txt(
                st::SIZE,
                &it.total
                    .map(util::fmt_bytes)
                    .unwrap_or_else(|| "(unknown)".into()),
            );
            v.set_txt(
                st::GOT,
                &format!("{} ( {} %)", util::fmt_bytes(it.downloaded), pct),
            );
            v.set_txt(st::RATE, &format!("{}/sec", util::fmt_bytes(it.speed)));
            v.set_txt(
                st::ETA,
                &eta.map(util::fmt_time_left)
                    .unwrap_or_else(|| "(unknown)".into()),
            );
            v.set_txt(st::RESUME, if it.resumable { "Yes" } else { "No" });
        }
        // limiter page live rate
        d.at(self.pages[1])
            .set_txt(1151, &format!("{}/sec", util::fmt_bytes(it.speed)));
        d.at(self.pages[2]).set_txt(
            1759,
            &format!("Save To: {}", it.display_save_path().display()),
        );
        // connections strip
        let segs: Vec<(u64, u64, u64)> = it
            .segments
            .iter()
            .map(|s| (s.start, s.end, s.pos))
            .collect();
        d.seg_update(STRIP, it.total.unwrap_or(0), &segs);
        // Connection rows persist; update cells in place, clear and
        // refill only when the count changes.
        let rows = d.lv_count(1177) as usize;
        if rows != it.segments.len() {
            d.lv_clear(1177);
        }
        for (i, sg) in it.segments.iter().enumerate() {
            let cells = [
                (i + 1).to_string(),
                util::fmt_bytes(sg.pos.saturating_sub(sg.start)),
                seg_info(sg).to_string(),
            ];
            let refs: Vec<&str> = cells.iter().map(|s| s.as_str()).collect();
            if rows != it.segments.len() {
                d.lv_row(1177, i as i32, &refs);
            } else {
                d.lv_set_row(1177, i as i32, &refs);
            }
        }
        // Pause ↔ Resume caption
        d.set_txt(
            1158,
            match it.state {
                DLState::Paused => "Resume",
                DLState::Error => "Retry",
                _ => "Pause",
            },
        );
        // Finished transfers close. Errors stay open for retry.
        if matches!(it.state, DLState::Complete | DLState::Stopped) {
            d.seg_clear(STRIP);
            return Act::Close;
        }
        Act::None
    }
}
