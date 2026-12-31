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

//! Add flow, duplicate policy, and category/dir/login/checksum helpers.

use std::path::PathBuf;

use serde_json::Value;

use crate::engine::{link_details_address, probe_link_details, EngOpts};
use crate::model::{dup_mode, DLState, DownloadItem, Settings, DUP_NUMBERED};
use crate::util;

use super::{AddMeta, AppCore, CliAdd, DupAdd, Effect};

pub(super) fn valid_pair_addresses(video: &str, audio: &str) -> bool {
    [video, audio].iter().all(|address| {
        util::download_url(address).is_some_and(|url| matches!(url.scheme(), "http" | "https"))
    })
}

impl NewDownload {
    /// Captured cookies, headers, form data and checksums belong to this
    /// resource; a manually edited address starts a fresh request.
    pub fn captured_for(&self, address: &str) -> Option<&Self> {
        (self.url.trim() == address.trim()).then_some(self)
    }
}

fn apply_request_context(it: &mut DownloadItem, meta: &mut AddMeta) {
    // Browser-captured jar/UA stored on the item so every request (probe,
    // segments, resume) replays them. The engine host-guards cookies at
    // request time, so storing them is safe even if the add URL is not the
    // page origin.
    it.hang_up_on_complete = meta.hang_up;
    it.cookies = meta.cookies.take().filter(|c| !c.trim().is_empty());
    it.user_agent = meta.user_agent.take().filter(|u| !u.trim().is_empty());
    it.post_body = meta.post_body.take().filter(|p| !p.is_empty());
    it.post_type = meta.post_type.take().filter(|p| !p.is_empty());
    it.req_headers = meta.req_headers.take().filter(|h| !h.is_empty());
    it.browser_proxy = meta.browser_proxy.take().filter(|p| !p.is_empty());
    it.audio_url = meta.audio_url.take().filter(|p| !p.is_empty());
    it.sabr = meta.sabr.take();
    it.variant = meta.variant.take().filter(|p| !p.is_empty());
    it.yt_vid = meta.yt_vid.take().filter(|p| !p.is_empty());
    it.orig_url = meta
        .orig_url
        .take()
        .filter(|o| !o.is_empty() && *o != it.url);
    it.cookie_host = meta.cookie_host.take().filter(|h| !h.is_empty());
}

impl AppCore {
    pub fn remember_category_dir(&mut self, category: &str, dir: &str) {
        if dir.is_empty() {
            return;
        }
        if let Some(c) = self
            .settings
            .categories
            .iter_mut()
            .find(|c| c.name == category)
        {
            c.dir = Some(PathBuf::from(dir));
            self.request_save();
        }
    }

    pub fn add_download(&mut self, url: &str, referer: Option<String>, start: bool) -> u64 {
        // Non-dialog callers (CLI, queue adds) have nobody to answer the
        // server-name prompt: take the server's name automatically.
        self.add_download_ex(
            url,
            referer,
            start,
            None,
            None,
            None,
            true,
            None,
            AddMeta::default(),
        )
    }

    /// Add with caller-supplied overrides. These must land on the item
    /// BEFORE `engine.start` clones it: the engine derives the part,
    /// sidecar and final paths from `filename`/`save_dir`, so setting them
    /// later leaves it writing a different file than the UI shows.
    /// `auto_name` accepts the server's filename without prompting.
    #[allow(clippy::too_many_arguments)]
    pub fn add_download_ex(
        &mut self,
        url: &str,
        referer: Option<String>,
        start: bool,
        filename: Option<String>,
        save_dir: Option<PathBuf>,
        desc: Option<String>,
        auto_name: bool,
        checksum: Option<String>,
        meta: AddMeta,
    ) -> u64 {
        self.submit_download(DupAdd {
            url: url.to_owned(),
            referer,
            start,
            filename,
            save_dir,
            desc,
            auto_name,
            checksum,
            meta,
            ..Default::default()
        })
    }

    /// Start a plain HTTP GET for a File Info dialog. Queue-only adds and
    /// non-idempotent forms wait for the normal submit action.
    pub fn prepare_dialog_download(
        &self,
        request: &NewDownload,
    ) -> Option<crate::engine::PreparedGet> {
        let url = util::download_url(&request.url)?;
        if !self.settings.start_while_choosing
            || self.settings.add_only_queue
            || request.queue.is_some()
            || !matches!(url.scheme(), "http" | "https")
            || request.meta.post_body.is_some()
            || request.meta.audio_url.is_some()
            || request.meta.yt_vid.is_some()
            || request.meta.sabr.is_some()
            || self.find_duplicate(&request.url).is_some()
            || url.path().to_ascii_lowercase().ends_with(".f4m")
        {
            return None;
        }
        let (on, cap, _, used) = self.engine.quota.state();
        if on && cap != 0 && used >= cap {
            return None;
        }
        let mut item = DownloadItem::new(0, request.url.clone(), PathBuf::new(), String::new());
        item.referer = request.referer.clone();
        item.login = login_for(&self.settings, &request.url);
        apply_request_context(&mut item, &mut request.meta.clone());
        let opts = EngOpts::for_url(&self.settings, &request.url, &self.engine.proxy);
        Some(crate::engine::PreparedGet::begin(item, opts))
    }

    pub fn submit_download(&mut self, add: DupAdd) -> u64 {
        self.add_download_inner(add, None)
    }

    fn add_download_inner(&mut self, add: DupAdd, force_mode: Option<u8>) -> u64 {
        let url = &add.url;
        // "If a duplicate download link is added:" (D298). Normalized
        // comparison catches case/port/fragment variants. Mode 1 (ask) only
        // applies to interactive adds: inside a batch a popup per duplicate
        // would bury the UI, so it degrades to "numbered file name".
        let dup_idx = match &add.meta.sabr {
            Some(spec) => self.find_sabr_selection(add.meta.yt_vid.as_deref(), spec),
            None if crate::engine::hds_selection(add.meta.variant.as_deref()).is_some() => {
                let normalized = util::normalize_url(url);
                self.items.iter().position(|item| {
                    item.variant == add.meta.variant && util::normalize_url(&item.url) == normalized
                })
            }
            None => {
                if let Some(audio) = add.meta.audio_url.as_deref().filter(|s| !s.is_empty()) {
                    let video = util::normalize_url(url);
                    let audio = util::normalize_url(audio);
                    self.items.iter().position(|item| {
                        item.audio_url.as_deref().is_some_and(|saved| {
                            util::normalize_url(&item.url) == video
                                && util::normalize_url(saved) == audio
                        })
                    })
                } else {
                    self.find_duplicate(url).and_then(|first| {
                        if self.items[first].audio_url.is_none() {
                            Some(first)
                        } else {
                            let video = util::normalize_url(url);
                            self.items.iter().position(|item| {
                                item.audio_url.is_none() && util::normalize_url(&item.url) == video
                            })
                        }
                    })
                }
            }
        };
        let mode =
            dup_idx.map(|_| force_mode.unwrap_or_else(|| dup_mode(self.settings.dup_action)));
        if let Some(existing) = dup_idx.map(|i| self.items[i].id) {
            match mode {
                Some(1) if self.suspend_saves == 0 => {
                    self.emit(Effect::DupPrompt {
                        add,
                        exist_id: existing,
                    });
                    return 0;
                }
                Some(4) => {
                    self.reuse_download(existing, add.queue, add.start, add.meta.hang_up);
                    return existing;
                }
                _ => {}
            }
        }
        let DupAdd {
            referer,
            parent_page,
            mut start,
            filename,
            save_dir,
            desc,
            auto_name,
            checksum,
            mut meta,
            prepared,
            category,
            queue,
            ..
        } = add;
        let direct_start = start;
        let id = self.next_id;
        self.next_id += 1;
        let ext = util::ext_of(&util::filename_from_url(url));
        // Site-pattern category assignment wins over the extension rule.
        let cat = self.settings.category_for_url(url, &ext);
        let dir = cat.dir_or(&self.settings.download_dir);
        let mut it = DownloadItem::new(id, url.to_string(), dir, cat.name.clone());
        it.referer = referer;
        it.parent_page = parent_page;
        it.login = login_for(&self.settings, url);
        apply_request_context(&mut it, &mut meta);
        if let Some(ip) = meta.server_ip.as_deref().and_then(|ip| ip.parse().ok()) {
            crate::net::prefer_ip(&util::host_of(&it.url), ip);
        }
        it.auto_server_name = auto_name;
        let auto_dir = save_dir.is_none();
        if let Some(d) = save_dir {
            it.save_dir = d;
        }
        if let Some(f) = filename {
            it.filename = util::sanitize_filename(&f);
        }
        if let Some(spec) = it.sabr.as_ref() {
            let stem = std::path::Path::new(&it.filename)
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("YouTube video");
            it.filename = format!("{stem}.{}", spec.extension());
        }
        // The engine names the completed file from the actual media
        // containers.
        if let Some(audio) = it.audio_url.as_deref().filter(|_| !it.filename.is_empty()) {
            let audio_ext = util::ext_of(&util::filename_from_url(audio));
            let extension = if ext == "ts" && matches!(audio_ext.as_str(), "aac" | "adts") {
                ".ts"
            } else {
                ".mp4"
            };
            let fl = it.filename.to_ascii_lowercase();
            let media = [
                ".mp4", ".mkv", ".webm", ".ts", ".m3u8", ".mpd", ".mov", ".m4v",
            ]
            .iter()
            .find(|e| fl.ends_with(**e))
            .map(|e| e.len());
            match media {
                Some(_) if fl.ends_with(extension) => {}
                Some(n) => it.filename.replace_range(it.filename.len() - n.., extension),
                None if util::ext_of(&it.filename).is_empty() => {
                    it.filename.push_str(extension);
                }
                _ => {}
            }
        }
        it.filename = util::download_filename(&it.filename);
        // The filename override can change what the file IS (a CDN URL
        // ending "/compatible" is General until the real .pdf/.zip name
        // lands), so re-derive category and auto dir now.
        if let Some(category) = category
            .and_then(|name| self.settings.categories.iter().find(|c| c.name == name))
        {
            it.category.clone_from(&category.name);
            it.category_pinned = true;
            if auto_dir {
                it.save_dir = category.dir_or(&self.settings.download_dir);
            }
        } else {
            recategorize(&self.settings, &mut it, auto_dir);
        }
        if let Some(d) = desc {
            it.desc = d;
        }
        it.checksum = normalize_checksum(checksum.as_deref());
        // Duplicate policy for the modes that add an item: 0 parks it, 2
        // starts it regardless of the caller's flag, 3 replaces the
        // existing file at finalization.
        match mode {
            Some(3) => it.overwrite = true,
            Some(2) => start = true,
            Some(0) => start = false,
            _ => {}
        }
        if queue.is_some() && !direct_start {
            start = false;
        }
        // "Parts in temp": keep .wdmpart/.wdm under temp_dir/<bucket>
        // instead of beside the destination; per-save-dir buckets keep the
        // dedup guarantee the collision check made.
        if self.settings.parts_in_temp && !self.settings.temp_dir.as_os_str().is_empty() {
            it.part_dir = Some(self.settings.temp_dir.join(dir_bucket(&it.save_dir)));
        }
        // Two items with the same save_dir+filename would share one
        // .wdmpart, so workers would write overlapping ranges into one
        // file. Bump the name ("name (n).ext") until it is
        // unique among items and live part files. An `overwrite` item
        // keeps a name held only by a COMPLETED item or the finished file
        // itself (that is what it replaces); a live .wdmpart or in-flight
        // owner still forces the bump.
        if !it.filename.is_empty() {
            // The un-bumped name, recorded before renumbering: the Info
            // event compares the server's filename against this too, or a
            // bumped duplicate would "rename" back to the taken name and
            // bounce to the next number.
            it.orig_filename = it.filename.clone();
            let work = it.work_dir().clone();
            let collides = |items: &[DownloadItem], name: &str| {
                items.iter().any(|x| {
                    x.work_dir() == &work
                        && x.filename == name
                        && !(it.overwrite && x.state == DLState::Complete)
                }) || work.join(format!("{}.wdmpart", name)).exists()
            };
            if collides(&self.items, &it.filename) {
                for n in 1u32.. {
                    let cand = util::numbered_filename(&it.filename, n);
                    if !collides(&self.items, &cand) {
                        it.filename = cand;
                        break;
                    }
                }
            }
        }
        // Per-site connection-limit override keyed on this item's URL.
        let mut eopts = EngOpts::for_url(&self.settings, url, &self.engine.proxy);
        eopts.prepared = prepared;
        let show_progress = self.settings.show_progress && self.suspend_saves == 0;
        if start {
            it.state = DLState::Resolving;
            it.status = "Connecting".into();
            self.user_stopped.remove(&id);
            self.engine.start(it.clone(), eopts);
            if show_progress {
                self.emit(Effect::ShowProgress(id));
            }
        } else {
            it.state = DLState::Stopped;
            it.status = "Stopped".into();
        }
        let nu = util::normalize_url(&it.url);
        let pos = self.items.len();
        self.items.push(it);
        // First position wins: an already-indexed URL keeps its earliest
        // slot.
        self.url_index.entry(nu).or_insert(pos);
        self.url_index_len = self.items.len();
        if let Some((qid, go)) = queue {
            self.assign_added_item(id, qid, go);
        } else {
            self.save_state();
        }
        self.emit(Effect::ListChanged);
        id
    }

    /// Queue-add (extension "send to queue" / batch adds). The item is
    /// created stopped and handed to `queue`; Main for callers that never
    /// picked one (drag/drop, imports).
    pub fn add_download_queued(
        &mut self,
        url: &str,
        referer: Option<String>,
        queue: u64,
        meta: AddMeta,
    ) -> u64 {
        self.submit_download(DupAdd {
            url: url.to_owned(),
            referer,
            auto_name: true,
            meta,
            queue: Some((queue, false)),
            ..Default::default()
        })
    }

    /// Resolve a pipe `queue` value to a queue id: strings match queue
    /// names case-insensitively (a numeric string also resolves as an id),
    /// numbers are ids, anything unresolvable falls back to Main. A typo'd
    /// queue name is never an error.
    pub fn queue_id_for(&self, v: &Value) -> u64 {
        let id = match v {
            Value::String(s) => {
                let s = s.trim();
                self.queues
                    .iter()
                    .find(|q| q.name.eq_ignore_ascii_case(s))
                    .map(|q| q.id)
                    .or_else(|| {
                        s.parse::<u64>()
                            .ok()
                            .filter(|i| self.queues.iter().any(|q| q.id == *i))
                    })
            }
            Value::Number(n) => n
                .as_u64()
                .filter(|i| self.queues.iter().any(|q| q.id == *i)),
            _ => None,
        };
        // id 1 is the Main queue `store::load_queues` always ensures.
        id.unwrap_or(1)
    }

    pub(crate) fn find_sabr_selection(
        &self,
        video_id: Option<&str>,
        spec: &crate::engine::SabrRequest,
    ) -> Option<usize> {
        self.items.iter().position(|item| {
            item.yt_vid.as_deref() == video_id
                && item.sabr.as_ref().is_some_and(|old| old.same_formats(spec))
        })
    }

    /// First items-list slot holding the same download address —
    /// normalized comparison (case/default-port/fragment-insensitive,
    /// query kept). One helper so every add path detects the same dup.
    /// Hash lookup over `url_index` — rebuilt by the only items
    /// mutation sites, same first-position semantics. `items` is
    /// `pub` and a caller can mutate it directly: when the recorded
    /// length no longer matches the index can't be trusted, and when
    /// an indexed slot doesn't verify against the probe the position
    /// is stale — both fall back to the linear scan the index
    /// replaced. A miss with a current index means "not present" —
    /// scanning there would restore the O(n²) import path the index
    /// removed. Never returns a stale position; never panics.
    /// (Rewriting `items[i].url` in place is a structural change too —
    /// the doc on `items` covers it; no length check can detect it.)
    pub fn find_duplicate(&self, url: &str) -> Option<usize> {
        let n = util::normalize_url(url);
        if self.url_index_len == self.items.len() {
            if let Some(&p) = self.url_index.get(&n) {
                if self
                    .items
                    .get(p)
                    .is_some_and(|x| util::normalize_url(&x.url) == n)
                {
                    return Some(p);
                }
                // Same-length mutation left a stale position — scan.
                return self
                    .items
                    .iter()
                    .position(|x| util::normalize_url(&x.url) == n);
            }
            // Prove in debug builds the invariant the fast path relies
            // on: a miss really is "not present". Fails the test suite if
            // a future mutation path skips the index rebuild. The scan is
            // quadratic across a bulk import, so big lists are trusted —
            // the mutation-path tests all exercise small ones.
            #[cfg(debug_assertions)]
            if self.items.len() <= 256 {
                debug_assert!(
                    !self.items.iter().any(|x| util::normalize_url(&x.url) == n),
                    "url_index stale: items mutated without rebuild_url_index"
                );
            }
            return None;
        }
        self.items
            .iter()
            .position(|x| util::normalize_url(&x.url) == n)
    }

    /// D298's pick applied to the deferred add. Picks: 0 add numbered
    /// (honors the caller's start flag — a plain add), 3 add +
    /// overwrite, 4 reuse the existing item.
    pub fn dup_apply(&mut self, mode: u8, add: DupAdd, exist_id: u64) {
        if mode == 4 {
            self.reuse_download(exist_id, add.queue, add.start, add.meta.hang_up);
            return;
        }
        let mode = if mode == 3 { 3 } else { DUP_NUMBERED };
        self.add_download_inner(add, Some(mode));
    }

    fn assign_added_item(&mut self, id: u64, qid: u64, start: bool) {
        let qid = if self.queues.iter().any(|q| q.id == qid) {
            qid
        } else {
            1
        };
        let assigned = self.assign_queue(&[id], qid);
        if start && !assigned.is_empty() {
            self.queue_start(qid);
        }
    }

    fn reuse_download(
        &mut self,
        id: u64,
        queue: Option<(u64, bool)>,
        direct_start: bool,
        hang_up: bool,
    ) {
        if hang_up {
            if let Some(it) = self
                .items
                .iter_mut()
                .find(|i| i.id == id && i.state != DLState::Complete)
            {
                it.hang_up_on_complete = true;
                self.save_state();
            }
        }
        if let Some((qid, start)) = queue {
            self.assign_added_item(id, qid, start);
            if direct_start && self.suspend_saves == 0 {
                self.dup_resume(id);
            }
        } else if self.suspend_saves == 0 {
            self.dup_resume(id);
        }
    }

    /// Mode-4 "resume existing / show complete": never adds a row —
    /// finished ⇒ the Download-complete dialog, else resume; either
    /// way the existing row is selected.
    fn dup_resume(&mut self, id: u64) {
        let done = self
            .items
            .iter()
            .find(|i| i.id == id)
            .map(|i| (i.state == DLState::Complete, i.save_path()));
        self.emit(Effect::SelectRow(id));
        match done {
            Some((true, path)) => self.emit(Effect::DownloadComplete {
                id,
                path,
                force: true,
            }),
            _ => self.resume_one(id),
        }
    }
}

// ---------------------------------------------------------------- free fns

/// Expected content hash as `"algo:hex"` (md5/sha1/sha256; bare hex
/// infers the algorithm from length). Verified before Complete.
pub(crate) fn normalize_checksum(raw: Option<&str>) -> Option<String> {
    let raw = raw?.trim();
    let (algo, hex) = match raw.split_once([':', ' ']) {
        Some((a, h)) => (a.trim().to_lowercase(), h.trim()),
        None => match raw.len() {
            32 => ("md5".to_string(), raw),
            40 => ("sha1".to_string(), raw),
            64 => ("sha256".to_string(), raw),
            _ => return None,
        },
    };
    if !matches!(
        algo.as_str(),
        "md5" | "sha1" | "sha256" | "sha-1" | "sha-256"
    ) {
        return None;
    }
    if hex.is_empty() || !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    let algo = algo.replace('-', "");
    Some(format!("{}:{}", algo, hex.to_lowercase()))
}

/// Stable bucket name for a save_dir so `parts_in_temp` items get their
/// own temp subfolder — FNV-1a of the lowercased path.
pub(crate) fn dir_bucket(dir: &std::path::Path) -> String {
    let mut h = 0xcbf29ce484222325u64;
    for b in dir.to_string_lossy().to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{:08x}", h & 0xFFFF_FFFF)
}

/// Re-derive an item's category from its effective filename — called
/// when a name override or the server's filename changes what the file
/// actually is (e.g. a CDN URL ending "/compatible" carrying a PDF).
/// `move_dir` also moves `save_dir` — but only when it still equals the
/// old category's auto-assigned dir, so a caller- or user-picked
/// destination is never relocated.
pub(crate) fn recategorize(st: &Settings, it: &mut DownloadItem, move_dir: bool) {
    if it.category_pinned && st.categories.iter().any(|c| c.name == it.category) {
        return;
    }
    it.category_pinned = false;
    // Site-pattern assignment wins over the extension rule here too.
    let cat = st.category_for_url(&it.url, &util::ext_of(it.disp_name()));
    if cat.name == it.category {
        return;
    }
    if move_dir {
        let auto = st
            .categories
            .iter()
            .find(|c| c.name == it.category)
            .map(|c| c.dir_or(&st.download_dir))
            .unwrap_or_else(|| st.download_dir.clone());
        if it.save_dir == auto {
            it.save_dir = cat.dir_or(&st.download_dir);
        }
    }
    it.category = cat.name.clone();
}

/// Pipe-supplied `save_dir` must resolve under a known root — the
/// configured download dir, a category dir, or temp. A remote caller
/// doesn't get to pick Startup folders or arbitrary paths. Missing
/// dirs normalize lexically (std::path::absolute strips `.`/`..`).
pub(crate) fn allowed_save_dir(dir: &PathBuf, st: &Settings) -> bool {
    use std::path::Component;
    // A `..` is a traversal attempt outright — std::path::absolute
    // does NOT resolve it on Unix, so it must never reach the
    // starts_with check below.
    if dir.components().any(|c| matches!(c, Component::ParentDir)) {
        return false;
    }
    // Normalize so the same dir spelled differently compares equal:
    // canonicalize() only works on existing paths, so find the deepest
    // EXISTING ancestor (this resolves symlinks and Windows 8.3 short
    // names there — macOS /var→/private/var, %TEMP% RUNNER~1) and
    // re-append the not-yet-created tail verbatim. Comparing a
    // canonicalized ancestor against an un-canonicalized root (or the
    // reverse) was the WDM-007 false-reject; comparing un-resolved
    // paths was the traversal hole.
    let norm = |p: &PathBuf| -> Option<PathBuf> {
        let abs = std::path::absolute(p).ok()?;
        let mut existing = abs.clone();
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        while !existing.exists() {
            match existing.file_name() {
                Some(n) => {
                    tail.push(n.to_os_string());
                    existing.pop();
                }
                None => break,
            }
        }
        let mut out = existing.canonicalize().unwrap_or(existing);
        for c in tail.iter().rev() {
            out.push(c);
        }
        // canonicalize() returns verbatim \\?\ paths on Windows — strip
        // the prefix so both sides compare in the same form (WDM-007).
        let s = out.as_os_str().to_string_lossy();
        if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
            return Some(PathBuf::from(format!(r"\\{}", rest)));
        }
        match s.strip_prefix(r"\\?\") {
            Some(rest) => Some(PathBuf::from(rest)),
            None => Some(out),
        }
    };
    let d = match norm(dir) {
        Some(d) if !d.as_os_str().is_empty() => d,
        _ => return false,
    };
    let mut roots = vec![st.download_dir.clone(), st.temp_dir.clone()];
    for c in &st.categories {
        if let Some(cd) = &c.dir {
            roots.push(cd.clone());
        }
    }
    roots.iter().filter_map(norm).any(|r| d.starts_with(&r))
}

/// Stored logins are `scheme://host` + an optional path prefix
/// (D146's "Server/path" edit). Host matches exactly or on a dot
/// boundary; a non-empty stored path only matches URLs under it.
pub(crate) fn login_for(st: &Settings, url: &str) -> Option<(String, String)> {
    let host = util::host_of(url);
    let scheme = url::Url::parse(url)
        .map(|u| u.scheme().to_string())
        .unwrap_or_default();
    let upath = url::Url::parse(url)
        .map(|u| u.path().to_string())
        .unwrap_or_else(|_| "/".into());
    st.site_logins
        .iter()
        .find(|l| {
            let lh = {
                let h = util::host_of(&l.host);
                // Bare-host rows store no scheme, so Url::parse can't
                // read a host out of them — compare the row text
                // itself (legacy rows, per the comment below).
                if h.is_empty() {
                    l.host.trim().to_lowercase()
                } else {
                    h
                }
            };
            let host_ok = !lh.is_empty() && (host == lh || host.ends_with(&format!(".{}", lh)));
            if !host_ok {
                return false;
            }
            // Keys are stored "scheme://host" — an http row must not
            // answer an https URL (B29). Legacy bare-host rows carry no
            // scheme and still match either.
            let lsch = url::Url::parse(&l.host)
                .map(|u| u.scheme().to_string())
                .unwrap_or_default();
            if !lsch.is_empty() && lsch != scheme {
                return false;
            }
            let p = l.path.trim().trim_end_matches('/');
            // Path prefix needs a '/' boundary — a stored "/pub" must
            // not authorise "/publicity" (WDM-021).
            p.is_empty() || upath == p || upath.starts_with(&format!("{}/", p))
        })
        .map(|l| (l.user.clone(), l.pass.clone()))
}

// Re-exported for callers that reach this module first.
pub use super::types::NewDownload;

// ------------------------------------------------------------ url lists

fn shortcut_text(bytes: &[u8], mac_bookmark: bool) -> Option<String> {
    let text = if bytes.starts_with(&[0xff, 0xfe]) || bytes.starts_with(&[0xfe, 0xff]) {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let little = bytes[0] == 0xff;
        let utf16: Vec<_> = bytes[2..]
            .as_chunks::<2>().0.iter()
            .map(|c| {
                if little {
                    u16::from_le_bytes([c[0], c[1]])
                } else {
                    u16::from_be_bytes([c[0], c[1]])
                }
            })
            .collect();
        String::from_utf16(&utf16).ok()?
    } else {
        std::str::from_utf8(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
            .ok()?
            .to_owned()
    };
    if !mac_bookmark {
        return Some(text);
    }
    let doc = roxmltree::Document::parse_with_options(
        &text,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .ok()?;
    let entries = doc
        .root_element()
        .children()
        .find(|n| n.has_tag_name("dict"))?;
    let key = entries
        .children()
        .find(|n| n.has_tag_name("key") && n.text() == Some("URL"))?;
    key.next_sibling_element()
        .filter(|n| n.has_tag_name("string"))?
        .text()
        .map(str::to_owned)
}

/// One complete clipboard URL for the manual Add URL dialog, not a batch import.
pub fn clipboard_download_url(text: &str) -> Option<&str> {
    let address = text.trim();
    if address.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return None;
    }
    util::download_url(address).map(|_| address)
}

/// Parse dropped/pasted text — .url INI ("URL=") or bare http(s)/ftp
/// links — into candidate URLs. Caps at 100 per call so a dragged
/// 40 MB log file can't flood the list.
pub fn parse_drop_urls(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        for tok in line.split_whitespace() {
            if out.len() >= 100 {
                return out;
            }
            let u = tok.strip_prefix("URL=").unwrap_or(tok).trim();
            // URLs scanned out of prose/logs often carry trailing
            // punctuation that was never part of the link.
            let u = u
                .trim_end_matches([',', ';', ')', ']', '>', '"', '\''])
                .trim_start_matches(['(', '<', '"', '\'']);
            if util::download_url(u).is_some() {
                out.push(u.to_string());
            }
        }
    }
    out
}

pub use crate::engine::LinkDetails;

static GRAB_SCAN_WORKERS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

struct GrabScanSlot;
impl Drop for GrabScanSlot {
    fn drop(&mut self) {
        GRAB_SCAN_WORKERS.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// In-flight "Check file details" scan for the Download All Links
/// list: workers probe addresses one at a time and stream results
/// back; dropping the handle cancels the rest.
pub struct GrabLinkScan {
    rx: std::sync::mpsc::Receiver<(String, Option<LinkDetails>)>,
    cancel: std::sync::Arc<std::sync::atomic::AtomicBool>,
}
impl GrabLinkScan {
    pub fn try_recv(&self) -> Result<(String, Option<LinkDetails>), std::sync::mpsc::TryRecvError> {
        self.rx.try_recv()
    }
}
impl Drop for GrabLinkScan {
    fn drop(&mut self) {
        self.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
    }
}

impl AppCore {
    /// Metadata-only probe of checked grab-list addresses: at most 4
    /// process-wide workers, no cookies or captured-request replay.
    /// None when nothing eligible or no worker slot was available.
    pub fn scan_grab_links(&self, urls: Vec<String>) -> Option<GrabLinkScan> {
        let mut seen = std::collections::HashSet::new();
        let urls: Vec<String> = urls
            .into_iter()
            .filter(|u| link_details_address(u).is_some())
            .filter(|u| seen.insert(u.clone()))
            .take(5000)
            .collect();
        if urls.is_empty() {
            return None;
        }
        let pending = std::sync::Arc::new(std::sync::Mutex::new(urls.into_iter()));
        let cancel = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<(String, Option<LinkDetails>)>();
        let count = pending.lock().unwrap().len().min(4);
        let mut spawned = 0usize;
        for _ in 0..count {
            use std::sync::atomic::Ordering;
            if GRAB_SCAN_WORKERS.try_update(Ordering::Relaxed, Ordering::Relaxed, |n| (n < 4).then_some(n + 1)).is_err() {
                break;
            }
            let slot = GrabScanSlot;
            let pending = pending.clone();
            let cancel = cancel.clone();
            let tx = tx.clone();
            let proxy = self.engine.proxy.clone();
            let worker = std::thread::Builder::new().name("wdm-link-details".into()).spawn(move || {
                let _slot = slot;
                while !cancel.load(Ordering::Relaxed) {
                    let next = {
                        let mut guard = pending.lock().unwrap();
                        guard.next()
                    };
                    let Some(address) = next else { break };
                    let result = probe_link_details(&proxy, &address, &cancel);
                    if cancel.load(Ordering::Relaxed) {
                        break;
                    }
                    if tx.send((address, result)).is_err() {
                        break;
                    }
                }
            });
            match worker {
                Ok(_) => spawned += 1,
                Err(_) => break,
            }
        }
        (spawned > 0).then_some(GrabLinkScan { rx, cancel })
    }

    pub fn replace_categories(
        &mut self,
        categories: Vec<crate::model::Category>,
        renames: &[(String, String)],
    ) {
        self.settings.categories = categories;
        let fallback = self.settings.general_category().name.clone();
        for it in &mut self.items {
            for (old, new) in renames {
                if it.category == *old {
                    it.category.clone_from(new);
                }
            }
            if !self
                .settings
                .categories
                .iter()
                .any(|c| c.name == it.category)
            {
                it.category.clone_from(&fallback);
                it.category_pinned = false;
            }
        }
        self.emit(Effect::TreeChanged);
        self.emit(Effect::ListChanged);
    }

    /// Normalized-URL set of the items list — the "already in the
    /// list" half of import/drop/clipboard dedup. Built once per batch;
    /// the same `seen` set then also collapses repeats inside the batch
    /// itself (identical rule as `find_duplicate` — one comparison).
    pub fn existing_url_set(&self) -> std::collections::HashSet<String> {
        self.items
            .iter()
            .map(|x| util::normalize_url(&x.url))
            .collect()
    }

    /// Add URLs parsed out of arbitrary text — .url INI entries and
    /// bare links — as quiet queue adds. Returns the count actually
    /// added — existing/normalized duplicates are skipped, not parked.
    pub fn add_urls_from_text(&mut self, text: &str) -> usize {
        let urls = parse_drop_urls(text);
        let mut seen = self.existing_url_set();
        let mut n = 0usize;
        for u in urls {
            if seen.insert(util::normalize_url(&u)) {
                n += 1;
                self.add_download_queued(&u, None, 1, AddMeta::default());
            }
        }
        n
    }

    pub fn capture_clipboard(&mut self, text: &str) -> usize {
        let mut seen = self.existing_url_set();
        let links: Vec<_> = parse_drop_urls(text)
            .into_iter()
            .filter(|url| {
                self.settings.takes_over_download(url, None, None)
                    && !self.capture_excluded(url)
                    && seen.insert(util::normalize_url(url))
            })
            .collect();
        if links.is_empty() {
            return 0;
        }
        self.batch_saves(|core| {
            for url in &links {
                core.add_download(url, None, true);
            }
        });
        links.len()
    }

    /// Files dropped on the main window or the drop target: each file's
    /// text is scanned for URLs (.url INI entries and bare http links).
    pub fn add_urls_from_files(&mut self, paths: &[PathBuf]) {
        self.batch_saves(|c| {
            for f in paths.iter().take(256) {
                use std::io::Read;
                const LIMIT: u64 = 1 << 20;
                if !std::fs::metadata(f).is_ok_and(|m| m.is_file() && m.len() <= LIMIT) {
                    continue;
                }
                let Ok(file) = std::fs::File::open(f) else {
                    continue;
                };
                let mut bytes = Vec::new();
                if file.take(LIMIT + 1).read_to_end(&mut bytes).is_err()
                    || bytes.len() as u64 > LIMIT
                {
                    continue;
                }
                let bookmark = f
                    .extension()
                    .and_then(|e| e.to_str())
                    .is_some_and(|e| e.eq_ignore_ascii_case("webloc"));
                if let Some(text) = shortcut_text(&bytes, bookmark) {
                    c.add_urls_from_text(&text);
                }
            }
        });
        // batch_saves already ran the one trailing save + rebuild.
    }

    /// Command-line downloads (`/d URL [/p dir] [/f name] [/a] [/n] [/q]`):
    /// silent adds go straight to the list, others open the add dialog
    /// (unless "Show start download dialog" is off). Returns the new id,
    /// 0 when the dialog took it.
    pub fn cli_add(&mut self, a: &CliAdd) -> u64 {
        if a.audio_url.as_deref().is_some_and(|audio| !valid_pair_addresses(&a.url, audio)) {
            self.emit(Effect::Tip(
                "Paired downloads need HTTP or HTTPS video and audio addresses.".into(),
            ));
            return 0;
        }
        if a.exit_after {
            self.exit_after.insert(util::normalize_url(&a.url));
        }
        if !a.silent && self.settings.show_add_dialog {
            self.emit(Effect::ShowAddDialog(NewDownload {
                url: a.url.clone(),
                meta: AddMeta {
                    hang_up: a.hang_up,
                    audio_url: a.audio_url.clone(),
                    ..Default::default()
                },
                referer: None,
                filename: a.filename.clone(),
                start: !a.queue_only,
                save_dir: a.save_dir.clone(),
                queue: a.queue_only.then_some(1),
                ..Default::default()
            }));
            return 0;
        }
        self.add_download_inner(
            DupAdd {
                url: a.url.clone(),
                meta: AddMeta {
                    hang_up: a.hang_up,
                    audio_url: a.audio_url.clone(),
                    ..Default::default()
                },
                start: !a.queue_only,
                filename: a.filename.clone(),
                save_dir: a.save_dir.clone(),
                auto_name: a.filename.is_none(),
                queue: a.queue_only.then_some((1, false)),
                ..Default::default()
            },
            a.silent
                .then_some(DUP_NUMBERED)
                .filter(|_| dup_mode(self.settings.dup_action) == 1),
        )
    }

    /// The export body `export_list` writes — UI keeps the file dialog.
    /// ef2 = the .ef2 export format: per download `<`, the URL, then
    /// `referer:` / `cookie:` / `pd:` (POST data) / `User-Agent:` lines
    /// when set, then `>`. Uses CRLF line endings.
    /// Else one bare URL per line.
    pub fn export_text(&self, ef2: bool) -> String {
        let mut out = String::new();
        if ef2 {
            for it in self.items.iter() {
                out.push_str("<\r\n");
                out.push_str(&it.url);
                if let Some(r) = it.referer.as_deref().filter(|r| !r.is_empty()) {
                    out.push_str(&format!("\r\nreferer: {r}"));
                }
                if let Some(c) = it.cookies.as_deref().filter(|c| !c.is_empty()) {
                    out.push_str(&format!("\r\ncookie: {c}"));
                }
                if let Some(p) = it.post_body.as_deref().filter(|p| !p.is_empty()) {
                    out.push_str(&format!("\r\npd: {p}"));
                }
                if let Some(u) = it.user_agent.as_deref().filter(|u| !u.is_empty()) {
                    out.push_str(&format!("\r\nUser-Agent: {u}"));
                }
                out.push_str("\r\n>\r\n");
            }
        } else {
            for it in self.items.iter() {
                out.push_str(&format!("{}\n", it.url));
            }
        }
        out
    }

    /// The import body `import_list` consumed — same dedup gate:
    /// a URL already in the list (normalized) or repeated inside the
    /// file adds nothing. Returns the number of rows actually added.
    pub fn import_text(&mut self, text: &str, ef2: bool) -> usize {
        let mut seen = self.existing_url_set();
        self.batch_saves(|c| {
            let mut n = 0usize;
            if ef2 {
                for rec in parse_ef2(text) {
                    if seen.insert(util::normalize_url(&rec.url)) {
                        let id = c.add_download_queued(
                            &rec.url,
                            rec.referer.clone(),
                            1,
                            rec.meta.clone(),
                        );
                        if id != 0 {
                            n += 1;
                        }
                    }
                }
            } else {
                for line in text.lines() {
                    let l = line.trim();
                    if util::download_url(l).is_some() && seen.insert(util::normalize_url(l)) {
                        c.add_download_queued(l, None, 1, AddMeta::default());
                        n += 1;
                    }
                }
            }
            n
        })
    }
}

/// One download of an .ef2 export file.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Ef2Record {
    pub url: String,
    pub referer: Option<String>,
    pub meta: AddMeta,
}

impl PartialEq for AddMeta {
    fn eq(&self, o: &Self) -> bool {
        self.cookies == o.cookies
            && self.user_agent == o.user_agent
            && self.post_body == o.post_body
            && self.sabr == o.sabr
    }
}

/// Parse .ef2 records (`<` URL, `referer:`, `cookie:`, `pd:`,
/// `User-Agent:`, `>`), also WDM's older export (URL, folder, name,
/// description — the extra lines are ignored). Non-http(s)/ftp entries
/// are skipped.
pub fn parse_ef2(text: &str) -> Vec<Ef2Record> {
    let mut out = Vec::new();
    let mut cur: Option<Ef2Record> = None;
    for raw in text.lines() {
        let l = raw.trim();
        if l.is_empty() {
            continue;
        }
        if l == "<" {
            cur = Some(Ef2Record::default());
            continue;
        }
        if l == ">" {
            if let Some(r) = cur.take().filter(|r| !r.url.is_empty()) {
                out.push(r);
            }
            continue;
        }
        let Some(r) = cur.as_mut() else {
            continue;
        };
        if r.url.is_empty() {
            let u = l.trim_start_matches('<').trim();
            if util::download_url(u).is_some() {
                r.url = u.to_string();
            } else {
                cur = None;
            }
            continue;
        }
        let low = l.to_ascii_lowercase();
        let val = |n: usize| l[n..].trim().to_string();
        if low.starts_with("referer:") {
            r.referer = Some(val(8)).filter(|v| !v.is_empty());
        } else if low.starts_with("cookie:") {
            r.meta.cookies = Some(val(7)).filter(|v| !v.is_empty());
        } else if low.starts_with("pd:") {
            r.meta.post_body = Some(val(3)).filter(|v| !v.is_empty());
        } else if low.starts_with("user-agent:") {
            r.meta.user_agent = Some(val(11)).filter(|v| !v.is_empty());
        }
    }
    if let Some(r) = cur.filter(|r| !r.url.is_empty()) {
        out.push(r);
    }
    out
}

// Add-download dialog helpers

/// D130 init snapshot — category names, each category's effective dir
/// (`dir_or` on the download dir), and the combo index the URL+filename
/// selects. Ported verbatim from `dlg::add_url`'s borrow of settings.
/// Returns (names, dirs, selected index) — the last category is the
/// fallback when the rule's pick isn't listed.
pub fn add_cat_snapshot(
    st: &Settings,
    url: &str,
    def_name: &str,
) -> (Vec<String>, Vec<String>, usize) {
    let ext = util::ext_of(def_name);
    let sel = st
        .categories
        .iter()
        .position(|c| c.name == st.category_for_url(url, &ext).name)
        .unwrap_or_else(|| st.categories.len().saturating_sub(1));
    (
        st.categories.iter().map(|c| c.name.clone()).collect(),
        st.categories
            .iter()
            .map(|c| c.dir_or(&st.download_dir).to_string_lossy().to_string())
            .collect(),
        sel,
    )
}

/// D130's "Save As" parse on Start — `dlg.rs split_path` plus the
/// dir-only cases its caller checks: empty => nothing, trailing
/// separator or an existing dir => (dir, no-name), else (dir, name) or
/// (None, name) when there's no separator. The name half comes back
/// through `util::filename_from_url` in the caller when absent.
/// Both '\' and '/' count as separators — Win32 only needed '\' (its
/// dialogs never see '/'); the portable shell accepts either because a
/// Linux dir_or produces '/'-joined paths.
pub fn split_save_path(path: &str) -> (Option<PathBuf>, Option<String>) {
    let t = path.trim().trim_matches('"');
    if t.is_empty() {
        return (None, None);
    }
    let directory = |dir: &str| {
        let stem = dir.trim_end_matches(['\\', '/']);
        let bytes = stem.as_bytes();
        if stem.is_empty() || (bytes.len() == 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':') {
            // Retain one separator: `/`, `C:\`, and `C:/` are roots, not
            // empty or drive-relative paths.
            PathBuf::from(&dir[..(stem.len() + 1).min(dir.len())])
        } else {
            PathBuf::from(stem)
        }
    };
    if t.ends_with(['\\', '/']) || PathBuf::from(t).is_dir() {
        return (Some(directory(t)), None);
    }
    if let Some(i) = t.rfind(['\\', '/']) {
        (Some(directory(&t[..=i])), Some(t[i + 1..].to_string()))
    } else {
        (None, Some(t.to_string()))
    }
}

/// D130Z's summary line numbers — non-directory member count and the
/// total uncompressed size (the "N files, M uncompressed" string is
/// formatted in the dialog with `util::fmt_bytes`). `None` means the total
/// is at least 16 EiB (not representable in u64).
pub fn zip_totals(ents: &[crate::zip_preview::ZipEntry]) -> (u64, Option<u64>) {
    let mut files = 0u64;
    let mut bytes = Some(0u64);
    for e in ents {
        if !e.is_dir {
            files += 1;
            bytes = bytes.and_then(|total| total.checked_add(e.usize));
        }
    }
    (files, bytes)
}

// ------------------------------------------------------------- batch (D280)

/// D280 commit-time From/To validation + range caps, `dlg::batch`'s
/// math verbatim: From must parse non-negative (capped before the
/// i64::MAX overflow edge), To defaults to From and never goes below
/// it, letters cap at 26 entries (a + 25), numbers at 10000 (a + 9999)
/// — each add persists state, so an unbounded range would freeze the
/// UI and bloat downloads.json.
pub fn batch_range(
    from_txt: &str,
    to_txt: &str,
    letters: bool,
) -> Result<(i64, i64), &'static str> {
    let a: i64 = match from_txt.trim().parse::<i64>() {
        Ok(v) if v >= 0 => v.min(i64::MAX - 10_000),
        _ => return Err("\"From\" must be a non-negative number."),
    };
    let mut b: i64 = to_txt.trim().parse().unwrap_or(a).max(a);
    b = if letters {
        b.min(a.saturating_add(25))
    } else {
        b.min(a.saturating_add(9_999))
    };
    Ok((a, b))
}

/// Commit clamps the wildcard width to 1..=32; the preview reads it raw.
pub fn batch_width(ws_txt: &str) -> usize {
    ws_txt.trim().parse().unwrap_or(1).clamp(1, 32)
}

/// The `*` substitution one expansion step performs: letter mode
/// counts a,b,c… from the From value; number mode zero-pads.
/// `n` beyond 'z' saturates like the Win32 `b'a' + delta as u8`
/// (which wraps) — the caller caps at 25 so this can't be reached
/// through the dialog, but the formula is kept total for tests.
pub fn batch_subst(letters: bool, a: i64, n: i64, width: usize) -> String {
    if letters {
        ((b'a' + (n - a).clamp(0, 25) as u8) as char).to_string()
    } else {
        format!("{:0width$}", n, width = width)
    }
}

/// Expand the address pattern — one URL per range step, `*` replaced.
pub fn batch_expand(pattern: &str, letters: bool, a: i64, b: i64, width: usize) -> Vec<String> {
    (a..=b)
        .map(|n| pattern.replace('*', &batch_subst(letters, a, n, width)))
        .collect()
}

/// The three live preview labels (first / second / last file) —
/// `dlg::batch`'s default-branch math verbatim, including the
/// forgiving parses (blank/garbage => defaults, not errors).
pub fn batch_preview(
    pattern: &str,
    letters: bool,
    from_txt: &str,
    to_txt: &str,
    ws_txt: &str,
) -> (String, String, String) {
    let a: i64 = from_txt.trim().parse().unwrap_or(1);
    let b: i64 = to_txt.trim().parse().unwrap_or(a);
    let width: usize = ws_txt.trim().parse().unwrap_or(1);
    // The Win32 preview's letter branch is `(b'a' + (n - a).max(0) as u8)`
    // — no clamp-to-25, so a To beyond 'z' shows a stray glyph there;
    // kept verbatim rather than "fixed" (the real commit range clamps).
    let rep = |n: i64| {
        if letters {
            ((b'a' + (n - a).max(0) as u8) as char).to_string()
        } else {
            format!("{:0width$}", n, width = width)
        }
    };
    (
        pattern.replace('*', &rep(a)),
        pattern.replace('*', &rep(a.saturating_add(1))),
        pattern.replace('*', &rep(b.max(a))),
    )
}

// --------------------------------------------------------- grab list (D228)

/// Page-link extensions "Hide HTML files" drops — `dlg::GRAB_HTML_EXT`.
pub const GRAB_HTML_EXT: &[&str] = &[
    "", "htm", "html", "xhtml", "shtml", "php", "php3", "asp", "aspx", "jsp", "cfm",
];
/// "Hide image files" drops — `dlg::GRAB_IMG_EXT`.
pub const GRAB_IMG_EXT: &[&str] = &[
    "jpg", "jpeg", "png", "gif", "webp", "bmp", "svg", "ico", "avif", "tif", "tiff",
];

/// D228's candidate build — http/https/ftp scheme filter, dedup on the
/// normalized URL, the 5000 cap, sorted. `dlg::grab_list` lines
/// 1164-1173 verbatim.
pub fn grab_links(urls: Vec<String>) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    let mut links: Vec<String> = urls
        .into_iter()
        .filter(|u| util::download_url(u).is_some())
        .filter(|u| seen.insert(util::normalize_url(u)))
        .take(5000)
        .collect();
    links.sort();
    links
}

/// One row's per-link overrides from D228's Edit dialog (audit 8.7):
/// a replacement address plus optional filename/folder/description.
/// A missing override inherits the batch default; an explicit empty
/// description clears it.
#[derive(Clone, Debug)]
pub struct GrabLinkEdit {
    pub url: String,
    pub filename: Option<String>,
    pub folder: Option<PathBuf>,
    pub desc: Option<String>,
}

impl GrabLinkEdit {
    pub fn parse(
        url: &str,
        filename: &str,
        folder: &str,
        desc: Option<&str>,
    ) -> Result<Self, &'static str> {
        let url = url.trim();
        if util::download_url(url).is_none() {
            return Err("Enter a supported download address.");
        }
        let folder = folder.trim();
        let folder = (!folder.is_empty()).then(|| PathBuf::from(folder));
        if folder.as_ref().is_some_and(|dir| !dir.is_absolute()) {
            return Err("Choose an absolute destination folder.");
        }
        let filename = filename.trim();
        Ok(Self {
            url: url.into(),
            filename: (!filename.is_empty()).then(|| util::sanitize_filename(filename)),
            folder,
            desc: desc.map(str::to_owned),
        })
    }

    pub fn apply_to(&self, add: &mut DupAdd) {
        if self.url != add.url {
            // A replacement URL must not replay the captured request.
            add.url.clone_from(&self.url);
            add.meta = AddMeta::default();
            add.referer = None;
        }
        add.filename.clone_from(&self.filename);
        add.auto_name = self.filename.is_none();
        if let Some(folder) = &self.folder {
            add.save_dir = Some(folder.clone());
        }
        if let Some(desc) = &self.desc {
            add.desc = Some(desc.clone());
        }
    }
}

/// Would `url`'s row survive the two hide filters? The ext comes from
/// the URL-derived filename, lowercased — the same lookup `refill` does.
pub fn grab_row_visible(url: &str, hide_html: bool, hide_img: bool) -> bool {
    let ext = util::ext_of(&util::filename_from_url(url)).to_lowercase();
    if hide_html && GRAB_HTML_EXT.contains(&ext.as_str()) {
        return false;
    }
    if hide_img && GRAB_IMG_EXT.contains(&ext.as_str()) {
        return false;
    }
    true
}

#[cfg(test)]
mod h5b_tests {
    use super::*;

    #[test]
    fn split_save_path_cases() {
        assert_eq!(split_save_path(""), (None, None));
        assert_eq!(split_save_path("   "), (None, None));
        // bare name — no dir component
        assert_eq!(split_save_path("file.zip"), (None, Some("file.zip".into())));
        // dir\name
        assert_eq!(
            split_save_path(r"C:\dl\f.zip"),
            (Some(PathBuf::from(r"C:\dl")), Some("f.zip".into()))
        );
        // trailing slash — dir only
        assert_eq!(
            split_save_path(r"C:\dl\"),
            (Some(PathBuf::from(r"C:\dl")), None)
        );
        // quoted path — quotes stripped first (split_path's trim)
        assert_eq!(
            split_save_path("\"C:\\dl\\f.zip\""),
            (Some(PathBuf::from(r"C:\dl")), Some("f.zip".into()))
        );
        // filesystem roots stay roots even when the trailing separator is
        // trimmed — `/` and `C:\` are not empty or drive-relative paths.
        assert_eq!(
            split_save_path("/file.zip"),
            (Some(PathBuf::from("/")), Some("file.zip".into()))
        );
        assert_eq!(split_save_path("/"), (Some(PathBuf::from("/")), None));
        assert_eq!(
            split_save_path(r"C:\file.zip"),
            (Some(PathBuf::from(r"C:\")), Some("file.zip".into()))
        );
        assert_eq!(
            split_save_path(r"C:\"),
            (Some(PathBuf::from(r"C:\")), None)
        );
        assert_eq!(
            split_save_path("\"/\""),
            (Some(PathBuf::from("/")), None),
            "quoted root yields no filename"
        );
        // existing dir on disk — dir only (temp_dir always exists)
        let tmp = std::env::temp_dir().to_string_lossy().to_string();
        assert_eq!(
            split_save_path(&tmp).1,
            None,
            "existing dir yields no filename"
        );
    }

    #[test]
    fn batch_range_caps() {
        // garbage From -> the exact Win32 tip text
        assert_eq!(
            batch_range("abc", "5", false),
            Err("\"From\" must be a non-negative number.")
        );
        assert_eq!(
            batch_range("-3", "5", false),
            Err("\"From\" must be a non-negative number.")
        );
        // To < From clamps to From; blank To defaults to From
        assert_eq!(batch_range("5", "3", false), Ok((5, 5)));
        assert_eq!(batch_range("5", "", false), Ok((5, 5)));
        // numeric cap a+9999, letters cap a+25
        assert_eq!(batch_range("0", "99999", false), Ok((0, 9999)));
        assert_eq!(batch_range("0", "99999", true), Ok((0, 25)));
        // huge From clamps to the overflow guard instead of wrapping
        assert_eq!(
            batch_range(&i64::MAX.to_string(), "", false).unwrap().0,
            i64::MAX - 10_000
        );
        // a merely-big From passes through; blank To defaults to From
        assert_eq!(
            batch_range("99999999999999", "", false),
            Ok((99999999999999, 99999999999999))
        );
    }

    #[test]
    fn batch_expand_forms() {
        assert_eq!(
            batch_expand("http://x/img*.jpg", false, 1, 3, 3),
            vec![
                "http://x/img001.jpg",
                "http://x/img002.jpg",
                "http://x/img003.jpg"
            ]
        );
        assert_eq!(
            batch_expand("http://x/f_*.zip", true, 0, 2, 1),
            vec!["http://x/f_a.zip", "http://x/f_b.zip", "http://x/f_c.zip"]
        );
        // no wildcard — every row identical
        assert_eq!(
            batch_expand("http://x/f.zip", false, 1, 2, 1),
            vec!["http://x/f.zip", "http://x/f.zip"]
        );
    }

    #[test]
    fn batch_preview_math() {
        let (f1, f2, fl) = batch_preview("http://x/img*.jpg", false, "1", "10", "3");
        assert_eq!(f1, "http://x/img001.jpg");
        assert_eq!(f2, "http://x/img002.jpg");
        assert_eq!(fl, "http://x/img010.jpg");
        // letters, blank to => last == first
        let (f1, _, fl) = batch_preview("p*", true, "0", "", "1");
        assert_eq!(f1, "pa");
        assert_eq!(fl, "pa");
    }

    #[test]
    fn grab_links_rules() {
        let got = grab_links(vec![
            "javascript:void(0)".into(),
            "http://b/x.zip".into(),
            "HTTP://B/x.zip".into(), // normalized dup of the row above
            "https://a/f".into(),
            "ftp://f/g".into(),
            "file:///etc".into(),
        ]);
        assert_eq!(got, vec!["ftp://f/g", "http://b/x.zip", "https://a/f"]);
    }

    #[test]
    fn grab_row_visible_filters() {
        // html-ish ext and extensionless rows hide under hide_html
        assert!(!grab_row_visible("http://x/page.html", true, false));
        assert!(!grab_row_visible("http://x/dir/", true, false));
        assert!(!grab_row_visible("http://x/p.PNG", false, true));
        assert!(grab_row_visible("http://x/f.zip", true, true));
    }

    #[test]
    fn grab_link_edit_scopes_request_context_and_overrides() {
        // invalid scheme and relative folder are rejected
        assert!(GrabLinkEdit::parse("file:///tmp/file", "", "", None).is_err());
        assert!(GrabLinkEdit::parse("http://x/a.zip", "", "rel/dir", None).is_err());

        let batch_dir = std::env::temp_dir().join("wdm-edit-batch");
        let edit_dir = std::env::temp_dir().join("wdm-edit-explicit");
        let add = |url: &str| DupAdd {
            url: url.into(),
            referer: Some("http://x/ref".into()),
            parent_page: Some("http://x/page".into()),
            meta: AddMeta {
                cookies: Some("session=1".into()),
                post_body: Some("a=b".into()),
                post_type: Some("form".into()),
                ..Default::default()
            },
            save_dir: Some(batch_dir.clone()),
            desc: Some("batch desc".into()),
            queue: Some((1, false)),
            start: false,
            ..Default::default()
        };

        // same address: request context survives, overrides apply
        let edit = GrabLinkEdit::parse(
            "http://x/a.zip",
            "a/b.pdf",
            &edit_dir.to_string_lossy(),
            Some(""),
        )
        .unwrap();
        let mut same = add("http://x/a.zip");
        edit.apply_to(&mut same);
        assert_eq!(same.filename.as_deref(), Some("a_b.pdf"), "sanitized");
        assert!(!same.auto_name);
        assert_eq!(same.save_dir, Some(edit_dir.clone()));
        assert_eq!(same.desc.as_deref(), Some(""), "explicit empty desc wins");
        assert_eq!(same.url, "http://x/a.zip");
        assert_eq!(same.meta.cookies.as_deref(), Some("session=1"));
        assert_eq!(same.meta.post_body.as_deref(), Some("a=b"));
        assert_eq!(same.referer.as_deref(), Some("http://x/ref"));
        assert_eq!(same.parent_page.as_deref(), Some("http://x/page"));
        assert_eq!(same.queue, Some((1, false)));

        // changed address: captured request must not replay
        let moved = GrabLinkEdit::parse("http://x/moved.zip", "", "", None).unwrap();
        let mut other = add("http://x/a.zip");
        moved.apply_to(&mut other);
        assert_eq!(other.url, "http://x/moved.zip");
        assert_eq!(other.filename, None);
        assert!(other.auto_name, "blank name inherits auto naming");
        assert_eq!(other.save_dir, Some(batch_dir), "batch folder kept");
        assert_eq!(other.desc.as_deref(), Some("batch desc"), "batch desc kept");
        assert_eq!(other.parent_page.as_deref(), Some("http://x/page"));
        assert_eq!(other.queue, Some((1, false)));
        assert_eq!(other.referer, None);
        assert_eq!(other.meta.cookies, None);
        assert_eq!(other.meta.post_body, None);
    }

    #[test]
    fn zip_totals_counts_files_only() {
        let mut ents = vec![
            crate::zip_preview::ZipEntry {
                name: "d/".into(),
                usize: 0,
                csize: 0,
                method: 0,
                is_dir: true,
                modified: String::new(),
            },
            crate::zip_preview::ZipEntry {
                name: "d/a.bin".into(),
                usize: 100,
                csize: 50,
                method: 8,
                is_dir: false,
                modified: String::new(),
            },
            crate::zip_preview::ZipEntry {
                name: "b.txt".into(),
                usize: 5,
                csize: 5,
                method: 0,
                is_dir: false,
                modified: String::new(),
            },
        ];
        assert_eq!(zip_totals(&ents), (2, Some(105)));
        ents[1].usize = u64::MAX;
        assert_eq!(zip_totals(&ents), (2, None));
    }
}

impl AppCore {
    /// Category node ▸ "Delete": drop a category and retag its
    /// downloads "General". The built-in "General" fallback can't go.
    pub fn delete_category(&mut self, idx: usize) -> bool {
        let Some(c) = self.settings.categories.get(idx) else {
            return false;
        };
        if c.name.eq_ignore_ascii_case("General") {
            return false;
        }
        let removed = self.settings.categories.remove(idx);
        for it in self.items.iter_mut() {
            if it.category == removed.name {
                it.category = "General".into();
                it.category_pinned = false;
            }
        }
        self.save_state();
        self.emit(Effect::TreeChanged);
        self.emit(Effect::ListChanged);
        true
    }

    /// What double-clicking a download does: a finished file opens or
    /// shows Properties per List ▸ "On Double click"; an unfinished one
    /// resumes.
    pub fn dbl_click_action(&self, id: u64) -> DblClick {
        match self.items.iter().find(|i| i.id == id) {
            Some(it) if it.state == DLState::Complete => {
                if self.settings.dbl_click_open {
                    DblClick::Open
                } else {
                    DblClick::Properties
                }
            }
            Some(_) => DblClick::Resume,
            None => DblClick::Nothing,
        }
    }
}

/// `AppCore::dbl_click_action`'s answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DblClick {
    Open,
    Properties,
    Resume,
    Nothing,
}
