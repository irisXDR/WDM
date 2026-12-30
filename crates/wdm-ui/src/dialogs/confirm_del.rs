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

//! Confirm deletion (D338): "don't ask again" persists immediately; the
//! file-delete checkbox only exists on the Delete-files path. Yes runs
//! `delete_files`/`remove_ids` on the ids captured at open time, No
//! just closes.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 338;
pub const WIRED: &[i32] = &[1654, 1713, 1163, 1202];

pub struct ConfirmDel {
    del_files: bool,
    ids: Vec<u64>,
}

impl ConfirmDel {
    pub fn new(del_files: bool, ids: Vec<u64>) -> Self {
        ConfirmDel { del_files, ids }
    }
}

impl DialogLogic for ConfirmDel {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        // The file-delete checkbox: Yes deletes the files too when set.
        d.set_chk(1713, self.del_files);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1163 => {
                    if d.chk(1654) {
                        core.settings.confirm_delete = false;
                        core.save_state();
                    }
                    if self.del_files || d.chk(1713) {
                        core.delete_files(&self.ids);
                    } else {
                        core.remove_ids(&self.ids, false);
                    }
                    return Act::Close;
                }
                1202 => return Act::Close,
                _ => {}
            }
        }
        Act::None
    }
}
