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

//! About (D100): version text, licensing chrome hidden, OK/Cancel
//! close. The donate links open their URLs through the injected opener
//! (inert in tests: dialog logic makes no platform calls).

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;

const KOFI: &str = "https://ko-fi.com/irisxdr";
const SPONSORS: &str = "https://github.com/sponsors/irisXDR";

pub const TEMPLATE: u32 = 100;
pub const WIRED: &[i32] = &[1180, 1262, 1181, 1818, 1161, 1185, 1290, 1187, 1189, 1079];

pub struct About {
    /// URL opener injected by the host (sys::open_url in the dev entry,
    /// a no-op in tests).
    pub open_url: fn(&str),
}

impl Default for About {
    fn default() -> Self {
        About { open_url: |_| {} }
    }
}

impl DialogLogic for About {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1180, "WDM - Web Download Manager");
        d.set_txt(1262, &format!("Version: {}", env!("CARGO_PKG_VERSION")));
        d.set_txt(1181, "Free and open-source software");
        d.set_txt(1818, "egui · built in Rust");
        // Hide unused licensing controls from the template.
        for id in [1161, 1185] {
            d.show(id, false);
        }
        // WDM's own #APP artwork in the header.
        d.show(1290, true);
    }

    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id, .. } if id == 1079 || id == 2 => Act::Close,
            DEvent::Notify { id: 1187, code, .. } if code == -2 || code == -3 => {
                (self.open_url)(KOFI);
                Act::None
            }
            DEvent::Notify { id: 1189, code, .. } if code == -2 || code == -3 => {
                (self.open_url)(SPONSORS);
                Act::None
            }
            _ => Act::None,
        }
    }
}
