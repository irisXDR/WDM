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

//! Small notices: power-action countdowns (D150, D292), the
//! capture-cancel offer (D302), the takeover notice (D305), the exit
//! notice (D352) and the one-field inputs (D341, D349). AppCore decides
//! when each shows; these only render and hand the answer back.

use std::time::{Duration, Instant};

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::AppCore;
use wdm::layouts;

pub const COUNTDOWN_WIRED: &[i32] = &[1263, 1211, 1170, 2];
pub const REBOOT_WIRED: &[i32] = &[1628, 1211, 1, 1627];
pub const CANCEL_WIRED: &[i32] = &[1651, 1652, 1668, 1653, 1669, 1654, 1, 2];
pub const TAKEOVER_WIRED: &[i32] = &[1671, 1654, 1];
pub const EXIT_WIRED: &[i32] = &[1752];
pub const TYPE_WIRED: &[i32] = &[1730, 1, 2];
pub const SITE_WIRED: &[i32] = &[1750, 1, 2];

pub const SHUTDOWN_SECS: u64 = 30;
pub const REBOOT_SECS: u64 = 15;

/// Caption and "now" button of D150 for a power action (0 shut down,
/// 1 restart, 2 sleep, 3 hibernate).
pub fn countdown_face(action: u8) -> (&'static str, &'static str) {
    match action {
        2 => ("Sleep mode", "Sleep now"),
        3 => ("Hibernate", "Hibernate now"),
        _ => ("Shut down", "Shut down now"),
    }
}

/// Open the countdown for an `Effect::PowerCountdown`.
pub fn open_power_countdown(
    sh: &mut crate::shell::ShellState,
    core: &mut AppCore,
    action: u8,
    force: bool,
    exit_after: bool,
    text: String,
) {
    let c = PowerCountdown::new(action, force, exit_after, text);
    if action == 1 {
        sh.dlgs.open(
            &layouts::D292,
            "Rebooting computer",
            false,
            Box::new(c),
            core,
        );
    } else {
        let (cap, _) = countdown_face(action);
        sh.dlgs.open(&layouts::D150, cap, false, Box::new(c), core);
    }
}

/// D150 / D292: counts down, then performs the power action. Cancel keeps
/// the computer on.
pub struct PowerCountdown {
    action: u8,
    force: bool,
    exit_after: bool,
    text: String,
    secs: u64,
    start: Option<Instant>,
    shown_left: u64,
}

impl PowerCountdown {
    pub fn new(action: u8, force: bool, exit_after: bool, text: String) -> Self {
        let secs = if action == 1 {
            REBOOT_SECS
        } else {
            SHUTDOWN_SECS
        };
        PowerCountdown {
            action,
            force,
            exit_after,
            text,
            secs,
            start: None,
            shown_left: u64::MAX,
        }
    }

    /// Shorter countdown (tests).
    pub fn with_secs(mut self, secs: u64) -> Self {
        self.secs = secs;
        self
    }

    fn reboot(&self) -> bool {
        self.action == 1
    }

    /// Save first: the power action may end this process.
    fn fire(&self, core: &mut AppCore) -> Act {
        if self.exit_after {
            core.exit();
        } else {
            core.save_state();
        }
        core.power_now(self.action, self.force);
        Act::Close
    }

    fn cancel(&self, core: &mut AppCore) -> Act {
        if self.exit_after {
            core.exit();
        }
        Act::Close
    }

    fn show_left(&mut self, d: &mut DlgCtx, left: u64) {
        if left == self.shown_left {
            return;
        }
        self.shown_left = left;
        let done = (self.secs - left.min(self.secs)) as i32;
        d.pb_set(1211, done);
        if self.reboot() {
            d.set_txt(1628, &format!("Rebooting in {left} seconds"));
        }
    }
}

impl DialogLogic for PowerCountdown {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.pb_range(1211, 0, self.secs.max(1) as i32);
        if !self.reboot() {
            d.set_txt(1263, &self.text);
            d.set_txt(1170, countdown_face(self.action).1);
        }
        self.show_left(d, self.secs);
    }

    fn event(&mut self, _d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match (self.reboot(), id) {
                (false, 1170) | (true, 1) => return self.fire(core),
                (false, 2) | (true, 1627) | (true, 2) => return self.cancel(core),
                _ => {}
            }
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        let start = *self.start.get_or_insert_with(Instant::now);
        let gone = start.elapsed();
        if gone >= Duration::from_secs(self.secs) {
            return self.fire(core);
        }
        let left = self.secs - gone.as_secs();
        self.show_left(d, left);
        Act::None
    }
}

/// D302 "Cancelling an automatically started download": the second cancel
/// of a captured download offers the exception lists.
pub struct CaptureCancel {
    site: String,
    address: String,
}

impl CaptureCancel {
    pub fn new(site: String, address: String) -> Self {
        CaptureCancel { site, address }
    }
}

impl DialogLogic for CaptureCancel {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1668, &self.site);
        d.set_txt(1669, &self.address);
        d.set_chk(1652, false);
        d.set_chk(1653, true);
        d.set_chk(1654, false);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1 => {
                    let site = d.chk(1652).then_some(self.site.as_str());
                    let addr = d.chk(1653).then_some(self.address.as_str());
                    core.add_capture_exceptions(site, addr, d.chk(1654));
                    return Act::Close;
                }
                2 => {
                    if d.chk(1654) {
                        core.add_capture_exceptions(None, None, true);
                    }
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}

/// D305 "WDM could not take over the download".
pub struct TakeoverNotice {
    text: String,
}

impl TakeoverNotice {
    pub fn new(text: String) -> Self {
        TakeoverNotice { text }
    }
}

impl DialogLogic for TakeoverNotice {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(1671, &self.text);
        d.set_chk(1654, false);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id: 1 | 2, .. } = ev {
            if d.chk(1654) {
                core.settings.notices.takeover_notice_off = true;
                core.save_state();
            }
            return Act::Close;
        }
        Act::None
    }
}

/// D352 "Exit WDM": showed while the core saves and exits.
#[derive(Default)]
pub struct ExitDlg {
    ticks: u32,
}

impl DialogLogic for ExitDlg {
    fn init(&mut self, _d: &mut DlgCtx, _core: &mut AppCore) {}

    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, _ev: DEvent) -> Act {
        // No buttons; Esc and the X don't stop an exit.
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, _d: &mut DlgCtx, core: &mut AppCore) -> Act {
        self.ticks += 1;
        // Rendered once before the save, so it is on screen while the
        // save runs.
        if self.ticks == 2 {
            core.exit();
        }
        Act::None
    }
}

/// D341 / D349: one edit field, OK hands the text over.
pub struct Input {
    edit: i32,
    on_ok: Box<dyn Fn(&mut AppCore, String)>,
}

impl Input {
    pub fn new(edit: i32, on_ok: impl Fn(&mut AppCore, String) + 'static) -> Self {
        Input {
            edit,
            on_ok: Box::new(on_ok),
        }
    }

    /// D341 "Add file type".
    pub fn file_type(on_ok: impl Fn(&mut AppCore, String) + 'static) -> Self {
        Self::new(1730, on_ok)
    }

    /// D349 "Enter site name".
    pub fn site(on_ok: impl Fn(&mut AppCore, String) + 'static) -> Self {
        Self::new(1750, on_ok)
    }
}

impl DialogLogic for Input {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(self.edit, "");
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                (self.on_ok)(core, d.txt(self.edit));
                Act::Close
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}
