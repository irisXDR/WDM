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

//! `wdm::appcore`: the portable application core.
//!
//! Every non-Win32 responsibility of the shell: add/duplicate/category
//! policy, queues and schedules, engine-event handling, the interactive
//! auth flow, persistence. UI effects go out through the `Effect` stream
//! (`take_effects`) instead of direct dialog/window calls; OS services go
//! through `Platform`; disk writes through `Persist`. No GUI toolkit, no
//! Rc/RefCell: it compiles on every OS.

pub mod types;
pub use types::*;

pub mod add;
mod control;
mod dialup;
mod events;
pub mod grab;
pub mod ipc;
mod media_catalog;
pub mod notices;
mod queues;
mod updates;
pub mod view;
pub use add::DblClick;
pub use events::{m3u_mp3_links, restart_question};
pub use media_catalog::MediaCatalogCache;
pub use view::{eta, FileKind, FindOpts, Sel, TreeNode};

#[cfg(test)]
mod tests;

use std::collections::{HashMap, HashSet};
use std::sync::mpsc::Receiver;
use std::time::{Duration, Instant};

use crate::engine::{Engine, EngineEvent};
use crate::model::{DLState, DownloadItem, Queue, Settings};
use crate::store;
use crate::util;

/// One deferred server-name rename. `dest` is fixed at `Complete` time;
/// `tries` counts *retry* attempts (a 10x100 ms window).
struct PendingRename {
    id: u64,
    src: std::path::PathBuf,
    dest: std::path::PathBuf,
    tries: u32,
    next_try: Instant,
    manual_move: bool,
}

pub struct AppCore {
    pub settings: Settings,
    media_site_rules: crate::sites::MediaSiteRules,
    media_catalog: media_catalog::Catalog,
    /// Download list. Read freely, but **structural** changes (push,
    /// remove, retain, reorder, in-place url edits) must go through AppCore
    /// methods: direct mutation leaves `url_index` stale. `find_duplicate`
    /// tolerates that (verifies the hit, falls back to a linear scan), but
    /// the fast path only exists for callers that use the API.
    pub items: Vec<DownloadItem>,
    pub queues: Vec<Queue>,
    pub engine: Engine,
    ev_rx: Receiver<EngineEvent>,
    next_id: u64,
    /// Projects whose "when done" actions already fired; re-arms when a
    /// queue picks up new work.
    grab_project_counts: Vec<(String, usize)>,
    drained: HashSet<u64>,
    retry_after: HashMap<u64, Instant>,
    quota_warning_window: Option<u64>,
    update_result: Option<Receiver<Result<updates::UpdateResult, String>>>,
    offered_update: Option<updates::VerifiedInstaller>,
    staged_update: Option<updates::StagedInstaller>,
    /// Interactive-auth bookkeeping: items with a D279 open (never two per
    /// item), prompts shown this session (cap 3 per start; manual resume
    /// re-arms), and ids parked on a proxy 407 (one answer resumes all).
    auth_open: HashSet<u64>,
    auth_attempts: HashMap<u64, u32>,
    auth_407: HashSet<u64>,
    /// Items whose "download from the beginning?" question is up.
    restart_open: HashSet<u64>,
    /// Last radio picked on D298 this session; the dialog defaults to it
    /// next time.
    pub dup_sel: u8,
    /// >0 while a batch add runs; `save_state` short-circuits so a 10k-URL
    /// import doesn't rewrite downloads.json per item.
    suspend_saves: u32,
    /// Refill queues once after the outermost batch finishes assigning items.
    queue_refill_pending: bool,
    /// Set when engine events request a persist; the next `tick` coalesces
    /// a burst of state transitions into one disk write.
    save_dirty: bool,
    /// Save-failure surfacing: a read-only data dir shows ONE error per
    /// run (a toast per attempt would bury the UI, silence would hide
    /// session-long data loss).
    save_err_shown: bool,
    /// Completed-item names awaiting the balloon; a burst drains as one
    /// "N downloads complete".
    notify_buf: Vec<String>,
    /// First completion of the current burst (None = idle); the balloon
    /// goes out ~700 ms later in `tick`.
    notify_since: Option<Instant>,
    shutting: bool,
    /// Normalized URL -> first items position, rebuilt by the items-
    /// mutation sites so `find_duplicate` is a hash lookup instead of an
    /// O(n*parse) scan per add (a 6k-URL import was O(n^2)).
    pub(crate) url_index: HashMap<String, usize>,
    /// `items.len()` at the last index update. Since `items` is `pub`, a
    /// length mismatch (or a hit that no longer verifies) sends
    /// `find_duplicate` back to the linear scan instead of trusting a
    /// stale position.
    url_index_len: usize,
    /// Server-name renames deferred past `Complete`: the AV/indexer can
    /// hold a fresh file for a beat, so the retry tail runs in `tick`
    /// instead of freezing the UI thread for up to a second per rename.
    pending_renames: Vec<PendingRename>,
    wake_deadline: Option<u64>,
    wake_alarm: Option<Box<dyn WakeAlarm>>,
    queue_dials: HashMap<u64, dialup::QueueDial>,
    transfer_completion: HashMap<u64, TransferCompletion>,
    /// The shell's "window is visible and not minimized", kept fresh every
    /// frame; `queue_notify` suppresses balloons while the user is
    /// watching.
    pub window_visible: bool,
    /// IPC `stats` counters, counted per instance.
    pub notify_count: usize,
    pub sound_plays: usize,
    out: Vec<Effect>,
    download_list_revision: u64,
    platform: Box<dyn Platform>,
    persist: Box<dyn Persist>,
    /// Scheduled grabber projects running without a window.
    grab_bg: grab::GrabBg,
    /// Command-line `/q`: exit once these normalized URLs finish.
    pub(crate) exit_after: HashSet<String>,
    /// The last `/q` download finished: exit on the next tick.
    pub(crate) pending_exit: bool,
    /// Browser-captured adds whose dialog is up (normalized URLs) and how
    /// often each site's capture was cancelled (D302).
    pub(crate) intercepted_dialogs: HashSet<String>,
    pub(crate) capture_cancels: HashMap<String, u32>,
    /// Items the user stopped while their task was still winding down:
    /// late non-terminal events from that task are ignored until the item
    /// starts again (a late probe used to flip the row back to
    /// "Downloading" for good).
    pub(crate) user_stopped: HashSet<u64>,
}

fn restore_checkpoint_progress(item: &mut DownloadItem) {
    // The store marks interrupted transfers stopped while loading.
    if !matches!(item.state, DLState::Stopped | DLState::Error) {
        return;
    }
    // The checkpoint on disk can be newer than the saved download list.
    if let Some(segments) = crate::engine::saved_http_checkpoint(item) {
        item.downloaded = segments.iter().map(|s| s.pos - s.start).sum();
        item.segments = segments;
    } else if let Some(bytes) = crate::engine::saved_hds_progress(item) {
        item.downloaded = bytes;
        item.resumable = true;
    }
}

impl AppCore {
    pub fn toolbar_artwork(&self) -> Vec<std::path::PathBuf> {
        self.persist.toolbar_artwork()
    }

    pub fn install_toolbar_artwork(
        &self,
        name: &str,
        bytes: &[u8],
    ) -> Result<std::path::PathBuf, String> {
        self.persist.install_toolbar_artwork(name, bytes)
    }

    pub fn set_reduce_motion(&mut self, reduce: bool) {
        if self.settings.reduce_motion != reduce {
            self.settings.reduce_motion = reduce;
            self.save_state();
        }
    }

    pub fn set_desktop_theme(&mut self, theme: crate::model::DesktopTheme) {
        if self.settings.desktop_theme != theme {
            self.settings.desktop_theme = theme;
            self.save_state();
        }
    }

    pub fn set_desktop_language(&mut self, language: crate::model::DesktopLanguage) {
        if self.settings.desktop_language != language {
            self.settings.desktop_language = language;
            self.save_state();
        }
    }

    pub fn set_toolbar_skin(&mut self, skin: crate::model::ToolbarSkin) {
        if self.settings.toolbar_skin != skin {
            self.settings.toolbar_skin = skin;
            self.save_state();
        }
    }

    pub fn new(
        settings: Settings,
        items: Vec<DownloadItem>,
        queues: Vec<Queue>,
        engine: Engine,
        ev_rx: Receiver<EngineEvent>,
        platform: Box<dyn Platform>,
        persist: Box<dyn Persist>,
    ) -> AppCore {
        // saturating: a corrupt or dev-seeded store carrying u64::MAX must
        // not crash every later launch on the +1 overflow.
        let next_id = items.iter().map(|i| i.id).max().unwrap_or(0).saturating_add(1);
        let url_index = Self::build_url_index(&items);
        let url_index_len = items.len();
        let media_catalog = media_catalog::Catalog::load(&settings.media_catalog_url, &*persist);
        AppCore {
            media_site_rules: Default::default(),
            media_catalog,
            grab_project_counts: persist
                .load_grab_projects()
                .into_iter()
                .map(|p| (p.name, p.results.listed().count()))
                .collect(),
            settings,
            items,
            url_index,
            url_index_len,
            queues,
            engine,
            ev_rx,
            next_id,
            drained: HashSet::new(),
            retry_after: HashMap::new(),
            quota_warning_window: None,
            update_result: None,
            offered_update: None,
            staged_update: None,
            auth_open: HashSet::new(),
            auth_attempts: HashMap::new(),
            auth_407: HashSet::new(),
            restart_open: HashSet::new(),
            dup_sel: 0,
            suspend_saves: 0,
            queue_refill_pending: false,
            save_dirty: false,
            save_err_shown: false,
            notify_buf: vec![],
            notify_since: None,
            pending_renames: vec![],
            wake_deadline: None,
            wake_alarm: None,
            queue_dials: HashMap::new(),
            transfer_completion: HashMap::new(),
            shutting: false,
            window_visible: true,
            notify_count: 0,
            sound_plays: 0,
            out: vec![],
            download_list_revision: 0,
            platform,
            persist,
            grab_bg: grab::GrabBg::default(),
            exit_after: HashSet::new(),
            pending_exit: false,
            intercepted_dialogs: HashSet::new(),
            capture_cancels: HashMap::new(),
            user_stopped: HashSet::new(),
        }
    }

    /// Production wiring: the non-UI half of startup. `store::load_*`,
    /// Engine::new with the limiter/quota from settings, `engine.set_proxy`,
    /// and the startup normalisation loop.
    pub fn load(platform: Box<dyn Platform>) -> AppCore {
        crate::cookies::jar().enable(Some(crate::store::data_dir().join("cookies.json")));
        let mut settings = store::load_settings();
        // "Turn speed limiter on startup" re-arms the global cap.
        if settings.limiter_on_startup {
            settings.limiter_on = true;
        }
        let (ev_tx, ev_rx) = std::sync::mpsc::channel();
        let engine = Engine::new(
            ev_tx,
            settings.speed_limit_kbs,
            settings.limiter_on,
            std::sync::Arc::new(crate::quota::Quota::new(
                settings.quota_on,
                settings.quota_mb.saturating_mul(1024 * 1024),
                settings.quota_hours.saturating_mul(3600),
                settings.quota_used,
                settings.quota_started,
            )),
        );
        // The live proxy cell starts from persisted settings; Options
        // Apply replaces it later via set_proxy.
        engine.set_proxy(&settings.proxy);
        let mut items = store::load_downloads();
        for it in items.iter_mut() {
            // A Queued item with no queue can't be revived by pointing it at
            // queue 1: that sets the flag without membership in q.items,
            // leaving a zombie that never pumps. Show Stopped.
            if it.state == DLState::Queued && it.queue.is_none() {
                it.state = DLState::Stopped;
                it.status = "Stopped".into();
            }
            // Stale pending rename on a finished item: apply it now or
            // drop it.
            if it.state == DLState::Complete && it.rename_to.is_some() {
                let new_name = it.rename_to.take().unwrap();
                let old = it.save_dir.join(&it.filename);
                if old.exists() {
                    let dest = util::unique_path(&it.save_dir, &new_name);
                    if std::fs::rename(&old, &dest).is_ok() {
                        it.filename = dest
                            .file_name()
                            .map(|f| f.to_string_lossy().to_string())
                            .unwrap_or(new_name);
                    }
                }
            }
            restore_checkpoint_progress(it);
            // Legacy items stored the category derived from the URL
            // basename, so extensionless CDN URLs all landed in "General".
            // Retag from the real filename; never touch save_dir here, the
            // file may already sit under the old path.
            add::recategorize(&settings, it, false);
        }
        let queues = store::load_queues();
        let mut core = AppCore::new(
            settings,
            items,
            queues,
            engine,
            ev_rx,
            platform,
            Box::new(FsPersist),
        );
        match crate::sites::load_media_site_rules(&store::data_dir()) {
            Ok(rules) => core.media_site_rules = rules,
            Err(e) => eprintln!("media-site-rules.json: {e}"),
        }
        core
    }

    /// The UI drains this every frame and applies each effect.
    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.out)
    }

    /// Queue a UI effect for the shell to apply (Tip, SelectRow).
    pub fn emit(&mut self, e: Effect) {
        if matches!(e, Effect::ListChanged | Effect::RowChanged(_)) {
            self.download_list_revision = self.download_list_revision.wrapping_add(1);
        }
        self.out.push(e);
    }

    /// Changes when a cached download list needs to refresh its rows.
    pub fn download_list_revision(&self) -> u64 {
        self.download_list_revision
    }

    /// OS services for ported dialogs, the same trait object the shell
    /// holds.
    pub fn platform(&self) -> &dyn Platform {
        &*self.platform
    }

    /// Normalized URL -> first slot; `or_insert` keeps the FIRST position.
    fn build_url_index(items: &[DownloadItem]) -> HashMap<String, usize> {
        let mut m = HashMap::with_capacity(items.len());
        for (i, it) in items.iter().enumerate() {
            m.entry(util::normalize_url(&it.url)).or_insert(i);
        }
        m
    }

    /// Call after any bulk items mutation: a retain can't patch a
    /// positional index because positions shift.
    pub(crate) fn rebuild_url_index(&mut self) {
        self.url_index = Self::build_url_index(&self.items);
        self.url_index_len = self.items.len();
    }

    pub fn item(&self, id: u64) -> Option<&DownloadItem> {
        self.items.iter().find(|i| i.id == id)
    }

    /// `refresh_row(id)`: returns whether the row exists (true means "no
    /// rebuild needed").
    fn row_changed(&mut self, id: u64) -> bool {
        let hit = self.items.iter().any(|i| i.id == id);
        if hit {
            self.emit(Effect::RowChanged(id));
        }
        hit
    }

    /// Play a sound; every call counts, like SOUND_PLAYS.
    fn play_sound(&mut self, path: &str) {
        self.sound_plays += 1;
        self.platform.play_sound(path);
    }

    /// NOTIFY_COUNT plus the balloon effect.
    fn tray_notify(&mut self, title: &str, text: &str) {
        self.notify_count += 1;
        self.emit(Effect::Notify {
            title: title.into(),
            text: text.into(),
        });
    }

    /// "Download complete" balloon input, queued only while the window is
    /// hidden or minimized and the Options toggle is on. `tick` drains the
    /// buffer ~700 ms after the first completion of a burst, so N
    /// simultaneous finishes collapse into one balloon.
    fn queue_notify(&mut self, name: String) {
        if name.is_empty() || !self.settings.notify_complete {
            return;
        }
        if self.window_visible {
            return;
        }
        if self.notify_buf.is_empty() {
            self.notify_since = Some(Instant::now());
        }
        self.notify_buf.push(name);
    }

    // ------------------------------------------------------------ tick

    /// Time until the next task that has no external event to wake the UI.
    pub fn next_tick_delay(&self, now: Instant, wall_secs: u64) -> Duration {
        if self.pending_exit || self.save_dirty || !self.out.is_empty() {
            return Duration::ZERO;
        }
        let mut delay = self
            .grab_bg
            .next_check_delay(wall_secs, !self.grab_project_counts.is_empty());
        if self.queues.iter().any(|q| {
            if q.running {
                q.stop_at.is_some()
            } else {
                q.at.is_some() || (q.periodic && q.repeat_secs() > 0)
            }
        }) || crate::cookies::jar().is_dirty()
        {
            delay = delay.min(Duration::from_secs(1));
        }
        if self.update_result.is_some() {
            delay = delay.min(Duration::from_millis(250));
        }
        let delay = delay.min(self.media_catalog.next_tick_delay(now));
        let delay = delay.min(self.next_dial_delay(now));
        self.pending_renames
            .iter()
            .map(|p| p.next_try)
            .chain(self.retry_after.values().copied())
            .chain(self.notify_since.map(|t| t + Duration::from_millis(700)))
            .fold(delay, |delay, deadline| {
                delay.min(deadline.saturating_duration_since(now))
            })
    }

    /// The core's tick: engine-event drain, deferred-save flush,
    /// schedules, balloon coalescing. The clipboard monitor, selection
    /// sync, transfer-dialog tick and row-refresh timers stay in the UI
    /// shell.
    pub fn tick(&mut self, now: Instant) {
        while let Ok(ev) = self.ev_rx.try_recv() {
            self.on_engine_event(ev);
        }
        for part in self.engine.take_recorded_parts() {
            self.on_recorded_part(part);
        }
        // Deferred server-name renames, retried here at 100 ms spacing
        // instead of sleeping on the event path.
        if !self.pending_renames.is_empty() {
            let pend = std::mem::take(&mut self.pending_renames);
            for mut p in pend {
                let Some(item) = self.item(p.id).filter(|it| it.state == DLState::Complete) else {
                    // Item deleted or re-downloaded — the engine-named
                    // file still exists but nobody points at it for a
                    // rename; drop the entry rather than moving files
                    // out from under a new state.
                    continue;
                };
                if now < p.next_try {
                    self.pending_renames.push(p);
                    continue;
                }
                if control::move_file(
                    &p.src,
                    &p.dest,
                    item.final_url.as_deref().unwrap_or(&item.url),
                )
                .is_ok()
                {
                    if let Some(it) = self.items.iter_mut().find(|i| i.id == p.id) {
                        if let Some(f) = p.dest.file_name() {
                            it.filename = f.to_string_lossy().to_string();
                        }
                        if let Some(d) = p.dest.parent() {
                            it.save_dir = d.to_path_buf();
                        }
                    }
                    self.request_save();
                    self.row_changed(p.id);
                    continue;
                }
                p.tries += 1;
                if p.tries < 10 {
                    p.next_try = now + Duration::from_millis(100);
                    self.pending_renames.push(p);
                } else if p.manual_move {
                    self.emit(Effect::Tip(format!(
                        "Could not move the download to {}. The file is available at {}.",
                        p.dest.display(),
                        p.src.display()
                    )));
                }
                // else give up: the item already points at the file that
                // exists, keeping the engine-chosen name.
            }
        }
        // Deferred persists from engine events: one write per burst.
        if self.save_dirty {
            self.save_state();
        }
        if self.settings.quota_warn {
            let (on, cap, _, used) = self.engine.quota.state();
            if on && cap > 0 && used >= cap - cap / 10 {
                let (_, window) = self.engine.quota.snapshot();
                if self.quota_warning_window != Some(window) {
                    self.quota_warning_window = Some(window);
                    self.emit(Effect::Tip(if used >= cap {
                        "Download limit reached. Transfers will resume when the quota window resets.".into()
                    } else {
                        "90% of the download limit has been used. Transfers will wait when the limit is reached.".into()
                    }));
                }
            } else {
                self.quota_warning_window = None;
            }
        }
        let waiting = self.retry_after.len();
        self.retry_after.retain(|_, until| now < *until);
        if self.retry_after.len() < waiting {
            self.pump_queues();
        }
        self.poll_update_check();
        let wall = util::now_ts();
        self.check_schedules_at(wall);
        self.tick_queue_dials(now);
        self.refresh_queue_wake_alarm(wall);
        self.grab_tick_at(wall);
        crate::cookies::jar().save_throttled(wall);
        self.tick_media_catalog(now);
        if self.pending_exit {
            self.pending_exit = false;
            self.exit();
        }
        // Completion balloons: ~700 ms after the first finish of a burst,
        // drain; N simultaneous completions show one balloon.
        let notify_due = self
            .notify_since
            .map(|t| now.duration_since(t) >= Duration::from_millis(700))
            .unwrap_or(false)
            && !self.notify_buf.is_empty();
        if notify_due {
            let names = std::mem::take(&mut self.notify_buf);
            self.notify_since = None;
            if names.len() == 1 {
                self.tray_notify("Download complete", &names[0]);
            } else {
                self.tray_notify(
                    "Downloads complete",
                    &format!("{} downloads complete", names.len()),
                );
            }
        }
    }

    // ------------------------------------------------------------ persistence

    /// Run `f` with persistence and list rebuilds suspended, then do each
    /// once: a batch add becomes one serialization and one rebuild instead
    /// of N of each.
    pub fn batch_saves<T>(&mut self, f: impl FnOnce(&mut Self) -> T) -> T {
        self.suspend_saves += 1;
        let out = f(self);
        self.suspend_saves = self.suspend_saves.saturating_sub(1);
        if self.suspend_saves == 0 {
            if std::mem::take(&mut self.queue_refill_pending) {
                self.fill_queue_slots();
            }
            self.save_state();
            self.emit(Effect::ListChanged);
        }
        out
    }

    /// Cheap "persist soon": bursts of engine state transitions mark the
    /// flag, and the next tick flushes once instead of serializing
    /// downloads.json per event.
    pub fn request_save(&mut self) {
        self.save_dirty = true;
    }

    /// Persist items, queues and settings. Window geometry, column widths
    /// and column order are shell state: the shell writes them into
    /// `core.settings` before calling this.
    pub fn save_state(&mut self) {
        self.save_dirty = false;
        if self.suspend_saves > 0 {
            return;
        }
        let mut errs: Vec<String> = Vec::new();
        if let Err(e) = self.persist.save_downloads(&self.items) {
            errs.push(e);
        }
        if let Err(e) = self.persist.save_queues(&self.queues) {
            errs.push(e);
        }
        // The quota counter is live state; without this the window would
        // restart full on every launch.
        let (qu, qs) = self.engine.quota.snapshot();
        self.settings.quota_used = qu;
        self.settings.quota_started = qs;
        if let Err(e) = self.persist.save_settings(&self.settings) {
            errs.push(e);
        }
        // A failing write (read-only dir, locked file) surfaces ONCE: the
        // in-memory list keeps working and the error says so.
        if !errs.is_empty() && !self.save_err_shown {
            self.save_err_shown = true;
            self.emit(Effect::Tip(format!(
                "WDM could not save its state under {}:\n{}\n\n\
                 The session keeps running — the downloads list is \
                 held in memory but will not survive a restart.",
                store::data_dir().display(),
                errs.join("\n")
            )));
        }
    }

    /// Test-only: park the core mid-batch.
    #[cfg(test)]
    pub fn suspend_saves_inc_for_test(&mut self) {
        self.suspend_saves += 1;
    }

    /// Final flush and engine teardown; emits Effect::Exit for the shell.
    pub fn exit(&mut self) {
        self.shutting = true;
        self.wake_alarm = None;
        self.queue_dials.clear();
        self.engine.stop_all();
        // The final save must land even when exit races a batch: a
        // suspended `save_state` would otherwise skip it silently.
        self.suspend_saves = 0;
        self.save_state();
        crate::cookies::jar().save_if_dirty();
        self.emit(Effect::Exit);
    }
}
