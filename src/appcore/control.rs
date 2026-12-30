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

//! Item control: resume/stop/pause/remove/delete/redownload plus speed
//! limits. Selection-reading variants take explicit id slices (for
//! example `start_ids(&[u64])` for `start_selected`).

use crate::engine::EngOpts;
use crate::model::DLState;
use crate::util;

use super::{AppCore, Effect};

impl AppCore {
    /// Replace an expired link without throwing away its resume data.
    pub fn refresh_download_address(&mut self, id: u64, address: &str) -> Result<(), String> {
        let new = util::download_url(address.trim())
            .ok_or_else(|| "Enter a valid download URL.".to_string())?;
        let Some(item) = self.items.iter_mut().find(|item| item.id == id) else {
            return Err("The download was removed.".into());
        };
        match item.state {
            DLState::Complete => return Err("The download is already complete.".into()),
            DLState::Resolving | DLState::Downloading | DLState::Finishing => {
                return Err("Pause the download before changing its address.".into());
            }
            _ if self.engine.active(id) => {
                return Err("The transfer is still stopping. Try again in a moment.".into());
            }
            _ => {}
        }
        if let Some(spec) = &item.sabr {
            spec.validate(new.as_str(), item.yt_vid.as_deref().unwrap_or_default())?;
        }
        if url::Url::parse(&item.url).is_ok_and(|old| old == new) {
            return Ok(());
        }
        if url::Url::parse(&item.url).is_ok_and(|old| old.origin() != new.origin()) {
            item.login = None;
            item.cookies = None;
            item.cookie_host = None;
            item.req_headers = None;
        }
        item.post_body = None;
        item.post_type = None;
        item.resume_address.get_or_insert_with(|| item.url.clone());
        item.url = new.to_string();
        item.orig_url = None;
        item.final_url = None;
        item.status = "Address updated".into();
        self.rebuild_url_index();
        self.save_state();
        self.emit(Effect::ListChanged);
        Ok(())
    }

    /// Resume a batch of ids (manual Start/Resume).
    pub fn start_ids(&mut self, ids: &[u64]) {
        for id in ids {
            // A manual resume re-arms the auth prompt counter.
            self.auth_attempts.remove(id);
            let item = self.items.iter().find(|i| i.id == *id).cloned();
            if let Some(mut it) = item {
                let eopts = EngOpts::for_url(&self.settings, &it.url, &self.engine.proxy);
                // A task may linger briefly after Stop while it unwinds:
                // guard on the item's state, not task presence; the engine
                // queues a restart for the wind-down case.
                if it.state == DLState::Complete
                    || self.queue_waiting_for_dial(it.queue)
                    || matches!(
                        it.state,
                        DLState::Downloading | DLState::Resolving | DLState::Finishing
                    )
                {
                    continue;
                }
                it.state = DLState::Resolving;
                it.status = "Connecting".into();
                it.last_try = Some(util::now_ts());
                let it2 = it.clone();
                if let Some(x) = self.items.iter_mut().find(|i| i.id == *id) {
                    *x = it;
                }
                self.user_stopped.remove(id);
                self.engine.start(it2, eopts);
                if self.settings.show_progress {
                    self.emit(Effect::ShowProgress(*id));
                }
            }
        }
        self.emit(Effect::ListChanged);
    }

    /// Start/resume one download (the progress dialog's Resume button).
    pub fn resume_one(&mut self, id: u64) {
        // A manual resume re-arms the auth prompt counter.
        self.auth_attempts.remove(&id);
        self.resume_one_inner(id);
    }

    /// The resume mechanics shared with the auth-OK paths, which must NOT
    /// clear `auth_attempts`: every wrong password would reset the
    /// 3-prompt cap and D279 would loop forever.
    pub(crate) fn resume_one_inner(&mut self, id: u64) {
        let item = self.items.iter().find(|i| i.id == id).cloned();
        if let Some(mut it) = item {
            let eopts = EngOpts::for_url(&self.settings, &it.url, &self.engine.proxy);
            if it.state == DLState::Complete
                || self.queue_waiting_for_dial(it.queue)
                || matches!(
                    it.state,
                    DLState::Downloading | DLState::Resolving | DLState::Finishing
                )
            {
                return;
            }
            it.state = DLState::Resolving;
            it.status = "Connecting".into();
            it.last_try = Some(util::now_ts());
            let it2 = it.clone();
            if let Some(x) = self.items.iter_mut().find(|i| i.id == id) {
                *x = it;
            }
            self.user_stopped.remove(&id);
            self.engine.start(it2, eopts);
            self.emit(Effect::ListChanged);
        }
    }

    /// Count actively transferring targets when the stop-warning
    /// preference is on. The UI asks before
    /// `stop_ids`/`stop_all` when this is non-zero; stopping a queued or
    /// stopped row loses nothing, so those never count.
    pub fn stop_confirmation_count(&self, ids: &[u64]) -> usize {
        if !self.settings.warn_before_stop {
            return 0;
        }
        ids.iter()
            .filter(|id| {
                self.item(**id).is_some_and(|it| {
                    matches!(it.state, DLState::Downloading | DLState::Resolving)
                })
            })
            .count()
    }

    /// Stop a batch of ids.
    pub fn stop_ids(&mut self, ids: &[u64]) {
        let mut queue_changed = false;
        for id in ids {
            self.engine.stop(*id);
            if let Some(it) = self.items.iter_mut().find(|i| i.id == *id) {
                // A waiting (Queued) item is stopped too, or the running
                // queue would start it anyway.
                if matches!(
                    it.state,
                    DLState::Downloading | DLState::Resolving | DLState::Queued
                ) {
                    queue_changed |= self
                        .queues
                        .iter()
                        .any(|q| q.running && it.queue == Some(q.id));
                    it.state = DLState::Stopped;
                    if !it.remember_speed_limit {
                        it.speed_limit_kbs = None;
                    }
                    it.status = "Stopped".into();
                    it.speed = 0;
                    self.user_stopped.insert(*id);
                    self.transfer_completion.remove(id);
                }
            }
        }
        if queue_changed {
            self.fill_queue_slots();
        }
        self.save_state();
        self.emit(Effect::ListChanged);
    }

    /// Stop active transfers and disarm the queues currently processing.
    pub fn stop_all(&mut self) {
        self.queue_dials.clear();
        let running: std::collections::HashSet<_> = self
            .queues
            .iter_mut()
            .filter(|q| q.running)
            .map(|q| {
                q.running = false;
                q.id
            })
            .collect();
        let ids: Vec<_> = self
            .items
            .iter()
            .filter(|it| {
                matches!(it.state, DLState::Downloading | DLState::Resolving)
                    || (it.state == DLState::Queued
                        && it.queue.is_some_and(|id| running.contains(&id)))
            })
            .map(|it| it.id)
            .collect();
        self.stop_ids(&ids);
        self.emit(Effect::TreeChanged);
        self.emit(Effect::StatusChanged);
    }

    /// Pause individual items (per-item pause control).
    pub fn pause_ids(&mut self, ids: &[u64]) {
        for id in ids {
            if let Some(it) = self.items.iter().find(|i| i.id == *id) {
                if matches!(it.state, DLState::Downloading | DLState::Resolving) {
                    self.engine.pause(*id);
                }
            }
        }
        self.emit(Effect::ListChanged);
    }

    pub fn pause_all(&mut self) {
        for it in self.items.iter() {
            if matches!(it.state, DLState::Downloading | DLState::Resolving) {
                self.engine.pause(it.id);
            }
        }
        self.emit(Effect::ListChanged);
    }

    /// Show "Confirm deletion of downloads" (D338) when `confirm_delete`
    /// is on; otherwise remove the downloads directly.
    pub fn remove_or_confirm(&mut self, ids: &[u64], del_files: bool) {
        if ids.is_empty() {
            return;
        }
        if self.settings.confirm_delete {
            self.emit(Effect::ConfirmDel { del_files });
        } else if del_files {
            self.delete_files(ids);
        } else {
            self.remove_ids(ids, false);
        }
    }

    /// Remove rows (optionally the downloaded files). The pipe/IPC variant
    /// deletes `save_path()` whenever `del_files` is set, predating the
    /// Complete-gating (see `delete_files`).
    pub fn remove_ids(&mut self, ids: &[u64], del_files: bool) -> usize {
        for id in ids {
            self.engine.stop(*id);
            self.transfer_completion.remove(id);
        }
        let mut removed = 0usize;
        {
            let auth_open = &mut self.auth_open;
            let auth_attempts = &mut self.auth_attempts;
            let auth_407 = &mut self.auth_407;
            self.items.retain(|i| {
                if ids.contains(&i.id) {
                    removed += 1;
                    let _ = std::fs::remove_file(i.part_path());
                    let _ = std::fs::remove_file(i.part_path().with_extension("wdmha"));
                    let _ = std::fs::remove_file(i.part_path().with_extension("wdmpv"));
                    let _ = std::fs::remove_file(i.part_path().with_extension("wdmpa"));
                    crate::engine::discard_dash_checkpoints(i);
                    let _ = std::fs::remove_file(i.sidecar_path());
                    // A never-started item's save_path is the un-bumped
                    // intended name; unlinking it could delete a pre-existing
                    // file of the same name.
                    if del_files && i.state == DLState::Complete {
                        let _ = std::fs::remove_file(i.save_path());
                    }
                    // Don't leave stale dialog state keyed by a dead id.
                    auth_open.remove(&i.id);
                    auth_attempts.remove(&i.id);
                    auth_407.remove(&i.id);
                    false
                } else {
                    true
                }
            });
        }
        self.rebuild_url_index();
        if self.prune_queue_memberships(ids, None) {
            self.fill_queue_slots();
        }
        self.save_state();
        self.emit(Effect::ListChanged);
        removed
    }

    pub fn remove_completed(&mut self) {
        self.items.retain(|i| i.state != DLState::Complete);
        self.rebuild_url_index();
        let surviving: std::collections::HashSet<u64> = self.items.iter().map(|i| i.id).collect();
        // Queue membership holds ids, not rows: drop the removed ones or
        // queues accumulate dangling entries forever.
        for q in self.queues.iter_mut() {
            q.items.retain(|id| surviving.contains(id));
        }
        self.save_state();
        self.emit(Effect::ListChanged);
    }

    /// Remove from the list AND delete the downloaded file ("Delete complete file").
    pub fn delete_files(&mut self, ids: &[u64]) {
        if ids.is_empty() {
            return;
        }
        for id in ids {
            self.engine.stop(*id);
        }
        {
            self.items.retain(|i| {
                if ids.contains(&i.id) {
                    // save_path() only names a file WDM wrote when the row
                    // Completed; for a never-started item it is the un-bumped
                    // intended name, and unlinking it could delete a
                    // pre-existing file. Part/sidecar names are engine-owned.
                    if i.state == DLState::Complete {
                        let _ = std::fs::remove_file(i.save_path());
                    }
                    let _ = std::fs::remove_file(i.part_path());
                    let _ = std::fs::remove_file(i.part_path().with_extension("wdmha"));
                    let _ = std::fs::remove_file(i.part_path().with_extension("wdmpv"));
                    let _ = std::fs::remove_file(i.part_path().with_extension("wdmpa"));
                    crate::engine::discard_dash_checkpoints(i);
                    let _ = std::fs::remove_file(i.sidecar_path());
                    false
                } else {
                    true
                }
            });
        }
        self.rebuild_url_index();
        if self.prune_queue_memberships(ids, None) {
            self.fill_queue_slots();
        }
        self.save_state();
        self.emit(Effect::ListChanged);
    }

    /// Wipe partial data and validators, force overwrite, then start fresh.
    pub fn redownload(&mut self, ids: &[u64]) {
        for id in ids {
            if let Some(it) = self.items.iter_mut().find(|i| i.id == *id) {
                it.downloaded = 0;
                it.segments.clear();
                it.total = None;
                // Fresh validators: reusing the old etag/Last-Modified can
                // trip If-Range into a partial response against an empty part
                // file.
                it.etag = None;
                it.last_modified = None;
                // Redownload replaces the old output instead of bumping to
                // "name (1).ext" and orphaning the previous file.
                it.overwrite = true;
                it.state = DLState::Stopped;
                // Only the partial data, never the destination: the engine
                // picks a fresh name if one exists, and save_path() can point
                // at a stranger's file after a collision bump.
                let _ = std::fs::remove_file(it.part_path());
                let _ = std::fs::remove_file(it.part_path().with_extension("wdmha"));
                let _ = std::fs::remove_file(it.part_path().with_extension("wdmpv"));
                let _ = std::fs::remove_file(it.part_path().with_extension("wdmpa"));
                crate::engine::discard_dash_checkpoints(it);
                let _ = std::fs::remove_file(it.sidecar_path());
            }
        }
        self.start_ids(ids);
    }

    /// Per-item speed cap (speed-limiter dialog's item row).
    pub fn remember_item_speed_limit(&mut self, id: u64, remember: bool) {
        if let Some(it) = self
            .items
            .iter_mut()
            .find(|i| i.id == id && i.remember_speed_limit != remember)
        {
            it.remember_speed_limit = remember;
            self.save_state();
        }
    }

    pub fn set_item_speed_limit(&mut self, id: u64, kbs: Option<u64>) {
        let Some(it) = self.items.iter_mut().find(|i| i.id == id) else {
            return;
        };
        let kbs = kbs.filter(|cap| *cap > 0);
        if it.speed_limit_kbs == kbs {
            return;
        }
        it.speed_limit_kbs = kbs;
        self.engine.set_item_limit(id, kbs);
        self.save_state();
        self.emit(Effect::ListChanged);
    }

    /// Global speed limiter on/off (Downloads -> Speed Limiter).
    pub fn set_limiter(&mut self, on: bool) {
        self.settings.limiter_on = on;
        self.engine.limiter.set(self.settings.speed_limit_kbs, on);
        self.save_state();
    }

    /// D135's OK arm: commit description/login edits, saving only when
    /// something changed.
    pub fn update_item_info(
        &mut self,
        id: u64,
        desc: String,
        login: Option<(String, String)>,
    ) -> bool {
        let Some(it) = self.items.iter_mut().find(|i| i.id == id) else {
            return false;
        };
        let mut dirty = false;
        if it.desc != desc {
            it.desc = desc;
            dirty = true;
        }
        if it.login != login {
            it.login = login;
            dirty = true;
        }
        if dirty {
            self.save_state();
            self.emit(Effect::ListChanged);
        }
        true
    }

    /// Move a finished file, or set the desired destination of a live
    /// transfer. Resume data keeps its original name and directory.
    pub fn move_rename(&mut self, id: u64, path: &std::path::Path) -> Result<(), String> {
        let Some(name) = path.file_name() else {
            return Err("Choose a file name.".into());
        };
        let Some(it) = self.items.iter_mut().find(|i| i.id == id) else {
            return Err("no such download".into());
        };
        let path = if path.parent().is_some_and(|p| p.as_os_str().is_empty()) {
            it.save_dir.join(name)
        } else {
            path.to_path_buf()
        };
        let from = it.save_path();
        if from != path && crate::platform::sys::component_len(&name.to_string_lossy()) > util::DOWNLOAD_NAME_LIMIT {
            return Err(
                "The file name is too long. Choose a shorter name to leave room for WDM's resume files."
                    .into(),
            );
        }
        if from != path && path.exists() {
            return Err(format!("{} already exists", path.display()));
        }
        let defer = it.state != DLState::Complete
            && (self.engine.active(id) || it.part_path().exists() || it.sidecar_path().exists());
        if it.state == DLState::Complete && from != path {
            move_file(&from, &path, it.final_url.as_deref().unwrap_or(&it.url))
                .map_err(|e| {
                    crate::platform::sys::file_path_hint(&e)
                        .map_or_else(|| e.to_string(), |hint| format!("{hint} ({e})"))
                })?;
        }
        it.rename_to = None;
        it.name_prompted = true;
        it.move_to = None;
        if defer {
            it.move_to = (path != from).then_some(path);
        } else {
            it.filename = name.to_string_lossy().into_owned();
            if let Some(dir) = path.parent() {
                it.save_dir = dir.to_path_buf();
            }
        }
        super::add::recategorize(&self.settings, it, false);
        self.save_state();
        self.emit(Effect::ListChanged);
        Ok(())
    }
}

pub(super) fn move_file(
    from: &std::path::Path,
    to: &std::path::Path,
    source_url: &str,
) -> std::io::Result<()> {
    use std::fs;
    use std::io::{self, ErrorKind};

    if to.exists() {
        return Err(io::Error::new(
            ErrorKind::AlreadyExists,
            "The destination already exists.",
        ));
    }
    if let Some(parent) = to.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        fs::create_dir_all(parent)?;
    }
    // Claim the destination without replacing anything another transfer
    // may have finished there after the check above.
    let copied = match fs::hard_link(from, to) {
        Ok(()) => false,
        Err(e) if e.kind() == ErrorKind::AlreadyExists => return Err(e),
        Err(_) => {
            let mut source = fs::File::open(from)?;
            let mut dest = fs::File::create_new(to)?;
            let copied = io::copy(&mut source, &mut dest).and_then(|_| dest.sync_all());
            drop((source, dest));
            if let Err(err) = copied {
                let _ = fs::remove_file(to);
                return Err(err);
            }
            true
        }
    };
    let removed = fs::remove_file(from);
    if removed.is_err() {
        let _ = fs::remove_file(to);
    } else if copied {
        crate::platform::sys::quarantine(to, source_url);
    }
    removed
}
