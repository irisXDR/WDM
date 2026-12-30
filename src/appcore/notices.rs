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

//! Notices and countdowns, decided here and shown by the
//! shell: the power countdown (D150/D292), the "cancelled twice" offer
//! (D302) and the takeover notice (D305).

use super::{AppCore, Effect};
use crate::util;

/// What finished and triggered the power action.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerOrigin {
    Queue,
    Grabber,
    Download,
}

/// Countdown text for `action` (0 shut down, 1 restart, 2 stand by,
/// 3 hibernate).
pub fn power_text(origin: PowerOrigin, action: u8) -> String {
    let who = match origin {
        PowerOrigin::Queue => "Web Download Manager has finished queue processing. According to scheduler settings",
        PowerOrigin::Grabber => {
            "Web Download Manager has finished processing of grabber project. According to project scheduler settings"
        }
        PowerOrigin::Download => {
            "Web Download Manager has finished downloading a file. According to your settings for this download"
        }
    };
    let what = match action {
        1 => "your computer is restarting.",
        2 => "your computer is going to sleep mode.",
        3 => "your computer will hibernate.",
        _ => "your computer is shutting down.",
    };
    format!("{who} {what}")
}

impl AppCore {
    pub fn transfer_completion(&self, id: u64) -> super::TransferCompletion {
        self.transfer_completion
            .get(&id)
            .copied()
            .unwrap_or(super::TransferCompletion {
                show_dialog: self.settings.show_complete_dialog,
                ..Default::default()
            })
    }

    pub fn set_transfer_completion(&mut self, id: u64, options: super::TransferCompletion) {
        if self.item(id).is_some() {
            self.transfer_completion.insert(id, options);
        }
    }

    /// A "turn off computer when done" action: the shell counts down first
    /// (Cancel stops it).
    pub(crate) fn request_power(
        &mut self,
        origin: PowerOrigin,
        action: u8,
        force: bool,
        exit_after: bool,
    ) {
        self.emit(Effect::PowerCountdown {
            action,
            force,
            exit_after,
            text: power_text(origin, action),
        });
    }

    /// The countdown ran out (or "Shut down now" / "Now").
    pub fn power_now(&mut self, action: u8, force: bool) {
        match action {
            1 => self.platform.restart(force),
            2 => self.platform.suspend(false),
            3 => self.platform.suspend(true),
            _ => self.platform.shutdown(force),
        }
    }

    /// The add dialog of a browser-captured download was cancelled. The
    /// second cancel from one site offers the exception lists (D302):
    /// returns (site, address) when it should show.
    pub fn capture_cancelled(&mut self, url: &str) -> Option<(String, String)> {
        let norm = util::normalize_url(url);
        if !self.intercepted_dialogs.remove(&norm) || self.settings.notices.cancel_prompt_off {
            return None;
        }
        let host = util::host_of(url);
        if host.is_empty() {
            return None;
        }
        let n = self.capture_cancels.entry(host.clone()).or_insert(0);
        *n += 1;
        if *n < 2 {
            return None;
        }
        self.capture_cancels.remove(&host);
        Some((host, url.to_string()))
    }

    /// D302's OK: the ticked lists get the site and address.
    pub fn add_capture_exceptions(
        &mut self,
        site: Option<&str>,
        address: Option<&str>,
        never_ask: bool,
    ) {
        if let Some(s) = site.map(str::trim).filter(|s| !s.is_empty()) {
            if !self
                .settings
                .dont_take_over
                .iter()
                .any(|x| x.eq_ignore_ascii_case(s))
            {
                self.settings.dont_take_over.push(s.to_string());
            }
        }
        if let Some(a) = address.map(str::trim).filter(|a| !a.is_empty()) {
            if !self.settings.addr_exceptions.iter().any(|x| x == a) {
                self.settings.addr_exceptions.push(a.to_string());
            }
        }
        if never_ask {
            self.settings.notices.cancel_prompt_off = true;
        }
        self.save_state();
    }

    /// Is `url` on the address exception list (wildcards allowed)?
    pub(crate) fn capture_excluded(&self, url: &str) -> bool {
        let host = util::host_of(url);
        self.addr_excluded(url)
            || self.settings.dont_take_over.iter().any(|site| {
                let site = site.trim().trim_start_matches("*.").to_ascii_lowercase();
                !site.is_empty() && (host == site || host.ends_with(&format!(".{site}")))
            })
    }

    /// Is `url` on the address exception list (wildcards allowed)?
    pub fn addr_excluded(&self, url: &str) -> bool {
        let u = url.to_ascii_lowercase();
        self.settings.addr_exceptions.iter().any(|p| {
            let p = p.trim().to_ascii_lowercase();
            !p.is_empty()
                && (if p.contains('*') {
                    util::glob_match(&p, &u)
                } else {
                    u == p || u.starts_with(&p)
                })
        })
    }

    /// The browser extension couldn't hand a download over (D305).
    pub fn takeover_failed(&mut self, url: &str, reason: &str) {
        let reason = reason.trim();
        // Older extensions may send only the filename, with the scheme in the reason.
        if self.settings.notices.takeover_notice_off
            || url
                .trim_start()
                .get(..5)
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case("blob:"))
            || reason.eq_ignore_ascii_case(
                "The page built this file inside the browser (a blob: address), so only the browser can save it.",
            )
        {
            return;
        }
        let reason = if reason.is_empty() {
            "The browser kept the download."
        } else {
            reason
        };
        self.emit(Effect::TakeoverFailed(format!(
            "WDM could not take over the download of\n{url}\n\n{reason}\n\nYou can download it with WDM from the \
             browser's context menu (\"Download with WDM\") or by adding the address manually."
        )));
    }
}
