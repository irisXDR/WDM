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

//! Site Grabber, a project-based site explorer.
//!
//! A project holds what the four-step wizard sets (start page and login,
//! where files go, which pages to explore, which files to take) plus what
//! an exploration found. `crawl` runs it: pages are explored level by
//! level, every link is listed and probed, files passing the filters are
//! "matched", and checked files download inside the grabber (or go to the
//! main list).
//!

pub mod crawl;
pub mod html;

use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::model::Category;

// ------------------------------------------------------------- filters

/// A named file-type mask.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GrabFilter {
    pub name: String,
    pub mask: String,
}

impl GrabFilter {
    pub fn new(name: &str, mask: &str) -> Self {
        GrabFilter {
            name: name.into(),
            mask: mask.into(),
        }
    }

    /// How the wizard lists it: `Name  ( mask )`.
    pub fn label(&self) -> String {
        format!("{}  ( {} )", self.name, self.mask)
    }
}

/// Stands for the project's start page in a mask.
pub const START_PAGE: &str = "<start page>";
pub const ALL_FILES: &str = "All Files";
/// Exclude list's first row — no exclude filter.
pub const NO_EXCLUDE: &str = "Don't use exclude filter";

const IMAGES: &str = "*.gif,*.jpg,*.jpeg,*.jpe,*.bmp,*.png,*.tif";

pub fn default_include_filters() -> Vec<GrabFilter> {
    vec![
        GrabFilter::new(ALL_FILES, "*.*"),
        GrabFilter::new("Images Files", IMAGES),
        GrabFilter::new("Video Files", "*.mpg,*.mp4,*.mpeg,*.avi,*.mov,*.qt,*.wmv"),
        GrabFilter::new("Audio Files", "*.mp3,*.wma,*.wav"),
        GrabFilter::new("PDF Document Files", "*.pdf"),
        GrabFilter::new("Executable Files", "*.exe"),
        GrabFilter::new("Compressed Files", "*.zip,*.rar,*.tar,*.gz,*.tgz"),
        GrabFilter::new(
            "Complete start page",
            "<start page>,*.js,*.css,*.gif,*.jpg,*.jpeg,*.jpe,*.bmp,*.png,*.swf",
        ),
    ]
}

/// "Don't download the following files" list (after the "Don't use
/// exclude filter" row).
pub fn default_exclude_filters() -> Vec<GrabFilter> {
    vec![
        GrabFilter::new("Images Files", IMAGES),
        GrabFilter::new(
            "Web content",
            "*.html,*.htm,*.js,*.css,*.gif,*.jpg,*.jpeg,*.jpe,*.bmp,*.png,*.tif",
        ),
    ]
}

/// File name of a URL (last path segment, no query), lowercased.
pub fn url_file_name(url: &str) -> String {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let after = path.split_once("://").map(|x| x.1).unwrap_or(path);
    match after.split_once('/') {
        Some((_, p)) => p.rsplit('/').next().unwrap_or("").to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Does `url` fall under a mask (`*.zip,*.rar`, `<start page>`)? Entries
/// are separated by commas (also `;`); each matches the file
/// name, or the whole URL when it holds a `/`. `*.*` takes everything,
/// even names without an extension, like Windows.
pub fn mask_matches(mask: &str, url: &str, start: &str) -> bool {
    let name = url_file_name(url);
    let lower = url.to_ascii_lowercase();
    mask.split([',', ';'])
        .map(|e| e.trim().to_ascii_lowercase())
        .filter(|e| !e.is_empty())
        .any(|e| {
            if e == START_PAGE {
                crate::util::normalize_url(url) == crate::util::normalize_url(start)
            } else if e == "*.*" || e == "*" {
                true
            } else if e.contains('/') {
                crate::util::glob_match(&e, &lower)
            } else {
                crate::util::glob_match(&e, &name)
            }
        })
}

/// Semicolon-separated path or domain lists ("Explore web pages within the
/// following paths/domains only"). An entry is a host, a host/path
/// prefix or a wildcard pattern, with or without the scheme.
pub fn path_list_matches(list: &str, url: &str) -> bool {
    let target = strip_scheme(&url.to_ascii_lowercase());
    let host = crate::util::host_of(url).to_ascii_lowercase();
    list.split(';')
        .map(|e| strip_scheme(&e.trim().to_ascii_lowercase()))
        .filter(|e| !e.is_empty())
        .any(|e| {
            if e.contains('*') {
                crate::util::glob_match(&e, &target)
                    || crate::util::glob_match(&format!("{e}*"), &target)
            } else if !e.contains('/') {
                crate::util::host_matches(&e, &host)
            } else {
                target.starts_with(&e)
            }
        })
}

fn strip_scheme(s: &str) -> String {
    s.split_once("://").map(|x| x.1).unwrap_or(s).to_string()
}

/// Host with its port (`127.0.0.1:8765`) — the Folder View's site node.
pub fn host_port(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.host_str().map(|h| match u.port() {
                Some(p) => format!("{h}:{p}"),
                None => h.to_string(),
            })
        })
        .unwrap_or_default()
}

/// The URL's path without the leading `/` (`/a/b/c.zip` → `a/b/c.zip`).
pub fn url_path(url: &str) -> String {
    url::Url::parse(url)
        .map(|u| u.path().trim_start_matches('/').to_string())
        .unwrap_or_default()
}

/// The folder part of the URL's path (`/a/b/c.zip` → `a/b`).
pub fn url_dir(url: &str) -> String {
    let p = url_path(url);
    match p.rfind('/') {
        Some(i) => p[..i].to_string(),
        None => String::new(),
    }
}

/// The "main domain" of a host: its last two labels (`a.b.example.com`
/// → `example.com`); an IP address is its own main domain.
pub fn main_domain(host: &str) -> String {
    let h = host.to_ascii_lowercase();
    if h.parse::<std::net::IpAddr>().is_ok() || !h.contains('.') {
        return h;
    }
    let labels: Vec<&str> = h.split('.').collect();
    labels[labels.len() - 2..].join(".")
}

// ------------------------------------------------------------- project

/// Size limit units (the wizard's Bytes / KB / MB / GB combo).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SizeUnit {
    Bytes,
    #[default]
    KB,
    MB,
    GB,
}

impl SizeUnit {
    pub const ALL: [SizeUnit; 4] = [SizeUnit::Bytes, SizeUnit::KB, SizeUnit::MB, SizeUnit::GB];

    pub fn bytes(self, n: u64) -> u64 {
        n.saturating_mul(match self {
            SizeUnit::Bytes => 1,
            SizeUnit::KB => 1 << 10,
            SizeUnit::MB => 1 << 20,
            SizeUnit::GB => 1 << 30,
        })
    }

    pub fn label(self) -> &'static str {
        match self {
            SizeUnit::Bytes => "Bytes",
            SizeUnit::KB => "KB",
            SizeUnit::MB => "MB",
            SizeUnit::GB => "GB",
        }
    }

    pub fn index(self) -> usize {
        Self::ALL.iter().position(|u| *u == self).unwrap_or(1)
    }
}

/// Step 1: login (and its Advanced half).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct AuthCfg {
    pub use_auth: bool,
    pub user: String,
    pub pass: String,
    /// "Enter login and password manually at the following web page".
    pub manual: bool,
    pub manual_url: String,
    /// "Don't open the logout page" (wildcards allowed).
    pub skip_logout: bool,
    pub logout: String,
}

/// Step 2's "Save To" choice.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum SaveMode {
    /// "Every file to a folder according to WDM category of the file".
    #[default]
    ByCategory,
    /// "All files to the folder associated with the following category".
    OneCategory,
    /// "All files to the following folder".
    Folder,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct SaveCfg {
    pub mode: SaveMode,
    pub category: String,
    pub folder: String,
    /// "Use original relative subfolders" (Folder mode).
    pub relative: bool,
    /// "Convert the links in downloaded html files to the local files".
    pub convert_links: bool,
    pub overwrite: bool,
    /// "Add checked files to WDM main list and to download queue on
    /// closing the grabber".
    pub add_on_close: bool,
}

impl Default for SaveCfg {
    fn default() -> Self {
        SaveCfg {
            mode: SaveMode::ByCategory,
            category: "General".into(),
            folder: String::new(),
            relative: false,
            convert_links: false,
            overwrite: false,
            add_on_close: false,
        }
    }
}

/// Step 3: which web pages to explore.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct ExploreCfg {
    pub whole_site: bool,
    /// Link levels within the base site (the start page is level 0).
    pub levels: u32,
    /// Link levels on other sites.
    pub other_levels: u32,
    pub ignore_popups: bool,
    pub no_parent: bool,
    /// "Explore all sites within the main domain".
    pub main_domain: bool,
    pub process_js: bool,
    pub only_on: bool,
    pub only: String,
    pub skip_on: bool,
    pub skip: String,
}

impl Default for ExploreCfg {
    fn default() -> Self {
        ExploreCfg {
            whole_site: false,
            levels: 2,
            other_levels: 0,
            ignore_popups: true,
            no_parent: false,
            main_domain: false,
            process_js: false,
            only_on: false,
            only: String::new(),
            skip_on: false,
            skip: String::new(),
        }
    }
}

/// Step 4: which files to take.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub struct FileCfg {
    /// Include filter, by name.
    pub include: String,
    /// Exclude filter by name; `None` = "Don't use exclude filter".
    /// Applies only with the "All Files" include filter.
    pub exclude: Option<String>,
    pub this_site_only: bool,
    pub hide_dups: bool,
    /// "Start downloading all matched files at once".
    pub start_now: bool,
    pub min_on: bool,
    pub min: u64,
    pub min_unit: SizeUnit,
    pub max_on: bool,
    pub max: u64,
    pub max_unit: SizeUnit,
    pub only_on: bool,
    pub only: String,
    pub skip_on: bool,
    pub skip: String,
}

impl Default for FileCfg {
    fn default() -> Self {
        FileCfg {
            include: ALL_FILES.into(),
            exclude: None,
            this_site_only: false,
            hide_dups: true,
            start_now: false,
            min_on: false,
            min: 1,
            min_unit: SizeUnit::KB,
            max_on: false,
            max: 10,
            max_unit: SizeUnit::MB,
            only_on: false,
            only: String::new(),
            skip_on: false,
            skip: String::new(),
        }
    }
}

/// What a scheduled run does (D284 "Step 2. Select action").
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum GrabAction {
    ExploreOnly,
    #[default]
    ExploreAndDownload,
    DownloadChecked,
}

/// D284 — the project's scheduler.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GrabSchedule {
    pub enabled: bool,
    /// "Periodic synchronization" (else one-time).
    pub periodic: bool,
    pub action: GrabAction,
    /// "Start download at" (unix secs; the time of day for periodic).
    pub start_on: bool,
    pub start_at: Option<u64>,
    /// "Start again every" hours:minutes.
    pub every_on: bool,
    pub every_h: u32,
    pub every_m: u32,
    /// Weekdays, Sunday first; none ticked = every day.
    pub days: [bool; 7],
    pub stop_on: bool,
    pub stop_at: Option<u64>,
    pub exit_when_done: bool,
    pub shutdown_when_done: bool,
    pub power_action: u8,
    pub force: bool,
    pub open_file: Option<String>,
    /// Runtime: last start (unix secs).
    pub last_run: Option<u64>,
}

/// One exploring/download state of a listed file.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum FileStatus {
    #[default]
    None,
    Downloading(u8),
    Complete,
    NotFound,
    Forbidden,
    Error(String),
}

impl FileStatus {
    /// The Status column.
    pub fn label(&self) -> String {
        match self {
            FileStatus::None => String::new(),
            FileStatus::Downloading(p) => format!("{p}%"),
            FileStatus::Complete => "Complete".into(),
            FileStatus::NotFound => "Not Found".into(),
            FileStatus::Forbidden => "Forbidden".into(),
            FileStatus::Error(e) => e.clone(),
        }
    }
}

/// A link the exploration found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GrabFile {
    pub url: String,
    pub size: Option<u64>,
    pub ctype: Option<String>,
    pub status: FileStatus,
    pub link_text: String,
    /// The page it was found on (index into `pages`).
    pub page: Option<usize>,
    pub checked: bool,
    /// Passed the file filters (only matched files are listed).
    pub matched: bool,
    /// Probed (HEAD/GET answered).
    pub explored: bool,
    /// Hidden as a duplicate of a file found elsewhere.
    pub dup: bool,
    /// Where it was saved (after a download).
    pub saved: Option<PathBuf>,
}

impl GrabFile {
    pub fn name(&self) -> String {
        let n = self
            .url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .rsplit('/')
            .next()
            .unwrap_or("")
            .to_string();
        let n = percent_decode(&n);
        if n.is_empty() {
            crate::util::host_of(&self.url)
        } else {
            n
        }
    }

    /// Listed in the results (matched, not a hidden duplicate).
    pub fn listed(&self) -> bool {
        self.matched && !self.dup
    }
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let hex = std::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("");
            if let Ok(v) = u8::from_str_radix(hex, 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// An explored web page (the Link View tree).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GrabPage {
    pub url: String,
    pub parent: Option<usize>,
    pub level: u32,
    /// Indexes into `files` of the links found on this page.
    pub links: Vec<usize>,
}

/// What exploring found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GrabResults {
    pub files: Vec<GrabFile>,
    pub pages: Vec<GrabPage>,
}

impl GrabResults {
    pub fn listed(&self) -> impl Iterator<Item = (usize, &GrabFile)> {
        self.files.iter().enumerate().filter(|(_, f)| f.listed())
    }
}

/// A grabber project — everything the wizard sets plus the results.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
#[derive(Default)]
pub struct GrabProject {
    pub name: String,
    pub start: String,
    /// Index into `templates()` the wizard last applied (0 = Custom).
    pub template: usize,
    pub auth: AuthCfg,
    pub save: SaveCfg,
    pub explore: ExploreCfg,
    pub files: FileCfg,
    pub schedule: GrabSchedule,
    pub results: GrabResults,
    /// Unix secs of the last save.
    pub saved_at: u64,
}


impl GrabProject {
    pub(crate) fn with_results(&self, results: GrabResults) -> Self {
        Self {
            name: self.name.clone(),
            start: self.start.clone(),
            template: self.template,
            auth: self.auth.clone(),
            save: self.save.clone(),
            explore: self.explore.clone(),
            files: self.files.clone(),
            schedule: self.schedule.clone(),
            saved_at: self.saved_at,
            results,
        }
    }

    /// A fresh project ("Custom settings").
    pub fn new(name: &str, start: &str) -> Self {
        let mut p = GrabProject {
            name: name.into(),
            start: start.into(),
            ..Default::default()
        };
        p.explore.main_domain = has_subdomain(start);
        p
    }

    pub fn start_host(&self) -> String {
        crate::util::host_of(&self.start).to_ascii_lowercase()
    }

    /// Is `url` on the base site (the start host, or its main domain
    /// with "Explore all sites within the main domain")? Another port is
    /// another server even on the same host; ports compare by their
    /// explicit non-default value so an http→https link on the standard
    /// ports still matches.
    pub fn on_base_site(&self, url: &str) -> bool {
        let hp = |u: &str| {
            url::Url::parse(u)
                .map(|x| (x.host_str().unwrap_or("").to_ascii_lowercase(), x.port()))
                .unwrap_or_default()
        };
        let (h, port) = hp(url);
        let (s, start_port) = hp(&self.start);
        if !h.is_empty() && h == s && port == start_port {
            return true;
        }
        self.explore.main_domain
            && port == start_port
            && !s.is_empty()
            && {
                let m = main_domain(&s);
                h == m || h.ends_with(&format!(".{m}"))
            }
    }

    /// The settings a custom template keeps (no name, start or results).
    pub fn settings_only(&self) -> GrabProject {
        GrabProject {
            name: String::new(),
            start: String::new(),
            template: self.template,
            auth: AuthCfg {
                use_auth: false,
                user: String::new(),
                pass: String::new(),
                ..self.auth.clone()
            },
            save: self.save.clone(),
            explore: self.explore.clone(),
            files: self.files.clone(),
            schedule: GrabSchedule::default(),
            results: GrabResults::default(),
            saved_at: 0,
        }
    }
}

/// The wizard ticks "Explore all sites within the main domain" when the start
/// host is a subdomain (`www.example.com`, `files.example.com`).
pub fn has_subdomain(url: &str) -> bool {
    let h = crate::util::host_of(url).to_ascii_lowercase();
    !h.is_empty() && main_domain(&h) != h
}

// ------------------------------------------------------------- templates

pub const TEMPLATES: [&str; 7] = [
    "Custom settings",
    "All Pictures of the web site",
    "Audio files from the start page and from one next level",
    "All Video files of the web site",
    "All files of the web site except web pages and images",
    "The whole web site",
    "Complete start page with all pictures, styles, and scripts for offline browsing",
];

/// A user template (Project → "Save current settings as a template").
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct GrabTemplate {
    pub name: String,
    pub settings: GrabProject,
}

/// Is `name` one of the built-in template names (reserved)?
pub fn template_reserved(name: &str) -> bool {
    TEMPLATES
        .iter()
        .any(|t| t.eq_ignore_ascii_case(name.trim()))
}

/// Apply built-in template `idx` to steps 2-4 of the wizard.
/// Whole-site templates use `download_dir` as the parent folder.
pub fn apply_template(p: &mut GrabProject, idx: usize, download_dir: &Path) {
    let host_dir = || {
        // Use the host including its port (e.g. `127.0.0.1:8765`).
        let h = url::Url::parse(&p.start)
            .ok()
            .and_then(|u| {
                u.host_str().map(|h| match u.port() {
                    Some(port) => format!("{h}:{port}"),
                    None => h.to_string(),
                })
            })
            .unwrap_or_default();
        let h = if h.is_empty() { "site".to_string() } else { h };
        download_dir
            .join(crate::util::download_filename(&h.replace(':', "_")))
            .to_string_lossy()
            .into_owned()
    };
    let mut save = SaveCfg::default();
    let mut ex = ExploreCfg {
        main_domain: p.explore.main_domain,
        ..ExploreCfg::default()
    };
    let mut fl = FileCfg::default();
    match idx {
        1 => {
            ex.whole_site = true;
            fl.include = "Images Files".into();
            fl.this_site_only = true;
        }
        2 => {
            save.mode = SaveMode::OneCategory;
            save.category = "Music".into();
            save.add_on_close = true;
            ex.levels = 1;
            fl.include = "Audio Files".into();
        }
        3 => {
            save.mode = SaveMode::OneCategory;
            save.category = "Video".into();
            save.add_on_close = true;
            ex.whole_site = true;
            fl.include = "Video Files".into();
            fl.this_site_only = true;
        }
        4 => {
            save.add_on_close = true;
            ex.whole_site = true;
            fl.exclude = Some("Web content".into());
            fl.this_site_only = true;
        }
        5 | 6 => {
            save.mode = SaveMode::Folder;
            save.folder = host_dir();
            save.relative = true;
            save.convert_links = true;
            save.add_on_close = true;
            fl.hide_dups = false;
            fl.start_now = true;
            if idx == 5 {
                ex.whole_site = true;
                fl.this_site_only = true;
            } else {
                ex.levels = 0;
                fl.include = "Complete start page".into();
            }
        }
        _ => {}
    }
    p.template = idx;
    p.save = save;
    p.explore = ex;
    p.files = fl;
}

/// Apply a user template: its settings, this project's name and start.
pub fn apply_custom_template(p: &mut GrabProject, t: &GrabTemplate, idx: usize) {
    let s = &t.settings;
    p.template = idx;
    p.save = s.save.clone();
    p.explore = s.explore.clone();
    p.files = s.files.clone();
    p.auth.manual = s.auth.manual;
    p.auth.manual_url = s.auth.manual_url.clone();
    p.auth.skip_logout = s.auth.skip_logout;
    p.auth.logout = s.auth.logout.clone();
}

// ------------------------------------------------------------- saving

/// Where a file goes under `save` (Step 2). `cats` are WDM's categories,
/// `download_dir` the default root.
pub fn save_path(save: &SaveCfg, url: &str, cats: &[Category], download_dir: &Path) -> PathBuf {
    let raw = {
        let n = GrabFile {
            url: url.into(),
            ..Default::default()
        }
        .name();
        if n.is_empty() || n.ends_with('/') {
            "index.html".to_string()
        } else {
            n
        }
    };
    let name = if url_file_name(url).is_empty() {
        "index.html".to_string()
    } else {
        crate::util::download_filename(&raw)
    };
    let ext = crate::util::ext_of(&name);
    let cat_dir = |c: &Category| c.dir_or(download_dir);
    match save.mode {
        SaveMode::ByCategory => {
            let c = category_for(cats, url, &ext);
            c.map(cat_dir)
                .unwrap_or_else(|| download_dir.to_path_buf())
                .join(name)
        }
        SaveMode::OneCategory => cats
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case(&save.category))
            .map(cat_dir)
            .unwrap_or_else(|| download_dir.to_path_buf())
            .join(name),
        SaveMode::Folder => {
            let mut dir = if save.folder.trim().is_empty() {
                download_dir.to_path_buf()
            } else {
                PathBuf::from(save.folder.trim())
            };
            if save.relative {
                for seg in relative_dirs(url) {
                    dir = dir.join(seg);
                }
            }
            dir.join(name)
        }
    }
}

/// The URL's folder chain under the site root (`/a/b/c.zip` → a, b),
/// each segment made a valid file name.
fn relative_dirs(url: &str) -> Vec<String> {
    let path = url.split(['?', '#']).next().unwrap_or(url);
    let after = path.split_once("://").map(|x| x.1).unwrap_or(path);
    let Some((_, p)) = after.split_once('/') else {
        return vec![];
    };
    let mut segs: Vec<&str> = p.split('/').collect();
    segs.pop(); // the file name
    segs.into_iter()
        .filter(|s| !s.is_empty() && *s != "." && *s != "..")
        .map(|s| crate::util::download_filename(&percent_decode(s)))
        .collect()
}

fn category_for<'a>(cats: &'a [Category], url: &str, ext: &str) -> Option<&'a Category> {
    let host = crate::util::host_of(url);
    if let Some(c) = cats.iter().find(|c| {
        c.sites
            .as_deref()
            .map(|s| {
                s.split_whitespace()
                    .any(|p| crate::util::host_matches(p, &host))
            })
            .unwrap_or(false)
    }) {
        return Some(c);
    }
    let e = ext.to_ascii_lowercase();
    cats.iter()
        .find(|c| !e.is_empty() && c.exts.iter().any(|x| x.eq_ignore_ascii_case(&e)))
        .or_else(|| cats.iter().find(|c| c.exts.is_empty()))
}

pub fn size_label(n: Option<u64>) -> String {
    let Some(n) = n else {
        return String::new();
    };
    const K: f64 = 1024.0;
    let f = n as f64;
    if n < 1024 {
        format!("{n}  Bytes")
    } else if f < K * K {
        format!("{:.2}  KB", f / K)
    } else if f < K * K * K {
        format!("{:.2}  MB", f / K / K)
    } else {
        format!("{:.2}  GB", f / K / K / K)
    }
}

/// Platform-independent file-type labels for the File Type column.
pub fn type_label(url: &str, ctype: Option<&str>) -> String {
    let name = url_file_name(url);
    let ext = crate::util::ext_of(&name).to_ascii_lowercase();
    let known = match ext.as_str() {
        "htm" | "html" | "shtml" | "xhtml" | "php" | "asp" | "aspx" | "jsp" => "HTML Document",
        "css" => "CSS Source File",
        "js" => "JavaScript File",
        "zip" => "ZIP Archive",
        "rar" => "RAR Archive",
        "7z" => "7-Zip Archive",
        "gz" | "tgz" => "GZip Archive",
        "tar" => "TAR Archive",
        "pdf" => "PDF Document",
        "exe" => "Application",
        "msi" => "Windows Installer Package",
        "mp3" => "MP3 File",
        "wav" => "WAV File",
        "wma" => "WMA File",
        "mp4" => "MP4 Video File",
        "avi" => "AVI File",
        "mkv" => "MKV Video File",
        "mov" | "qt" => "QuickTime Movie",
        "wmv" => "WMV File",
        "mpg" | "mpeg" => "MPEG Video File",
        "jpg" | "jpeg" | "jpe" => "JPG File",
        "png" => "PNG File",
        "gif" => "GIF File",
        "bmp" => "BMP File",
        "tif" | "tiff" => "TIFF File",
        "svg" => "SVG Document",
        "txt" => "Text Document",
        "doc" | "docx" => "Word Document",
        "xls" | "xlsx" => "Excel Worksheet",
        "ppt" | "pptx" => "PowerPoint Presentation",
        "iso" => "Disc Image File",
        _ => "",
    };
    if !known.is_empty() {
        return known.into();
    }
    if ext.is_empty() {
        if ctype.map(|c| c.contains("html")).unwrap_or(true) {
            return "HTML Document".into();
        }
        return "File".into();
    }
    format!("{} File", ext.to_ascii_uppercase())
}

// ------------------------------------------------------------- schedule

/// Is the schedule due at `now`? `dow`/`tod` are the local weekday
/// (Sunday 0) and time of day of `now`; `tod_of` gives the local time of
/// day of a stored instant. Updates `last_run` / consumes one-time
/// schedules like the queue scheduler.
pub fn schedule_due(
    s: &mut GrabSchedule,
    now: u64,
    dow: usize,
    tod: u64,
    tod_of: impl Fn(u64) -> u64,
) -> bool {
    if !s.enabled {
        return false;
    }
    let day_ok = s.days.iter().all(|d| !*d) || s.days.get(dow).copied().unwrap_or(false);
    if !s.periodic {
        if let (true, Some(at)) = (s.start_on, s.start_at) {
            if at <= now && s.last_run.map(|l| l < at).unwrap_or(true) {
                s.last_run = Some(now);
                // A schedule missed while WDM was closed doesn't fire.
                return now - at <= 60;
            }
        }
        return false;
    }
    if s.every_on && (s.every_h > 0 || s.every_m > 0) {
        let every = s.every_h as u64 * 3600 + s.every_m as u64 * 60;
        let started = match (s.start_on, s.start_at) {
            (true, Some(at)) => tod >= tod_of(at),
            _ => true,
        };
        let due = s.last_run.map(|t| now >= t + every).unwrap_or(true);
        if day_ok && started && due {
            s.last_run = Some(now);
            return true;
        }
        return false;
    }
    if let (true, Some(at)) = (s.start_on, s.start_at) {
        let t = tod_of(at);
        let fresh = s.last_run.map(|l| now >= l + 120).unwrap_or(true);
        if day_ok && tod >= t && tod < t + 60 && fresh {
            s.last_run = Some(now);
            return true;
        }
    }
    false
}

/// Should a running scheduled project stop ("Stop download at")?
pub fn schedule_stop_due(s: &GrabSchedule, tod: u64, tod_of: impl Fn(u64) -> u64) -> bool {
    match (s.enabled && s.stop_on, s.stop_at) {
        (true, Some(at)) => {
            let t = tod_of(at);
            tod >= t && tod < t + 60
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests;
