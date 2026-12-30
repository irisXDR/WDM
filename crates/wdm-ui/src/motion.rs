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

//! Paint-only desktop transitions. No input or layout depends on these values.
use eframe::egui::{Context, Id};

pub(crate) const FAST: f32 = 0.120;
pub(crate) const CHECK: f32 = 0.180;
pub(crate) const TAB: f32 = 0.200;
const REDUCED: &str = "wdm-reduced-motion";

pub(crate) fn sync(ctx: &Context, user_reduced: bool) {
    // Refresh on normal frames, without keeping the event loop awake to poll.
    let now = ctx.input(|i| i.time);
    let id = Id::unique("wdm-system-motion");
    let system = match ctx.data(|d| d.get_temp::<(f64, bool)>(id)) {
        Some((last, value)) if now - last < 1.0 => value,
        _ => {
            let value = wdm::platform::sys::system_reduces_motion();
            ctx.data_mut(|d| d.insert_temp(id, (now, value)));
            value
        }
    };
    let value = user_reduced || system;
    if reduced(ctx) != value {
        ctx.data_mut(|d| d.insert_temp(Id::unique(REDUCED), value));
        ctx.request_repaint();
    }
}

pub(crate) fn reduced(ctx: &Context) -> bool {
    ctx.data(|d| d.get_temp::<bool>(Id::unique(REDUCED))).unwrap_or(false)
}

#[cfg(test)]
pub(crate) fn force_reduced(ctx: &Context, value: bool) {
    ctx.data_mut(|d| d.insert_temp(Id::unique(REDUCED), value));
}

pub(crate) fn ease_out(t: f32) -> f32 {
    1.0 - (1.0 - t).powi(4)
}

/// A one-shot cue attached to a dialog control, dropped with that dialog.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Cue {
    last: Option<i32>,
    started: Option<f64>,
}

impl Cue {
    fn phase(&mut self, now: f64, value: i32, enabled: bool, duration: f32) -> f32 {
        if !enabled {
            self.started = None;
        } else if self.last.is_some_and(|last| last != value) {
            self.started = Some(now);
        }
        self.last = Some(value);
        let Some(started) = self.started else { return 1.0; };
        let t = ((now - started) as f32 / duration).clamp(0.0, 1.0);
        if t >= 1.0 { self.started = None; }
        t
    }

    pub(crate) fn paint_phase(
        &mut self,
        ctx: &Context,
        value: i32,
        enabled: bool,
        duration: f32,
    ) -> f32 {
        let t = self.phase(ctx.input(|i| i.time), value, enabled && !reduced(ctx), duration);
        if t < 1.0 { ctx.request_repaint(); }
        ease_out(t)
    }
}

#[cfg(test)]
mod tests {
    use super::{Cue, CHECK, TAB};

    #[test]
    fn cue_only_runs_for_changes_and_settles() {
        let mut cue = Cue::default();
        assert_eq!(cue.phase(1.0, 0, true, TAB), 1.0);
        assert_eq!(cue.phase(2.0, 1, true, TAB), 0.0);
        let mid = cue.phase(2.08, 1, true, TAB);
        assert!(mid > 0.0 && mid < 1.0, "mid-cue phase {mid}");
        assert_eq!(cue.phase(2.3, 1, true, TAB), 1.0);
        assert!(cue.started.is_none());
    }

    #[test]
    fn reduced_motion_cancels_without_replaying_a_change() {
        let mut cue = Cue::default();
        assert_eq!(cue.phase(1.0, 0, true, CHECK), 1.0);
        assert_eq!(cue.phase(2.0, 1, true, CHECK), 0.0);
        assert_eq!(cue.phase(2.03, 1, false, CHECK), 1.0);
        assert_eq!(cue.phase(2.10, 1, true, CHECK), 1.0);
    }
}
