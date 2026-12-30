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

//! WDM data model: downloads, queues, categories, settings.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub type ItemId = u64;
pub type QueueId = u64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DLState {
    Stopped,
    Queued,
    Resolving,
    Downloading,
    Paused,
    Finishing,
    Complete,
    Error,
}

impl DLState {
    pub fn text(self) -> &'static str {
        match self {
            DLState::Stopped => "Stopped",
            DLState::Queued => "Queued",
            DLState::Resolving => "Connecting",
            DLState::Downloading => "Downloading",
            DLState::Paused => "Paused",
            DLState::Finishing => "Receiving data",
            DLState::Complete => "Complete",
            DLState::Error => "Error",
        }
    }
}

/// Live connection phases for the transfers list:
/// Connect -> Send GET -> Waiting for response -> Response OK ->
/// Receiving data -> Completed, or Connection is closed. Runtime-only,
/// never persisted to the sidecar.
pub mod seg_phase {
    pub const IDLE: u8 = 0;
    pub const CONNECT: u8 = 1;
    pub const SEND_GET: u8 = 2;
    pub const WAIT_RESP: u8 = 3;
    pub const RESP_OK: u8 = 4;
    pub const RECEIVING: u8 = 5;
    pub const DONE: u8 = 6;
    pub const CLOSED: u8 = 7;
    pub const CLOSED_ERR: u8 = 8;
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Segment {
    pub start: u64,
    pub end: u64,
    /// absolute offset of the next byte to write
    pub pos: u64,
    /// seg_phase::*: runtime display state, not part of the resume data.
    #[serde(skip)]
    pub phase: u8,
}

impl Segment {
    pub fn done(&self) -> bool {
        self.pos > self.end
    }
}

/// Metadata of the last complete file while a synchronization run is in progress.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SyncFile {
    pub bytes: u64,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// Response URL that supplied these validators for the file on disk.
    /// Older in-progress sync snapshots have no trustworthy URL.
    #[serde(default)]
    pub validator_url: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct DownloadItem {
    pub id: ItemId,
    pub url: String,
    pub final_url: Option<String>,
    pub referer: Option<String>,
    pub filename: String,
    pub save_dir: PathBuf,
    pub category: String,
    #[serde(default)]
    pub category_pinned: bool,
    /// Requested destination for an unfinished transfer whose part files
    /// already belong to its original path.
    #[serde(default)]
    pub move_to: Option<PathBuf>,
    #[serde(default)]
    pub resume_address: Option<String>,
    pub desc: String,
    pub queue: Option<QueueId>,
    pub total: Option<u64>,
    pub downloaded: u64,
    pub segments: Vec<Segment>,
    pub resumable: bool,
    pub state: DLState,
    pub status: String,
    pub added: u64,
    pub last_try: Option<u64>,
    pub tries: u32,
    /// HTTP-auth credentials kept in memory for resume. Persisted
    /// (DPAPI-protected) only when "Save password" was checked; a false
    /// `login_saved` strips them from downloads.json on save.
    #[serde(default, with = "crate::crypt::sec_login")]
    pub login: Option<(String, String)>,
    /// Whether `login` may be written to disk. Defaults true so pre-1.0
    /// stores keep their entries.
    #[serde(default = "def_true")]
    pub login_saved: bool,
    pub parent_page: Option<String>,
    #[serde(default)]
    pub speed: u64,
    /// Server-supplied filename the user accepted — the finished file is
    /// renamed to this when the download completes.
    #[serde(default)]
    pub rename_to: Option<String>,
    /// The server-name mismatch prompt was answered (Yes or No) for this
    /// item; never ask again on resume/retry.
    #[serde(default)]
    pub name_prompted: bool,
    /// ETag from the first probe, sent as `If-Range` on resume so a file
    /// that changed server-side restarts instead of gluing old byte
    /// offsets onto a different body.
    #[serde(default)]
    pub etag: Option<String>,
    /// Last-Modified from the first probe: the `If-Range` fallback without
    /// an ETag, and the mtime source when "use server time" is on.
    #[serde(default)]
    pub last_modified: Option<String>,
    /// Agent-driven add (pipe/MCP/CLI/queue): nobody is watching to answer
    /// the server-name prompt, so the server's filename is accepted
    /// silently, like pressing Yes.
    #[serde(default)]
    pub auto_server_name: bool,
    /// Expected content hash as `"algo:hex"` (bare hex infers the
    /// algorithm from its length). Verified before Complete.
    #[serde(default)]
    pub checksum: Option<String>,
    /// Where `.wdmpart`/`.wdm` live when "parts in temp" is on: a temp_dir
    /// subfolder derived from save_dir, so same-named downloads in
    /// different folders can't share one part.
    #[serde(default)]
    pub part_dir: Option<PathBuf>,
    /// Duplicate-link "overwrite" pick: finalization replaces the
    /// destination instead of bumping to `name (n).ext`.
    #[serde(default)]
    pub overwrite: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_file: Option<SyncFile>,
    #[serde(default = "def_true")]
    pub remember_speed_limit: bool,
    #[serde(default)]
    pub hang_up_on_complete: bool,
    /// Filename before the collision bump (`file` -> `file (1)`). The Info
    /// event treats the server re-reporting this name as "same name", not a
    /// rename, which would re-collide and renumber again.
    #[serde(default)]
    pub orig_filename: String,
    /// Cookie header the browser held for this URL when captured
    /// (`"a=1; b=2"`, no `Cookie:` prefix). Sent on every request while the
    /// target stays on the host the cookies came from. DPAPI-protected at
    /// rest.
    #[serde(default, with = "crate::crypt::sec_opt")]
    pub cookies: Option<String>,
    /// Per-item User-Agent from the browser. `None` -> the global
    /// `Settings::user_agent`.
    #[serde(default)]
    pub user_agent: Option<String>,
    /// Per-download speed cap in KB/s; `None` follows the global limiter
    /// (or runs uncapped). Read at start, retuned live via
    /// `Engine::set_item_limit`.
    #[serde(default)]
    pub speed_limit_kbs: Option<u64>,
    /// POST body the browser submitted (a form post, e.g. a premium-link
    /// "download" button). Replayed on the first request, and across
    /// 307/308 hops only. DPAPI-protected at rest: form bodies carry CSRF
    /// and session tokens.
    #[serde(default, with = "crate::crypt::sec_opt")]
    pub post_body: Option<String>,
    /// How the browser encoded `post_body`: "form" = urlencoded fields
    /// (rejoined), "raw" = an opaque request payload.
    #[serde(default)]
    pub post_type: Option<String>,
    /// The browser's request headers (`Name: value` lines), replayed to the
    /// original host. Protected at rest: `X-` headers can carry
    /// tokens.
    #[serde(default, with = "crate::crypt::sec_opt")]
    pub req_headers: Option<String>,
    /// The proxy the browser used for this URL as `"scheme://host:port"`.
    /// `None` -> the app's own proxy configuration.
    #[serde(default)]
    pub browser_proxy: Option<String>,
    /// Companion audio-only stream for adaptive video: the engine fetches
    /// url+audio_url and muxes both into one file instead of a plain
    /// download.
    #[serde(default)]
    pub audio_url: Option<String>,
    /// Format IDs and playback configuration from YouTube's player.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sabr: Option<crate::engine::SabrRequest>,
    /// The quality picked in the browser's list: an HLS variant playlist
    /// URL or a DASH representation id. `None` = best available.
    #[serde(default)]
    pub variant: Option<String>,
    /// YouTube video id for googlevideo URLs. Signed stream URLs only
    /// authorize a ~60s window, so the engine re-mints a URL at the
    /// stalled byte position through youtubei/v1/player when set.
    #[serde(default)]
    pub yt_vid: Option<String>,
    /// The address the browser asked for before its redirects; asked again
    /// for a fresh redirect when a signed final address stops answering.
    #[serde(default)]
    pub orig_url: Option<String>,
    /// The host the cookie jar was read for. The jar goes to that host (or
    /// its media family) only: a page's cookies must never reach another
    /// site. Unset on older items: the jar belongs to `url`'s host.
    #[serde(default)]
    pub cookie_host: Option<String>,
}

impl DownloadItem {
    pub fn new(id: ItemId, url: String, save_dir: PathBuf, category: String) -> Self {
        DownloadItem {
            id,
            filename: crate::util::filename_from_url(&url),
            url,
            final_url: None,
            referer: None,
            save_dir,
            category,
            category_pinned: false,
            move_to: None,
            resume_address: None,
            desc: String::new(),
            queue: None,
            total: None,
            downloaded: 0,
            segments: Vec::new(),
            resumable: true,
            state: DLState::Stopped,
            status: String::new(),
            added: crate::util::now_ts(),
            last_try: None,
            tries: 0,
            login: None,
            login_saved: true,
            parent_page: None,
            speed: 0,
            rename_to: None,
            name_prompted: false,
            etag: None,
            last_modified: None,
            auto_server_name: false,
            checksum: None,
            part_dir: None,
            overwrite: false,
            sync_file: None,
            remember_speed_limit: true,
            hang_up_on_complete: false,
            orig_filename: String::new(),
            cookies: None,
            user_agent: None,
            speed_limit_kbs: None,
            post_body: None,
            post_type: None,
            req_headers: None,
            browser_proxy: None,
            audio_url: None,
            sabr: None,
            variant: None,
            yt_vid: None,
            orig_url: None,
            cookie_host: None,
        }
    }

    /// Name shown everywhere in the UI. When the server-supplied name is
    /// accepted, `rename_to` takes over immediately even though the on-disk
    /// file keeps `filename` until completion.
    pub fn disp_name(&self) -> &str {
        self.move_to
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|name| name.to_str())
            .or(self.rename_to.as_deref())
            .unwrap_or(&self.filename)
    }

    pub fn display_save_path(&self) -> PathBuf {
        self.move_to
            .clone()
            .unwrap_or_else(|| self.save_dir.join(self.disp_name()))
    }

    /// YouTube video id for media-URL re-mints: the stamped `yt_vid`, else
    /// derived from the page `referer` so older items still refresh.
    pub fn video_id(&self) -> Option<String> {
        self.yt_vid
            .clone()
            .filter(|s| !s.is_empty())
            .or_else(|| self.referer.as_deref().and_then(crate::util::yt_video_id))
    }

    pub fn save_path(&self) -> PathBuf {
        self.save_dir.join(&self.filename)
    }

    /// Directory holding `.wdmpart`/`.wdm`: `part_dir` when "parts in
    /// temp" placed them away from the destination, else `save_dir`.
    pub fn work_dir(&self) -> &PathBuf {
        self.part_dir.as_ref().unwrap_or(&self.save_dir)
    }

    pub fn part_path(&self) -> PathBuf {
        self.work_dir().join(format!("{}.wdmpart", self.filename))
    }

    pub fn sidecar_path(&self) -> PathBuf {
        self.work_dir().join(format!("{}.wdm", self.filename))
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Category {
    pub name: String,
    pub exts: Vec<String>,
    pub dir: Option<PathBuf>,
    pub icon: usize,
    /// "Only files from these sites" pattern list.
    #[serde(default)]
    pub sites: Option<String>,
    /// "Remember last save path": the add dialog's remember checkbox starts
    /// checked and confirms update `dir`.
    #[serde(default = "def_true")]
    pub remember_dir: bool,
}

impl Category {
    /// Effective save dir. A configured `dir` wins; unset categories use
    /// `<root>\<Category>` for typed categories and the plain
    /// root for the catch-all (empty `exts`, i.e. "General"). The engine
    /// creates the folder lazily when a download uses it.
    pub fn dir_or(&self, fallback: &Path) -> PathBuf {
        if let Some(d) = self.dir.as_ref().filter(|d| !d.as_os_str().is_empty()) {
            return d.clone();
        }
        if self.exts.is_empty() {
            fallback.to_path_buf()
        } else {
            fallback.join(&self.name)
        }
    }
}

pub fn default_categories() -> Vec<Category> {
    vec![
        Category {
            name: "Compressed".into(),
            exts: exts("zip rar arj gz z 7z cab iso tar tgz bz2 uue lzh ace"),
            dir: None,
            icon: 1,
            sites: None,
            remember_dir: true,
        },
        Category {
            name: "Documents".into(),
            exts: exts("doc docx pdf xls xlsx ppt pptx txt rtf odt csv epub mobi"),
            dir: None,
            icon: 2,
            sites: None,
            remember_dir: true,
        },
        Category {
            name: "Music".into(),
            exts: exts("mp3 wav wma ogg flac aac m4a mid midi"),
            dir: None,
            icon: 3,
            sites: None,
            remember_dir: true,
        },
        Category {
            name: "Programs".into(),
            exts: exts("exe msi com bat cmd apk dmg pkg deb rpm"),
            dir: None,
            icon: 4,
            sites: None,
            remember_dir: true,
        },
        Category {
            name: "Video".into(),
            exts: exts("mp4 avi mkv mov wmv flv mpg mpeg webm m4v 3gp ts vob"),
            dir: None,
            icon: 5,
            sites: None,
            remember_dir: true,
        },
        Category {
            name: "General".into(),
            exts: vec![],
            dir: None,
            icon: 0,
            sites: None,
            remember_dir: true,
        },
    ]
}

fn exts(s: &str) -> Vec<String> {
    s.split_whitespace().map(|e| e.to_string()).collect()
}

/// Fallback for `category_for` when a hand-edited or version-skewed
/// settings file ships an empty category list.
static GENERAL_CAT: std::sync::LazyLock<Category> = std::sync::LazyLock::new(|| Category {
    name: "General".into(),
    exts: vec![],
    dir: None,
    icon: 0,
    sites: None,
    remember_dir: true,
});

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Queue {
    pub id: QueueId,
    pub name: String,
    pub items: Vec<ItemId>,
    pub concurrent: u8,
    pub running: bool,
    // Scheduler page (D306) fields
    #[serde(default)]
    pub periodic: bool,
    #[serde(default)]
    pub at: Option<u64>,
    #[serde(default)]
    pub every_hours: u32,
    /// "Start again every N hours M min" (D306 1040), added to
    /// `every_hours` for the repeat interval.
    #[serde(default)]
    pub every_mins: u32,
    #[serde(default)]
    pub days: [bool; 7],
    #[serde(default)]
    pub stop_at: Option<u64>,
    #[serde(default)]
    pub retries: Option<u32>,
    #[serde(default)]
    pub open_file: String,
    #[serde(default)]
    pub hang_up: bool,
    #[serde(default)]
    pub exit_when_done: bool,
    #[serde(default)]
    pub shutdown_when_done: bool,
    #[serde(default)]
    pub force_shutdown: bool,
    /// What "Turn off computer when done" does (D306 combo 1443): 0 shut
    /// down, 1 restart, 2 stand by, 3 hibernate. Older files have no field
    /// and keep shutting down.
    #[serde(default)]
    pub power_action: u8,
    /// Scheduler "Start download on WDM startup" (D306 1729).
    #[serde(default)]
    pub start_on_launch: bool,
    #[serde(default)]
    pub wake_for_start: bool,
    #[serde(default)]
    pub dialup_entry: String,
    /// Last periodic start, unix secs (runtime state).
    #[serde(default)]
    pub last_run: Option<u64>,
    /// Last time the daily "Stop download at" fired, kept to once per
    /// local day (a manual restart right after must keep running).
    #[serde(default)]
    pub last_stop: Option<u64>,
}

impl Queue {
    pub fn main() -> Self {
        Queue {
            id: 1,
            name: "Main download queue".into(),
            items: vec![],
            concurrent: 4,
            running: false,
            periodic: false,
            at: None,
            every_hours: 0,
            every_mins: 0,
            days: [false; 7],
            stop_at: None,
            retries: None,
            open_file: String::new(),
            hang_up: false,
            exit_when_done: false,
            shutdown_when_done: false,
            force_shutdown: false,
            power_action: 0,
            start_on_launch: false,
            wake_for_start: false,
            dialup_entry: String::new(),
            last_run: None,
            last_stop: None,
        }
    }

    /// The "Start again every" interval in seconds (0 = no repeat).
    pub fn repeat_secs(&self) -> u64 {
        self.every_hours as u64 * 3600 + self.every_mins as u64 * 60
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SiteLogin {
    pub host: String,
    pub user: String,
    /// DPAPI-protected in settings.json.
    #[serde(default, with = "crate::crypt::sec_str")]
    pub pass: String,
    pub path: String,
}

/// Per-site connection limit (Options -> Connection exceptions list):
/// `pattern` is a host glob, `max` the connections a download on that host
/// may open.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SiteConn {
    pub pattern: String,
    pub max: u8,
}

/// Per-event .wav paths (Options -> Sounds); empty = silent.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Sounds {
    #[serde(default)]
    pub complete: String,
    #[serde(default)]
    pub failed: String,
    #[serde(default)]
    pub queue_done: String,
}

// ---------------------------------------------------------------- proxy

/// One proxy endpoint as entered in D140/D369. `user`/`pass` are empty for
/// anonymous proxies; `port` is required once `host` is set.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Endpoint {
    pub host: String,
    pub port: u16,
    #[serde(default)]
    pub user: String,
    /// DPAPI-protected in settings.json.
    #[serde(default, with = "crate::crypt::sec_str")]
    pub pass: String,
}

impl Endpoint {
    pub fn is_set(&self) -> bool {
        !self.host.trim().is_empty() && self.port > 0
    }
}

/// SOCKS endpoint and protocol version (D369 radios 1780/1781).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct SocksCfg {
    #[serde(flatten)]
    pub ep: Endpoint,
    /// 4 or 5; anything else is normalized to 5 on read.
    #[serde(default = "def_socks_ver")]
    pub version: u8,
}

fn def_socks_ver() -> u8 {
    5
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ProxyMode {
    None,
    /// Windows Internet Settings / `*_PROXY` environment variables.
    #[default]
    System,
    Manual,
    /// D140 "Use automatic configuration script": `ProxyCfg::pac_url`, or
    /// the network's own script (WPAD) when that is empty.
    Script,
}

/// D140 "Proxy / Socks" plus D369 "Advanced proxy settings" persisted
/// state: one optional entry point per channel (http, https, ftp, SOCKS).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ProxyCfg {
    #[serde(default)]
    pub mode: ProxyMode,
    /// D140 "Manual proxy/socks configuration": an HTTP-style forward proxy
    /// (also answers CONNECT for https).
    #[serde(default)]
    pub main: Endpoint,
    /// "Use this proxy for the following protocols" checkboxes.
    #[serde(default = "def_true")]
    pub use_for_http: bool,
    #[serde(default = "def_true")]
    pub use_for_https: bool,
    /// The third protocol checkbox (1784): ftp:// downloads go through the
    /// manual proxy as `GET ftp://...` (an HTTP proxy's FTP gateway).
    #[serde(default)]
    pub use_for_ftp: bool,
    /// D140 "Use automatic configuration script" Address (1660).
    #[serde(default)]
    pub pac_url: String,
    /// D369 per-protocol overrides, winning over `main` when set.
    #[serde(default)]
    pub adv_http: Option<Endpoint>,
    #[serde(default)]
    pub adv_https: Option<Endpoint>,
    /// D369 "Use FTP Proxy": log in to it (its own user/password when
    /// set), then `USER remoteuser@remotehost`.
    #[serde(default)]
    pub adv_ftp: Option<Endpoint>,
    /// D369 SOCKS group, used only for protocols with no proxy of their
    /// own above.
    #[serde(default)]
    pub socks: Option<SocksCfg>,
    /// SOCKS4a sends the hostname to the proxy. Plain SOCKS4 resolves it locally.
    #[serde(default = "def_true")]
    pub socks4_proxy_dns: bool,
    /// "Do not use proxy server for addresses beginning with": space-
    /// separated host globs, `<local>` = intranet/loopback/RFC1918.
    #[serde(default)]
    pub bypass: Vec<String>,
    /// D140 "Use FTP in PASV mode" (1116); off = active mode (PORT).
    #[serde(default = "def_true")]
    pub ftp_pasv: bool,
    /// D140 1844 "Use proxy/socks from a browser's request...": a download
    /// handed over goes the way the browser's own request went.
    #[serde(default = "def_true")]
    pub browser_proxy: bool,
}

impl Default for ProxyCfg {
    /// Fresh config: System mode, both protocol checkboxes on, nothing else
    /// configured (manual blocks empty, SOCKS off).
    fn default() -> Self {
        ProxyCfg {
            mode: ProxyMode::System,
            main: Endpoint::default(),
            use_for_http: true,
            use_for_https: true,
            use_for_ftp: false,
            pac_url: String::new(),
            adv_http: None,
            adv_https: None,
            adv_ftp: None,
            socks: None,
            socks4_proxy_dns: true,
            bypass: vec![],
            ftp_pasv: true,
            browser_proxy: true,
        }
    }
}

impl ProxyCfg {
    /// Legacy `proxy_mode`/`proxy_addr` (u8 + "host:port") -> `ProxyCfg`.
    /// mode 0 => None, 2 => Manual, anything else => System. An unparseable
    /// manual address degrades to Manual with an empty endpoint: the user
    /// re-enters it, never a guessed host.
    pub fn from_legacy(mode: u64, addr: &str) -> ProxyCfg {
        let mut cfg = ProxyCfg {
            mode: match mode {
                0 => ProxyMode::None,
                2 => ProxyMode::Manual,
                _ => ProxyMode::System,
            },
            ..ProxyCfg::default()
        };
        if cfg.mode == ProxyMode::Manual {
            let a = addr
                .trim()
                .trim_start_matches("http://")
                .trim_start_matches("https://");
            if let Some((h, p)) = a.rsplit_once(':') {
                cfg.main.host = h.trim().to_string();
                cfg.main.port = p.trim().parse().unwrap_or(0);
            } else if !a.is_empty() {
                cfg.main.host = a.to_string();
                cfg.main.port = 8080; // the legacy UI had no port field
            }
        }
        cfg
    }
}

pub const DUP_NUMBERED: u8 = 5;

/// Clamp a persisted `dup_action` to the supported set (combo 1443 order:
/// 0 add stopped, 1 show dialog, 2 start anyway, 3 overwrite, 4 resume,
/// 5 add under a numbered name). Unknown values fall back to 1 (ask): an
/// undefined policy must never silently lose a link.
pub fn dup_mode(stored: u8) -> u8 {
    if stored > DUP_NUMBERED {
        1
    } else {
        stored
    }
}

/// Options -> General -> "Keys..." (D229): special keys held while a link
/// is clicked decide whether WDM takes the download.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CaptureKeys {
    /// "Use the following key(s) to prevent downloading with WDM".
    pub prevent: bool,
    pub prevent_alt: bool,
    pub prevent_shift: bool,
    pub prevent_ctrl: bool,
    pub prevent_del: bool,
    /// "Use the following key(s) to force downloading with WDM".
    pub force: bool,
    pub force_alt: bool,
    pub force_shift: bool,
    pub force_ctrl: bool,
    pub force_ins: bool,
    /// 1366: force only when the left button clicked a link while the key
    /// was held, not for whatever starts while it is down.
    pub force_needs_click: bool,
    /// 1753: while a key is held, web pages, pictures and scripts are never
    /// taken over.
    pub skip_pages: bool,
}

impl Default for CaptureKeys {
    fn default() -> Self {
        CaptureKeys {
            prevent: true,
            prevent_alt: true,
            prevent_shift: false,
            prevent_ctrl: false,
            prevent_del: false,
            force: true,
            force_alt: false,
            force_shift: false,
            force_ctrl: false,
            force_ins: true,
            force_needs_click: true,
            skip_pages: true,
        }
    }
}

/// One row of the download panel's file-type list (D340) with its minimum
/// size (D488).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PanelType {
    pub ext: String,
    pub on: bool,
    #[serde(default)]
    pub min_kb: u64,
}

pub const PANEL_VIDEO_TYPES: &[&str] = &[
    "3gp", "asf", "avi", "f4v", "flv", "m4v", "mkv", "mov", "mp4", "mpeg", "mpg", "ogv", "qt",
    "rm", "ts", "tsv", "webm", "wmv",
];
pub const PANEL_AUDIO_TYPES: &[&str] =
    &["aac", "f4a", "m4a", "mp3", "ogg", "ra", "tsa", "wav", "wma"];

/// Options -> General -> "Customize WDM Download panels in browsers": the
/// web-player panel (D340, exceptions D370, minimum sizes D488) and the
/// selected-links panel (D348).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct PanelCfg {
    /// Panel view: Mini mode instead of Full mode.
    pub mini: bool,
    pub types: Vec<PanelType>,
    /// "Don't show WDM download panel for the following sites".
    pub exceptions: Vec<String>,
    /// 1720 "Don't capture downloads from web-players automatically".
    pub no_auto_player: bool,
    /// 1762 "Show download panel for protected content".
    pub show_protected: bool,
    /// D348: 0 = any selected links, 1 = never, 2 = only on `sel_sites`.
    pub sel_mode: u8,
    pub sel_sites: Vec<String>,
    pub sel_mini: bool,
}

impl Default for PanelCfg {
    fn default() -> Self {
        PanelCfg {
            mini: false,
            types: PANEL_VIDEO_TYPES
                .iter()
                .chain(PANEL_AUDIO_TYPES)
                .map(|e| PanelType {
                    ext: (*e).into(),
                    on: true,
                    min_kb: 0,
                })
                .collect(),
            exceptions: vec![],
            no_auto_player: false,
            show_protected: false,
            sel_mode: 0,
            sel_sites: vec![],
            sel_mini: false,
        }
    }
}

/// Options → General → "Customize WDM menu items in context menu of
/// browsers" (D334 Chrome/Edge, D335 Firefox).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserMenus {
    pub chrome_download_with: bool,
    pub chrome_all_links: bool,
    pub firefox_download_with: bool,
    pub firefox_all_links: bool,
}

impl Default for BrowserMenus {
    fn default() -> Self {
        BrowserMenus {
            chrome_download_with: true,
            chrome_all_links: true,
            firefox_download_with: true,
            firefox_all_links: true,
        }
    }
}

/// "Don't show this dialog again" preferences.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct NoticeCfg {
    /// D302 "Cancelling an automatically started download".
    pub cancel_prompt_off: bool,
    /// D305 "WDM could not take over the download".
    pub takeover_notice_off: bool,
}

/// Site Grabber options shared by every project (D262 "Settings of WDM
/// Grabber", the filter lists, recent projects, user templates).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GrabberSettings {
    /// Files to explore / download at the same time (1 to 10).
    pub explore_n: u32,
    pub download_n: u32,
    /// "Look up files in IE cache before downloading" — kept for the
    /// dialog; WDM has no IE cache to read.
    pub ie_cache: bool,
    /// "Use link texts as download descriptions when adding files to
    /// WDM main list".
    pub link_text_desc: bool,
    /// "Use Advanced web page processing".
    pub advanced: bool,
    pub include_filters: Vec<crate::grabber::GrabFilter>,
    pub exclude_filters: Vec<crate::grabber::GrabFilter>,
    /// Most recent first, at most 8.
    pub recent: Vec<String>,
    pub templates: Vec<crate::grabber::GrabTemplate>,
    /// D269 "Don't show this dialog if the name is unique".
    pub skip_name_prompt: bool,
}

impl Default for GrabberSettings {
    fn default() -> Self {
        GrabberSettings {
            explore_n: 4,
            download_n: 4,
            ie_cache: true,
            link_text_desc: true,
            advanced: true,
            include_filters: crate::grabber::default_include_filters(),
            exclude_filters: crate::grabber::default_exclude_filters(),
            recent: vec![],
            templates: vec![],
            skip_name_prompt: false,
        }
    }
}

/// Everything the browser extension follows besides the File Types
/// list: keys, panels and menu items — sent with the `rules` answer.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BrowserCfg {
    pub keys: CaptureKeys,
    pub panel: PanelCfg,
    pub menus: BrowserMenus,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DesktopLanguage {
    #[serde(rename = "de")]
    German,
    #[serde(rename = "fr")]
    French,
    #[serde(rename = "pt-BR", alias = "pt_BR")]
    BrazilianPortuguese,
    #[serde(rename = "es")]
    Spanish,
    #[serde(rename = "it")]
    Italian,
    #[serde(rename = "nl")]
    Dutch,
    #[serde(rename = "ru")]
    Russian,
    #[serde(rename = "zh-CN", alias = "zh_CN")]
    ChineseSimplified,
    #[serde(rename = "zh-TW", alias = "zh_TW")]
    ChineseTraditional,
    #[serde(rename = "ja")]
    Japanese,
    #[serde(rename = "ko")]
    Korean,
    #[serde(rename = "pl")]
    Polish,
    #[serde(rename = "tr")]
    Turkish,
    #[serde(rename = "vi")]
    Vietnamese,
    #[serde(rename = "th")]
    Thai,
    #[serde(rename = "uk")]
    Ukrainian,
    #[serde(rename = "cs")]
    Czech,
    #[serde(rename = "ro")]
    Romanian,
    #[serde(rename = "hu")]
    Hungarian,
    #[serde(rename = "el")]
    Greek,
    #[serde(rename = "da")]
    Danish,
    #[serde(rename = "nb")]
    Norwegian,
    #[serde(rename = "sv")]
    Swedish,
    #[serde(rename = "fi")]
    Finnish,
    #[serde(rename = "id")]
    Indonesian,
    #[serde(rename = "hi")]
    Hindi,
    #[serde(rename = "ms")]
    Malay,
    #[serde(rename = "bg")]
    Bulgarian,
    #[serde(rename = "sr")]
    Serbian,
    #[serde(rename = "sk")]
    Slovak,
    #[serde(rename = "pt-PT", alias = "pt_PT")]
    PortuguesePT,
    #[serde(rename = "bs")]
    Bosnian,
    #[serde(rename = "et")]
    Estonian,
    #[serde(rename = "mn")]
    Mongolian,
    #[serde(rename = "ka")]
    Georgian,
    #[default]
    #[serde(rename = "en", other)]
    English,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ToolbarSkin {
    #[default]
    Standard,
    Classic,
    Slate,
    HighContrast,
    Png(PathBuf),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DesktopTheme {
    #[default]
    Light,
    Dark,
    System,
}

fn deserialize_desktop_theme<'de, D: serde::Deserializer<'de>>(d: D) -> Result<DesktopTheme, D::Error> {
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Saved {
        Theme(DesktopTheme),
        FollowDarkMode(bool),
    }
    Ok(match Saved::deserialize(d)? {
        Saved::Theme(theme) => theme,
        Saved::FollowDarkMode(true) => DesktopTheme::System,
        Saved::FollowDarkMode(false) => DesktopTheme::Light,
    })
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Settings {
    pub download_dir: PathBuf,
    pub temp_dir: PathBuf,
    pub max_conn_per_server: u8,
    pub speed_limit_kbs: u64,
    pub limiter_on: bool,
    pub limiter_on_startup: bool,
    pub monitor_clipboard: bool,
    /// Start minimized at desktop sign-in unless the user opted out.
    #[serde(default = "def_true")]
    pub launch_on_startup: bool,
    pub user_agent: String,
    #[serde(default)]
    pub file_types: Vec<String>,
    pub dont_take_over: Vec<String>,
    /// Options → General "don't take files smaller than" (KB, 0 = take
    /// everything). Surfaced to the browser extension through the
    /// `rules` pipe command so it can leave tiny files to the browser
    /// without waking the app.
    #[serde(default)]
    pub min_capture_kb: u64,
    /// Keys, download panels and context-menu items the browser
    /// extension follows (Options → General buttons).
    #[serde(default)]
    pub browser: BrowserCfg,
    /// Kernel-level plaintext-HTTP interception: the WinDivert helper
    /// on Windows, netfilter/pf redirection into the userland proxy on
    /// unix.
    #[serde(default)]
    pub kernel_intercept: bool,
    /// Site Grabber options.
    #[serde(default)]
    pub grabber: GrabberSettings,
    /// "The list of address exceptions" (D303): addresses (wildcards
    /// allowed) WDM never takes over from a browser.
    #[serde(default)]
    pub addr_exceptions: Vec<String>,
    #[serde(default)]
    pub notices: NoticeCfg,
    pub categories: Vec<Category>,
    pub site_logins: Vec<SiteLogin>,
    /// Per-site connection-limit overrides (Options → Connection list).
    #[serde(default)]
    pub site_conn: Vec<SiteConn>,
    /// Per-event sound files; empty string = silent for that event.
    #[serde(default)]
    pub sounds: Sounds,
    pub use_server_time: bool,
    pub show_complete_dialog: bool,
    pub show_add_dialog: bool,
    #[serde(default)]
    pub start_while_choosing: bool,
    /// UI font override from View → Font; empty name = default Segoe UI.
    /// `font_size_pt` is the point size (0 = system default).
    #[serde(default)]
    pub font_name: String,
    #[serde(default)]
    pub font_style: String,
    #[serde(default)]
    pub font_script: String,
    #[serde(default)]
    pub font_size_pt: i32,
    pub toolbar_large: bool,
    #[serde(default)]
    pub tray_classic: bool,
    #[serde(default)]
    pub toolbar_skin: ToolbarSkin,
    #[serde(default, alias = "follow_dark_mode", deserialize_with = "deserialize_desktop_theme")]
    pub desktop_theme: DesktopTheme,
    /// Disable decorative motion in the desktop UI.
    #[serde(default)]
    pub reduce_motion: bool,
    #[serde(default)]
    pub desktop_language: DesktopLanguage,
    #[serde(default)]
    pub media_catalog_url: String,
    #[serde(default = "def_true")]
    pub tray_visible: bool,
    pub categories_visible: bool,
    /// List sort column. `usize::MAX` means order of addition, oldest first.
    #[serde(default = "sort_col_default")]
    pub sort_col: usize,
    pub sort_asc: bool,
    pub col_widths: Vec<u32>,
    pub window: Option<(i32, i32, i32, i32)>,
    /// Proxy/SOCKS configuration (D140 + D369). Legacy `proxy_mode`/
    /// `proxy_addr` fields were removed — `store::load_settings`
    /// migrates them into this struct on first read.
    #[serde(default)]
    pub proxy: ProxyCfg,
    pub virus_check: bool,
    pub virus_cmd: String,
    pub virus_args: String,
    #[serde(default = "def_true")]
    pub show_progress: bool,
    #[serde(default)]
    pub progress_start_minimized: bool,
    #[serde(default = "tb_show_default")]
    pub toolbar_show: Vec<bool>,
    #[serde(default)]
    pub toolbar_order: Vec<i32>,
    #[serde(default)]
    pub download_later_queue: QueueId,
    /// List ▸ "On Double click" for a finished download: true = Open
    /// the file, false = Properties.
    #[serde(default)]
    pub dbl_click_open: bool,
    /// Show the confirmation dialog when deleting downloads.
    #[serde(default = "def_true")]
    pub confirm_delete: bool,
    /// Browsers WDM captures downloads from (General page checkbox list).
    /// Every built-in browser by default — see `browsers_set`.
    #[serde(default = "browsers_default")]
    pub browsers: Vec<String>,
    /// The user saved a browser selection (Options → General). Until
    /// then an empty list — what older versions stored by default —
    /// means "never configured" and loads as every built-in browser
    /// (`apply_browser_default`); once set, even an empty choice sticks.
    #[serde(default)]
    pub browsers_set: bool,
    /// Retries per connection/piece before giving up.
    #[serde(default = "def_retries")]
    pub retries: u32,
    /// Keep `.wdmpart`/`.wdm` under `temp_dir` instead of beside the
    /// destination (cleaner target folder, slower final move across volumes).
    #[serde(default = "def_true")]
    pub parts_in_temp: bool,
    /// "Ignore file time changes on resume" — skip the If-Range check
    /// so a server-side mtime change doesn't force a restart. Off by default:
    /// otherwise the engine may join bytes from different file versions.
    #[serde(default)]
    pub ignore_time_changes: bool,
    /// "Do not start downloading, only add files to the queue" — the
    /// DFI dialog's Start button queues instead of starting.
    #[serde(default)]
    pub add_only_queue: bool,
    /// "Queue panel on 'Download Later'" — open the D345 queue chooser.
    #[serde(default = "def_true")]
    pub queue_panel_later: bool,
    /// "Queue panel on closing batch dialogs" — open the Scheduler on
    /// the queue's Files tab after batch adds.
    #[serde(default)]
    pub queue_panel_batch: bool,
    /// D367 "Customize download progress dialog" toggles.
    #[serde(default = "def_true")]
    pub progress_show_limiter_tab: bool,
    #[serde(default = "def_true")]
    pub progress_show_completion_tab: bool,
    #[serde(default = "def_true")]
    pub progress_show_hide_buttons: bool,
    /// "If a duplicate download link is added:" — 0 add it stopped,
    /// 1 ask via D298, 2 start it anyway, 3 add + overwrite the
    /// existing file, 4 resume/reuse the existing item. Read through
    /// `dup_mode` (clamps unknown values to 1).
    #[serde(default = "def_dup_action")]
    pub dup_action: u8,
    /// Columns-dialog checkbox state per column index. A hidden column
    /// keeps its real `col_widths` entry and renders at 0px. Short or
    /// stale vectors are tolerated via `col_vis`.
    #[serde(default)]
    pub col_visible: Vec<bool>,
    /// Main-list display order — position → column index, the
    /// LVM_GETCOLUMNORDERARRAY shape. Persisted on header drags;
    /// normalized against the column count at apply time.
    #[serde(default)]
    pub col_order: Vec<i32>,
    /// `window` stores the NORMAL rect; this restores a maximized
    /// frame on top of it.
    #[serde(default)]
    pub win_max: bool,
    /// The floating drop-target window was open at exit — restore it
    /// on the next launch.
    #[serde(default)]
    pub drop_target: bool,
    /// "Show tray notification when a download completes" (Options →
    /// Downloads). Balloons only queue while the window is
    /// hidden/minimized — a visible user sees the row flip anyway.
    #[serde(default = "def_true")]
    pub notify_complete: bool,
    /// Pipe/IPC "open" (ShellExecute) + "remove delete_file" consent —
    /// off by default so a same-user process can't drive file
    /// execution or deletion through the unauthenticated channel.
    /// Enable only if you script WDM and accept the risk.
    #[serde(default)]
    pub remote_file_ops: bool,
    /// Rolling-window bandwidth quota. While
    /// `quota_on`, downloads stall once `quota_used` bytes were moved
    /// inside the `quota_hours` window, resuming when it rolls.
    /// `quota_used`/`quota_started` are the live counter + window
    /// anchor (epoch secs), refreshed from the engine on save.
    #[serde(default)]
    pub quota_on: bool,
    #[serde(default)]
    pub quota_warn: bool,
    /// Ask before stopping an active transfer from the main window.
    #[serde(default)]
    pub warn_before_stop: bool,
    #[serde(default)]
    pub quota_mb: u64,
    #[serde(default = "def_quota_hours")]
    pub quota_hours: u64,
    #[serde(default)]
    pub quota_used: u64,
    #[serde(default)]
    pub quota_started: u64,
}

fn def_dup_action() -> u8 {
    1
}

fn def_retries() -> u32 {
    5
}

fn def_quota_hours() -> u64 {
    6
}

fn sort_col_default() -> usize {
    usize::MAX
}

/// The built-in browser rows of Options → General, in list order.
/// WDM captures downloads from all of them unless the user saves a
/// different selection; each row maps to a registration action in
/// `platform::nm::install_all`.
pub const DEFAULT_BROWSERS: &[&str] = &[
    "Google Chrome",
    "Microsoft Edge",
    "Mozilla Firefox",
    "Brave Browser",
    "Vivaldi",
    "Opera",
    "Yandex Browser",
    "WDM Extension (Native Messaging)",
];

/// Capture is on for every built-in browser by default; unticking rows
/// in Options → General opts out (and removes their registration).
pub fn browsers_default() -> Vec<String> {
    DEFAULT_BROWSERS.iter().map(|s| s.to_string()).collect()
}
fn def_true() -> bool {
    true
}

fn tb_show_default() -> Vec<bool> {
    vec![true; 12]
}

impl Default for Settings {
    fn default() -> Self {
        Settings::new_default()
    }
}

impl Settings {
    /// Load-time browser default: a list nobody chose — empty, with no
    /// saved selection — becomes every built-in browser. Older versions
    /// defaulted to (and saved) an empty list, so without this their
    /// settings files would keep capture off forever. A deliberate
    /// selection, including "none", is left alone.
    pub fn apply_browser_default(&mut self) {
        if self.browsers.is_empty() && !self.browsers_set {
            self.browsers = browsers_default();
        }
    }
}

/// Default home for partial downloads (`.wdmpart` with "parts in
/// temp"): the per-user temp folder — %TEMP% on Windows, $TMPDIR on
/// macOS. Linux's temp dir is the shared, world-writable /tmp, where
/// another user could read the parts or plant the folder (or symlinks
/// in it) first, so there it is the user's own cache folder.
pub fn default_temp_dir() -> PathBuf {
    shared_tmp_fallback(std::env::temp_dir(), dirs::cache_dir())
}

/// `default_temp_dir` with its inputs injected (testable everywhere):
/// the cache dir wins on Linux-like systems, the temp dir elsewhere.
fn shared_tmp_fallback(tmp: PathBuf, cache: Option<PathBuf>) -> PathBuf {
    if cfg!(all(unix, not(target_os = "macos"))) {
        if let Some(c) = cache {
            return c.join("WDM").join("parts");
        }
    }
    tmp.join("WDM")
}

impl Settings {
    /// Older settings saved the shared `/tmp/WDM` as the parts folder on
    /// Linux: move them to the per-user default (a folder the user
    /// picked themselves is kept).
    pub fn migrate_shared_temp(&mut self) {
        let old = std::env::temp_dir().join("WDM");
        if self.temp_dir == old && default_temp_dir() != old {
            self.temp_dir = default_temp_dir();
        }
    }

    pub fn new_default() -> Self {
        let dl = dirs::download_dir()
            .or_else(|| dirs::home_dir().map(|h| h.join("Downloads")))
            .unwrap_or_else(|| std::env::temp_dir().join("Downloads"));
        Settings {
            temp_dir: default_temp_dir(),
            download_dir: dl,
            max_conn_per_server: 8,
            speed_limit_kbs: 0,
            limiter_on: false,
            limiter_on_startup: false,
            monitor_clipboard: false,
            launch_on_startup: true,
            user_agent: "Mozilla/5.0 (Windows NT 10.0; Win64; x64) WDM/1.0".into(),
            file_types: exts("3gp 7z aac ace aif arj asf avi bin bz2 cab csv deb dmg doc docx exe flac flv gz img iso lzh m4a m4v mkv mov mp3 mp4 mpa mpe mpg msi ogg ogt pdf pkg ppt pptx qt ra rar rpm rtf sea sit sitx tar tgz tif tiff ts txt uue vob wav webm wma wmv wpl xls xlsx z zip"),
            dont_take_over: vec![],
            min_capture_kb: 0,
            browser: BrowserCfg::default(),
            kernel_intercept: true,
            grabber: GrabberSettings::default(),
            addr_exceptions: vec![],
            notices: NoticeCfg::default(),
            categories: default_categories(),
            site_logins: vec![],
            site_conn: vec![],
            sounds: Sounds::default(),
            use_server_time: false,
            show_complete_dialog: true,
            show_add_dialog: true,
            start_while_choosing: false,
            font_name: String::new(),
            font_style: String::new(),
            font_script: String::new(),
            font_size_pt: 0,
            toolbar_large: true,
            tray_classic: false,
            toolbar_skin: ToolbarSkin::Standard,
            desktop_theme: DesktopTheme::default(),
            reduce_motion: false,
            desktop_language: DesktopLanguage::default(),
            media_catalog_url: String::new(),
            tray_visible: true,
            categories_visible: true,
            sort_col: usize::MAX,
            sort_asc: true,
            // Default column widths in pixels at 144 dpi.
            col_widths: vec![225, 30, 113, 98, 113, 143, 98, 300, 120, 160, 140, 140],
            window: None,
            proxy: ProxyCfg::default(),
            virus_check: false,
            virus_cmd: String::new(),
            virus_args: String::new(),
            show_progress: true,
            progress_start_minimized: false,
            toolbar_show: vec![true; 12],
            toolbar_order: Vec::new(),
            download_later_queue: 1,
            dbl_click_open: false,
            confirm_delete: true,
            browsers: browsers_default(),
            browsers_set: false,
            retries: 5,
            parts_in_temp: true,
            ignore_time_changes: false,
            add_only_queue: false,
            queue_panel_later: true,
            queue_panel_batch: false,
            dup_action: 1,
            progress_show_limiter_tab: true,
            progress_show_completion_tab: true,
            progress_show_hide_buttons: true,
            col_visible: vec![true, true, true, true, true, true, true, true, false, false, false, false],
            col_order: (0..9).collect(),
            win_max: false,
            drop_target: false,
            notify_complete: true,
            remote_file_ops: false,
            quota_on: false,
            quota_warn: false,
            warn_before_stop: false,
            quota_mb: 0,
            quota_hours: 6,
            quota_used: 0,
            quota_started: 0,
        }
    }

    /// Column visibility with tolerance for short/stale vectors —
    /// a column with no recorded state stays visible.
    pub fn col_vis(&self, i: usize) -> bool {
        self.col_visible.get(i).copied().unwrap_or(true)
    }

    /// Category for an extension, falling back to "General".
    pub fn category_for(&self, ext: &str) -> &Category {
        let e = ext.trim_start_matches('.').to_lowercase();
        self.categories
            .iter()
            .find(|c| c.exts.iter().any(|x| x.eq_ignore_ascii_case(&e)))
            .unwrap_or_else(|| self.general_category())
    }

    /// The catch-all category: "General" by name — not whichever is
    /// last, so a category added after it doesn't swallow every unknown
    /// type — else one with no extensions, else the built-in General.
    pub fn general_category(&self) -> &Category {
        self.categories
            .iter()
            .find(|c| c.name.eq_ignore_ascii_case("General"))
            .or_else(|| self.categories.iter().find(|c| c.exts.is_empty()))
            .unwrap_or(&GENERAL_CAT)
    }

    /// Category for a download URL: a category whose "Assign files from
    /// these sites" pattern list matches the URL host wins over the
    /// extension rule.
    pub fn category_for_url(&self, url: &str, ext: &str) -> &Category {
        let host = crate::util::host_of(url);
        if !host.is_empty() {
            if let Some(c) = self.categories.iter().find(|c| {
                c.sites
                    .as_deref()
                    .map(|s| {
                        s.split_whitespace()
                            .any(|p| crate::util::host_matches(p, &host))
                    })
                    .unwrap_or(false)
            }) {
                return c;
            }
        }
        self.category_for(ext)
    }

    /// Effective max connections for a URL: first matching `site_conn`
    /// entry wins (clamped 1..=32); falls back to `max_conn_per_server`.
    pub fn max_conn_for(&self, url: &str) -> u8 {
        let host = crate::util::host_of(url);
        let fallback = self.max_conn_per_server.clamp(1, 32);
        if host.is_empty() {
            return fallback;
        }
        self.site_conn
            .iter()
            .find(|e| crate::util::host_matches(&e.pattern, &host))
            .map(|e| e.max.clamp(1, 32))
            .unwrap_or(fallback)
    }

    /// Is this URL's extension one we take over automatically?
    /// (Browser-interception gate — Options → File Types list. The
    /// "don't take over from these sites" list is HOSTS, checked at the
    /// interception site — comparing it to extensions can never match.)
    pub fn takes_over(&self, ext: &str) -> bool {
        let e = ext.trim_start_matches('.').to_lowercase();
        !e.is_empty() && self.file_types.iter().any(|x| x.eq_ignore_ascii_case(&e))
    }

    /// Browser-capture type check: the file's type comes
    /// from the name the browser settled on (Content-Disposition), then
    /// the response's MIME type, then the URL. So `download.php?id=7`
    /// serving `report.zip`, or a signed CDN link serving
    /// `application/pdf`, is taken over like a plain `.zip` link.
    pub fn takes_over_download(
        &self,
        url: &str,
        filename: Option<&str>,
        mime: Option<&str>,
    ) -> bool {
        let base = |n: &str| n.rsplit(['/', '\\']).next().unwrap_or(n).to_string();
        let from_name = filename
            .map(|n| crate::util::ext_of(&base(n)))
            .unwrap_or_default();
        if !from_name.is_empty() {
            return self.takes_over(&from_name);
        }
        if let Some(e) = mime.and_then(crate::util::ext_for_content_type) {
            return self.takes_over(e);
        }
        self.takes_over(&crate::util::ext_of(&crate::util::filename_from_url(url)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn startup_defaults_on_without_overwriting_an_opt_out() {
        let defaults = Settings::default();
        assert!(defaults.launch_on_startup);
        let mut settings = serde_json::to_value(defaults).unwrap();
        settings.as_object_mut().unwrap().remove("launch_on_startup");
        assert!(serde_json::from_value::<Settings>(settings.clone()).unwrap().launch_on_startup);
        settings["launch_on_startup"] = false.into();
        assert!(!serde_json::from_value::<Settings>(settings).unwrap().launch_on_startup);
    }

    /// A settings file as some version wrote it: today's defaults with
    /// the browser fields replaced (`None` = key absent).
    fn settings_file(browsers: Option<serde_json::Value>, set: Option<bool>) -> Settings {
        let mut v = serde_json::to_value(Settings::default()).unwrap();
        let o = v.as_object_mut().unwrap();
        o.remove("browsers");
        o.remove("browsers_set");
        if let Some(b) = browsers {
            o.insert("browsers".into(), b);
        }
        if let Some(s) = set {
            o.insert("browsers_set".into(), s.into());
        }
        serde_json::from_value(v).unwrap()
    }

    /// SEC-2: on Linux the parts folder is the user's own cache dir, never
    /// the shared /tmp; the Windows/macOS temp dirs are per-user already.
    /// An old shared default migrates, a folder the user picked stays.
    #[test]
    fn parts_folder_is_per_user() {
        let tmp = PathBuf::from("/tmp");
        let got = shared_tmp_fallback(tmp.clone(), Some(PathBuf::from("/home/u/.cache")));
        if cfg!(all(unix, not(target_os = "macos"))) {
            assert_eq!(got, PathBuf::from("/home/u/.cache/WDM/parts"));
        } else {
            assert_eq!(got, tmp.join("WDM"));
        }
        assert_eq!(shared_tmp_fallback(tmp.clone(), None), tmp.join("WDM"));
        let mut s = Settings {
            temp_dir: std::env::temp_dir().join("WDM"),
            ..Settings::default()
        };
        s.migrate_shared_temp();
        assert_eq!(s.temp_dir, default_temp_dir());
        s.temp_dir = PathBuf::from("/data/parts");
        s.migrate_shared_temp();
        assert_eq!(s.temp_dir, PathBuf::from("/data/parts"));
    }

    #[test]
    fn browsers_default_to_every_builtin() {
        let st = Settings::default();
        assert_eq!(st.browsers, browsers_default());
        assert_eq!(st.browsers.len(), DEFAULT_BROWSERS.len());
        assert!(!st.browsers_set);
        // A file without the field (pre-browser-list versions) too.
        let st = settings_file(None, None);
        assert_eq!(st.browsers, browsers_default());
        assert!(!st.browsers_set);
    }

    #[test]
    fn unconfigured_empty_browser_list_loads_as_all() {
        // What older versions saved by default: empty, never chosen.
        let mut old = settings_file(Some(serde_json::json!([])), None);
        old.apply_browser_default();
        assert_eq!(old.browsers, browsers_default());
        // A saved "none" sticks.
        let mut none = settings_file(Some(serde_json::json!([])), Some(true));
        none.apply_browser_default();
        assert!(none.browsers.is_empty());
        // A partial selection (any version, custom rows included) is the
        // user's choice.
        let mut some = settings_file(
            Some(serde_json::json!(["Google Chrome", "chromium.exe"])),
            None,
        );
        some.apply_browser_default();
        assert_eq!(
            some.browsers,
            vec!["Google Chrome".to_string(), "chromium.exe".into()]
        );
    }

    #[test]
    fn max_conn_for_fallback_and_override() {
        let mut st = Settings {
            max_conn_per_server: 8,
            ..Settings::default()
        };
        assert_eq!(st.max_conn_for("https://any.host/f"), 8);
        st.site_conn.push(SiteConn {
            pattern: "*.example.com".into(),
            max: 2,
        });
        assert_eq!(st.max_conn_for("https://cdn.example.com/f"), 2);
        assert_eq!(st.max_conn_for("https://other.org/f"), 8);
        // first match wins
        st.site_conn.push(SiteConn {
            pattern: "cdn.example.com".into(),
            max: 4,
        });
        assert_eq!(st.max_conn_for("https://cdn.example.com/f"), 2);
        // clamp
        st.site_conn.insert(
            0,
            SiteConn {
                pattern: "*.org".into(),
                max: 0,
            },
        );
        assert_eq!(st.max_conn_for("https://other.org/f"), 1);
        st.site_conn.insert(
            0,
            SiteConn {
                pattern: "*.org".into(),
                max: 200,
            },
        );
        assert_eq!(st.max_conn_for("https://other.org/f"), 32);
        // no-wildcard pattern covers subdomains, not lookalike suffixes
        st.site_conn.insert(
            0,
            SiteConn {
                pattern: "site.io".into(),
                max: 3,
            },
        );
        assert_eq!(st.max_conn_for("http://a.site.io/x"), 3);
        assert_eq!(st.max_conn_for("http://notsite.io/x"), 8);
    }

    #[test]
    fn category_for_url_sites_win() {
        let mut st = Settings::default();
        st.categories[0].sites = Some("*.cdn.example.com".into());
        // site pattern beats the extension match
        assert_eq!(
            st.category_for_url("https://a.cdn.example.com/f.txt", "txt")
                .name,
            "Compressed"
        );
        // no site match → ext rule (txt = Documents)
        assert_eq!(
            st.category_for_url("https://other.org/f.txt", "txt").name,
            "Documents"
        );
    }

    #[test]
    fn proxy_from_legacy() {
        let c = ProxyCfg::from_legacy(0, "");
        assert_eq!(c.mode, ProxyMode::None);
        let c = ProxyCfg::from_legacy(1, "1.2.3.4:8888");
        assert_eq!(c.mode, ProxyMode::System);
        assert!(!c.main.is_set());
        let c = ProxyCfg::from_legacy(2, "  http://proxy.local:3128 ");
        assert_eq!(c.mode, ProxyMode::Manual);
        assert_eq!(c.main.host, "proxy.local");
        assert_eq!(c.main.port, 3128);
        let c = ProxyCfg::from_legacy(2, "proxy.local");
        assert_eq!(c.main.host, "proxy.local");
        assert_eq!(c.main.port, 8080);
        // unknown mode => System (the old default); serde default = System
        let c = ProxyCfg::from_legacy(9, "x:1");
        assert_eq!(c.mode, ProxyMode::System);
        let d: ProxyCfg = serde_json::from_str("{}").unwrap();
        assert_eq!(d.mode, ProxyMode::System);
        assert!(d.use_for_http && d.use_for_https);
    }

    #[test]
    fn dup_mode_clamps() {
        for m in 0..=4u8 {
            assert_eq!(dup_mode(m), m);
        }
        assert_eq!(dup_mode(DUP_NUMBERED), DUP_NUMBERED);
        assert_eq!(dup_mode(6), 1);
        assert_eq!(dup_mode(255), 1);
    }

    #[test]
    fn settings_proxy_defaults() {
        let s = Settings::default();
        assert_eq!(s.proxy.mode, ProxyMode::System);
        // legacy scalar fields are gone from the serialized shape
        let v = serde_json::to_value(&s).unwrap();
        assert!(v.get("proxy_mode").is_none());
        assert!(v.get("proxy_addr").is_none());
        // old files without `proxy` still load
        let mut v2 = v.clone();
        v2.as_object_mut().unwrap().remove("proxy");
        let s2: Settings = serde_json::from_value(v2).unwrap();
        assert_eq!(s2.proxy.mode, ProxyMode::System);
    }

    #[test]
    fn item_overwrite_default() {
        let it = DownloadItem::new(1, "http://a/b".into(), PathBuf::from("d"), "General".into());
        assert!(!it.overwrite);
        let it2: DownloadItem = serde_json::from_value(serde_json::to_value(&it).unwrap()).unwrap();
        assert!(!it2.overwrite);
    }
}
