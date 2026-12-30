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

//! Running a grabber project: exploring pages, probing their files,
//! matching them against the filters and downloading checked files,
//! `explore_n` / `download_n` at a time.
//!
//! A `GrabRun` is shared by the UI and its workers; the UI reads
//! `snapshot()` whenever `version()` moves.

use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use super::html::{self, Extract, LinkKind};
use super::{
    mask_matches, path_list_matches, save_path, FileStatus, GrabAction, GrabFile, GrabFilter,
    GrabPage, GrabProject, ALL_FILES,
};
use crate::model::Category;
use crate::net::SharedProxy;

/// The statistics window's "Status:".
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum GrabStatus {
    #[default]
    Stopped,
    Exploring,
    Downloading,
    Complete,
}

impl GrabStatus {
    pub fn label(self) -> &'static str {
        match self {
            GrabStatus::Stopped => "Stopped",
            GrabStatus::Exploring => "Exploring site",
            GrabStatus::Downloading => "Downloading",
            GrabStatus::Complete => "Complete",
        }
    }
}

/// D271's counters.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GrabStats {
    /// Web pages processed — simple (parsed) and advanced (with
    /// advanced web page processing).
    pub simple: u64,
    pub advanced: u64,
    /// Files: every link found, probed, matched, downloaded.
    pub total: u64,
    pub explored: u64,
    pub matched: u64,
    pub downloaded: u64,
}

/// Everything a run needs from WDM.
#[derive(Clone)]
pub struct RunOpts {
    pub explore_n: usize,
    pub download_n: usize,
    /// "Use Advanced web page processing".
    pub advanced: bool,
    pub include_filters: Vec<GrabFilter>,
    pub exclude_filters: Vec<GrabFilter>,
    pub cats: Vec<Category>,
    pub download_dir: PathBuf,
    pub proxy: SharedProxy,
    pub user_agent: String,
    pub max_pages: usize,
    pub max_files: usize,
}

/// What the UI sees.
#[derive(Clone, Debug, Default)]
pub struct RunState {
    pub project: GrabProject,
    pub status: GrabStatus,
    pub stats: GrabStats,
    pub exploring: bool,
    pub downloading: bool,
    /// An error worth a message box (the start page failed).
    pub error: Option<String>,
    pub version: u64,
}

struct Inner {
    state: Mutex<RunState>,
    opts: RunOpts,
    net: Net,
    stop_explore: AtomicBool,
    stop_download: AtomicBool,
    /// Download queue (file indexes) + its wake-up.
    dl_queue: Mutex<VecDeque<usize>>,
    dl_cv: Condvar,
    /// Saved html pages waiting for link conversion.
    saved_pages: Mutex<Vec<usize>>,
}

/// A running (or idle) project.
#[derive(Clone)]
pub struct GrabRun {
    inner: Arc<Inner>,
}

impl GrabRun {
    /// Open a project without running anything (a loaded project, or
    /// one whose exploring was stopped).
    pub fn idle(project: GrabProject, opts: RunOpts) -> GrabRun {
        let net = Net::new(&project, &opts);
        let mut st = RunState {
            project,
            ..Default::default()
        };
        st.stats = recount(&st.project);
        GrabRun {
            inner: Arc::new(Inner {
                state: Mutex::new(st),
                opts,
                net,
                stop_explore: AtomicBool::new(false),
                stop_download: AtomicBool::new(false),
                dl_queue: Mutex::new(VecDeque::new()),
                dl_cv: Condvar::new(),
                saved_pages: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Start a project: explore (and download, per the action and the
    /// "Start downloading all matched files at once" option).
    pub fn start(project: GrabProject, opts: RunOpts, action: GrabAction) -> GrabRun {
        let run = GrabRun::idle(project, opts);
        match action {
            GrabAction::DownloadChecked => run.download_checked(),
            _ => run.explore(action == GrabAction::ExploreAndDownload),
        }
        run
    }

    pub fn version(&self) -> u64 {
        self.inner.state.lock().unwrap().version
    }

    pub fn snapshot(&self) -> RunState {
        self.inner.state.lock().unwrap().clone()
    }

    pub fn project(&self) -> GrabProject {
        self.inner.state.lock().unwrap().project.clone()
    }

    pub(crate) fn results(&self) -> super::GrabResults {
        self.inner.state.lock().unwrap().project.results.clone()
    }

    /// Replace the project's settings (wizard Back → Next) keeping the
    /// results.
    pub fn set_settings(&self, p: &GrabProject) {
        let mut st = self.inner.state.lock().unwrap();
        let results = std::mem::take(&mut st.project.results);
        st.project = p.with_results(results);
        st.version += 1;
    }

    pub fn is_busy(&self) -> bool {
        let st = self.inner.state.lock().unwrap();
        st.exploring || st.downloading
    }

    /// Take the error message (shown once).
    pub fn take_error(&self) -> Option<String> {
        let mut st = self.inner.state.lock().unwrap();
        st.error.take()
    }

    pub fn set_checked(&self, idx: usize, on: bool) {
        let mut st = self.inner.state.lock().unwrap();
        if let Some(f) = st.project.results.files.get_mut(idx) {
            f.checked = on;
            st.version += 1;
        }
    }

    /// Check / uncheck every listed file (or just `only`).
    pub fn check_all(&self, on: bool, only: Option<&[usize]>) {
        let mut st = self.inner.state.lock().unwrap();
        for (i, f) in st.project.results.files.iter_mut().enumerate() {
            if f.listed() && only.map(|o| o.contains(&i)).unwrap_or(true) {
                f.checked = on;
            }
        }
        st.version += 1;
    }

    /// Start Exploring (again).
    pub fn explore(&self, then_download: bool) {
        {
            let mut st = self.inner.state.lock().unwrap();
            if st.exploring {
                return;
            }
            st.exploring = true;
            st.status = GrabStatus::Exploring;
            st.version += 1;
        }
        self.inner.stop_explore.store(false, Ordering::SeqCst);
        let me = self.clone();
        std::thread::spawn(move || me.explore_thread(then_download));
    }

    pub fn stop_exploring(&self) {
        self.inner.stop_explore.store(true, Ordering::SeqCst);
        self.inner.dl_cv.notify_all();
    }

    /// "Update all": explore again from the start page (found files are
    /// kept), then refresh downloaded files that changed on the server.
    pub fn update_all(&self) {
        {
            let mut st = self.inner.state.lock().unwrap();
            for f in st.project.results.files.iter_mut() {
                f.explored = false;
            }
        }
        self.explore(true);
    }

    /// Start Downloading the checked files.
    pub fn download_checked(&self) {
        let idx: Vec<usize> = {
            let st = self.inner.state.lock().unwrap();
            st.project
                .results
                .files
                .iter()
                .enumerate()
                .filter(|(_, f)| f.checked && f.listed() && f.status != FileStatus::Complete)
                .map(|(i, _)| i)
                .collect()
        };
        self.inner.stop_download.store(false, Ordering::SeqCst);
        {
            let mut q = self.inner.dl_queue.lock().unwrap();
            for i in idx {
                if !q.contains(&i) {
                    q.push_back(i);
                }
            }
        }
        self.ensure_downloaders();
    }

    pub fn stop_downloading(&self) {
        self.inner.stop_download.store(true, Ordering::SeqCst);
        self.inner.dl_queue.lock().unwrap().clear();
        self.inner.dl_cv.notify_all();
    }

    /// Wait until nothing runs (tests, headless scheduled runs).
    pub fn wait_idle(&self, timeout: Duration) -> bool {
        let end = std::time::Instant::now() + timeout;
        while std::time::Instant::now() < end {
            if !self.is_busy() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        !self.is_busy()
    }

    // --------------------------------------------------------- explore

    fn bump(&self, f: impl FnOnce(&mut RunState)) {
        let mut st = self.inner.state.lock().unwrap();
        f(&mut st);
        st.version += 1;
    }

    fn explore_thread(&self, then_download: bool) {
        let inner = &self.inner;
        let mut p = self.project();
        if p.auth.manual && !p.auth.manual_url.trim().is_empty() {
            // The login page first, so its session cookies ride along.
            let _ = inner.net.get_page(p.auth.manual_url.trim(), 256 * 1024);
        }
        let start = p.start.trim().to_string();
        let start_idx = self.add_file(&start, "", None);
        let queue: Mutex<VecDeque<Task>> = Mutex::new(VecDeque::new());
        let cv = Condvar::new();
        let active = Mutex::new(0usize);
        let seen: Mutex<HashSet<String>> = Mutex::new(HashSet::new());
        seen.lock()
            .unwrap()
            .insert(crate::util::normalize_url(&start));
        // Files already known (a re-exploration) get probed again.
        {
            let st = inner.state.lock().unwrap();
            let mut q = queue.lock().unwrap();
            for (i, f) in st.project.results.files.iter().enumerate() {
                if !f.explored && i != start_idx {
                    q.push_back(Task::Probe(i));
                }
            }
        }
        let start_now = then_download || p.files.start_now;
        let pages_done = Mutex::new(0usize);
        // The start page alone first: where it redirects (http→https,
        // apex→www) is the base site every later link is judged by.
        if !inner.stop_explore.load(Ordering::SeqCst) && inner.opts.max_pages > 0 {
            *lk(&pages_done) += 1;
            let first = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                match inner.net.get_page(&start, PAGE_CAP) {
                    Ok(page) => {
                        if let Some(b) = rebased_start(&start, &page.final_url) {
                            let (old, new) = (p.start_host(), crate::util::host_of(&b));
                            // The site login follows apex<->www, never a
                            // redirect onto another domain.
                            if super::main_domain(&old) == super::main_domain(&new) {
                                inner.net.trust_host(&new);
                            }
                            p.start = b;
                        }
                        self.explore_fetched(&p, &start, page, start_idx, None, 0, 0, &seen)
                    }
                    Err(e) => {
                        self.page_failed(start_idx, true, e);
                        vec![]
                    }
                }
            }))
            .unwrap_or_default();
            lk(&queue).extend(first);
            if start_now {
                self.queue_matched();
            }
        }
        let p = p;
        std::thread::scope(|s| {
            for _ in 0..inner.opts.explore_n.clamp(1, 10) {
                s.spawn(|| loop {
                    let task = {
                        let mut q = lk(&queue);
                        loop {
                            if inner.stop_explore.load(Ordering::SeqCst) {
                                return;
                            }
                            if let Some(t) = q.pop_front() {
                                *lk(&active) += 1;
                                break t;
                            }
                            if *lk(&active) == 0 {
                                cv.notify_all();
                                return;
                            }
                            q = cv
                                .wait_timeout(q, Duration::from_millis(100))
                                .unwrap_or_else(|e| e.into_inner())
                                .0;
                        }
                    };
                    // One bad page must not take the crawl down: a panicking
                    // task is dropped, and `active` always comes back down
                    // (else the other workers wait for it forever).
                    let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                        match task {
                            Task::Page {
                                url,
                                file,
                                parent,
                                base_level,
                                other_level,
                            } => {
                                let n = {
                                    let mut d = lk(&pages_done);
                                    *d += 1;
                                    *d
                                };
                                if n <= inner.opts.max_pages {
                                    let next = self.explore_page(
                                        &p,
                                        &url,
                                        file,
                                        parent,
                                        base_level,
                                        other_level,
                                        &seen,
                                    );
                                    let mut q = lk(&queue);
                                    q.extend(next);
                                }
                            }
                            Task::Probe(i) => self.probe(i),
                        }
                        if start_now {
                            self.queue_matched();
                        }
                    }));
                    *lk(&active) -= 1;
                    cv.notify_all();
                });
            }
        });
        let stopped = inner.stop_explore.load(Ordering::SeqCst);
        self.bump(|st| {
            st.exploring = false;
            st.stats = recount(&st.project);
            if !st.downloading {
                st.status = if stopped {
                    GrabStatus::Stopped
                } else {
                    GrabStatus::Complete
                };
            }
        });
        if start_now && !stopped {
            self.queue_matched();
            self.ensure_downloaders();
        }
    }

    /// Add (or find) a file entry; returns its index.
    fn add_file(&self, url: &str, text: &str, page: Option<usize>) -> usize {
        let norm = crate::util::normalize_url(url);
        let mut st = self.inner.state.lock().unwrap();
        let files = &mut st.project.results.files;
        if let Some(i) = files
            .iter()
            .position(|f| crate::util::normalize_url(&f.url) == norm)
        {
            if files[i].link_text.is_empty() && !text.is_empty() {
                files[i].link_text = text.to_string();
            }
            return i;
        }
        files.push(GrabFile {
            url: url.to_string(),
            link_text: text.to_string(),
            page,
            ..Default::default()
        });
        st.stats.total = st.project.results.files.len() as u64;
        st.version += 1;
        st.project.results.files.len() - 1
    }

    #[allow(clippy::too_many_arguments)]
    fn explore_page(
        &self,
        p: &GrabProject,
        url: &str,
        file: usize,
        parent: Option<usize>,
        base_level: u32,
        other_level: u32,
        seen: &Mutex<HashSet<String>>,
    ) -> Vec<Task> {
        match self.inner.net.get_page(url, PAGE_CAP) {
            Ok(page) => {
                self.explore_fetched(p, url, page, file, parent, base_level, other_level, seen)
            }
            Err(e) => {
                self.page_failed(file, false, e);
                vec![]
            }
        }
    }

    /// A page (or the start page) couldn't be fetched.
    fn page_failed(&self, file: usize, is_start: bool, e: NetErr) {
        self.bump(|st| {
            let f = &mut st.project.results.files[file];
            f.explored = true;
            f.status = e.status();
            if is_start {
                st.error = Some(e.message());
            }
        });
        self.evaluate(file);
    }

    /// Record a fetched page and turn its links into the next tasks.
    #[allow(clippy::too_many_arguments)]
    fn explore_fetched(
        &self,
        p: &GrabProject,
        url: &str,
        page: Page,
        file: usize,
        parent: Option<usize>,
        base_level: u32,
        other_level: u32,
        seen: &Mutex<HashSet<String>>,
    ) -> Vec<Task> {
        let inner = &self.inner;
        let level = base_level + other_level;
        let page_idx = {
            let mut st = inner.state.lock().unwrap();
            let f = &mut st.project.results.files[file];
            f.explored = true;
            f.size = page.size.or(Some(page.body.len() as u64));
            f.ctype = page.ctype.clone();
            st.project.results.pages.push(GrabPage {
                url: url.to_string(),
                parent,
                level,
                links: vec![],
            });
            st.stats.simple += 1;
            if inner.opts.advanced {
                st.stats.advanced += 1;
            }
            st.version += 1;
            st.project.results.pages.len() - 1
        };
        self.evaluate(file);
        let ctype = page.ctype.clone().unwrap_or_default().to_ascii_lowercase();
        let ext = crate::util::ext_of(&super::url_file_name(url)).to_ascii_lowercase();
        let links: Vec<html::Link> =
            if ctype.contains("html") || (ctype.is_empty() && is_page_ext(&ext)) {
                html::extract(
                    &page.final_url,
                    &page.body,
                    Extract {
                        advanced: inner.opts.advanced,
                        js: p.explore.process_js,
                    },
                )
            } else if ctype.contains("css") {
                html::css_refs(&page.body)
                    .into_iter()
                    .filter_map(|u| html::resolve(&page.final_url, &u))
                    .map(|u| html::Link {
                        url: u,
                        text: String::new(),
                        kind: LinkKind::Style,
                    })
                    .collect()
            } else if ctype.contains("javascript") && p.explore.process_js {
                html::script_urls(&page.body)
                    .into_iter()
                    .filter_map(|u| html::resolve(&page.final_url, &u))
                    .map(|u| html::Link {
                        url: u,
                        text: String::new(),
                        kind: LinkKind::ScriptUrl,
                    })
                    .collect()
            } else {
                vec![]
            };
        let mut next = Vec::new();
        for l in links {
            if inner.stop_explore.load(Ordering::SeqCst) {
                break;
            }
            let limit = inner.opts.max_files;
            if self.inner.state.lock().unwrap().project.results.files.len() >= limit {
                break;
            }
            let idx = self.add_file(&l.url, &l.text, Some(page_idx));
            {
                let mut st = inner.state.lock().unwrap();
                let links = &mut st.project.results.pages[page_idx].links;
                if !links.contains(&idx) {
                    links.push(idx);
                }
            }
            let follow = self.should_explore(p, &l, base_level, other_level);
            let norm = crate::util::normalize_url(&l.url);
            if let Some((b, o)) = follow {
                if seen.lock().unwrap().insert(norm.clone()) {
                    next.push(Task::Page {
                        url: l.url.clone(),
                        file: idx,
                        parent: Some(page_idx),
                        base_level: b,
                        other_level: o,
                    });
                    continue;
                }
            }
            let needs_probe = {
                let st = inner.state.lock().unwrap();
                !st.project.results.files[idx].explored
            };
            // "Don't open the logout page" covers the size probe too —
            // even a HEAD to it ends the session.
            if needs_probe
                && !is_logout(p, &l.url)
                && seen.lock().unwrap().insert(format!("probe:{norm}"))
            {
                next.push(Task::Probe(idx));
            }
        }
        next
    }

    /// Explore a linked page? Returns its (base, other) levels.
    fn should_explore(
        &self,
        p: &GrabProject,
        l: &html::Link,
        base: u32,
        other: u32,
    ) -> Option<(u32, u32)> {
        let ex = &p.explore;
        let ok_kind = match l.kind {
            LinkKind::Anchor | LinkKind::Frame | LinkKind::Refresh => true,
            LinkKind::Popup => !ex.ignore_popups,
            LinkKind::ScriptUrl => ex.process_js,
            _ => false,
        };
        let ext = crate::util::ext_of(&super::url_file_name(&l.url)).to_ascii_lowercase();
        if !ok_kind || !is_page_ext(&ext) {
            return None;
        }
        if is_logout(p, &l.url) {
            return None;
        }
        if ex.only_on && !ex.only.trim().is_empty() && !path_list_matches(&ex.only, &l.url) {
            return None;
        }
        if ex.skip_on && !ex.skip.trim().is_empty() && path_list_matches(&ex.skip, &l.url) {
            return None;
        }
        if p.on_base_site(&l.url) {
            if other > 0 {
                // Back from another site: count it as the next level.
                let b = base + other + 1;
                return (ex.whole_site || b <= ex.levels).then_some((b, 0));
            }
            if ex.no_parent && !under_start_dir(&p.start, &l.url) {
                return None;
            }
            let b = base + 1;
            (ex.whole_site || b <= ex.levels).then_some((b, 0))
        } else {
            let o = other + 1;
            (!ex.whole_site && o <= ex.other_levels).then_some((base, o))
        }
    }

    /// HEAD (or a one-byte GET) for size and type.
    fn probe(&self, i: usize) {
        let url = {
            let st = self.inner.state.lock().unwrap();
            match st.project.results.files.get(i) {
                Some(f) if !f.explored && !is_logout(&st.project, &f.url) => f.url.clone(),
                _ => return,
            }
        };
        let r = self.inner.net.head(&url);
        self.bump(|st| {
            let f = &mut st.project.results.files[i];
            f.explored = true;
            match r {
                Ok(m) => {
                    // A changed file loses its "Complete" (Update all).
                    if f.status == FileStatus::Complete
                        && m.size.is_some()
                        && f.size.is_some()
                        && m.size != f.size
                    {
                        f.status = FileStatus::None;
                    }
                    f.size = m.size.or(f.size);
                    f.ctype = m.ctype.or(f.ctype.take());
                    if matches!(
                        f.status,
                        FileStatus::NotFound | FileStatus::Forbidden | FileStatus::Error(_)
                    ) {
                        f.status = FileStatus::None;
                    }
                }
                Err(e) => f.status = e.status(),
            }
        });
        self.evaluate(i);
    }

    /// Apply the file filters to one file; hide duplicates.
    fn evaluate(&self, i: usize) {
        let o = &self.inner.opts;
        let mut st = self.inner.state.lock().unwrap();
        let p = &st.project;
        let Some(f) = p.results.files.get(i) else {
            return;
        };
        let matched = file_matches(p, f, &o.include_filters, &o.exclude_filters);
        let dup = matched
            && p.files.hide_dups
            && f.size.is_some()
            && p.results.files.iter().enumerate().any(|(j, g)| {
                j != i
                    && g.matched
                    && !g.dup
                    && g.size == f.size
                    && g.name().eq_ignore_ascii_case(&f.name())
            });
        let f = &mut st.project.results.files[i];
        f.matched = matched;
        f.dup = dup;
        st.stats = recount(&st.project);
        st.version += 1;
    }

    /// "Start downloading all matched files at once": check and queue.
    fn queue_matched(&self) {
        let idx: Vec<usize> = {
            let mut st = self.inner.state.lock().unwrap();
            let mut v = vec![];
            for (i, f) in st.project.results.files.iter_mut().enumerate() {
                if f.listed() && f.explored && f.status == FileStatus::None {
                    f.checked = true;
                    v.push(i);
                }
            }
            v
        };
        if idx.is_empty() {
            return;
        }
        {
            let mut q = self.inner.dl_queue.lock().unwrap();
            for i in idx {
                if !q.contains(&i) {
                    q.push_back(i);
                }
            }
        }
        self.ensure_downloaders();
    }

    // -------------------------------------------------------- download

    fn ensure_downloaders(&self) {
        // Lock order: the queue is never held while taking the state.
        if self.inner.dl_queue.lock().unwrap().is_empty() {
            return;
        }
        {
            let mut st = self.inner.state.lock().unwrap();
            if st.downloading {
                return;
            }
            st.downloading = true;
            st.status = GrabStatus::Downloading;
            st.version += 1;
        }
        let me = self.clone();
        std::thread::spawn(move || me.download_thread());
    }

    fn download_thread(&self) {
        let inner = &self.inner;
        std::thread::scope(|s| {
            for _ in 0..inner.opts.download_n.clamp(1, 10) {
                s.spawn(|| loop {
                    if inner.stop_download.load(Ordering::SeqCst) {
                        return;
                    }
                    let next = {
                        let mut q = inner.dl_queue.lock().unwrap();
                        loop {
                            if let Some(i) = q.pop_front() {
                                break Some(i);
                            }
                            let exploring = inner.state.lock().unwrap().exploring;
                            if !exploring || inner.stop_download.load(Ordering::SeqCst) {
                                break None;
                            }
                            q = inner
                                .dl_cv
                                .wait_timeout(q, Duration::from_millis(150))
                                .unwrap()
                                .0;
                        }
                    };
                    match next {
                        // A panicking file must not end the scope with a
                        // panic and leave the project "downloading" forever.
                        Some(i) => {
                            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                                self.download_one(i)
                            }));
                        }
                        None => return,
                    }
                });
            }
        });
        self.convert_saved_pages();
        let stopped = inner.stop_download.load(Ordering::SeqCst);
        self.bump(|st| {
            st.downloading = false;
            st.stats = recount(&st.project);
            if !st.exploring {
                st.status = if stopped {
                    GrabStatus::Stopped
                } else {
                    GrabStatus::Complete
                };
            }
        });
        // Files queued after the workers wound down.
        if !stopped && !inner.dl_queue.lock().unwrap().is_empty() {
            self.ensure_downloaders();
        }
    }

    fn download_one(&self, i: usize) {
        let inner = &self.inner;
        let (url, size, save, ctype) = {
            let st = inner.state.lock().unwrap();
            let Some(f) = st.project.results.files.get(i) else {
                return;
            };
            if f.status == FileStatus::Complete || is_logout(&st.project, &f.url) {
                return;
            }
            (
                f.url.clone(),
                f.size,
                st.project.save.clone(),
                f.ctype.clone(),
            )
        };
        let mut dest = save_path(&save, &url, &inner.opts.cats, &inner.opts.download_dir);
        if dest.exists() && !save.overwrite {
            let same = size.is_some()
                && std::fs::metadata(&dest)
                    .map(|m| Some(m.len()) == size)
                    .unwrap_or(false);
            if same {
                self.bump(|st| {
                    let f = &mut st.project.results.files[i];
                    f.status = FileStatus::Complete;
                    f.saved = Some(dest.clone());
                    st.stats = recount(&st.project);
                });
                return;
            }
            let name = dest
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_default();
            dest = crate::util::unique_path(dest.parent().unwrap_or(Path::new(".")), &name);
        }
        self.bump(|st| st.project.results.files[i].status = FileStatus::Downloading(0));
        let mut last_pct = 0u8;
        let r = inner
            .net
            .download(&url, &dest, &inner.stop_download, |got, total| {
                let pct = total
                    .filter(|t| *t > 0)
                    .map(|t| (got * 100 / t).min(99) as u8)
                    .unwrap_or(0);
                if pct != last_pct {
                    last_pct = pct;
                    self.bump(|st| {
                        st.project.results.files[i].status = FileStatus::Downloading(pct)
                    });
                }
            });
        let is_html = ctype
            .as_deref()
            .map(|c| c.contains("html"))
            .unwrap_or(false)
            || matches!(
                crate::util::ext_of(&dest.to_string_lossy())
                    .to_ascii_lowercase()
                    .as_str(),
                "htm" | "html"
            );
        self.bump(|st| {
            let f = &mut st.project.results.files[i];
            match r {
                Ok(n) => {
                    f.status = FileStatus::Complete;
                    f.size = f.size.or(Some(n));
                    f.saved = Some(dest.clone());
                }
                Err(e) => f.status = e.status(),
            }
            st.stats = recount(&st.project);
        });
        if is_html && dest.exists() {
            inner.saved_pages.lock().unwrap().push(i);
        }
    }

    /// Point saved pages at the saved files (Step 2's "Convert the
    /// links ... for offline browsing").
    fn convert_saved_pages(&self) {
        let pages: Vec<usize> = std::mem::take(&mut *self.inner.saved_pages.lock().unwrap());
        let (convert, map): (bool, HashMap<String, PathBuf>) = {
            let st = self.inner.state.lock().unwrap();
            let m = st
                .project
                .results
                .files
                .iter()
                .filter_map(|f| {
                    f.saved
                        .clone()
                        .map(|s| (crate::util::normalize_url(&f.url), s))
                })
                .collect();
            (st.project.save.convert_links, m)
        };
        if !convert {
            return;
        }
        for i in pages {
            let (url, path) = {
                let st = self.inner.state.lock().unwrap();
                let f = &st.project.results.files[i];
                match &f.saved {
                    Some(p) => (f.url.clone(), p.clone()),
                    None => continue,
                }
            };
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let out = html::rewrite_links(&text, &url, |u| {
                map.get(&crate::util::normalize_url(u))
                    .map(|to| html::relative_path(&path, to))
            });
            if out != text {
                let _ = std::fs::write(&path, out);
            }
        }
    }
}

enum Task {
    Page {
        url: String,
        file: usize,
        parent: Option<usize>,
        base_level: u32,
        other_level: u32,
    },
    Probe(usize),
}

/// Byte cap for one explored page.
const PAGE_CAP: u64 = 8 * 1024 * 1024;

/// "Don't open the logout page": `url` matches the project's logout
/// pattern (a glob, or a plain substring).
fn is_logout(p: &GrabProject, url: &str) -> bool {
    if !p.auth.skip_logout || p.auth.logout.trim().is_empty() {
        return false;
    }
    let pat = p.auth.logout.trim().to_ascii_lowercase();
    let u = url.to_ascii_lowercase();
    crate::util::glob_match(&pat, &u) || (!pat.contains('*') && u.contains(&pat))
}

/// The start URL on the scheme/host its page actually came from — a
/// redirect (http→https, apex→www) moves the base site. The typed path
/// stays, so "don't explore parent directories" keeps its meaning even
/// when the start page bounces through a login URL.
fn rebased_start(start: &str, final_url: &str) -> Option<String> {
    let s = url::Url::parse(start).ok()?;
    let f = url::Url::parse(final_url).ok()?;
    if s.scheme() == f.scheme() && s.host_str() == f.host_str() && s.port() == f.port() {
        return None;
    }
    let mut out = s.clone();
    out.set_scheme(f.scheme()).ok()?;
    out.set_host(f.host_str()).ok()?;
    out.set_port(f.port()).ok()?;
    Some(out.to_string())
}

/// Extensions explored as web pages (no extension included).
fn is_page_ext(ext: &str) -> bool {
    matches!(
        ext,
        "" | "htm"
            | "html"
            | "shtml"
            | "xhtml"
            | "php"
            | "php3"
            | "php4"
            | "php5"
            | "asp"
            | "aspx"
            | "jsp"
            | "jspx"
            | "cfm"
            | "cgi"
            | "pl"
            | "do"
            | "action"
    )
}

/// "Don't explore parent directories": `url` sits under the start
/// page's folder.
fn under_start_dir(start: &str, url: &str) -> bool {
    let dir = |u: &str| -> String {
        let base = u.split(['?', '#']).next().unwrap_or(u).to_ascii_lowercase();
        match base.rfind('/') {
            Some(i) if i > base.find("://").map(|s| s + 2).unwrap_or(0) => base[..=i].to_string(),
            _ => format!("{base}/"),
        }
    };
    url.to_ascii_lowercase().starts_with(&dir(start))
}

/// Does a file pass Step 4's filters?
pub fn file_matches(
    p: &GrabProject,
    f: &GrabFile,
    include: &[GrabFilter],
    exclude: &[GrabFilter],
) -> bool {
    let fl = &p.files;
    let inc = include
        .iter()
        .find(|x| x.name == fl.include)
        .map(|x| x.mask.as_str())
        .unwrap_or("*.*");
    if !mask_matches(inc, &f.url, &p.start) {
        return false;
    }
    let all_files = fl.include == ALL_FILES || inc.trim() == "*.*";
    if all_files {
        if let Some(ex) = fl
            .exclude
            .as_deref()
            .and_then(|n| exclude.iter().find(|x| x.name == n))
        {
            if mask_matches(&ex.mask, &f.url, &p.start) {
                return false;
            }
        }
    }
    if fl.this_site_only && !p.on_base_site(&f.url) {
        return false;
    }
    if fl.only_on && !fl.only.trim().is_empty() && !path_list_matches(&fl.only, &f.url) {
        return false;
    }
    if fl.skip_on && !fl.skip.trim().is_empty() && path_list_matches(&fl.skip, &f.url) {
        return false;
    }
    if let Some(sz) = f.size {
        if fl.min_on && sz < fl.min_unit.bytes(fl.min) {
            return false;
        }
        if fl.max_on && sz > fl.max_unit.bytes(fl.max) {
            return false;
        }
    }
    true
}

/// Counters from the results.
pub fn recount(p: &GrabProject) -> GrabStats {
    let files = &p.results.files;
    GrabStats {
        simple: 0,
        advanced: 0,
        total: files.len() as u64,
        explored: files.iter().filter(|f| f.explored).count() as u64,
        matched: files.iter().filter(|f| f.listed()).count() as u64,
        downloaded: files
            .iter()
            .filter(|f| f.status == FileStatus::Complete)
            .count() as u64,
    }
    .with_pages(p)
}

impl GrabStats {
    fn with_pages(mut self, p: &GrabProject) -> GrabStats {
        self.simple = p.results.pages.len() as u64;
        self.advanced = self.simple;
        self
    }
}

// ------------------------------------------------------------- network

/// A failed request, as the Status column shows it.
#[derive(Debug, Clone)]
pub struct NetErr {
    pub code: u16,
    pub text: String,
}

impl NetErr {
    fn status(&self) -> FileStatus {
        match self.code {
            404 | 410 => FileStatus::NotFound,
            401 | 403 => FileStatus::Forbidden,
            0 => FileStatus::Error("Error".into()),
            c => FileStatus::Error(format!("Error {c}")),
        }
    }

    fn message(&self) -> String {
        match self.code {
            404 | 410 => format!(
                "The requested file doesn't exist.\n\nDetails:\nHTTP/1.1 {} {}",
                self.code, self.text
            ),
            0 => format!("Cannot open the start page.\n\nDetails:\n{}", self.text),
            c => format!(
                "Cannot open the start page.\n\nDetails:\nHTTP/1.1 {c} {}",
                self.text
            ),
        }
    }
}

struct Page {
    final_url: String,
    ctype: Option<String>,
    size: Option<u64>,
    body: String,
}

struct Meta {
    size: Option<u64>,
    ctype: Option<String>,
}

struct Net {
    proxy: SharedProxy,
    ua: String,
    /// Authorization value for the start site's login…
    auth: Option<String>,
    /// …sent only to these hosts (the start host, plus where its start
    /// page redirected within the same domain).
    auth_hosts: Mutex<Vec<String>>,
    /// Per-run RFC 6265 jar (isolated from other runs and the
    /// app's shared jar, but with proper path/secure/expiry rules).
    cookies: crate::cookies::Jar,
}

impl Net {
    fn new(p: &GrabProject, o: &RunOpts) -> Net {
        let auth = (p.auth.use_auth && !p.auth.user.is_empty()).then(|| {
            let raw = format!("{}:{}", p.auth.user, p.auth.pass);
            format!("Basic {}", base64(raw.as_bytes()))
        });
        Net {
            proxy: o.proxy.clone(),
            ua: o.user_agent.clone(),
            auth,
            auth_hosts: Mutex::new(vec![p.start_host()]),
            cookies: crate::cookies::Jar::new(),
        }
    }

    fn request(&self, method: &str, url: &str) -> ureq::Request {
        let agent = crate::net::agent(
            &self.proxy,
            url,
            ureq::AgentBuilder::new()
                .timeout_connect(Duration::from_secs(15))
                .timeout_read(Duration::from_secs(30))
                // `call` follows redirects itself, hop by hop.
                .redirects(0),
        );
        let mut r = agent.request(method, url).set("User-Agent", &self.ua);
        if let Some(pa) = crate::net::proxy_auth_header(&self.proxy, url) {
            r = r.set("Proxy-Authorization", &pa);
        }
        let host = crate::util::host_of(url).to_ascii_lowercase();
        if let Some(v) = &self.auth {
            if lk(&self.auth_hosts).contains(&host) {
                r = r.set("Authorization", v);
            }
        }
        let own = self.cookies.header_for(url);
        if let Some(c) = crate::cookies::jar().merge_into(url, own.as_deref()) {
            r = r.set("Cookie", &c);
        }
        r
    }

    /// The site login also goes to `host` (the start page's redirect).
    fn trust_host(&self, host: &str) {
        let h = host.to_ascii_lowercase();
        let mut v = lk(&self.auth_hosts);
        if !v.contains(&h) {
            v.push(h);
        }
    }

    fn keep_cookies(&self, url: &str, resp: &ureq::Response) {
        let all = resp.all("Set-Cookie");
        crate::cookies::jar().absorb(url, &all);
        self.cookies.absorb(url, &all);
    }

    fn call(
        &self,
        method: &str,
        url: &str,
        extra: &[(&str, &str)],
    ) -> Result<ureq::Response, NetErr> {
        // Redirects are followed here, one hop at a time, so every hop
        // carries the headers meant for ITS host: the site login and the
        // session cookies survive (ureq dropped them on each hop), cookies
        // a hop sets are kept, and a proxy password never follows an
        // http→https hop to the target server.
        let mut cur = url.to_string();
        for _ in 0..=8 {
            let mut r = self.request(method, &cur);
            for (k, v) in extra {
                r = r.set(k, v);
            }
            let resp = match r.call() {
                Ok(resp) => resp,
                Err(ureq::Error::Status(code, resp)) => {
                    self.keep_cookies(&cur, &resp);
                    return Err(NetErr {
                        code,
                        text: resp.status_text().to_string(),
                    });
                }
                Err(e) => {
                    return Err(NetErr {
                        code: 0,
                        text: e.to_string(),
                    })
                }
            };
            self.keep_cookies(&cur, &resp);
            if !(300..400).contains(&resp.status()) {
                return Ok(resp);
            }
            let loc = resp
                .header("Location")
                .unwrap_or_default()
                .trim()
                .to_string();
            let next = url::Url::parse(&cur)
                .ok()
                .and_then(|b| b.join(&loc).ok())
                .filter(|u| matches!(u.scheme(), "http" | "https"));
            // A 3xx without a usable Location is just an odd answer.
            let Some(next) = next else {
                return Ok(resp);
            };
            cur = next.to_string();
        }
        Err(NetErr {
            code: 0,
            text: "Too many redirects".into(),
        })
    }

    fn get_page(&self, url: &str, cap: u64) -> Result<Page, NetErr> {
        let resp = self.call("GET", url, &[])?;
        let final_url = resp.get_url().to_string();
        let ctype = resp.header("Content-Type").map(|s| s.to_string());
        let size = resp
            .header("Content-Length")
            .and_then(|s| s.trim().parse().ok());
        let mut buf = Vec::new();
        resp.into_reader()
            .take(cap)
            .read_to_end(&mut buf)
            .map_err(|e| NetErr {
                code: 0,
                text: e.to_string(),
            })?;
        Ok(Page {
            final_url,
            ctype,
            size: size.or(Some(buf.len() as u64)),
            body: String::from_utf8_lossy(&buf).into_owned(),
        })
    }

    fn head(&self, url: &str) -> Result<Meta, NetErr> {
        let meta = |resp: &ureq::Response| Meta {
            size: resp
                .header("Content-Range")
                .and_then(|r| r.rsplit('/').next())
                .and_then(|t| t.trim().parse().ok())
                .or_else(|| {
                    resp.header("Content-Length")
                        .and_then(|s| s.trim().parse().ok())
                }),
            ctype: resp.header("Content-Type").map(|s| s.to_string()),
        };
        match self.call("HEAD", url, &[]) {
            Ok(r) => Ok(meta(&r)),
            // Servers that refuse HEAD: one byte of GET instead.
            Err(e) if matches!(e.code, 400 | 405 | 501) => {
                let r = self.call("GET", url, &[("Range", "bytes=0-0")])?;
                Ok(meta(&r))
            }
            Err(e) => Err(e),
        }
    }

    fn download(
        &self,
        url: &str,
        dest: &Path,
        stop: &AtomicBool,
        mut progress: impl FnMut(u64, Option<u64>),
    ) -> Result<u64, NetErr> {
        let resp = self.call("GET", url, &[])?;
        let total: Option<u64> = resp
            .header("Content-Length")
            .and_then(|s| s.trim().parse().ok());
        let io = |e: std::io::Error| NetErr {
            code: 0,
            text: e.to_string(),
        };
        if let Some(d) = dest.parent() {
            std::fs::create_dir_all(d).map_err(io)?;
        }
        let part = dest.with_extension(format!(
            "{}wdmpart",
            dest.extension()
                .map(|e| format!("{}.", e.to_string_lossy()))
                .unwrap_or_default()
        ));
        let mut out = std::fs::File::create(&part).map_err(io)?;
        let mut rd = resp.into_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut got = 0u64;
        loop {
            if stop.load(Ordering::SeqCst) {
                drop(out);
                let _ = std::fs::remove_file(&part);
                return Err(NetErr {
                    code: 0,
                    text: "Stopped".into(),
                });
            }
            let n = rd.read(&mut buf).map_err(io)?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(io)?;
            got += n as u64;
            progress(got, total);
        }
        drop(out);
        if dest.exists() {
            let _ = std::fs::remove_file(dest);
        }
        std::fs::rename(&part, dest).map_err(io)?;
        Ok(got)
    }
}

fn base64(b: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        s.push(T[(n >> 18) as usize & 63] as char);
        s.push(T[(n >> 12) as usize & 63] as char);
        s.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        s.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    s
}

/// Lock that survives a poisoned mutex — a crawl task that panicked
/// while holding it must not take every other worker down with it.
fn lk<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}
