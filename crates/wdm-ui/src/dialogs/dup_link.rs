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

//! Duplicate download link (D298). Non-modal: several may be open at once
//! (pipe adds). `add` is the parked insert, `exist_id` the row the URL
//! duplicates. Radios: numbered add / add-overwrite / reuse; Remember
//! writes the pick to `dup_action` so future dups skip this dialog.

use std::cell::Cell;
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{AppCore, DupAdd};

pub const TEMPLATE: u32 = 298;
pub const WIRED: &[i32] = &[1640, 1642, 1643, 1644, 1645, 1, 2];

pub struct DupLink {
    add: DupAdd,
    exist_id: u64,
    /// Last pick this session (0 numbered / 1 overwrite / 2 reuse);
    /// lives on ShellState and is shared in.
    dup_sel: Rc<Cell<u8>>,
}

impl DupLink {
    pub fn new(add: DupAdd, exist_id: u64, dup_sel: Rc<Cell<u8>>) -> Self {
        DupLink {
            add,
            exist_id,
            dup_sel,
        }
    }
}

impl DialogLogic for DupLink {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1640, &self.add.url);
        // Preselect the last pick (remembered per session).
        match self.dup_sel.get() {
            1 => d.set_chk(1643, true),
            2 => d.set_chk(1644, true),
            _ => d.set_chk(1642, true),
        }
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1 => {
                    let mode = if d.chk(1644) {
                        4
                    } else if d.chk(1643) {
                        3
                    } else {
                        wdm::model::DUP_NUMBERED
                    };
                    self.dup_sel.set(match mode {
                        3 => 1,
                        4 => 2,
                        _ => 0,
                    });
                    if d.chk(1645) {
                        core.settings.dup_action = mode;
                        core.save_state();
                    }
                    core.dup_apply(mode, self.add.clone(), self.exist_id);
                    return Act::Close;
                }
                2 => return Act::Close, // Cancel — nothing was added
                _ => {}
            }
        }
        Act::None
    }
}
