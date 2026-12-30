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

//! Download limits (D194) plus the per-item speed limit (D337 variant).

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::util;

pub const LIMITS_WIRED: &[i32] = &[1254, 1046, 1074, 1255, 1256, 1257, 1, 2];

const HOURS: &[u64] = &[1, 2, 4, 6, 12, 24, 48, 168];

pub struct DownloadLimits;

impl DownloadLimits {
    /// The usage line ("182.4 MB of 500 MB used, resets in 2 h 14 min")
    /// or the idle state when the limit is off.
    fn refresh(d: &mut DlgCtx, core: &AppCore) {
        let (on, cap, _win, used) = core.engine.quota.state();
        let secs = core.engine.quota.remaining_secs();
        let line = if !on {
            "The limit is off — downloads are uncapped.".to_string()
        } else {
            let (hh, mm) = (secs / 3600, (secs % 3600) / 60);
            format!(
                "{} of {} used — window resets in {} h {:02} min",
                util::fmt_bytes(used),
                util::fmt_bytes(cap),
                hh,
                mm
            )
        };
        d.set_txt(1255, &line);
    }
}

impl DialogLogic for DownloadLimits {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        for h in HOURS {
            d.combo_add(1074, &h.to_string());
        }
        d.set_chk(1254, core.settings.quota_on);
        d.set_chk(1257, core.settings.quota_warn);
        d.set_txt(1046, &core.settings.quota_mb.to_string());
        if !HOURS.contains(&core.settings.quota_hours) {
            d.combo_add(1074, &core.settings.quota_hours.to_string());
        }
        d.combo_select_text(1074, &core.settings.quota_hours.to_string());
        Self::refresh(d, core);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1256 => {
                    core.engine.quota.reset();
                    Self::refresh(d, core);
                }
                1 => {
                    let on = d.chk(1254);
                    let mb = d.txt(1046).trim().parse::<u64>().unwrap_or(0);
                    let hrs = d
                        .txt(1074)
                        .trim()
                        .parse::<u64>()
                        .unwrap_or(6)
                        .clamp(1, 24 * 30);
                    core.settings.quota_on = on;
                    core.settings.quota_warn = d.chk(1257);
                    core.settings.quota_mb = mb;
                    core.settings.quota_hours = hrs;
                    core.engine.quota.configure(
                        on,
                        mb.saturating_mul(1024 * 1024),
                        hrs.saturating_mul(3600),
                    );
                    core.save_state();
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}

pub const ITEM_WIRED: &[i32] = &[1660, 1704, 1710, 1, 2];

pub struct ItemSpeedLimit {
    id: u64,
}

impl ItemSpeedLimit {
    /// None when the item is gone (nothing to open a dialog for).
    pub fn new(core: &AppCore, id: u64) -> Option<Self> {
        core.items.iter().find(|i| i.id == id)?;
        Some(ItemSpeedLimit { id })
    }
}

impl DialogLogic for ItemSpeedLimit {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let cur = core
            .items
            .iter()
            .find(|i| i.id == self.id)
            .map(|i| i.speed_limit_kbs);
        d.set_txt(
            1660,
            &cur.flatten().map(|k| k.to_string()).unwrap_or_default(),
        );
        d.show(1704, false); // the startup option is global only
        d.set_txt(
            1710,
            "Set a maximum speed for this download only. 0 or empty = use the global Speed Limiter.",
        );
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id: cid, .. } = ev {
            match cid {
                2 => return Act::Close,
                1 => {
                    let kbs = d.txt(1660).parse::<u64>().ok().filter(|k| *k > 0);
                    core.set_item_speed_limit(self.id, kbs);
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
