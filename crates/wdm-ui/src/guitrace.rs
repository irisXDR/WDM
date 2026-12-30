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

//! GUI freeze forensics: checkpoint tracing + a hang watchdog.
//!
//! Active only when `%APPDATA%\WDM\trace.on` exists (or WDM_GUI_TRACE is
//! set) — otherwise every checkpoint is a single atomic load and a branch.
//! Writes `%APPDATA%\WDM\gui-trace.log`. The watchdog thread notices the
//! GUI thread going silent and dumps the recent checkpoint ring, so even a
//! total freeze leaves evidence of exactly where it stopped.

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::Instant;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static HEARTBEAT_MS: AtomicU64 = AtomicU64::new(0);

struct Trace {
    file: Option<std::fs::File>,
    ring: std::collections::VecDeque<String>,
}

static TRACE: Mutex<Option<Trace>> = Mutex::new(None);

fn mono_ms() -> u64 {
    static T0: OnceLock<Instant> = OnceLock::new();
    T0.get_or_init(Instant::now).elapsed().as_millis() as u64
}

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

/// Call once at startup. Active when the toggle file exists or the env var
/// is set; spawns the watchdog thread.
pub fn init() {
    let data = std::env::var_os("WDM_DATA_DIR")
        .map(std::path::PathBuf::from)
        .or_else(|| {
            std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("WDM"))
        });
    let Some(data) = data else { return };
    let toggle = data.join("trace.on");
    let on = toggle.exists() || std::env::var_os("WDM_GUI_TRACE").is_some();
    if !on {
        return;
    }
    let log = data.join("gui-trace.log");
    let file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&log)
        .ok();
    {
        let mut g = TRACE.lock().unwrap();
        *g = Some(Trace {
            file,
            ring: std::collections::VecDeque::with_capacity(48),
        });
    }
    ACTIVE.store(true, Ordering::Relaxed);
    heartbeat();
    cp("=== trace session start ===");

    std::thread::Builder::new()
        .name("gui-hang-watchdog".into())
        .spawn(watchdog)
        .ok();
}

fn watchdog() {
    let mut reported = false;
    let mut last_reported_age = 0u64;
    loop {
        std::thread::sleep(std::time::Duration::from_secs(1));
        if !active() {
            return;
        }
        let hb = HEARTBEAT_MS.load(Ordering::Relaxed);
        let age = mono_ms().saturating_sub(hb);
        if age > 2500 {
            if !reported {
                reported = true;
                write_line(&format!(
                    "!!! GUI STALLED - no frame for {age}ms - recent checkpoints below"
                ));
                dump_ring();
            } else if age.saturating_sub(last_reported_age) >= 5000 {
                write_line(&format!("!!! still stalled ({age}ms)"));
            }
            last_reported_age = age;
        } else if reported {
            reported = false;
            write_line(&format!("+++ gui recovered after stall, heartbeat age {age}ms"));
        }
    }
}

fn dump_ring() {
    match TRACE.try_lock() {
        Ok(g) => {
            if let Some(t) = g.as_ref() {
                let lines: Vec<String> = t.ring.iter().cloned().collect();
                drop(g);
                for line in lines {
                    write_line(&format!("  ring| {line}"));
                }
            } else {
                write_line("  ring| <trace state missing>");
            }
        }
        Err(_) => write_line("  ring| <trace mutex HELD - hang may be inside cp()>"),
    }
}

fn write_line(s: &str) {
    if let Ok(mut g) = TRACE.try_lock() {
        if let Some(t) = g.as_mut() {
            if let Some(f) = t.file.as_mut() {
                use std::io::Write;
                let _ = writeln!(f, "{s}");
                let _ = f.flush();
            }
        }
    }
}

/// One checkpoint. Cheap no-op when tracing is off.
pub fn cp(tag: &str) {
    if !active() {
        return;
    }
    let line = format!("+{:>9}ms [t{:>3}] {tag}", mono_ms(), thread_id());
    if let Ok(mut g) = TRACE.lock() {
        if let Some(t) = g.as_mut() {
            if let Some(f) = t.file.as_mut() {
                use std::io::Write;
                let _ = writeln!(f, "{line}");
                let _ = f.flush();
            }
            if t.ring.len() >= 48 {
                t.ring.pop_front();
            }
            t.ring.push_back(line);
        }
    }
}

fn thread_id() -> u64 {
    use std::collections::hash_map::DefaultHasher;
    use std::hash::{Hash, Hasher};
    let mut h = DefaultHasher::new();
    std::thread::current().id().hash(&mut h);
    h.finish() % 1000
}

/// Frame heartbeat — called once per GUI frame.
pub fn heartbeat() {
    HEARTBEAT_MS.store(mono_ms(), Ordering::Relaxed);
}
