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

//! Types shared by AppCore, desktop shells and platform services.

use std::path::{Path, PathBuf};

use crate::engine::AuthReq;
use crate::model::{DownloadItem, Queue, Settings};

// ---------------------------------------------------------------- Effect

/// A request for the desktop shell to display UI or update its state.
#[derive(Clone, Debug)]
pub enum Effect {
    /// A "turn off computer when done" action: count down first (D150,
    /// D292 for a restart); Cancel stops it. `exit_after` also exits WDM
    /// after the action or on Cancel.
    PowerCountdown {
        action: u8,
        force: bool,
        exit_after: bool,
        text: String,
    },
    UpdateAvailable {
        version: String,
        signed_installer: bool,
    },
    UpdateReady(String),
    /// The extension couldn't hand a download over (D305).
    TakeoverFailed(String),
    /// `refresh_list()`: list membership or content changed; rebuild rows.
    ListChanged,
    /// `refresh_row(id)`: one row's data changed.
    RowChanged(u64),
    /// `refresh_tree()`: the category/queue tree changed.
    TreeChanged,
    /// `update_status_bar()`: totals or scheduler status changed.
    StatusChanged,
    /// `select_row(id)`: select a row and scroll it into view.
    SelectRow(u64),
    /// `show_window()`: surface or restore the main window.
    ShowWindow,
    /// Stop the UI event loop: final save done, engine stopped.
    Exit,
    /// `tray_notify(title, text)`, after the ~700 ms burst coalescing in
    /// tick.
    Notify {
        title: String,
        text: String,
    },
    /// `dlg::tip(text)`: a one-line alert or toast.
    Tip(String),
    /// `dlg::add_url(NewDownload)`: the add-download dialog.
    ShowAddDialog(NewDownload),
    /// Grab-list review UI (extension/tray batch offers).
    ShowGrabList {
        urls: Vec<String>,
        descriptions: std::collections::HashMap<String, String>,
        referer: Option<String>,
        page: Option<String>,
        meta: AddMeta,
    },
    /// `dlg::transfer(id)`: the per-item progress dialog.
    ShowProgress(u64),
    /// `dlg::dup_link(add, exist_id)`: D298 duplicate-link choice.
    DupPrompt {
        add: DupAdd,
        exist_id: u64,
    },
    /// `dlg::name_mismatch(id, current, server)`: server-sent-name prompt.
    NameMismatch {
        id: u64,
        current: String,
        server: String,
    },
    /// `dlg::download_complete(_opt)(id, path, force)`; `force` is the
    /// forced-complete dialog from a dup-reuse path.
    DownloadComplete {
        id: u64,
        path: PathBuf,
        force: bool,
    },
    /// `dlg::auth_dlg(id, req, retry)`: D279 credentials prompt.
    AuthPrompt {
        id: u64,
        req: AuthReq,
        retry: bool,
    },
    /// A resume the server can't continue: the Yes/No "download from the
    /// beginning?" box; answer with `AppCore::restart_answer`.
    RestartPrompt {
        id: u64,
        text: String,
    },
    /// A finished `.m3u` lists mp3 links: the "add these mp3 files?"
    /// question; answer with `AppCore::m3u_answer`.
    M3uPrompt {
        id: u64,
        text: String,
        urls: Vec<String>,
    },
    /// `dlg::confirm_del(del_files)`: D338 delete-confirm.
    ConfirmDel {
        del_files: bool,
    },
    /// `dlg::scheduler_q(tab, want_q)`: open the Scheduler on a tab (1 =
    /// Files) with `queue` preselected. Batch adds fire it for the "Queue
    /// panel on closing batch dialogs" option; grab/clip adds land on the
    /// download-later queue's Files page.
    SchedulerQueue {
        tab: usize,
        queue: Option<u64>,
    },
}

// ---------------------------------------------------------------- Platform

/// Owns a platform wake request until it is dropped.
pub trait WakeAlarm: Send {}

pub trait DialAttempt: Send {
    fn poll(&mut self) -> Option<Result<(), String>>;
}

/// OS services used by AppCore.
pub trait Platform: Send {
    /// UTC offset (DST included) at instant `ts`, seconds east of UTC.
    /// Schedules compare wall-clock local time derived with this offset.
    fn local_offset_secs(&self, ts: u64) -> i64;
    /// `win::play_sound`; "" = silent.
    fn play_sound(&self, wav_path: &str);
    /// `win::open_path` / `open_folder` / `open_url`.
    fn open_path(&self, p: &Path);
    fn open_folder(&self, p: &Path);
    fn open_url(&self, url: &str);
    fn launch_update(&self, _installer: &Path) -> std::io::Result<std::process::Child> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    /// D286's "Open with...": `rundll32 shell32.dll,OpenAs_RunDLL` on
    /// Windows via `platform::sys::open_with`. The portable fallback
    /// reveals the file's folder.
    fn open_with(&self, p: &Path) {
        self.open_folder(p);
    }
    /// `shutdown /s /t 30 (+/f)`, reachable only behind
    /// `shutdown_when_done`; `force` adds `/f`.
    fn shutdown(&self, force: bool);
    /// OS restart, the queue "Restart" power action. Platforms without one
    /// do nothing rather than power off.
    fn restart(&self, _force: bool) {}
    /// OS suspend/hibernate (queue drain option on some platforms).
    fn suspend(&self, hibernate: bool);
    fn supports_wake_alarm(&self) -> bool {
        false
    }
    /// Dropping the alarm cancels its wake request.
    fn arm_wake_alarm(&self, _at: u64) -> std::io::Result<Box<dyn WakeAlarm>> {
        Err(std::io::ErrorKind::Unsupported.into())
    }
    fn supports_dialup(&self) -> bool {
        false
    }
    fn dialup_entries(&self) -> Result<Vec<String>, String> {
        Ok(Vec::new())
    }
    fn dial(&self, _entry: &str) -> Result<Box<dyn DialAttempt>, String> {
        Err("Dial-up and VPN profiles are unavailable on this platform.".into())
    }
    fn disconnect_entry(&self, _entry: &str) {}
    /// `rasdial /disconnect`: dial-up hang-up on queue drain.
    fn hang_up(&self);
    /// Virus-scan a finished file; `done` receives the status text, which
    /// lands back on the item via the engine event channel.
    fn spawn_scan(&self, cmd: &str, args: &str, file: &Path, done: Box<dyn FnOnce(String) + Send>);
    /// OS toast (Win32's tray balloon). `false` = no notification service,
    /// so the UI falls back to its own notice window rather than dropping
    /// the message (NullPlatform takes this).
    fn notify(&self, _title: &str, _body: &str) -> bool {
        false
    }
}

/// No-op platform for tests and headless callers.
pub struct NullPlatform;

impl Platform for NullPlatform {
    fn local_offset_secs(&self, _ts: u64) -> i64 {
        0
    }
    fn play_sound(&self, _wav_path: &str) {}
    fn open_path(&self, _p: &Path) {}
    fn open_folder(&self, _p: &Path) {}
    fn open_url(&self, _url: &str) {}
    fn shutdown(&self, _force: bool) {}
    fn suspend(&self, _hibernate: bool) {}
    fn hang_up(&self) {}
    fn spawn_scan(
        &self,
        _cmd: &str,
        _args: &str,
        _file: &Path,
        _done: Box<dyn FnOnce(String) + Send>,
    ) {
    }
}

// ---------------------------------------------------------------- Persist

/// The JSON stores written through `store::save_*`.
pub trait Persist: Send {
    fn save_downloads(&self, items: &[DownloadItem]) -> Result<(), String>;
    fn save_queues(&self, qs: &[Queue]) -> Result<(), String>;
    fn save_settings(&self, st: &Settings) -> Result<(), String>;
    fn load_media_catalog(&self) -> Option<super::MediaCatalogCache> {
        None
    }
    fn save_media_catalog(&self, _catalog: &super::MediaCatalogCache) -> Result<(), String> {
        Ok(())
    }
    fn toolbar_artwork(&self) -> Vec<std::path::PathBuf> {
        Vec::new()
    }
    fn install_toolbar_artwork(
        &self,
        _name: &str,
        _bytes: &[u8],
    ) -> Result<std::path::PathBuf, String> {
        Err("Toolbar storage is unavailable.".into())
    }
    /// Site Grabber projects, one per name.
    fn save_grab_project(&self, _p: &crate::grabber::GrabProject) -> Result<(), String> {
        Ok(())
    }
    fn load_grab_projects(&self) -> Vec<crate::grabber::GrabProject> {
        vec![]
    }
    fn delete_grab_project(&self, _name: &str) -> Result<(), String> {
        Ok(())
    }
}

/// Production persist: forwards to `store::save_*` on the real data dir.
pub struct FsPersist;

impl Persist for FsPersist {
    fn load_media_catalog(&self) -> Option<super::MediaCatalogCache> {
        crate::store::load_media_catalog()
    }
    fn save_media_catalog(&self, catalog: &super::MediaCatalogCache) -> Result<(), String> {
        crate::store::save_media_catalog(catalog)
    }
    fn toolbar_artwork(&self) -> Vec<std::path::PathBuf> {
        crate::store::toolbar_artwork(&crate::store::data_dir())
    }
    fn install_toolbar_artwork(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> Result<std::path::PathBuf, String> {
        crate::store::install_toolbar_artwork(&crate::store::data_dir(), name, bytes)
            .map_err(|e| format!("Could not import toolbar artwork. {e}"))
    }
    fn save_downloads(&self, items: &[DownloadItem]) -> Result<(), String> {
        crate::store::save_downloads(items)
    }
    fn save_queues(&self, qs: &[Queue]) -> Result<(), String> {
        crate::store::save_queues(qs)
    }
    fn save_settings(&self, st: &Settings) -> Result<(), String> {
        crate::store::save_settings(st)
    }
    fn save_grab_project(&self, p: &crate::grabber::GrabProject) -> Result<(), String> {
        crate::store::save_grab_project(p)
    }
    fn load_grab_projects(&self) -> Vec<crate::grabber::GrabProject> {
        crate::store::load_grab_projects()
    }
    fn delete_grab_project(&self, name: &str) -> Result<(), String> {
        crate::store::delete_grab_project(name)
    }
}

// ---------------------------------------------------------------- test doubles

/// Records every Platform call with a fixed UTC offset.
#[cfg(any(test, feature = "testing"))]
pub struct RecordingPlatform {
    pub calls: std::sync::Mutex<Vec<String>>,
    pub offset_secs: i64,
    pub wake_supported: bool,
    pub dial_results: std::sync::Mutex<Option<std::collections::VecDeque<Result<(), String>>>>,
}

#[cfg(any(test, feature = "testing"))]
impl RecordingPlatform {
    pub fn new(offset_secs: i64) -> Self {
        RecordingPlatform {
            calls: std::sync::Mutex::new(Vec::new()),
            offset_secs,
            wake_supported: false,
            dial_results: std::sync::Mutex::new(None),
        }
    }
    pub fn recorded(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
    fn rec(&self, s: String) {
        self.calls.lock().unwrap().push(s);
    }
}

#[cfg(any(test, feature = "testing"))]
impl Platform for RecordingPlatform {
    fn supports_wake_alarm(&self) -> bool {
        self.wake_supported
    }
    fn arm_wake_alarm(&self, at: u64) -> std::io::Result<Box<dyn WakeAlarm>> {
        struct Alarm;
        impl WakeAlarm for Alarm {}
        self.rec(format!("wake:{at}"));
        Ok(Box::new(Alarm))
    }
    fn supports_dialup(&self) -> bool {
        self.dial_results.lock().unwrap().is_some()
    }
    fn dialup_entries(&self) -> Result<Vec<String>, String> {
        Ok(self
            .supports_dialup()
            .then(|| "Office VPN".into())
            .into_iter()
            .collect())
    }
    fn dial(&self, entry: &str) -> Result<Box<dyn DialAttempt>, String> {
        struct RecordedAttempt(Option<Result<(), String>>);
        impl DialAttempt for RecordedAttempt {
            fn poll(&mut self) -> Option<Result<(), String>> {
                self.0.take()
            }
        }
        self.rec(format!("dial:{entry}"));
        let result = self
            .dial_results
            .lock()
            .unwrap()
            .as_mut()
            .and_then(|results| results.pop_front());
        Ok(Box::new(RecordedAttempt(result)))
    }
    fn disconnect_entry(&self, entry: &str) {
        self.rec(format!("disconnect:{entry}"));
    }
    fn local_offset_secs(&self, _ts: u64) -> i64 {
        self.offset_secs
    }
    fn play_sound(&self, wav_path: &str) {
        self.rec(format!("play_sound:{wav_path}"));
    }
    fn open_path(&self, p: &Path) {
        self.rec(format!("open_path:{}", p.display()));
    }
    fn open_folder(&self, p: &Path) {
        self.rec(format!("open_folder:{}", p.display()));
    }
    fn open_url(&self, url: &str) {
        self.rec(format!("open_url:{url}"));
    }
    fn shutdown(&self, force: bool) {
        self.rec(format!("shutdown:{force}"));
    }
    fn restart(&self, force: bool) {
        self.rec(format!("restart:{force}"));
    }
    fn suspend(&self, hibernate: bool) {
        self.rec(format!("suspend:{hibernate}"));
    }
    fn hang_up(&self) {
        self.rec("hang_up".into());
    }
    fn spawn_scan(&self, cmd: &str, args: &str, file: &Path, done: Box<dyn FnOnce(String) + Send>) {
        self.rec(format!("spawn_scan:{cmd}:{args}:{}", file.display()));
        // Deterministic scan outcome — lands back on the item via the
        // engine channel, exactly like the real platform impl.
        done("Complete — scanned".to_string());
    }
}

/// In-memory persist: records every snapshot, optionally failing all
/// writes to exercise the one-shot save-error Tip.
#[cfg(any(test, feature = "testing"))]
pub struct MemPersist {
    pub downloads: std::sync::Mutex<Vec<Vec<DownloadItem>>>,
    pub queues: std::sync::Mutex<Vec<Vec<Queue>>>,
    pub settings: std::sync::Mutex<Vec<Settings>>,
    pub grab: std::sync::Mutex<Vec<crate::grabber::GrabProject>>,
    pub fail: bool,
}

#[cfg(any(test, feature = "testing"))]
impl MemPersist {
    pub fn new() -> Self {
        MemPersist {
            downloads: std::sync::Mutex::new(Vec::new()),
            queues: std::sync::Mutex::new(Vec::new()),
            settings: std::sync::Mutex::new(Vec::new()),
            grab: std::sync::Mutex::new(Vec::new()),
            fail: false,
        }
    }
    pub fn failing() -> Self {
        MemPersist {
            fail: true,
            ..MemPersist::new()
        }
    }
    pub fn save_count(&self) -> usize {
        self.downloads.lock().unwrap().len()
            + self.queues.lock().unwrap().len()
            + self.settings.lock().unwrap().len()
    }
}

#[cfg(any(test, feature = "testing"))]
impl Default for MemPersist {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(any(test, feature = "testing"))]
impl Platform for std::sync::Arc<RecordingPlatform> {
    fn supports_wake_alarm(&self) -> bool {
        self.as_ref().supports_wake_alarm()
    }
    fn arm_wake_alarm(&self, at: u64) -> std::io::Result<Box<dyn WakeAlarm>> {
        self.as_ref().arm_wake_alarm(at)
    }
    fn supports_dialup(&self) -> bool {
        self.as_ref().supports_dialup()
    }
    fn dialup_entries(&self) -> Result<Vec<String>, String> {
        self.as_ref().dialup_entries()
    }
    fn dial(&self, entry: &str) -> Result<Box<dyn DialAttempt>, String> {
        self.as_ref().dial(entry)
    }
    fn disconnect_entry(&self, entry: &str) {
        self.as_ref().disconnect_entry(entry)
    }
    fn local_offset_secs(&self, ts: u64) -> i64 {
        self.as_ref().local_offset_secs(ts)
    }
    fn play_sound(&self, p: &str) {
        self.as_ref().play_sound(p)
    }
    fn open_path(&self, p: &Path) {
        self.as_ref().open_path(p)
    }
    fn open_folder(&self, p: &Path) {
        self.as_ref().open_folder(p)
    }
    fn open_url(&self, url: &str) {
        self.as_ref().open_url(url)
    }
    fn shutdown(&self, force: bool) {
        self.as_ref().shutdown(force)
    }
    fn restart(&self, force: bool) {
        self.as_ref().restart(force)
    }
    fn suspend(&self, hibernate: bool) {
        self.as_ref().suspend(hibernate)
    }
    fn hang_up(&self) {
        self.as_ref().hang_up()
    }
    fn spawn_scan(&self, cmd: &str, args: &str, file: &Path, done: Box<dyn FnOnce(String) + Send>) {
        self.as_ref().spawn_scan(cmd, args, file, done)
    }
}

#[cfg(any(test, feature = "testing"))]
impl Persist for std::sync::Arc<MemPersist> {
    fn save_downloads(&self, items: &[DownloadItem]) -> Result<(), String> {
        self.as_ref().save_downloads(items)
    }
    fn save_queues(&self, qs: &[Queue]) -> Result<(), String> {
        self.as_ref().save_queues(qs)
    }
    fn save_settings(&self, st: &Settings) -> Result<(), String> {
        self.as_ref().save_settings(st)
    }
    fn save_grab_project(&self, p: &crate::grabber::GrabProject) -> Result<(), String> {
        self.as_ref().save_grab_project(p)
    }
    fn load_grab_projects(&self) -> Vec<crate::grabber::GrabProject> {
        self.as_ref().load_grab_projects()
    }
    fn delete_grab_project(&self, name: &str) -> Result<(), String> {
        self.as_ref().delete_grab_project(name)
    }
}

#[cfg(any(test, feature = "testing"))]
impl Persist for MemPersist {
    fn save_downloads(&self, items: &[DownloadItem]) -> Result<(), String> {
        if self.fail {
            return Err("mem persist: save_downloads failed".into());
        }
        self.downloads.lock().unwrap().push(items.to_vec());
        Ok(())
    }
    fn save_queues(&self, qs: &[Queue]) -> Result<(), String> {
        if self.fail {
            return Err("mem persist: save_queues failed".into());
        }
        self.queues.lock().unwrap().push(qs.to_vec());
        Ok(())
    }
    fn save_settings(&self, st: &Settings) -> Result<(), String> {
        if self.fail {
            return Err("mem persist: save_settings failed".into());
        }
        self.settings.lock().unwrap().push(st.clone());
        Ok(())
    }
    fn save_grab_project(&self, p: &crate::grabber::GrabProject) -> Result<(), String> {
        if self.fail {
            return Err("mem persist: save_grab_project failed".into());
        }
        let mut g = self.grab.lock().unwrap();
        g.retain(|x| !x.name.eq_ignore_ascii_case(&p.name));
        g.push(p.clone());
        Ok(())
    }
    fn load_grab_projects(&self) -> Vec<crate::grabber::GrabProject> {
        self.grab.lock().unwrap().clone()
    }
    fn delete_grab_project(&self, name: &str) -> Result<(), String> {
        self.grab
            .lock()
            .unwrap()
            .retain(|x| !x.name.eq_ignore_ascii_case(name));
        Ok(())
    }
}

// ---------------------------------------------------------------- add payloads

/// Extra data handed to the add-download dialog (extension / tray / CLI).
/// Command-line options for one download (`/d URL [/p dir] [/f name]
/// [/a] [/n] [/q]`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CliAdd {
    pub url: String,
    pub audio_url: Option<String>,
    /// `/p` — where to save.
    pub save_dir: Option<PathBuf>,
    /// `/f` — the file name.
    pub filename: Option<String>,
    /// `/a` — add to the queue without starting.
    pub queue_only: bool,
    /// `/n` — silent: no questions, no dialog.
    pub silent: bool,
    /// `/q` — exit WDM after the download finishes.
    pub exit_after: bool,
    pub hang_up: bool,
}

#[derive(Clone, Debug, Default)]
pub struct NewDownload {
    pub url: String,
    pub referer: Option<String>,
    pub filename: Option<String>,
    /// Extension/CLI asks to start immediately after confirming.
    pub start: bool,
    pub save_dir: Option<PathBuf>,
    pub queue: Option<u64>,
    pub description: Option<String>,
    pub checksum: Option<String>,
    /// Browser-captured request context — see `AddMeta`.
    pub meta: AddMeta,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TransferCompletion {
    pub show_dialog: bool,
    pub open_file: bool,
    pub exit_after: bool,
    pub power: Option<(u8, bool)>,
}

/// Browser-captured per-item request context: the cookie jar the
/// extension read for the URL and the UA the page was running. Both
/// land on the item so every engine request (probe, each segment,
/// resume, link refresh) replays them — a protected download can't
/// 403 half-way through a segmented fetch.
#[derive(Clone, Debug, Default)]
pub struct AddMeta {
    /// The local CLI requested a disconnect after this transfer completes.
    pub hang_up: bool,
    pub cookies: Option<String>,
    pub user_agent: Option<String>,
    /// Form POST body + encoding the browser captured for this
    /// download (`webRequest` requestBody) — replayed on the first
    /// request per RFC redirect rules.
    pub post_body: Option<String>,
    pub post_type: Option<String>,
    /// The browser's own request headers (`Name: value` lines).
    pub req_headers: Option<String>,
    /// The proxy the browser itself used for this URL
    /// (`"scheme://host:port"`), so a VPN/proxy extension's route is
    /// honored — see `DownloadItem::browser_proxy`.
    pub browser_proxy: Option<String>,
    /// Companion audio-only stream URL for adaptive video merges.
    pub audio_url: Option<String>,
    pub sabr: Option<crate::engine::SabrRequest>,
    /// Picked stream quality (see `DownloadItem::variant`).
    pub variant: Option<String>,
    /// YouTube video id — lets the engine re-mint windowed googlevideo
    /// URLs mid-download (see `DownloadItem::yt_vid`).
    pub yt_vid: Option<String>,
    /// The `Content-Length` the browser reported (`chrome.downloads`
    /// `fileSize`), shown in the add dialog under the file-type icon.
    pub size: Option<u64>,
    /// The address before the browser's redirects (see
    /// `DownloadItem::orig_url`).
    pub orig_url: Option<String>,
    /// The host the browser read `cookies` for (`DownloadItem::cookie_host`).
    pub cookie_host: Option<String>,
    /// The server address the browser connected to: WDM tries the same
    /// one first (CDN tokens may be tied to it).
    pub server_ip: Option<String>,
}

/// A deferred add parked on the D298 duplicate-choice dialog — every
/// parameter needed to replay `add_download_inner` once the user picks.
#[derive(Clone, Debug, Default)]
pub struct DupAdd {
    pub prepared: Option<crate::engine::PreparedGet>,
    pub url: String,
    pub referer: Option<String>,
    pub parent_page: Option<String>,
    pub start: bool,
    pub filename: Option<String>,
    pub save_dir: Option<PathBuf>,
    pub desc: Option<String>,
    pub auto_name: bool,
    pub checksum: Option<String>,
    /// Request context carried across the dialog round-trip.
    pub meta: AddMeta,
    /// Explicit category selected in the add dialog.
    pub category: Option<String>,
    /// Queue id and whether to start processing it after the add.
    pub queue: Option<(u64, bool)>,
}

// ---------------------------------------------------------------- misc
