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

//! `wdm::platform`: every OS service the application needs behind one
//! portable API, so the same `appcore` runs on Windows, macOS and Linux.
//! The Windows arms port or delegate to the Win32 shell's implementations
//! so behavior can't drift.
//!
//! * `ipc`: native-messaging channel and app IPC
//! * `nm`: browser manifest registration and checkbox sync
//! * `sys`: time zone, disk space, quarantine, open/reveal, sound, power
//!   actions, virus-scan spawn
//! * `proxy`: scutil/gsettings/env system-proxy discovery
//! * `autostart`: LaunchAgent / XDG autostart / Run key
//! * `theme`: XDG desktop-portal dark/light preference tracking

#[cfg(windows)]
pub mod caption;
pub mod autostart;
#[cfg(windows)]
mod dialup;
#[cfg(windows)]
pub mod divert;
pub mod ipc;
pub mod nm;
pub mod proxy;
#[cfg(unix)]
pub mod redir;
pub mod sys;
#[cfg(all(unix, not(target_os = "macos")))]
pub mod theme;
#[cfg(windows)]
mod wake;
#[cfg(windows)]
pub mod win32;

/// The production `appcore::Platform`: every call delegates to
/// `platform::sys`. Stateless and cheap to construct.
pub struct SystemPlatform;

impl crate::appcore::Platform for SystemPlatform {
    fn local_offset_secs(&self, ts: u64) -> i64 {
        sys::local_offset_secs(ts)
    }
    fn play_sound(&self, wav_path: &str) {
        let _ = sys::play_sound(wav_path);
    }
    fn open_path(&self, p: &std::path::Path) {
        sys::open_path(p);
    }
    fn open_folder(&self, p: &std::path::Path) {
        sys::open_folder(p);
    }
    fn open_with(&self, p: &std::path::Path) {
        sys::open_with(p);
    }
    fn open_url(&self, url: &str) {
        sys::open_url(url);
    }
    #[cfg(windows)]
    fn launch_update(&self, installer: &std::path::Path) -> std::io::Result<std::process::Child> {
        let program = sys::windows_system_program("msiexec.exe").map_err(std::io::Error::other)?;
        std::process::Command::new(program)
            .arg("/i")
            .arg(installer)
            .arg("/norestart")
            .spawn()
    }
    fn shutdown(&self, force: bool) {
        sys::shutdown(force);
    }
    fn restart(&self, force: bool) {
        sys::restart(force);
    }
    fn suspend(&self, hibernate: bool) {
        sys::suspend(hibernate);
    }
    #[cfg(windows)]
    fn supports_wake_alarm(&self) -> bool {
        true
    }
    #[cfg(windows)]
    fn arm_wake_alarm(&self, at: u64) -> std::io::Result<Box<dyn crate::appcore::WakeAlarm>> {
        wake::arm(at, true).map(|alarm| Box::new(alarm) as _)
    }
    #[cfg(windows)]
    fn supports_dialup(&self) -> bool {
        true
    }
    #[cfg(windows)]
    fn dialup_entries(&self) -> Result<Vec<String>, String> {
        dialup::entries()
    }
    #[cfg(windows)]
    fn dial(&self, entry: &str) -> Result<Box<dyn crate::appcore::DialAttempt>, String> {
        dialup::connect(entry).map(|attempt| Box::new(attempt) as _)
    }
    #[cfg(windows)]
    fn disconnect_entry(&self, entry: &str) {
        let _ = dialup::disconnect(Some(entry));
    }
    fn hang_up(&self) {
        sys::hang_up();
    }
    fn spawn_scan(
        &self,
        cmd: &str,
        args: &str,
        file: &std::path::Path,
        done: Box<dyn FnOnce(String) + Send>,
    ) {
        sys::spawn_scan(cmd, args, file, done);
    }
    fn notify(&self, title: &str, body: &str) -> bool {
        sys::notify(title, body)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::appcore::Platform;

    /// Harmless smoke pass over every trait method: each must return
    /// without panicking and must NOT actually shut down, suspend or spawn
    /// anything real (empty or missing inputs no-op by design).
    #[test]
    fn system_platform_smoke() {
        let p = SystemPlatform;
        // offset is a pure query: any sane value is fine
        let _ = p.local_offset_secs(1_700_000_000);
        // missing wav: silent false, no spawn
        p.play_sound("");
        p.play_sound("/nonexistent/ding.wav");
        // open_* guard on nonexistent paths and empty urls: no spawn
        let missing = std::path::Path::new("/nonexistent/wdm-nope.bin");
        p.open_path(missing);
        p.open_folder(missing);
        p.open_url("");
        // Power actions are deliberately NOT exercised.
        // Scanner spawn failure surfaces via `done`.
        let (tx, rx) = std::sync::mpsc::channel();
        p.spawn_scan(
            "/nonexistent/wdm-scanner-xyz",
            "%1",
            missing,
            Box::new(move |s| {
                let _ = tx.send(s);
            }),
        );
        let status = rx.recv_timeout(std::time::Duration::from_secs(10)).unwrap();
        assert!(
            status.starts_with("Cannot start virus scanner"),
            "{}",
            status
        );
    }
}
