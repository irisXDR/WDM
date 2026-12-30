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

//! Enter new address (D148): URL edit plus an "authorization" checkbox
//! gating the login/password edits; Add queues the download and attaches
//! the credentials.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{AddMeta, AppCore};

pub const TEMPLATE: u32 = 148;
pub const WIRED: &[i32] = &[1007, 1182, 1033, 1041, 1080, 1022];

pub struct EnterAddress;

impl DialogLogic for EnterAddress {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.enable(1033, false);
        d.enable(1041, false);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1080 => return Act::Close,
                1182 => {
                    let on = d.chk(1182);
                    d.enable(1033, on);
                    d.enable(1041, on);
                }
                1022 => {
                    let u = d.txt(1007).trim().to_string();
                    if !u.is_empty() {
                        let auth = if d.chk(1182) {
                            Some((d.txt(1033), d.txt(1041)))
                        } else {
                            None
                        };
                        let did = core.add_download_queued(&u, None, 1, AddMeta::default());
                        if let Some((l, p)) = auth {
                            if let Some(it) = core.items.iter_mut().find(|i| i.id == did) {
                                it.login = Some((l, p));
                            }
                        }
                        // No refresh needed: add_download_queued emits
                        // ListChanged itself.
                    }
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
