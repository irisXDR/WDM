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

//! "The list of address exceptions" (D303): addresses (wildcards allowed)
//! WDM never takes over from a browser, `settings.addr_exceptions`, edited
//! live (OK just saves). Add opens a D310 prompt that pushes the pattern;
//! Delete removes the selected row. The tick refills the list when the
//! count changes, which is how the prompt's append shows up.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 303;
pub const WIRED: &[i32] = &[1657, 1423, 1425, 1];

pub struct Exceptions {
    /// Row count last rendered; the tick refills when it drifts (the Add
    /// prompt appends to settings behind our back).
    shown: usize,
}

impl Exceptions {
    pub fn new() -> Self {
        Exceptions { shown: usize::MAX }
    }
}

impl Default for Exceptions {
    fn default() -> Self {
        Self::new()
    }
}

fn fill(d: &mut DlgCtx, core: &AppCore) {
    d.lv_clear(1657);
    for (i, a) in core.settings.addr_exceptions.iter().enumerate() {
        d.lv_row(1657, i as i32, &[a]);
    }
}

impl DialogLogic for Exceptions {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.lv_col(1657, 0, "Address", -2);
        fill(d, core);
        self.shown = core.settings.addr_exceptions.len();
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1423 => {
                    // Add: the D310 prompt with an "Add an address" title.
                    return Act::Open {
                        tpl: &wdm::layouts::D310,
                        title: "Add an address to exceptions list".into(),
                        modal: true,
                        logic: Box::new(crate::dialogs::Prompt::new("Address", "", |core, s| {
                            let s = s.trim().to_string();
                            if !s.is_empty() && !core.settings.addr_exceptions.contains(&s) {
                                core.settings.addr_exceptions.push(s);
                            }
                        })),
                    };
                }
                1425 => {
                    let i = d.lv_sel(1657);
                    if i >= 0 && (i as usize) < core.settings.addr_exceptions.len() {
                        core.settings.addr_exceptions.remove(i as usize);
                        fill(d, core);
                        self.shown = core.settings.addr_exceptions.len();
                    }
                }
                1 => {
                    core.save_state();
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        if core.settings.addr_exceptions.len() != self.shown {
            fill(d, core);
            self.shown = core.settings.addr_exceptions.len();
        }
        Act::None
    }
}
