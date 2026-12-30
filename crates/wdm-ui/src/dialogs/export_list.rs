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

//! Export download list (D191): radios pick selected/all/queued items;
//! OK runs a native save dialog and writes `url\tname` lines.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 191;
pub const WIRED: &[i32] = &[1259, 1260, 1261, 1, 2];

pub struct ExportList {
    /// `app.selected_ids()` captured when the dialog opened.
    sel_ids: Vec<u64>,
}

impl ExportList {
    pub fn new(sel_ids: Vec<u64>) -> Self {
        ExportList { sel_ids }
    }
}

impl DialogLogic for ExportList {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_chk(1259, true);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1 => {
                    if let Some(f) = rfd::FileDialog::new()
                        .set_title("Export download list")
                        .add_filter("Text files", &["txt"])
                        .save_file()
                    {
                        let mut s = String::new();
                        let it: Vec<&wdm::model::DownloadItem> = if d.chk(1260) {
                            core.items
                                .iter()
                                .filter(|i| self.sel_ids.contains(&i.id))
                                .collect()
                        } else if d.chk(1261) {
                            core.items.iter().collect()
                        } else {
                            core.items.iter().filter(|i| i.queue.is_some()).collect()
                        };
                        for i in it {
                            s.push_str(&format!("{}\t{}\n", i.url, i.disp_name()));
                        }
                        let _ = std::fs::write(&f, s);
                    }
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
