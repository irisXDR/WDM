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

//! Confirm stop (D338 reuse): "Warn before stopping downloads". At init the
//! deletion template is retexted to name the active transfers, the
//! file-delete checkbox is hidden, and 1654 becomes the opt-out, persisted
//! only on Yes. Yes runs the caller's captured stop action.

use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 338;
pub const WIRED: &[i32] = &[1654, 1713, 1163, 1202];

pub struct ConfirmStop {
    count: usize,
    on_yes: Rc<dyn Fn(&mut AppCore)>,
}

impl ConfirmStop {
    /// `count` active transfers; `on_yes` is the stop action captured at
    /// open time (ids frozen, like ConfirmDel).
    pub fn new(count: usize, on_yes: impl Fn(&mut AppCore) + 'static) -> Self {
        ConfirmStop {
            count,
            on_yes: Rc::new(on_yes),
        }
    }
}

impl DialogLogic for ConfirmStop {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let lang = core.settings.desktop_language;
        let t = |s: &str| crate::language::text(lang, s).to_owned();
        let message = if self.count == 1 {
            t("One download is still in progress. Do you want to stop it?")
        } else {
            t("{count} downloads are still in progress. Do you want to stop them?")
                .replace("{count}", &self.count.to_string())
        };
        d.set_txt(1715, &message);
        d.show(1713, false);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1163 => {
                    if d.chk(1654) {
                        core.settings.warn_before_stop = false;
                        core.save_state();
                    }
                    (self.on_yes)(core);
                    return Act::Close;
                }
                1202 => return Act::Close,
                _ => {}
            }
        }
        Act::None
    }
}
