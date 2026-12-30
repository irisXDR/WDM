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

//! Generic single-input prompt (D310): label/default injected by the
//! caller; OK hands the edit text to `on_ok`. Used by pick_queue's "+"
//! button ("Enter queue name").

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 310;
pub const WIRED: &[i32] = &[1686, 1660, 1, 2];

pub struct Prompt {
    label: String,
    default: String,
    on_ok: std::rc::Rc<dyn Fn(&mut AppCore, String)>,
}

impl Prompt {
    /// The dialog's caption is set by the caller (registry `Act::Open`
    /// title), so no owner handle is needed.
    pub fn new(label: &str, default: &str, on_ok: impl Fn(&mut AppCore, String) + 'static) -> Self {
        Prompt {
            label: label.to_string(),
            default: default.to_string(),
            on_ok: std::rc::Rc::new(on_ok),
        }
    }
}

impl DialogLogic for Prompt {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1686, &self.label);
        d.set_txt(1660, &self.default);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            if id == 1 {
                (self.on_ok)(core, d.txt(1660));
                return Act::Close;
            } else if id == 2 {
                return Act::Close;
            }
        }
        Act::None
    }
}
