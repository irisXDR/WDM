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

//! Speed Limiter (D337): the edit shows the current cap, the checkbox is
//! "on at startup"; OK applies and persists, Cancel discards. The engine
//! push goes through `AppCore::set_limiter`, which persists too, so the
//! dialog itself has nothing else to do.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 337;
pub const WIRED: &[i32] = &[1660, 1704, 1, 2];

pub struct SpeedLimiter;

impl DialogLogic for SpeedLimiter {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.set_txt(1660, &core.settings.speed_limit_kbs.to_string());
        d.set_chk(1704, core.settings.limiter_on_startup);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1 => {
                    core.settings.speed_limit_kbs = d.txt(1660).parse().unwrap_or(0);
                    core.settings.limiter_on_startup = d.chk(1704);
                    // set_limiter derives limiter_on from kbs, pushes to the
                    // engine and persists.
                    core.set_limiter(core.settings.speed_limit_kbs > 0);
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
