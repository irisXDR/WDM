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

//! "File Properties" (D135): read-mostly item sheet. The Save-To edit and
//! Browse repoint the save target immediately (mid-download renames defer
//! to completion via `rename_to`); description/login commit on OK or [X].
//! "Open" shell-opens the finished file.

use std::path::PathBuf;
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{AppCore, Effect};
use wdm::model::DLState;
use wdm::util;

pub const TEMPLATE: u32 = 135;
pub const WIRED: &[i32] = &[1096, 1082, 1097, 1099, 1569, 1033, 1041, 1164, 1092];

pub struct Properties {
    id: u64,
    /// Folder picker, injectable for tests.
    pick_folder: Rc<dyn Fn(&str) -> Option<PathBuf>>,
}

impl Properties {
    pub fn new(id: u64, pick_folder: Rc<dyn Fn(&str) -> Option<PathBuf>>) -> Self {
        Properties { id, pick_folder }
    }

    fn apply_path(&self, d: &mut DlgCtx, core: &mut AppCore, path: PathBuf) -> bool {
        match core.move_rename(self.id, &path) {
            Ok(()) => {
                if let Some(item) = core.item(self.id) {
                    d.set_txt(1096, &item.display_save_path().to_string_lossy());
                }
                true
            }
            Err(err) => {
                core.emit(Effect::Tip(format!(
                    "Could not change the download location. {err}"
                )));
                false
            }
        }
    }
}

impl DialogLogic for Properties {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let Some(it) = core.items.iter().find(|i| i.id == self.id).cloned() else {
            return;
        };
        d.set_txt(1081, it.disp_name());
        d.set_txt(1093, &util::ext_of(it.disp_name()).to_uppercase());
        // Status line also carries the per-item speed cap when set.
        d.set_txt(
            1098,
            &match it.speed_limit_kbs {
                Some(k) => format!("{} | speed limit: {} KB/s", it.status, k),
                None => it.status.clone(),
            },
        );
        d.set_txt(
            1095,
            &format!(
                "{} ({} received)",
                it.total
                    .map(util::fmt_bytes)
                    .unwrap_or_else(|| "unknown".into()),
                util::fmt_bytes(it.downloaded)
            ),
        );
        d.set_txt(
            1096,
            // Path::join avoids a doubled separator and uses the host's.
            &it.display_save_path().to_string_lossy(),
        );
        d.set_txt(1097, &it.url);
        d.enable(
            1097,
            matches!(
                it.state,
                DLState::Error | DLState::Stopped | DLState::Paused | DLState::Queued
            ),
        );
        d.set_txt(1099, &it.desc);
        d.set_txt(
            1734,
            &it.parent_page.clone().unwrap_or_else(|| "Unknown".into()),
        );
        d.set_txt(1569, &it.referer.clone().unwrap_or_default());
        if let Some((l, p)) = &it.login {
            d.set_txt(1033, l);
            d.set_txt(1041, p);
        }
        d.set_txt(
            1240,
            &format!(
                "Last try: {}",
                it.last_try.map(|t| core.fmt_dt(t)).unwrap_or_default()
            ),
        );
        d.set_txt(1241, &format!("Result: {}", it.status));
        d.enable(1164, it.state == DLState::Complete);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1092 | 2 => {
                    let address = d.txt(1097);
                    if core
                        .item(self.id)
                        .is_some_and(|it| it.url != address.trim())
                    {
                        let old_login = core.item(self.id).and_then(|it| it.login.clone());
                        if let Err(error) = core.refresh_download_address(self.id, &address) {
                            core.emit(wdm::appcore::Effect::Tip(error));
                            return Act::None;
                        }
                        // An origin change cleared the credentials; do not
                        // reapply the previous site's password from this form.
                        if old_login.is_some()
                            && core.item(self.id).is_some_and(|it| it.login.is_none())
                        {
                            d.set_txt(1033, "");
                            d.set_txt(1041, "");
                        }
                    }
                    let path = PathBuf::from(d.txt(1096).trim());
                    if core
                        .item(self.id)
                        .is_some_and(|it| path != it.display_save_path())
                        && !self.apply_path(d, core, path)
                        && id == 1092
                    {
                        return Act::None;
                    }
                    // Editable fields commit on OK/Close: typed changes
                    // are never silently discarded.
                    let login = {
                        let (lu, lp) = (d.txt(1033), d.txt(1041));
                        if lu.is_empty() && lp.is_empty() {
                            None
                        } else {
                            Some((lu, lp))
                        }
                    };
                    core.update_item_info(self.id, d.txt(1099), login);
                    return Act::Close;
                }
                1164 => {
                    // Shell-open the finished file.
                    if let Some(it) = core
                        .item(self.id)
                        .filter(|it| it.state == DLState::Complete)
                    {
                        core.platform().open_path(&it.save_path());
                    }
                }
                1082 => {
                    if let Some(dir) = (self.pick_folder)("Choose folder") {
                        let cur = d.txt(1096);
                        let fname = cur.rsplit(['\\', '/']).next().unwrap_or(&cur);
                        self.apply_path(d, core, dir.join(fname));
                    }
                }
                _ => {}
            }
        }
        Act::None
    }
}
