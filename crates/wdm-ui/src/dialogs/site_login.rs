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

//! "Site login" editor (D146). The scheme lives in the combo (http/https
//! only); the host/path edit stores the bare `host/path`. Two modes:
//! - `new_direct`: writes `settings.site_logins` on OK (standalone openers).
//! - `new_wc`: the Options Sites Logins page edits a shared working copy;
//!   the parent's tick picks up the dirty flag and refills its list.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::model::SiteLogin;

pub const TEMPLATE: u32 = 146;
pub const WIRED: &[i32] = &[1205, 1034, 1042, 1072, 1, 2];

pub struct SiteLoginDlg {
    /// Shared working copy (private in direct mode). `edit` indexes it;
    /// usize::MAX = new entry.
    wc: Rc<RefCell<Vec<SiteLogin>>>,
    edit: usize,
    /// Set on OK so the parent refetches and refills.
    dirty: Option<Rc<Cell<bool>>>,
    /// Direct mode: also commit to `settings.site_logins` on OK.
    direct: bool,
}

impl SiteLoginDlg {
    /// Options working-copy arm.
    pub fn new_wc(wc: Rc<RefCell<Vec<SiteLogin>>>, edit: usize, dirty: Rc<Cell<bool>>) -> Self {
        SiteLoginDlg {
            wc,
            edit,
            dirty: Some(dirty),
            direct: false,
        }
    }

    /// Immediate-commit arm (None = new entry).
    pub fn new_direct(edit: Option<usize>) -> Self {
        SiteLoginDlg {
            wc: Rc::new(RefCell::new(Vec::new())),
            edit: edit.unwrap_or(usize::MAX),
            dirty: None,
            direct: true,
        }
    }
}

impl DialogLogic for SiteLoginDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.wc.borrow_mut() = core.settings.site_logins.clone();
        }
        d.combo_add(1205, "http://");
        d.combo_add(1205, "https://");
        d.combo_sel(1205, 0);
        if let Some(l) = self.wc.borrow().get(self.edit) {
            // strip the scheme: it lives in the combo, not the edit
            let bare = l
                .host
                .strip_prefix("https://")
                .map(|s| (1, s))
                .or_else(|| l.host.strip_prefix("http://").map(|s| (0, s)))
                .map(|(i, s)| (i, s.to_string()))
                .unwrap_or((0, l.host.clone()));
            d.combo_sel(1205, bare.0);
            d.set_txt(1034, &format!("{}{}", bare.1, l.path));
            d.set_txt(1042, &l.user);
            d.set_txt(1072, &l.pass);
        }
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1 => {
                    let sp = d.txt(1034);
                    if !sp.is_empty() {
                        let (host, path) = match sp.find('/') {
                            Some(i) => (sp[..i].to_string(), sp[i..].to_string()),
                            None => (sp.clone(), String::new()),
                        };
                        let scheme = if d.combo_cur(1205) == 1 {
                            "https://"
                        } else {
                            "http://"
                        };
                        let l = SiteLogin {
                            host: format!("{}{}", scheme, host),
                            path,
                            user: d.txt(1042),
                            pass: d.txt(1072),
                        };
                        {
                            let mut v = self.wc.borrow_mut();
                            if self.edit < v.len() {
                                v[self.edit] = l;
                            } else {
                                v.push(l);
                            }
                        }
                        if self.direct {
                            core.settings.site_logins = self.wc.borrow().clone();
                            core.save_state();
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
