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

//! Rolling-window bandwidth quota ("Download limits").
//!
//! The user picks "no more than N MB every H hours"; every byte a worker
//! pulls counts against the current window. At the cap, `wait` stalls the
//! read loop in control-aware slices until the window rolls: downloads stay
//! "downloading" at 0 B/s and resume by themselves. The anchor and used
//! bytes persist through `Settings`.

use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crate::engine::RunErr;

struct Q {
    on: bool,
    /// Cap in bytes for one window.
    bytes: u64,
    /// Window length in seconds.
    window_secs: u64,
    /// Bytes counted in the current window.
    used: u64,
    /// Window anchor: unix epoch secs.
    window_start: u64,
}

fn now_secs() -> u64 {
    crate::util::now_ts()
}

/// Shared quota meter (`Engine::quota`); every read loop calls
/// `gate`/`record` per chunk.
pub struct Quota {
    inner: Mutex<Q>,
}

impl Quota {
    /// `window_start` == 0 (fresh config) anchors the first window at
    /// "now" while keeping any restored `used` count.
    pub fn new(on: bool, bytes: u64, window_secs: u64, used: u64, window_start: u64) -> Self {
        Quota {
            inner: Mutex::new(Q {
                on,
                bytes,
                window_secs: window_secs.max(60),
                used,
                window_start: if window_start == 0 {
                    now_secs()
                } else {
                    window_start
                },
            }),
        }
    }

    /// Roll the window if it expired; the only place `used` clears.
    fn roll(q: &mut Q) {
        let now = now_secs();
        if now >= q.window_start.saturating_add(q.window_secs) {
            // Skip whole elapsed windows so a long sleep doesn't anchor the
            // new window at the stale boundary.
            let elapsed = now - q.window_start;
            let steps = elapsed / q.window_secs;
            q.window_start += steps * q.window_secs;
            q.used = 0;
        }
    }

    /// A shared no-op meter: EngOpts built outside `Engine::start`
    /// (probes, the zip-preview fetcher) aren't quota traffic, so `wait`
    /// is a pass-through.
    pub fn disabled() -> Arc<Self> {
        Arc::new(Quota::new(false, 0, 60, 0, 0))
    }

    /// Reconfigure from the dialog. A changed cap or window length starts
    /// a fresh window; toggling on/off alone keeps the count (a pause in
    /// accounting, not an amnesty).
    pub fn configure(&self, on: bool, bytes: u64, window_secs: u64) {
        let mut q = self.inner.lock().unwrap();
        let window_secs = window_secs.max(60);
        if q.bytes != bytes || q.window_secs != window_secs {
            q.used = 0;
            q.window_start = now_secs();
        }
        q.on = on;
        q.bytes = bytes;
        q.window_secs = window_secs;
    }

    /// Byte credit for one chunk; rolls first so a straddling window
    /// doesn't charge stale bytes to the new one.
    pub fn record(&self, n: u64) {
        let mut q = self.inner.lock().unwrap();
        Self::roll(&mut q);
        q.used = q.used.saturating_add(n);
    }

    /// Is the cap currently hit? Cheap enough per read loop.
    pub fn exhausted(&self) -> bool {
        let mut q = self.inner.lock().unwrap();
        Self::roll(&mut q);
        q.on && q.bytes > 0 && q.used >= q.bytes
    }

    /// Stall in 1 s slices while the cap is hit. `check` is the caller's
    /// control guard, so pause/stop still take effect inside a long stall.
    pub fn wait(&self, mut check: impl FnMut() -> Result<(), RunErr>) -> Result<(), RunErr> {
        while self.exhausted() {
            check()?;
            thread::sleep(Duration::from_secs(1));
        }
        Ok(())
    }

    /// Seconds until the current window rolls (0 when quota off).
    pub fn remaining_secs(&self) -> u64 {
        let mut q = self.inner.lock().unwrap();
        Self::roll(&mut q);
        if !q.on {
            return 0;
        }
        q.window_start
            .saturating_add(q.window_secs)
            .saturating_sub(now_secs())
    }

    /// Persisted pair for `Settings`: (used bytes, window anchor).
    pub fn snapshot(&self) -> (u64, u64) {
        let mut q = self.inner.lock().unwrap();
        Self::roll(&mut q);
        (q.used, q.window_start)
    }

    /// (enabled, cap bytes, window secs, used bytes) for the dialog.
    pub fn state(&self) -> (bool, u64, u64, u64) {
        let mut q = self.inner.lock().unwrap();
        Self::roll(&mut q);
        (q.on, q.bytes, q.window_secs, q.used)
    }

    /// Manual reset: zero the count and re-anchor the window at now.
    pub fn reset(&self) {
        let mut q = self.inner.lock().unwrap();
        q.used = 0;
        q.window_start = now_secs();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exhausted_only_when_over_cap() {
        let q = Quota::new(true, 1000, 3600, 0, 0);
        assert!(!q.exhausted());
        q.record(600);
        assert!(!q.exhausted());
        q.record(500);
        assert!(q.exhausted());
    }

    #[test]
    fn off_never_exhausts() {
        let q = Quota::new(false, 10, 3600, 0, 0);
        q.record(1_000_000);
        assert!(!q.exhausted());
    }

    #[test]
    fn expired_window_rolls() {
        let q = Quota::new(true, 100, 3600, 0, 0);
        {
            // Fake an anchor three windows in the past.
            let mut g = q.inner.lock().unwrap();
            g.window_start = now_secs() - 3 * 3600 - 5;
            g.used = 100;
        }
        assert!(!q.exhausted()); // rolled → count cleared
        let (used, start) = q.snapshot();
        assert_eq!(used, 0);
        // Anchor advances in whole windows, landing in the current one.
        assert!(now_secs() - start < 3600);
    }

    #[test]
    fn configure_change_resets_window() {
        let q = Quota::new(true, 100, 3600, 0, 0);
        q.record(150);
        assert!(q.exhausted());
        // Same numbers toggled off+on keeps the count...
        q.configure(false, 100, 3600);
        q.configure(true, 100, 3600);
        assert!(q.exhausted());
        // ...but a different cap or window starts fresh.
        q.configure(true, 200, 3600);
        assert!(!q.exhausted());
    }

    #[test]
    fn wait_returns_when_check_fails() {
        let q = Quota::new(true, 1, 3600, 0, 0);
        q.record(5);
        let r = q.wait(|| Err(RunErr::Stopped));
        assert!(matches!(r, Err(RunErr::Stopped)));
    }
}
