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

//! Customize download progress dialog (D367): view combo plus three
//! tab/button checkboxes mapped to show_progress / progress_show_*.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 367;
pub const WIRED: &[i32] = &[1207, 1768, 1769, 1773, 1, 2];

pub struct CustomizeProgress;

impl DialogLogic for CustomizeProgress {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.combo_add(1207, "Show always");
        d.combo_add(1207, "Hide on start");
        d.combo_add(1207, "Start minimized");
        d.combo_sel(
            1207,
            if !core.settings.show_progress {
                1
            } else if core.settings.progress_start_minimized {
                2
            } else {
                0
            },
        );
        d.set_chk(1768, core.settings.progress_show_limiter_tab);
        d.set_chk(1769, core.settings.progress_show_completion_tab);
        d.set_chk(1773, core.settings.progress_show_hide_buttons);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1 => {
                    core.settings.show_progress = d.combo_cur(1207) != 1;
                    core.settings.progress_start_minimized = d.combo_cur(1207) == 2;
                    core.settings.progress_show_limiter_tab = d.chk(1768);
                    core.settings.progress_show_completion_tab = d.chk(1769);
                    core.settings.progress_show_hide_buttons = d.chk(1773);
                    core.save_state();
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
