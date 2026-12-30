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

//! "Virus checking" (D494), the Downloads page "Edit..." target. The args
//! field defaults to "%1" when empty; Browse picks the scanner exe; OK
//! persists all three fields.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 494;
pub const WIRED: &[i32] = &[1700, 1044, 1073, 1165, 1, 2];

pub struct Virus;

impl DialogLogic for Virus {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.set_chk(1700, core.settings.virus_check);
        d.set_txt(1044, &core.settings.virus_cmd);
        d.set_txt(
            1073,
            if core.settings.virus_args.is_empty() {
                "%1"
            } else {
                &core.settings.virus_args
            },
        );
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1165 => {
                    if let Some(f) = rfd::FileDialog::new()
                        .set_title("Choose scanner")
                        .add_filter("Programs", &["exe", "com", "bat", "cmd"])
                        .add_filter("All files", &["*"])
                        .pick_file()
                    {
                        d.set_txt(1044, &f.to_string_lossy());
                    }
                }
                1 => {
                    core.settings.virus_check = d.chk(1700);
                    core.settings.virus_cmd = d.txt(1044);
                    core.settings.virus_args = d.txt(1073);
                    core.save_state();
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
