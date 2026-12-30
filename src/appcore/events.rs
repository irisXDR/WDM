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

//! Engine-event handling, the interactive auth flow and virus scan.

use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::engine::{AuthReq, EngineEvent};
use crate::model::{DLState, DownloadItem, SiteLogin};
use crate::util;

use super::add::recategorize;
use super::{AppCore, Effect, PendingRename};

impl AppCore {
    // ---------------------------------------------------- interactive auth

    /// A probe/worker parked an item on 401/407: open D279 once per item;
    /// the 3rd+ unanswered prompt stops nagging until the user resumes by
    /// hand.
    fn on_auth_needed(&mut self, id: u64, host: String, realm: String, proxy: bool) {
        if self.items.iter().all(|i| i.id != id) {
            return;
        }
        if proxy {
            self.auth_407.insert(id);
        }
        if self.auth_open.contains(&id) {
            return; // a dialog for this item is already up
        }
        let attempt = {
            let c = self.auth_attempts.entry(id).or_insert(0);
            *c += 1;
            *c
        };
        if attempt > 3 {
            return;
        }
        self.auth_open.insert(id);
        self.emit(Effect::AuthPrompt {
            id,
            req: AuthReq { host, realm, proxy },
            retry: attempt > 1,
        });
    }

    /// D279 closed (OK or Cancel): a future failure may prompt again.
    pub fn auth_closed(&mut self, id: u64) {
        self.auth_open.remove(&id);
    }

    // ------------------------------------------------- .m3u playlists

    /// A finished `.m3u` linking to mp3 files offers them: one to download,
    /// or several to add to the list.
    fn offer_m3u(&mut self, id: u64, path: &std::path::Path) {
        if !path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("m3u"))
        {
            return;
        }
        let Some(it) = self.items.iter().find(|i| i.id == id) else {
            return;
        };
        let base = it.final_url.clone().unwrap_or_else(|| it.url.clone());
        let mut raw = vec![];
        use std::io::Read;
        if std::fs::File::open(path)
            .and_then(|f| f.take(1024 * 1024).read_to_end(&mut raw))
            .is_err()
        {
            return;
        }
        let urls = m3u_mp3_links(&String::from_utf8_lossy(&raw), &base);
        if urls.is_empty() {
            return;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_default();
        let text = if urls.len() == 1 {
            format!(
                "File {name} download complete.\nThis m3u file contains a web link to one mp3 file. Would you like to download this mp3 file?"
            )
        } else {
            format!(
                "File {name} download complete.\nThis m3u file contains one or more web links to mp3 files. Would you like to add these mp3 files to your download list?"
            )
        };
        self.emit(Effect::M3uPrompt { id, text, urls });
    }

    /// The m3u question's answer: one mp3 starts downloading; several go to
    /// the Main queue, which starts (its limits pace them).
    pub fn m3u_answer(&mut self, id: u64, urls: Vec<String>, yes: bool) {
        if !yes || urls.is_empty() {
            return;
        }
        let referer = self
            .items
            .iter()
            .find(|i| i.id == id)
            .map(|i| i.url.clone());
        if urls.len() == 1 {
            self.add_download(&urls[0], referer, true);
            return;
        }
        let mut seen = self.existing_url_set();
        for u in urls {
            if seen.insert(util::normalize_url(&u)) {
                self.add_download_queued(&u, referer.clone(), 1, super::AddMeta::default());
            }
        }
        self.queue_start(1);
    }

    // ------------------------------------------- resume refused → restart?

    /// Ask once per item whether to restart a download that cannot resume.
    fn on_restart_needed(&mut self, id: u64, changed: bool) {
        let Some(it) = self.items.iter().find(|i| i.id == id) else {
            return;
        };
        if !self.restart_open.insert(id) {
            return;
        }
        let ftp = it.url.to_ascii_lowercase().starts_with("ftp://");
        self.emit(Effect::RestartPrompt {
            id,
            text: restart_question(changed, ftp),
        });
    }

    /// The restart question's answer: Yes discards the partial data and
    /// starts over; No leaves the item parked.
    pub fn restart_answer(&mut self, id: u64, yes: bool) {
        self.restart_open.remove(&id);
        if yes && self.items.iter().any(|i| i.id == id) {
            self.redownload(&[id]);
        }
    }

    /// D391's answer: Yes takes the server's name (a finished file is
    /// renamed on disk, a running one gets `rename_to` and a save-dir
    /// retag); No or dismissed only marks `name_prompted`.
    pub fn name_mismatch_answer(&mut self, id: u64, server: &str, accept: bool) {
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.name_prompted = true;
            if accept {
                if it.state == DLState::Complete {
                    // finished before the answer: rename on disk now
                    let old = it.save_dir.join(&it.filename);
                    let dest = util::unique_path(&it.save_dir, server);
                    if std::fs::rename(&old, &dest).is_ok() {
                        it.filename = dest
                            .file_name()
                            .map(|f| f.to_string_lossy().to_string())
                            .unwrap_or_else(|| server.to_string());
                    }
                    recategorize(&self.settings, it, false);
                } else {
                    it.rename_to = Some(server.to_string());
                    // The engine already holds a clone: retag only, don't
                    // move save_dir out from under it.
                    recategorize(&self.settings, it, false);
                }
            }
        }
        self.save_state();
        if accept {
            self.emit(Effect::ListChanged);
        }
    }

    /// 401 OK from D279: credentials land on the item (and `site_logins`
    /// when Save was checked), then the item resumes.
    pub fn auth_login_ok(&mut self, id: u64, user: String, pass: String, save: bool) {
        if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
            it.login = Some((user.clone(), pass.clone()));
            // Unchecked "Save password" keeps creds in memory for this
            // session but strips them from disk.
            it.login_saved = save;
        }
        if save {
            // Site-login entry keyed on scheme+host with an empty path,
            // the shape the Sites Logins page writes.
            let host = self
                .items
                .iter()
                .find(|i| i.id == id)
                .map(|i| {
                    let sch = url::Url::parse(&i.url)
                        .map(|u| u.scheme().to_string())
                        .unwrap_or_else(|_| "http".into());
                    format!("{}://{}", sch, util::host_of(&i.url))
                })
                .unwrap_or_default();
            if !host.is_empty() {
                let entry = SiteLogin {
                    host,
                    path: String::new(),
                    user,
                    pass,
                };
                match self
                    .settings
                    .site_logins
                    .iter_mut()
                    .find(|l| l.host == entry.host && l.path.is_empty())
                {
                    Some(l) => *l = entry,
                    None => self.settings.site_logins.push(entry),
                }
            }
        }
        self.save_state();
        self.resume_one_inner(id);
    }

    /// 407 OK from D279: write the credentials into every proxy endpoint
    /// (persisted only when Save was checked), then resume every item
    /// parked on a 407.
    pub fn auth_proxy_ok(&mut self, user: String, pass: String, save: bool) {
        let cfg = {
            let mut c = self.engine.proxy.read().unwrap().cfg.clone();
            c.main.user = user.clone();
            c.main.pass = pass.clone();
            for e in [&mut c.adv_http, &mut c.adv_https, &mut c.adv_ftp]
                .into_iter()
                .flatten()
            {
                e.user = user.clone();
                e.pass = pass.clone();
            }
            if let Some(s) = c.socks.as_mut() {
                s.ep.user = user.clone();
                s.ep.pass = pass.clone();
            }
            c
        };
        self.engine.set_proxy(&cfg);
        if save {
            self.settings.proxy = cfg;
            self.save_state();
        }
        let ids: Vec<u64> = self.auth_407.drain().collect();
        for i in ids {
            self.resume_one_inner(i);
        }
    }

    // ------------------------------------------------------------ virus scan

    /// Run the configured virus scanner on a finished download. `%1`/
    /// `{file}` in the arg template becomes the quoted path. The scanner
    /// runs windowless and its outcome lands on the item's status via the
    /// engine event channel; only a spawn failure surfaces a UI warning.
    fn start_virus_scan(&mut self, id: u64, cmd: String, args: String, path: PathBuf) {
        let fs = path.to_string_lossy().to_string();
        let fsq = if fs.contains(' ') {
            format!("\"{}\"", fs)
        } else {
            fs
        };
        let tpl = if args.trim().is_empty() {
            "%1".to_string()
        } else {
            args
        };
        let argv: Vec<String> = tpl
            .split_whitespace()
            .map(|a| a.replace("%1", &fsq).replace("{file}", &fsq))
            .collect();
        let argline = argv.join(" ");
        // Same channel as the engine's own events, so the outcome lands on
        // the item identically on every platform.
        let engine = self.engine.clone();
        self.platform.spawn_scan(
            &cmd,
            &argline,
            &path,
            Box::new(move |status| {
                engine.ev(EngineEvent::State {
                    id,
                    state: DLState::Complete,
                    status,
                });
            }),
        );
    }

    // ------------------------------------------------------------ events

    pub(super) fn on_recorded_part(&mut self, part: crate::engine::RecordedDownloadPart) {
        let Some(parent) = self.item(part.id) else {
            return;
        };
        if let Some(index) = self
            .items
            .iter()
            .position(|item| item.save_path() == part.path)
        {
            if self.items[index].url == parent.url && self.items[index].state == DLState::Complete {
                let item = &mut self.items[index];
                if item.downloaded != part.bytes || item.total != Some(part.bytes) {
                    item.downloaded = part.bytes;
                    item.total = Some(part.bytes);
                    self.request_save();
                    self.emit(Effect::ListChanged);
                }
            }
            return;
        }
        let (Some(folder), Some(filename)) = (part.path.parent(), part.path.file_name()) else {
            return;
        };
        let mut item = DownloadItem::new(
            self.next_id,
            parent.url.clone(),
            folder.to_path_buf(),
            parent.category.clone(),
        );
        item.filename = filename.to_string_lossy().into_owned();
        item.orig_filename = item.filename.clone();
        item.category_pinned = parent.category_pinned;
        item.final_url = parent.final_url.clone();
        item.parent_page = parent.parent_page.clone();
        item.referer = parent.referer.clone();
        item.desc = parent.desc.clone();
        item.last_try = parent.last_try;
        item.total = Some(part.bytes);
        item.downloaded = part.bytes;
        item.state = DLState::Complete;
        item.status = "Complete".into();
        item.resumable = false;
        let id = item.id;
        self.next_id += 1;
        self.items.push(item);
        self.rebuild_url_index();
        self.request_save();
        self.emit(Effect::ListChanged);
        if self.settings.virus_check && !self.settings.virus_cmd.trim().is_empty() {
            self.start_virus_scan(
                id,
                self.settings.virus_cmd.clone(),
                self.settings.virus_args.clone(),
                part.path,
            );
        }
    }

    pub fn on_engine_event(&mut self, ev: EngineEvent) {
        match ev {
            EngineEvent::Info {
                id,
                final_url,
                filename,
                total,
                resumable,
                etag,
                last_modified,
            } => {
                let mut prompt = None;
                if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                    if it.sync_file.is_none()
                        && (it.filename == "index.html" || it.filename.is_empty())
                    {
                        it.filename = filename.clone();
                    } else if it.sync_file.is_none() && it.filename != filename
                        && it.orig_filename != filename
                        && !it.name_prompted
                        // Media items carry the page title; a CDN basename
                        // like "videoplayback" is never better, so don't
                        // prompt or auto-take.
                        && !(it.audio_url.is_some() || it.video_id().is_some() || it.variant.is_some())
                    {
                        if it.auto_server_name {
                            // Agent/batch add: nobody is watching to answer,
                            // so press Yes: save with the server's name.
                            it.rename_to = Some(filename.clone());
                            it.name_prompted = true;
                            // The engine already cloned this item: moving
                            // save_dir would strand the file in the old dir.
                            recategorize(&self.settings, it, false);
                        } else {
                            // Ask once per download when the server sends a different name.
                            prompt = Some((it.filename.clone(), filename.clone()));
                        }
                    }
                    it.final_url = Some(final_url);
                    it.total = total;
                    it.resumable = resumable;
                    // First probe's validators only: a later probe must not
                    // re-bless bytes from a changed file.
                    if it.sync_file.is_some() || it.etag.is_none() {
                        it.etag = etag;
                    }
                    if it.sync_file.is_some() || it.last_modified.is_none() {
                        it.last_modified = last_modified;
                    }
                }
                if let Some((cur, srv)) = prompt {
                    self.emit(Effect::NameMismatch {
                        id,
                        current: cur,
                        server: srv,
                    });
                }
                // Filename/size landing is a one-row change; only a filter
                // the row could drop out of needs a rebuild.
                if !self.row_changed(id) {
                    self.emit(Effect::ListChanged);
                }
            }
            EngineEvent::Progress {
                id,
                downloaded,
                speed,
                status,
                segs,
            } => {
                let stopped = self.user_stopped.contains(&id);
                if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                    it.downloaded = downloaded;
                    it.segments = segs;
                    // A stopped item's winding-down task doesn't get to
                    // repaint it as running.
                    if !stopped {
                        it.speed = speed;
                        if it.status != status {
                            it.status = status;
                            self.download_list_revision =
                                self.download_list_revision.wrapping_add(1);
                        }
                    }
                }
            }
            // The user stopped this item: what its old task still reports
            // on the way out (it connected, it's downloading, the cancel
            // looked like an error, it wants a login) is stale. Only a
            // real finish counts.
            EngineEvent::State { id, state, .. }
                if self.user_stopped.contains(&id) && state != DLState::Complete => {}
            EngineEvent::AuthNeeded { id, .. } | EngineEvent::RestartNeeded { id, .. }
                if self.user_stopped.contains(&id) => {}
            EngineEvent::State { id, state, status } => {
                if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                    it.state = state;
                    if !it.remember_speed_limit
                        && matches!(state, DLState::Paused | DLState::Stopped | DLState::Error)
                    {
                        it.speed_limit_kbs = None;
                    }
                    it.status = status;
                    it.speed = 0;
                    if state == DLState::Error {
                        it.tries = it.tries.saturating_add(1);
                        if let Some(qid) = it.queue {
                            self.retry_after
                                .insert(id, Instant::now() + Duration::from_secs(30));
                            if let Some(queue) =
                                self.queues.iter_mut().find(|q| q.id == qid && q.running)
                            {
                                if let Some(pos) = queue.items.iter().position(|&member| member == id) {
                                    queue.items[pos..].rotate_left(1);
                                }
                            }
                        }
                    } else if state == DLState::Complete {
                        if let Some(original) = it.sync_file.take() {
                            it.downloaded = original.bytes;
                            it.total = Some(original.bytes);
                            it.etag = original.etag;
                            it.last_modified = original.last_modified;
                            if original.validator_url.is_some() {
                                it.final_url = original.validator_url;
                            }
                        }
                    }
                }
                // Terminal states must survive a restart — without this
                // an Error/Paused download resurrected as "Resolving".
                if state == DLState::Error {
                    self.play_sound(&self.settings.sounds.failed.clone());
                }
                self.request_save();
                if !self.row_changed(id) {
                    self.emit(Effect::ListChanged);
                }
                self.emit(Effect::StatusChanged);
                self.pump_queues();
            }
            EngineEvent::AuthNeeded {
                id,
                host,
                realm,
                proxy,
            } => {
                self.on_auth_needed(id, host, realm, proxy);
            }
            EngineEvent::RestartNeeded { id, changed } => {
                self.on_restart_needed(id, changed);
            }
            EngineEvent::Complete { id, path, bytes } => {
                if self.item(id).is_none() {
                    return;
                }
                if self
                    .items
                    .iter_mut()
                    .find(|it| it.id == id)
                    .is_some_and(|it| std::mem::take(&mut it.hang_up_on_complete))
                {
                    self.platform.hang_up();
                }
                // Command-line `/q`: the last such download exits WDM.
                if !self.exit_after.is_empty() {
                    let url = self
                        .items
                        .iter()
                        .find(|i| i.id == id)
                        .map(|i| util::normalize_url(&i.url));
                    if let Some(u) = url {
                        if self.exit_after.remove(&u) && self.exit_after.is_empty() {
                            self.pending_exit = true;
                        }
                    }
                }
                let mut path = path;
                let mut done_name = String::new();
                // A rename that loses the first try defers to `tick` —
                // the AV/indexer window is real, but sleeping up to a
                // second here freezes the UI thread that drives `tick`.
                let mut deferred: Option<PendingRename> = None;
                if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                    it.sync_file = None;
                    it.state = DLState::Complete;
                    it.status = "Complete".into();
                    it.downloaded = bytes;
                    it.speed = 0;
                    it.total = Some(bytes);
                    // user accepted the server's file name → rename on disk
                    // The engine may already have written that very name
                    // (HLS output is renamed to .ts/.mp4 before the Info
                    // event) — "renaming" a file onto itself would bump
                    // it to "name (1).ext".
                    let already = it
                        .rename_to
                        .as_deref()
                        .is_some_and(|n| path == it.save_dir.join(n));
                    if already {
                        it.rename_to = None;
                    }
                    let manual_move = it.move_to.is_some();
                    let target = it.move_to.take().or_else(|| {
                        it.rename_to
                            .take()
                            .map(|name| util::unique_path(&it.save_dir, &name))
                    });
                    if let Some(dest) = target.filter(|target| *target != path) {
                        if super::control::move_file(
                            &path,
                            &dest,
                            it.final_url.as_deref().unwrap_or(&it.url),
                        )
                        .is_ok()
                        {
                            path = dest.clone();
                        } else {
                            deferred = Some(PendingRename {
                                id,
                                src: path.clone(),
                                dest,
                                tries: 0,
                                next_try: Instant::now() + Duration::from_millis(100),
                                manual_move,
                            });
                        }
                    }
                    // The engine may have collision-bumped the name
                    // (unique_path) — always point the item at the
                    // file that actually exists on disk, else Open /
                    // Delete files / Redownload act on a stranger's
                    // file.
                    if let Some(f) = path.file_name() {
                        it.filename = f.to_string_lossy().to_string();
                    }
                    if let Some(d) = path.parent() {
                        it.save_dir = d.to_path_buf();
                    }
                    done_name = it.disp_name().to_string();
                }
                if let Some(p) = deferred {
                    self.pending_renames.push(p);
                }
                self.request_save();
                if !self.row_changed(id) {
                    self.emit(Effect::ListChanged);
                }
                self.emit(Effect::StatusChanged);
                self.queue_notify(done_name);
                self.play_sound(&self.settings.sounds.complete.clone());
                // Virus check: run the configured scanner on the finished
                // file; report back through the engine event channel so
                // the item's status shows the scan outcome.
                {
                    let (vc, vcmd, vargs) = (
                        self.settings.virus_check,
                        self.settings.virus_cmd.clone(),
                        self.settings.virus_args.clone(),
                    );
                    if vc && !vcmd.trim().is_empty() {
                        self.start_virus_scan(id, vcmd, vargs, path.clone());
                    }
                }
                self.offer_m3u(id, &path);
                let completion = self.transfer_completion(id);
                self.transfer_completion.remove(&id);
                if completion.open_file && self.item(id).is_some() {
                    self.platform.open_path(&path);
                }
                if completion.show_dialog {
                    self.emit(Effect::DownloadComplete {
                        id,
                        path,
                        force: false,
                    });
                }
                if let Some((action, force)) = completion.power {
                    self.request_power(
                        super::notices::PowerOrigin::Download,
                        action,
                        force,
                        completion.exit_after,
                    );
                } else if completion.exit_after {
                    self.pending_exit = true;
                }
                self.pump_queues();
                if let Some(qid) = self.item(id).and_then(|it| it.queue) {
                    if self.queues.iter().any(|q| q.id == qid && !q.periodic) {
                        self.remove_from_queue(&[id]);
                    }
                }
            }
            EngineEvent::Validators {
                id,
                etag,
                last_modified,
            } => {
                // The server file changed and the engine restarted from
                // zero — overwrite, unlike Info's first-wins rule.
                if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                    it.etag = etag;
                    it.last_modified = last_modified;
                }
            }
        }
    }
}

/// Resume failure prompts distinguish ignored ranges, changed files,
/// and FTP servers that refuse REST.
pub fn restart_question(changed: bool, ftp: bool) -> String {
    if changed {
        concat!(
            "The file last modified date has been changed on the server.\n",
            "Would you like to download this file from the beginning?"
        )
        .into()
    } else if ftp {
        concat!(
            "Cannot download this file, maybe this ftp server doesn't support download ",
            "resume. Would you like to download the file from the beginning?"
        )
        .into()
    } else {
        concat!(
            "When trying to resume the download, Web Download Manager got a response ",
            "from the server that it doesn't support resuming the download.\n",
            "It's possible that it's a temporary error of the server, and you will be ",
            "able to resume the file at a later time, but at this time WDM can download ",
            "this file from the beginning.\n\n",
            "Do you want to download this file from the beginning?"
        )
        .into()
    }
}

/// The mp3 links in an `.m3u` playlist, resolved against the playlist's
/// own address, each once.
pub fn m3u_mp3_links(text: &str, base: &str) -> Vec<String> {
    let base = url::Url::parse(base).ok();
    let mut out: Vec<String> = vec![];
    for line in text.lines() {
        let l = line.trim().trim_start_matches('\u{feff}');
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let Some(u) = url::Url::parse(l)
            .ok()
            .or_else(|| base.as_ref().and_then(|b| b.join(l).ok()))
        else {
            continue;
        };
        let web = matches!(u.scheme(), "http" | "https" | "ftp");
        if web && u.path().to_ascii_lowercase().ends_with(".mp3") && !out.contains(&u.to_string()) {
            out.push(u.to_string());
        }
    }
    out
}
