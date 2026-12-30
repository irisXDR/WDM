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

//! "Max. connections number for a server" (D226): per-site connection-limit
//! editor. Matching is host-only, so the protocol combo (1204) is hidden;
//! the max combo offers 1/2/4/8/16/32. OK requires a nonempty pattern and
//! hands a `SiteConn` back: the Options arm updates the shared working copy,
//! the direct arm appends to settings.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::model::SiteConn;

pub const TEMPLATE: u32 = 226;
pub const WIRED: &[i32] = &[1204, 1031, 1349, 1, 2];

pub struct SiteConnDlg {
    /// Options arm: the page's `site_conn` working copy.
    shared: Option<Rc<RefCell<Vec<SiteConn>>>>,
    /// Row being edited; `usize::MAX` = New.
    edit: usize,
    dirty: Option<Rc<Cell<bool>>>,
    /// Standalone arm: append straight to `settings.site_conn`.
    direct: bool,
}

impl SiteConnDlg {
    /// Options connection-page arm.
    pub fn new_wc(shared: Rc<RefCell<Vec<SiteConn>>>, edit: usize, dirty: Rc<Cell<bool>>) -> Self {
        SiteConnDlg {
            shared: Some(shared),
            edit,
            dirty: Some(dirty),
            direct: false,
        }
    }

    /// Immediate-commit arm (`max_conn`).
    pub fn new_direct() -> Self {
        SiteConnDlg {
            shared: None,
            edit: usize::MAX,
            dirty: None,
            direct: true,
        }
    }

    /// Window title; editing uses the "Edit" variant.
    pub fn title(&self) -> &'static str {
        if self.edit == usize::MAX {
            "Max. connections number for a server"
        } else {
            "Edit max. connections number"
        }
    }
}

impl DialogLogic for SiteConnDlg {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.show(1204, false); // host-only matching, no protocol
        for n in [1u32, 2, 4, 8, 16, 32] {
            d.combo_add(1349, &n.to_string());
        }
        let cur: Option<SiteConn> = if self.direct {
            None
        } else {
            self.shared
                .as_ref()
                .and_then(|c| c.borrow().get(self.edit).cloned())
        };
        d.set_txt(1031, cur.as_ref().map(|c| c.pattern.as_str()).unwrap_or(""));
        d.combo_select_text(
            1349,
            &cur.as_ref()
                .map(|c| c.max.to_string())
                .unwrap_or_else(|| "8".into()),
        );
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1 => {
                    let pattern = d.txt(1031).trim().to_string();
                    if pattern.is_empty() {
                        return Act::None;
                    }
                    let max = d.txt(1349).parse().unwrap_or(8u32).clamp(1, 32) as u8;
                    let e = SiteConn { pattern, max };
                    if self.direct {
                        core.settings.site_conn.push(e);
                        core.save_state();
                    } else if let Some(cell) = &self.shared {
                        let mut v = cell.borrow_mut();
                        if self.edit < v.len() {
                            v[self.edit] = e;
                        } else {
                            v.push(e);
                        }
                        if let Some(f) = &self.dirty {
                            f.set(true);
                        }
                    }
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
