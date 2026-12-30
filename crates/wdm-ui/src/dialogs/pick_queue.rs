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

//! Queue picker (D345).
//! `on_pick(app, qid, start_processing)` runs on OK; "Don't ask me again"
//! clears `queue_panel_later`; "+" creates a queue on the spot (D310).

use std::cell::RefCell;
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::layouts;

use super::prompt::Prompt;

pub const TEMPLATE: u32 = 345;
pub const WIRED: &[i32] = &[1443, 1736, 1737, 1740, 1];

pub struct PickQueue {
    /// Queue ids in combo order; rebuilt when "+" appends one.
    ids: Vec<u64>,
    /// Set by the "+" prompt's on_ok to refill and select the new queue.
    created: Rc<RefCell<Option<u64>>>,
    on_pick: Rc<dyn Fn(&mut AppCore, u64, bool)>,
}

impl PickQueue {
    pub fn new(on_pick: impl Fn(&mut AppCore, u64, bool) + 'static) -> Self {
        PickQueue {
            ids: vec![],
            created: Rc::new(RefCell::new(None)),
            on_pick: Rc::new(on_pick),
        }
    }

    /// Combo = queue names in `core.queues` order, parallel id list,
    /// `sel` preselected.
    fn refill(&mut self, d: &mut DlgCtx, core: &AppCore, sel: Option<u64>) {
        d.combo_clear(1443);
        self.ids.clear();
        let mut at = 0i32;
        for (i, q) in core.queues.iter().enumerate() {
            d.combo_add(1443, &q.name);
            self.ids.push(q.id);
            if Some(q.id) == sel {
                at = i as i32;
            }
        }
        d.combo_sel(1443, at);
    }
}

impl DialogLogic for PickQueue {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        self.refill(d, core, Some(core.settings.download_later_queue));
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1740 => {
                    // "+" → new queue, added to the combo + selected
                    let created = self.created.clone();
                    return Act::Open {
                        tpl: &layouts::D310,
                        title: "Enter queue name".into(),
                        modal: false,
                        logic: Box::new(Prompt::new(
                            "Queue name",
                            "Additional download queue",
                            move |app, name| {
                                *created.borrow_mut() = app.create_queue(&name);
                            },
                        )),
                    };
                }
                2 => return Act::Close,
                1 => {
                    let i = d.combo_cur(1443) as usize;
                    let qid = self.ids.get(i).copied().unwrap_or(1);
                    {
                        core.settings.download_later_queue = qid;
                        if d.chk(1737) {
                            core.settings.queue_panel_later = false;
                        }
                    }
                    core.save_state();
                    let start = d.chk(1736);
                    (self.on_pick)(core, qid, start);
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, _core: &mut AppCore) -> Act {
        // The "+" prompt ran its on_ok on the child dialog's ctx: pick
        // the created id up here and reselect it.
        let nid = self.created.borrow_mut().take();
        if let Some(nid) = nid {
            self.refill(d, _core, Some(nid));
        }
        Act::None
    }
}
