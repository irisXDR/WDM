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

//! Batch download (D280): serial `*` expansion with From/To/pad spinners,
//! saturating range caps, three live preview labels, optional HTTP auth
//! on every row, and the "queue panel on closing batch dialogs" follow-up.
//!
//! Every input change (edit, combo, radio, spinner) repaints the previews:
//! this port refreshes on every unhandled Cmd and every Notify, the same
//! moments the Win32 `_` catch-all caught.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{self, AddMeta, AppCore, Effect};

pub const TEMPLATE: u32 = 280;
pub const WIRED: &[i32] = &[
    1007, 1540, 1541, 1542, 1543, 1040, 1544, 1070, 1545, 1182, 1033, 1041, 1548, 1549, 1550, 1, 2,
];

pub struct Batch;

impl Batch {
    /// First/second/last file previews (the `_` catch-all).
    fn preview(&self, d: &mut DlgCtx) {
        let (f1, f2, fl) = appcore::add::batch_preview(
            &d.txt(1007),
            d.chk(1541),
            &d.txt(1542),
            &d.txt(1040),
            &d.txt(1070),
        );
        d.set_txt(1548, &f1);
        d.set_txt(1549, &f2);
        d.set_txt(1550, &fl);
    }

    /// OK: returns whether the add ran (an invalid range keeps the
    /// dialog open after showing the tip).
    fn commit(&self, d: &mut DlgCtx, core: &mut AppCore) -> bool {
        let pattern = d.txt(1007);
        let letters = d.chk(1541);
        let (a, b) = match appcore::add::batch_range(&d.txt(1542), &d.txt(1040), letters) {
            Ok(r) => r,
            Err(msg) => {
                // Tip and stay open.
                core.emit(Effect::Tip(msg.to_string()));
                return false;
            }
        };
        let width = appcore::add::batch_width(&d.txt(1070));
        let auth = d.chk(1182).then(|| (d.txt(1033), d.txt(1041)));
        let urls = appcore::add::batch_expand(&pattern, letters, a, b, width);
        core.batch_saves(|c| {
            for u in &urls {
                let did = c.add_download_queued(u, None, 1, AddMeta::default());
                if let Some((l, p)) = auth.clone() {
                    if let Some(it) = c.items.iter_mut().find(|i| i.id == did) {
                        it.login = Some((l, p));
                    }
                }
            }
        });
        // "Queue panel on closing batch dialogs": open the queue's Files
        // tab in the Scheduler.
        if core.settings.queue_panel_batch {
            let q = core.settings.download_later_queue;
            core.emit(Effect::SchedulerQueue {
                tab: 1,
                queue: Some(q),
            });
        }
        true
    }
}

impl DialogLogic for Batch {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1007, "http://");
        d.set_txt(1542, "1");
        d.set_txt(1040, "10");
        d.set_txt(1070, "1");
        d.set_chk(1540, true);
        d.enable(1033, false);
        d.enable(1041, false);
        d.ud_range(1543, 1, 9999);
        d.ud_range(1544, 1, 9999);
        d.ud_range(1545, 1, 8);
        // Previews fill on the first input event, so they open blank.
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id, .. } => match id {
                2 => return Act::Close,
                1182 => {
                    let on = d.chk(1182);
                    d.enable(1033, on);
                    d.enable(1041, on);
                }
                1 => {
                    if self.commit(d, core) {
                        return Act::Close;
                    }
                }
                _ => self.preview(d),
            },
            // EN_CHANGE/CBN_*/UDN_DELTAPOS: the same moments as a Cmd.
            DEvent::Notify { .. } => self.preview(d),
        }
        Act::None
    }
}
