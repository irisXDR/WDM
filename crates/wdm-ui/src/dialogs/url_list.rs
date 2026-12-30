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

//! "Customize URL List" (D191 variant): recent-URL picker. Hides the
//! export radios, widens OK into "&Download", and spawns the URL
//! listbox (0xB100 is not a template control, so it stays out of WIRED).

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{AddMeta, AppCore};
use wdm::layouts::K;

pub const TEMPLATE: u32 = 191;
pub const WIRED: &[i32] = &[1259, 1260, 1261, 1, 2];

/// The spawned listbox id — raw_mk's 0xB100.
pub const LIST_ID: i32 = 0xB100;

pub struct UrlList;

impl DialogLogic for UrlList {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        // Cover the 130du listbox below the radios, or its bottom rows
        // fall outside the client area (300 physical px at 144dpi).
        d.set_extra_h(300.0);
        // The export path lives in export_list, not this picker.
        for id in [1259i32, 1260, 1261] {
            d.show(id, false);
        }
        // OK re-adds the selected URL; the 50du "OK" can't hold the
        // longer caption, so widen it.
        d.set_txt(1, "&Download");
        d.move_ctl(0, 1, 140, 6, 67, 14);
        // unique download URLs
        d.spawn_ctl(0, K::ListBox, LIST_ID, 7, 50, 200, 130, 0x50000000);
        let mut seen = std::collections::HashSet::new();
        for it in core.items.iter() {
            if seen.insert(it.url.clone()) {
                d.list_add(LIST_ID, &it.url);
            }
        }
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1 => {
                    // OK → add selected URL as a new download
                    let i = d.list_sel(LIST_ID);
                    if i >= 0 {
                        let u = d.list_txt(LIST_ID, i);
                        core.add_download_queued(&u, None, 1, AddMeta::default());
                    }
                    return Act::Close;
                }
                2 => return Act::Close,
                _ => {}
            }
        }
        Act::None
    }
}
