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

//! Find file (D506): five scope checkboxes restore the last options; OK
//! runs `find_first` on the current view. The shell shares the needle and
//! options cells so F3 (FindNext) continues from what this dialog stored.
//! A miss emits the "Search complete." tip.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{AppCore, Effect, FindOpts, Sel};

pub const TEMPLATE: u32 = 506;
pub const WIRED: &[i32] = &[1808, 1861, 1858, 1859, 1811, 1812, 1673, 2];

pub struct Find {
    needle: Rc<RefCell<String>>,
    opts: Rc<Cell<FindOpts>>,
    sel: Sel,
}

impl Find {
    pub fn new(needle: Rc<RefCell<String>>, opts: Rc<Cell<FindOpts>>, sel: Sel) -> Self {
        Find { needle, opts, sel }
    }
}

impl DialogLogic for Find {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1808, &self.needle.borrow());
        let o = self.opts.get();
        d.set_chk(1861, o.name);
        d.set_chk(1858, o.desc);
        d.set_chk(1859, o.site);
        d.set_chk(1811, o.case);
        d.set_chk(1812, o.whole);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1673 => {
                    let needle = d.txt(1808);
                    let opts = FindOpts {
                        name: d.chk(1861),
                        desc: d.chk(1858),
                        site: d.chk(1859),
                        case: d.chk(1811),
                        whole: d.chk(1812),
                    };
                    // Store before searching: FindNext continues from
                    // these even when this run finds nothing.
                    *self.needle.borrow_mut() = needle.clone();
                    self.opts.set(opts);
                    match core.find_first(self.sel, &needle, &opts) {
                        Some(hit) => core.emit(Effect::SelectRow(hit)),
                        None => core.emit(Effect::Tip(
                            "Search complete. No more matching downloads.".into(),
                        )),
                    }
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
