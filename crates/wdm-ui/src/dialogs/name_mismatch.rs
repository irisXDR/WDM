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

//! File name mismatch (D391): shows current vs server name. Yes applies
//! the rename through `AppCore::name_mismatch_answer` (which owns the
//! on-disk rename/rename_to and recategorize), No just marks it prompted.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

pub const TEMPLATE: u32 = 391;
pub const WIRED: &[i32] = &[1716, 1163, 1202];

pub struct NameMismatch {
    id: u64,
    server: String,
    msg: String,
}

impl NameMismatch {
    pub fn new(id: u64, current: &str, server: &str) -> Self {
        NameMismatch {
            id,
            server: server.to_string(),
            msg: format!(
                "The name to save the file was \"{}\", but the server sent the following name \"{}\". Would you like to save the file with the file name that was received from the server?",
                current, server
            ),
        }
    }
}

impl DialogLogic for NameMismatch {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1716, &self.msg);
    }

    fn event(&mut self, _d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id: c, .. } = ev {
            match c {
                1163 => {
                    core.name_mismatch_answer(self.id, &self.server, true);
                    return Act::Close;
                }
                1202 | 2 => {
                    // No or dismissed: keep the current name, don't ask again
                    core.name_mismatch_answer(self.id, &self.server, false);
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}

/// A Yes/No question using D391. `on_answer` gets true for Yes,
/// false for No or a dismissed window.
pub struct Question {
    text: String,
    on_answer: Option<Box<dyn FnOnce(&mut AppCore, bool)>>,
}

impl Question {
    pub fn new(
        text: impl Into<String>,
        on_answer: impl FnOnce(&mut AppCore, bool) + 'static,
    ) -> Self {
        Question {
            text: text.into(),
            on_answer: Some(Box::new(on_answer)),
        }
    }

    fn answer(&mut self, core: &mut AppCore, yes: bool) -> Act {
        if let Some(f) = self.on_answer.take() {
            f(core, yes);
        }
        Act::Close
    }
}

impl DialogLogic for Question {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1716, &self.text);
    }

    fn event(&mut self, _d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1163, .. } => self.answer(core, true),
            DEvent::Cmd { id: 1202 | 2, .. } => self.answer(core, false),
            _ => Act::None,
        }
    }
}
