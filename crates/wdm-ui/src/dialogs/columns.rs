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

//! Columns (D209): checkbox listview of the 12 COLUMNS plus a width edit
//! and Reset. The (widths, vis) copy `wc` lives in the logic struct;
//! LVN_ITEMCHANGED resyncs checkboxes and refills the width edit only when
//! the selected row moved (re-checking a box must not clobber a half-typed
//! width). egui reads col_visible/col_widths live, so applying is a no-op.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, EN_CHANGE, LVN_ITEMCHANGED};
use crate::list::{COLUMNS, DEFAULT_COLW};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 209;
pub const WIRED: &[i32] = &[1023, 1031, 1053, 1160, 1083, 1340, 1048, 1, 2];

const NCOL: usize = COLUMNS.len();

pub struct Columns {
    /// (widths, visibility) working copy.
    wc: (Vec<u32>, Vec<bool>),
    /// Last row the width edit was filled from.
    last_sel: i32,
    order: Vec<i32>,
}

impl Columns {
    pub fn new() -> Self {
        Columns {
            wc: (vec![], vec![]),
            last_sel: 0,
            order: Vec::new(),
        }
    }
    fn fill(&mut self, d: &mut DlgCtx, row: usize, language: wdm::model::DesktopLanguage) {
        d.lv_clear(1023);
        for (i, &c) in self.order.iter().enumerate() {
            d.lv_row(
                1023,
                i as i32,
                &[crate::language::text(language, COLUMNS[c as usize])],
            );
            d.lv_check(1023, i as i32, self.wc.1[c as usize]);
        }
        d.lv_set_sel(1023, row as i32);
        self.select(d, row);
    }

    fn visibility_buttons(&self, d: &mut DlgCtx, row: usize) {
        let visible = self.wc.1[self.order[row] as usize];
        d.enable(1340, !visible);
        d.enable(1048, visible);
    }

    fn select(&mut self, d: &mut DlgCtx, row: usize) {
        self.last_sel = row as i32;
        d.set_txt(1031, &self.wc.0[self.order[row] as usize].to_string());
        self.visibility_buttons(d, row);
        d.enable(1160, row > 0);
        d.enable(1083, row + 1 < NCOL);
    }
}

impl Default for Columns {
    fn default() -> Self {
        Self::new()
    }
}

impl DialogLogic for Columns {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        // Checkboxes mark visibility; FULLROWSELECT still picks rows.
        d.lv_checkboxes(1023, true);
        d.lv_col(1023, 0, "Column", -2);
        self.wc = (
            (0..NCOL)
                .map(|i| {
                    core.settings
                        .col_widths
                        .get(i)
                        .copied()
                        .unwrap_or(DEFAULT_COLW[i] as u32)
                })
                .collect(),
            (0..NCOL).map(|i| core.settings.col_vis(i)).collect(),
        );
        self.order = crate::list::norm_col_order(&core.settings.col_order, NCOL);
        self.fill(d, 0, core.settings.desktop_language);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id, .. } => match id {
                2 => return Act::Close,
                1 => {
                    core.settings.col_order.clone_from(&self.order);
                    core.settings.col_widths = self.wc.0.clone();
                    core.settings.col_visible = self.wc.1.clone();
                    core.save_state();
                    return Act::Close;
                }
                1340 | 1048 => {
                    let row = d.lv_sel(1023);
                    if (0..NCOL as i32).contains(&row) {
                        self.wc.1[self.order[row as usize] as usize] = id == 1340;
                        d.lv_check(1023, row, id == 1340);
                        self.visibility_buttons(d, row as usize);
                    }
                }
                1160 | 1083 => {
                    let row = d.lv_sel(1023);
                    let to = if id == 1160 { row - 1 } else { row + 1 };
                    if (0..NCOL as i32).contains(&row) && (0..NCOL as i32).contains(&to) {
                        self.order.swap(row as usize, to as usize);
                        self.fill(d, to as usize, core.settings.desktop_language);
                    }
                }
                1053 => {
                    // Reset: factory widths, every column shown, written
                    // through to settings and the live list.
                    let dw: Vec<u32> = DEFAULT_COLW.iter().map(|w| *w as u32).collect();
                    self.wc.0 = dw;
                    self.wc.1 = vec![true; NCOL];
                    self.order = (0..NCOL as i32).collect();
                    self.fill(d, 0, core.settings.desktop_language);
                    core.settings.col_order.clone_from(&self.order);
                    core.settings.col_widths = self.wc.0.clone();
                    core.settings.col_visible = self.wc.1.clone();
                    core.save_state();
                }
                _ => {}
            },
            DEvent::Notify { id: c, code, .. } => {
                if c == 1023 && code == LVN_ITEMCHANGED {
                    // Fires for selection and check toggles: resync the
                    // checkbox copy, and refill the width edit only when the
                    // selected row moved.
                    for i in 0..NCOL {
                        self.wc.1[self.order[i] as usize] = d.lv_checked(1023, i as i32);
                    }
                    let sel = d.lv_sel(1023);
                    if sel >= 0 && sel != self.last_sel {
                        self.select(d, sel as usize);
                    } else if sel >= 0 { self.visibility_buttons(d, sel as usize); }
                }
                if c == 1031 && code == EN_CHANGE {
                    let sel = d.lv_sel(1023);
                    if sel >= 0 {
                        if let Ok(w) = d.txt(1031).parse::<u32>() {
                            self.wc.0[self.order[sel as usize] as usize] = w;
                        }
                    }
                }
            }
        }
        Act::None
    }
}
