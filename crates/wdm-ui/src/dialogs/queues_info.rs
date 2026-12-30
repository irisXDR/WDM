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

//! Read-only list of queues with scheduled start times.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::layouts::K;

pub const TEMPLATE: u32 = 332;
pub const WIRED: &[i32] = &[1685, 1];

/// The spawned listbox id — raw_mk's 0xC100.
pub const LIST_ID: i32 = 0xC100;

pub struct QueuesInfo;

impl DialogLogic for QueuesInfo {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        // 60 px extra height (egui points are physical px here: ppp=1).
        d.set_extra_h(60.0);
        // Spawned listbox (0xC100) in dialog units, same base style as
        // the template listboxes.
        d.spawn_ctl(0, K::ListBox, LIST_ID, 61, 52, 108, 68, 0x50000000);
        for q in core.queues.iter() {
            d.list_add(LIST_ID, &q.name);
        }
        d.set_txt(
            1685,
            "You have scheduled the start time of queue processing. Queue names:",
        );
    }

    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            if id == 1 {
                return Act::Close;
            }
        }
        Act::None
    }
}
