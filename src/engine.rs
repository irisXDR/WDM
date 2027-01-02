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

//! Download engine: parallel Range-segment downloads with resume,
//! a global speed limiter, and progress events for the UI.

mod dash_recording;
mod hls_checkpoint;
mod hls_crypto;
mod http_body;
mod legacy_media;
mod link_details;
mod sabr;

pub use link_details::LinkDetails;
pub(crate) use link_details::http_address as link_details_address;
pub(crate) use link_details::probe_link_details;

pub use sabr::Request as SabrRequest;

use crate::model::{seg_phase, DLState, DownloadItem, Segment};
use crate::net;
use crate::util;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicU8, AtomicUsize, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

/// Status left on an item parked for interactive credentials: the UI opens
/// D279 on the `AuthNeeded` event, and queue processing skips the row until
/// the user answers (or resumes by hand).
pub const AUTH_STATUS: &str = "Authentication required";

/// What D279 needs to draw the prompt (`EngineEvent::AuthNeeded`).
#[derive(Clone, Debug)]
pub struct AuthReq {
    /// URL host for a 401, resolved proxy host for a 407.
    pub host: String,
    /// The `realm` value; empty when none was sent.
    pub realm: String,
    /// true: proxy credentials (for `proxy.*` endpoints; resumes every item
    /// parked on 407). false: site login for this item.
    pub proxy: bool,
}

const CHUNK: usize = 64 * 1024;

/// Piece bounds align to this unit; a smaller file is never split.
const SEGMENT_UNIT: u64 = 10_240;
/// Smallest planned piece: a 1 MiB file becomes 4 parallel pieces, not 15
/// slivers that each pay a connect + GET round trip.
const MIN_PIECE: u64 = 256 * 1024;
/// Absolute ceiling on connections to one file.
const HARD_CAP_SEGS: u64 = 32;
/// Unknown-length bodies can't preflight against total size — stop
/// instead of writing into the last 64 MiB of the volume.
const DISK_FLOOR: u64 = 64 * 1024 * 1024;
/// Per-connection stall thresholds: first reads 30 s, retried connections
/// the patient 300 s.
const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT: Duration = Duration::from_secs(30);
const READ_TIMEOUT_PATIENT: Duration = Duration::from_secs(300);
const DAILYMOTION_DIRECTOR_TIMEOUT: Duration = Duration::from_secs(6);
/// Start with a burst of connections, then the ceiling
/// doubles every wave (4, 8, 16, ...), capped by the configured maximum.
/// See `ramp_target`.
const RAMP_BURST: usize = 4;
const RAMP_WAVE: Duration = Duration::from_secs(2);
/// Pump tick while pieces wait for a slot: a finished piece's slot is
/// refilled within this, so small pieces never queue behind a timer.
const PUMP_FAST: Duration = Duration::from_millis(25);
/// Progress events stay at the UI's 10 Hz even while the pump ticks fast.
const PROGRESS_EVERY: Duration = Duration::from_millis(100);
/// Each half of a split keeps at least this much; a smaller tail isn't
/// worth a connection.
const SPLIT_MIN: u64 = 256 * 1024;
/// Rows one download's segment table may grow to through splits.
const MAX_ROWS: usize = 1024;
/// With a learned server connection limit and no refusal for this long, one
/// more connection is tried.
const LIMIT_PROBE: Duration = Duration::from_secs(10);
/// A refused connection waits this long for another one to be served before
/// treating the refusal as an outage rather than a full server.
const SERVED_WAIT: Duration = Duration::from_secs(3);
/// A row whose connection hasn't moved a byte for this long is taken over
/// by a free connection once nothing is left to split, or a stalled flow
/// would hold the finish until its read timeout.
const STALL_TAKEOVER: Duration = Duration::from_secs(4);
/// After a "too many connections" answer, new connections wait this long:
/// the server may still count one we just closed.
const REFUSAL_PAUSE: Duration = Duration::from_secs(1);
/// A connection refused right after its previous range retries once after
/// this (the server hadn't seen its old socket close yet).
const REFUSAL_RETRY: Duration = Duration::from_millis(300);
/// After an unhelpful link-refresh probe, don't ask the origin again for
/// this long (a dead origin must not be re-asked once per connection).
const REFRESH_EVERY: Duration = Duration::from_secs(120);

/// A GET already in flight while the user chooses a destination. The
/// response (including its open body) can be claimed by exactly one
/// download; dropping the dialog releases an unclaimed one without creating
/// a file.
#[derive(Clone)]
pub struct PreparedGet {
    item: Arc<DownloadItem>,
    proxy: crate::model::ProxyCfg,
    user_agent: String,
    result: Arc<Mutex<mpsc::Receiver<Result<ProbeInfo, RunErr>>>>,
}

impl std::fmt::Debug for PreparedGet {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PreparedGet")
    }
}

impl PreparedGet {
    pub(crate) fn begin(item: DownloadItem, opts: EngOpts) -> Self {
        let (tx, rx) = mpsc::sync_channel(1);
        let item = Arc::new(item);
        let worker = item.clone();
        let proxy = opts.proxy.read().unwrap().cfg.clone();
        let user_agent = opts.ua.clone();
        thread::spawn(move || {
            let _ = tx.send(probe(&worker, &opts));
        });
        Self {
            item,
            proxy,
            user_agent,
            result: Arc::new(Mutex::new(rx)),
        }
    }

    fn claim(
        &self,
        item: &DownloadItem,
        opts: &EngOpts,
        ctl: &Arc<TaskCtl>,
    ) -> Option<Result<ProbeInfo, RunErr>> {
        let prepared = &self.item;
        if prepared.url != item.url
            || item.downloaded != 0
            || item.post_body.is_some()
            || prepared.referer != item.referer
            || prepared.login != item.login
            || prepared.req_headers != item.req_headers
            || prepared.cookie_host != item.cookie_host
            || prepared.cookies != item.cookies
            || prepared.user_agent != item.user_agent
            || prepared.browser_proxy != item.browser_proxy
            || self.user_agent != opts.ua
            || self.proxy != opts.proxy.read().ok()?.cfg
        {
            return None;
        }
        let rx = self.result.lock().ok()?;
        loop {
            if let Err(error) = check_ctl(ctl) {
                return Some(Err(error));
            }
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(result) => return Some(result),
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(mpsc::RecvTimeoutError::Disconnected) => return None,
            }
        }
    }
}

/// What a start() call carries besides the item itself.
#[derive(Clone)]
pub struct EngOpts {
    /// Preferred connections per file (`settings.max_conn_per_server`).
    pub max_conn: u8,
    /// Retries per failed piece (`settings.retries`, queue override applied).
    pub retries: u32,
    /// Outgoing User-Agent (`settings.user_agent`).
    pub ua: String,
    /// Stamp the finished file with the server's Last-Modified
    /// (`settings.use_server_time`).
    pub use_server_time: bool,
    /// Skip the Last-Modified `If-Range` resume guard ("Ignore file time
    /// changes on resume"). A stored ETag still guards: it never changes on
    /// a mere mtime bump, so it costs nothing and catches real edits.
    pub ignore_time_changes: bool,
    /// Live proxy cell shared with `Engine::proxy`; every agent build
    /// re-reads it, so Options edits reach in-flight downloads on their next
    /// (re)connect.
    pub proxy: net::SharedProxy,
    /// Shared rolling-window quota. `for_url` seeds a disabled placeholder
    /// (probes and the zip-preview fetcher aren't quota traffic);
    /// `Engine::start` swaps in the engine's real meter.
    pub quota: Arc<crate::quota::Quota>,
    /// Session cookies the server set on the probe response, as (host,
    /// "a=1; b=2"). Later requests to that host send them like a browser,
    /// or sites gating the file behind a first-response cookie refuse the
    /// extra connections. Runtime only: never persisted or sent elsewhere.
    pub resp_cookies: Option<(String, String)>,
    /// Digest session answered on the probe, shared by every connection of
    /// the download, each request getting its own nonce count. Only sent to
    /// the host that challenged.
    pub digest: Option<Arc<crate::digest::DigestAuth>>,
    /// NTLM/Negotiate session for the host that asked: every request to it
    /// runs the handshake on its own connection.
    pub ntlm: Option<Arc<crate::ntlm::NtlmAuth>>,
    /// The download goes the way the browser's own request went (its
    /// proxy/VPN), switched on after the normal route failed when the
    /// Options fallback is on.
    pub browser_route: bool,
    pub(crate) prepared: Option<PreparedGet>,
}

impl EngOpts {
    /// Options for one item URL, with per-site connection limits from
    /// `Settings::max_conn_for`. Every start path goes through here so site
    /// exceptions always take effect. `proxy` is the live cell, not a copy.
    pub fn for_url(st: &crate::model::Settings, url: &str, proxy: &net::SharedProxy) -> Self {
        EngOpts {
            max_conn: st.max_conn_for(url),
            retries: st.retries,
            ua: st.user_agent.clone(),
            use_server_time: st.use_server_time,
            ignore_time_changes: st.ignore_time_changes,
            proxy: proxy.clone(),
            quota: crate::quota::Quota::disabled(),
            resp_cookies: None,
            digest: None,
            ntlm: None,
            browser_route: false,
            prepared: None,
        }
    }
}

#[derive(Debug)]
pub enum EngineEvent {
    Info {
        id: u64,
        final_url: String,
        filename: String,
        total: Option<u64>,
        resumable: bool,
        /// Validators from the probe; the app keeps the FIRST set so a
        /// later resume can detect a server-side file change.
        etag: Option<String>,
        last_modified: Option<String>,
    },
    Progress {
        id: u64,
        downloaded: u64,
        speed: u64,
        status: String,
        /// Per-connection (start, end, pos) snapshot for the segment view.
        segs: Vec<Segment>,
    },
    State {
        id: u64,
        state: DLState,
        status: String,
    },
    Complete {
        id: u64,
        path: std::path::PathBuf,
        bytes: u64,
    },
    /// Emitted when a changed server file forces a full restart: the app
    /// must OVERWRITE its stored validators (unlike Info's first-wins rule),
    /// or every later resume sends a stale If-Range.
    Validators {
        id: u64,
        etag: Option<String>,
        last_modified: Option<String>,
    },
    /// A 401 (Basic) or proxy 407 stopped the item: the UI should open the
    /// credentials dialog. Emitted once per start attempt; the item is left
    /// `Stopped`/`AUTH_STATUS`, never `Error`.
    AuthNeeded {
        id: u64,
        host: String,
        realm: String,
        proxy: bool,
    },
    /// Resuming with data on disk, the server refused to continue: it
    /// ignored the range, or the file changed (`changed`). Nothing
    /// is thrown away until the user agrees to start over; the item is left
    /// `Stopped` with `RESTART_STATUS` / `CHANGED_STATUS`.
    RestartNeeded { id: u64, changed: bool },
}

/// Status of an item parked by `EngineEvent::RestartNeeded` (no resume).
pub const RESTART_STATUS: &str = "the server does not support \"resume\"";
/// Status of an item parked because the server's file changed.
pub const CHANGED_STATUS: &str = "the file has changed on the server";
/// The probe was refused with 429/503: the server is up but full (often
/// still counting connections it hasn't let go of). Retried.
pub const BUSY_STATUS: &str = "the server is busy (too many connections)";

pub struct TaskCtl {
    pub cancel: AtomicBool,
    pub pause: AtomicBool,
    pub downloaded: AtomicU64,
    /// Per-download token bucket: `item.speed_limit_kbs` at start,
    /// retuned mid-flight by `set_item_limit`. Shared by every segment worker
    /// so the cap applies to the file's total rate, then combined with the
    /// global limiter at each read (the slower wins).
    pub item_lim: Limiter,
}

const PACER_POLL: Duration = Duration::from_millis(15);

/// Shared byte pacer. Charge bytes after a read returns, so blocked reads
/// cannot save up grants and release them all at once when they unblock.
pub struct Limiter {
    inner: Mutex<Lim>,
}

struct Lim {
    rate: u64,
    avail: f64,
    last: Instant,
}

impl Lim {
    fn new(rate_kbs: u64, on: bool) -> Self {
        let rate = if on {
            rate_kbs.saturating_mul(1024)
        } else {
            0
        };
        Self {
            rate,
            avail: (rate / 50) as f64,
            last: Instant::now(),
        }
    }

    fn read_size(&self, want: usize) -> usize {
        if self.rate == 0 {
            want
        } else {
            want.min((self.rate / 50).clamp(1, CHUNK as u64) as usize)
        }
    }

    fn wait_seconds(&mut self, n: usize, now: Instant) -> f64 {
        if self.rate == 0 {
            return 0.0;
        }
        // Keep 50 ms of scheduler slack; still admit a chunk read under a
        // faster cap if the limit was lowered while the read was in flight.
        let capacity = (self.rate / 20).max(n as u64) as f64;
        self.avail =
            (self.avail + self.rate as f64 * now.duration_since(self.last).as_secs_f64())
                .min(capacity);
        self.last = now;
        (n as f64 - self.avail).max(0.0) / self.rate as f64
    }
}

impl Limiter {
    pub fn new(rate_kbs: u64, on: bool) -> Self {
        Self {
            inner: Mutex::new(Lim::new(rate_kbs, on)),
        }
    }

    pub fn set(&self, rate_kbs: u64, on: bool) {
        let mut l = self.inner.lock().unwrap();
        let next = Lim::new(rate_kbs, on);
        if l.rate != next.rate {
            *l = next;
        }
    }

    pub fn active(&self) -> bool {
        self.inner.lock().unwrap().rate > 0
    }

    fn read_size(&self, want: usize, ctl: &TaskCtl) -> usize {
        let want = self.inner.lock().unwrap().read_size(want);
        ctl.item_lim.inner.lock().unwrap().read_size(want)
    }

    fn pace(&self, n: usize, ctl: &TaskCtl) {
        if n == 0 {
            return;
        }
        while !ctl.cancel.load(Ordering::Relaxed) && !ctl.pause.load(Ordering::Relaxed) {
            let wait = {
                // Always lock global then per-task. Charge both together or
                // neither, so waiting on one cannot spend the other's budget.
                let mut global = self.inner.lock().unwrap();
                let mut item = ctl.item_lim.inner.lock().unwrap();
                let now = Instant::now();
                let wait = global.wait_seconds(n, now).max(item.wait_seconds(n, now));
                if wait == 0.0 {
                    if global.rate > 0 {
                        global.avail -= n as f64;
                    }
                    if item.rate > 0 {
                        item.avail -= n as f64;
                    }
                    return;
                }
                wait
            };
            thread::sleep(Duration::from_secs_f64(wait).clamp(Duration::from_micros(100), PACER_POLL));
        }
    }

    fn read_paced(
        &self,
        reader: &mut impl Read,
        buf: &mut [u8],
        ctl: &TaskCtl,
    ) -> std::io::Result<usize> {
        let want = self.read_size(buf.len(), ctl);
        let n = reader.read(&mut buf[..want])?;
        self.pace(n, ctl);
        Ok(n)
    }
}

/// Consecutive rate samples share a roughly two-second window, smoothing
/// the bursts that occur when reads fall on opposite sides of a sample boundary.
struct RateMeter {
    samples: std::collections::VecDeque<(Instant, u64)>,
}

impl RateMeter {
    fn new() -> Self {
        RateMeter {
            samples: std::collections::VecDeque::new(),
        }
    }

    /// Feed the total bytes so far; the rate over roughly two seconds.
    fn note(&mut self, done: u64) -> f64 {
        let now = Instant::now();
        self.samples.push_back((now, done));
        while self
            .samples
            .front()
            .is_some_and(|(t, _)| now.duration_since(*t) > Duration::from_millis(2100))
        {
            self.samples.pop_front();
        }
        let Some((t0, d0)) = self.samples.front() else {
            return 0.0;
        };
        let span = now.duration_since(*t0).as_secs_f64();
        if span < 0.05 {
            return 0.0;
        }
        done.saturating_sub(*d0) as f64 / span
    }
}

#[derive(Clone)]
pub struct Engine {
    wake: Arc<Mutex<Option<Arc<dyn Fn() + Send + Sync>>>>,
    pub tx: mpsc::Sender<EngineEvent>,
    pub limiter: Arc<Limiter>,
    /// Rolling-window bandwidth quota shared by every worker (D194).
    pub quota: Arc<crate::quota::Quota>,
    pub tasks: Arc<Mutex<HashMap<u64, Arc<TaskCtl>>>>,
    /// Starts requested while the previous task winds down. Lock `tasks`
    /// before accessing `pending` so Stop sees either the pending request or
    /// its registered replacement.
    pending: Arc<Mutex<HashMap<u64, (DownloadItem, EngOpts)>>>,
    recorded_parts: Arc<Mutex<Vec<RecordedDownloadPart>>>,
    /// Live proxy configuration: `EngOpts::for_url` hands every start a
    /// clone of this cell, and `set_proxy` swaps the contents so running
    /// downloads pick it up on their next (re)connect. The system proxy is
    /// resolved once per snapshot.
    pub proxy: net::SharedProxy,
}

struct RegisteredDownload {
    item: DownloadItem,
    opts: EngOpts,
    ctl: Arc<TaskCtl>,
}

pub(crate) struct RecordedDownloadPart {
    pub(crate) id: u64,
    pub(crate) path: std::path::PathBuf,
    pub(crate) bytes: u64,
}

impl Engine {
    pub fn new(
        tx: mpsc::Sender<EngineEvent>,
        limit_kbs: u64,
        limiter_on: bool,
        quota: Arc<crate::quota::Quota>,
    ) -> Self {
        Engine {
            wake: Default::default(),
            tx,
            limiter: Arc::new(Limiter::new(limit_kbs, limiter_on)),
            quota,
            tasks: Arc::new(Mutex::new(HashMap::new())),
            pending: Arc::new(Mutex::new(HashMap::new())),
            recorded_parts: Default::default(),
            proxy: net::shared_proxy(&crate::model::ProxyCfg::default()),
        }
    }

    /// Replace the live proxy config (Options Apply, startup, 407
    /// credentials). Re-resolves the system proxy once for the new snapshot.
    pub fn set_proxy(&self, cfg: &crate::model::ProxyCfg) {
        net::set_shared(&self.proxy, cfg);
    }

    /// Start (or resume) a download on a supervisor thread.
    pub fn start(&self, item: DownloadItem, mut opts: EngOpts) {
        // The engine's meter replaces the disabled placeholder from
        // EngOpts::for_url; probe/preview paths keep theirs.
        opts.quota = self.quota.clone();
        let download = {
            let mut tasks = self.tasks.lock().unwrap();
            if tasks.contains_key(&item.id) {
                self.pending.lock().unwrap().insert(item.id, (item, opts));
                return;
            }
            Self::register_task(&mut tasks, item, opts)
        };
        self.spawn_task(download);
    }

    fn register_task(
        tasks: &mut HashMap<u64, Arc<TaskCtl>>,
        item: DownloadItem,
        opts: EngOpts,
    ) -> RegisteredDownload {
        let ctl = Arc::new(TaskCtl {
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            downloaded: AtomicU64::new(item.downloaded),
            item_lim: Limiter::new(
                item.speed_limit_kbs.unwrap_or(0),
                item.speed_limit_kbs.is_some(),
            ),
        });
        tasks.insert(item.id, ctl.clone());
        RegisteredDownload { item, opts, ctl }
    }

    fn spawn_task(&self, download: RegisteredDownload) -> thread::JoinHandle<()> {
        let eng = self.clone();
        let RegisteredDownload { item, opts, ctl } = download;
        let id = item.id;
        thread::spawn(move || {
            // Release the task slot even if the worker panics.
            if std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                eng.run(item, ctl.clone(), opts)
            }))
            .is_err()
            {
                eng.finish_err(id, &ctl, "internal error".into());
            }
        })
    }

    fn replace_finished_registration(
        &self,
        id: u64,
        ctl: &TaskCtl,
    ) -> Result<Option<RegisteredDownload>, ()> {
        let mut tasks = self.tasks.lock().unwrap();
        if !tasks
            .get(&id)
            .is_some_and(|current| std::ptr::eq(current.as_ref(), ctl))
        {
            return Err(());
        }
        let pending = self.pending.lock().unwrap().remove(&id);
        let replacement = if let Some((item, opts)) = pending {
            Some(Self::register_task(&mut tasks, item, opts))
        } else {
            tasks.remove(&id);
            None
        };
        Ok(replacement)
    }

    /// Retire the current worker and launch any registered resume request.
    fn finish_task(&self, id: u64, ctl: &TaskCtl) -> bool {
        let Ok(replacement) = self.replace_finished_registration(id, ctl) else {
            return false;
        };
        if let Some(download) = replacement {
            self.spawn_task(download);
        }
        true
    }

    pub fn stop(&self, id: u64) {
        let tasks = self.tasks.lock().unwrap();
        self.pending.lock().unwrap().remove(&id);
        if let Some(t) = tasks.get(&id) {
            t.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn pause(&self, id: u64) {
        if let Some(t) = self.tasks.lock().unwrap().get(&id) {
            t.pause.store(true, Ordering::Relaxed);
        }
    }

    pub fn active(&self, id: u64) -> bool {
        self.tasks.lock().unwrap().contains_key(&id)
    }

    /// Live-retune a running item's speed cap; `None` returns it to the
    /// global limiter only. No-op when the task isn't active: the stored
    /// value takes effect on the next start.
    pub fn set_item_limit(&self, id: u64, kbs: Option<u64>) {
        if let Some(t) = self.tasks.lock().unwrap().get(&id) {
            t.item_lim.set(kbs.unwrap_or(0), kbs.is_some());
        }
    }

    pub fn stop_all(&self) {
        let tasks = self.tasks.lock().unwrap();
        self.pending.lock().unwrap().clear();
        for t in tasks.values() {
            t.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn set_event_waker(&mut self, wake: Arc<dyn Fn() + Send + Sync>) {
        *self.wake.lock().unwrap() = Some(wake);
    }

    pub(crate) fn ev(&self, e: EngineEvent) {
        if self.tx.send(e).is_ok() {
            self.wake_ui();
        }
    }

    fn wake_ui(&self) {
        let wake = self.wake.lock().unwrap().clone();
        if let Some(wake) = wake {
            wake();
        }
    }

    fn report_recorded_parts(&self, parts: impl IntoIterator<Item = RecordedDownloadPart>) {
        self.recorded_parts.lock().unwrap().extend(parts);
        self.wake_ui();
    }

    pub(crate) fn take_recorded_parts(&self) -> Vec<RecordedDownloadPart> {
        std::mem::take(&mut *self.recorded_parts.lock().unwrap())
    }

    // ------------------------------------------------------------------
    fn run(&self, mut item: DownloadItem, ctl: Arc<TaskCtl>, mut opts: EngOpts) {
        let id = item.id;
        // Check under the same lock as Stop before reporting progress or
        // sending a request.
        let can_start = self.tasks.lock().unwrap().get(&id).is_some_and(|task| {
            Arc::ptr_eq(task, &ctl) && !task.cancel.load(Ordering::Relaxed)
        });
        if !can_start {
            self.finish_task(id, &ctl);
            return;
        }
        self.ev(EngineEvent::State {
            id,
            state: DLState::Resolving,
            status: "Connecting".into(),
        });

        // Stage replacements on the destination volume: a failed or stopped
        // synchronization must leave the previous complete file usable.
        let _sync_stage = if item.sync_file.is_some() {
            let stage = std::fs::create_dir_all(&item.save_dir).and_then(|()| {
                tempfile::Builder::new()
                    .prefix(".wdm-sync-")
                    .tempdir_in(&item.save_dir)
            });
            match stage {
                Ok(dir) => {
                    item.part_dir = Some(dir.path().to_path_buf());
                    item.downloaded = 0;
                    item.segments.clear();
                    item.etag = None;
                    item.last_modified = None;
                    item.overwrite = true;
                    ctl.downloaded.store(0, Ordering::Relaxed);
                    Some(dir)
                }
                Err(e) => {
                    self.finish_err(id, &ctl, format!("Cannot stage synchronized file: {e}"));
                    return;
                }
            }
        } else {
            None
        };

        let convert_flv = legacy_media::hds::mp4_selection(item.variant.as_deref())
            || matches!(
                item.variant.as_deref(),
                Some("wdm:flv-mp4" | "wdm:hds-mp4" | "wdm:lumberjack-mp4")
            );
        let mut res;
        let mut checksum_verified = false;
        let mut dash_destination = None;
        let mut pair_extension = None;
        let mut converted = None;
        // The result was stitched from stream pieces (DASH/HLS/OTF
        // segments, YouTube chunks) rather than served as one file.
        let mut assembled = false;
        // Paired downloads fetch each source independently before remuxing.
        if let Some(kind) = legacy_media::Kind::from_url(&item.url) {
            let hds = kind == legacy_media::Kind::Hds;
            if hds {
                item.filename = legacy_media::hds_work_name(&item);
            }
            let has_checkpoint = hds && legacy_media::hds_checkpoint(&item);
            if item.downloaded > 0 && item.part_path().is_file() && !has_checkpoint {
                self.finish_restart(id, &ctl, false);
                return;
            }
            assembled = true;
            item.total = None;
            item.resumable = hds;
            if !hds {
                item.filename = legacy_media::output_name(&item.filename, kind);
            }
            item.final_url = Some(item.url.clone());
            self.ev(EngineEvent::Info {
                id,
                final_url: item.url.clone(),
                filename: item.filename.clone(),
                total: None,
                resumable: hds,
                etag: None,
                last_modified: None,
            });
            self.ev(EngineEvent::State {
                id,
                state: DLState::Downloading,
                status: "Downloading".into(),
            });
            res = self.run_legacy_media(kind, None, &item, &ctl, &opts);
        } else if let Some(spec) = item.sabr.as_ref() {
            assembled = true;
            item.resumable = true;
            item.final_url = Some(item.url.clone());
            self.ev(EngineEvent::Info {
                id,
                final_url: item.url.clone(),
                filename: item.filename.clone(),
                total: item.total,
                resumable: true,
                etag: None,
                last_modified: None,
            });
            res = sabr::download(self, &item, spec, &ctl, &opts);
        } else if let Some(audio) = item.audio_url.clone() {
            item.final_url = Some(item.url.clone());
            // Both lanes resume from their own scratch files and their
            // sizes ride in the signed URLs (`clen`), so the item has a real
            // total and percentage.
            let total = paired_url_clen(&item.url, &audio);
            self.ev(EngineEvent::Info {
                id,
                final_url: item.url.clone(),
                filename: item.filename.clone(),
                total,
                resumable: true,
                etag: None,
                last_modified: None,
            });
            self.ev(EngineEvent::State {
                id,
                state: DLState::Downloading,
                status: "Downloading".into(),
            });
            res = self.run_pair(&item, &audio, &ctl, &opts).map(|pair| {
                pair_extension = Some(pair.extension);
                converted = Some(pair.path);
                pair.bytes
            });
        } else if is_otf(&item.url) {
            // A YouTube OTF stream on its own (an audio-only pick): no
            // single file to probe, its segments download in order.
            item.final_url = Some(item.url.clone());
            assembled = true;
            self.ev(EngineEvent::State {
                id,
                state: DLState::Downloading,
                status: "Downloading".into(),
            });
            res = self
                .fetch_otf(&item.url, &item, &item.part_path(), &ctl, &opts)
                .map(|_| item.part_path().metadata().map(|m| m.len()).unwrap_or(0));
        } else {
            let mut first = opts
                .prepared
                .take()
                .and_then(|p| p.claim(&item, &opts, &ctl))
                .unwrap_or_else(|| probe(&item, &opts));
            // A full server ("too many connections", often still counting
            // just-closed ones): wait and ask again.
            let mut busy_tries = 0u32;
            while matches!(&first, Err(RunErr::Msg(m)) if m == BUSY_STATUS)
                && busy_tries < opts.retries.max(3)
            {
                busy_tries += 1;
                self.ev(EngineEvent::State {
                    id,
                    state: DLState::Resolving,
                    status: "The server is busy — retrying".into(),
                });
                match wait_sliced(retry_wait(busy_tries + 1, None), &ctl) {
                    Ok(()) => first = probe(&item, &opts),
                    Err(RunErr::Paused) => {
                        self.finish_incomplete_task(
                            id,
                            &ctl,
                            [EngineEvent::State {
                                id,
                                state: DLState::Paused,
                                status: "Paused".into(),
                            }],
                        );
                        return;
                    }
                    Err(_) => {
                        self.finish_task(id, &ctl);
                        return;
                    }
                }
            }
            // The normal route failed and the browser reached this file
            // through its own proxy: try that way.
            if matches!(first, Err(RunErr::Msg(_))) && browser_fallback(&item, &opts) {
                opts.browser_route = true;
                self.ev(EngineEvent::State {
                    id,
                    state: DLState::Resolving,
                    status: "Trying the browser's proxy".into(),
                });
                first = probe(&item, &opts);
            }
            let mut info = match first {
                Ok(i) => {
                    if let Some(c) = &i.set_cookie {
                        opts.resp_cookies = Some((util::host_of(&i.final_url), c.clone()));
                    }
                    if i.digest.is_some() {
                        opts.digest = i.digest.clone();
                    }
                    if i.ntlm.is_some() {
                        opts.ntlm = i.ntlm.clone();
                    }
                    i
                }
                Err(RunErr::Restart { changed }) => {
                    self.finish_restart(id, &ctl, changed);
                    return;
                }
                Err(RunErr::Auth(a)) => {
                    self.finish_auth(id, &ctl, a);
                    return;
                }
                Err(RunErr::Msg(e)) => {
                    self.finish_err(id, &ctl, format!("Error: {}", e));
                    return;
                }
                Err(e) => {
                    // Release the task slot for any remaining probe failure.
                    self.finish_err(id, &ctl, format!("Error: {}", run_err_text(&e)));
                    return;
                }
            };
            // Stopped while the probe was out: report nothing more (a late
            // "Downloading" used to overwrite the user's Stop).
            if ctl.cancel.load(Ordering::Relaxed) {
                self.finish_task(id, &ctl);
                return;
            }

            let legacy = legacy_media::Kind::http_manifest(
                info.content_type.as_deref().unwrap_or(""),
                item.variant.as_deref(),
                &info.final_url,
            );
            let standard_manifest = info.hls || info.dash || has_manifest_selection(&item);
            let manifest = if legacy.is_none() && standard_manifest {
                let response = info.pre.take().filter(http_body::whole_response);
                let body = match response {
                    Some(r) => read_manifest(r),
                    None => self.fetch_manifest(&item, &info.final_url, &opts),
                };
                match body {
                    Ok((text, url)) => {
                        info.hls = text
                            .trim_start_matches('\u{feff}')
                            .trim_start()
                            .starts_with("#EXTM3U");
                        info.dash = !info.hls;
                        Some((text, url))
                    }
                    Err(RunErr::Auth(a)) => {
                        self.finish_auth(id, &ctl, a);
                        return;
                    }
                    Err(e) => {
                        self.finish_err(id, &ctl, run_err_text(&e));
                        return;
                    }
                }
            } else {
                None
            };
            let hds = legacy == Some(legacy_media::Kind::Hds);
            if legacy.is_some() {
                info.resumable = hds;
            }
            if legacy.is_some() || info.hls || info.dash {
                info.total = None;
            }
            if let Some(local) = &item.sync_file {
                let same = local.validator_url.as_deref() == Some(info.final_url.as_str())
                    && if let Some(etag) = &local.etag {
                        info.etag.as_ref() == Some(etag)
                    } else {
                        local.last_modified.is_some() && local.last_modified == info.last_modified
                    };
                if same
                    && legacy.is_none()
                    && !info.hls
                    && !info.dash
                    && info.total.is_none_or(|bytes| bytes == local.bytes)
                    && item
                        .save_path()
                        .metadata()
                        .is_ok_and(|m| m.is_file() && m.len() == local.bytes)
                {
                    self.ev(EngineEvent::State {
                        id,
                        state: DLState::Complete,
                        status: "Up to date".into(),
                    });
                    self.finish_task(id, &ctl);
                    return;
                }
            }
            let listed_name = item.filename.clone();
            if item.sync_file.is_none()
                && (item.filename.is_empty() || item.filename == "index.html")
            {
                item.filename = info.filename.clone();
            }
            item.final_url = Some(info.final_url.clone());
            item.total = info.total;
            // Data from an earlier run is on disk: a server that can't
            // continue it makes us ask before starting over.
            let resuming = item.downloaded > 0 || ctl.downloaded.load(Ordering::Relaxed) > 0;
            // The validators that describe those bytes, before the
            // first-wins merge below.
            let hds_checkpoint = hds && legacy_media::hds_checkpoint(&item);
            let changed = resuming
                && !hds_checkpoint
                && validators_differ(
                    (item.etag.as_deref(), item.last_modified.as_deref()),
                    (info.etag.as_deref(), info.last_modified.as_deref()),
                    opts.ignore_time_changes,
                );
            // The server file changed under the data on disk: ask,
            // instead of stitching new bytes onto old ones (a server ignoring
            // If-Range answers 206 regardless).
            if changed {
                self.finish_restart(id, &ctl, true);
                return;
            }
            item.resumable = info.resumable;
            item.downloaded = ctl.downloaded.load(Ordering::Relaxed);
            // Keep the FIRST probe's validators: they describe the bytes on
            // disk. Re-probing would bless a changed file and glue stale
            // segment offsets onto the new body on resume.
            if item.etag.is_none() {
                item.etag = info.etag.clone();
            }
            if item.last_modified.is_none() {
                item.last_modified = info.last_modified.clone();
            }

            // Pre-flight: a file bigger than the free space fails up front
            // instead of dying mid-download with a cryptic write error.
            if let Some(t) = info.total {
                // The part file grows under work_dir (temp when
                // parts_in_temp): check it, and the destination when it is
                // on another volume.
                for (d, need) in space_needs(&item, t) {
                    if let Some(free) = free_space(&d) {
                        if free < need {
                            self.finish_err(
                                id,
                                &ctl,
                                format!(
                                    "Not enough disk space in {}: {} needed, {} free",
                                    d.display(),
                                    util::fmt_bytes(need),
                                    util::fmt_bytes(free)
                                ),
                            );
                            return;
                        }
                    }
                }
            }

            // A manifest's basename (master.m3u8, manifest.mpd) is not a
            // server file name: the item keeps its own (the page title the
            // browser sent) with the muxed output's extension, never a rename
            // to master.mp4 or a name prompt.
            if let Some(kind) = legacy {
                item.filename = if hds {
                    legacy_media::hds_work_name(&item)
                } else {
                    legacy_media::output_name(&item.filename, kind)
                };
            }
            if hds && resuming && item.part_path().is_file() && !hds_checkpoint {
                self.finish_restart(id, &ctl, false);
                return;
            }
            let shown_name = if (info.hls || info.dash || convert_flv || legacy.is_some())
                && !listed_name.is_empty()
                && listed_name != "index.html"
            {
                // Only the finished output has a definitive extension;
                // publishing a provisional one asks AppCore to rename it.
                listed_name
            } else {
                info.filename.clone()
            };
            self.ev(EngineEvent::Info {
                id,
                final_url: info.final_url.clone(),
                filename: shown_name,
                total: info.total,
                resumable: info.resumable,
                etag: info.etag.clone(),
                last_modified: info.last_modified.clone(),
            });
            self.ev(EngineEvent::State {
                id,
                state: DLState::Downloading,
                status: "Downloading".into(),
            });

            // Range-windowed googlevideo responses are still one immutable
            // file: fetching them in pieces must not trigger the stream
            // remux/normalization path. true stream assemblies set this in
            // their own branches below.
            assembled = stream_assembled(&info);
            res = if let Some(kind) = legacy {
                assembled = true;
                self.run_legacy_media(
                    kind,
                    info.pre.take().filter(http_body::whole_response),
                    &item,
                    &ctl,
                    &opts,
                )
            } else if let Some(manifest) = manifest {
                if info.hls {
                    item.filename = hls_download_name(&item.filename, item.variant.as_deref());
                    self.run_hls(&item, manifest, &ctl, &opts)
                } else {
                    item.filename = hls_out_name(&item.filename, true);
                    let mut r = self.run_dash(&item, manifest, &ctl, &opts);
                    if r.is_ok() {
                        let archived = load_sidecar_hls(&item)
                            .and_then(|seen| dash_recording::RecordingParts::load(&seen).ok())
                            .map_or(0, |parts| parts.saved.len());
                        let webm = Self::sniff_container(&item.part_path()) == "WebM";
                        if archived > 0 {
                            let ext = if webm { "mkv" } else { "mp4" };
                            dash_destination =
                                Some(dash_recording::numbered_path(&item, archived + 1, ext));
                        } else if webm && !item.filename.ends_with(".mkv") {
                            let old_part = item.part_path();
                            let old_side = item.sidecar_path();
                            item.filename = format!(
                                "{}.mkv",
                                item.filename
                                    .rsplit_once('.')
                                    .map(|(s, _)| s)
                                    .unwrap_or(&item.filename)
                            );
                            match std::fs::rename(&old_part, item.part_path()) {
                                Ok(()) => {
                                    let _ = std::fs::rename(old_side, item.sidecar_path());
                                }
                                Err(error) => r = Err(io_err(error)),
                            }
                        }
                    }
                    r
                }
            } else if info.final_url.starts_with("ftp://") {
                self.run_ftp(&item, &info, &ctl, &opts)
            } else if info.resumable && info.total.map(|t| t > SEGMENT_UNIT).unwrap_or(false) {
                let pre = info.pre.take();
                self.run_segmented(&item, &info, &ctl, &opts, pre)
                    .and_then(|bytes| {
                        let Some(checksum) = item.checksum.as_deref().filter(|_| {
                            !assembled && item.variant.is_none() && item_post(&item).is_none()
                        }) else {
                            return Ok(bytes);
                        };
                        if checksum_error(&item.part_path(), checksum)?.is_none() {
                            checksum_verified = true;
                            return Ok(bytes);
                        }
                        check_ctl(&ctl)?;
                        self.ev(EngineEvent::State {
                            id,
                            state: DLState::Downloading,
                            status: "Checksum mismatch. Restarting with one connection".into(),
                        });
                        // These offsets describe bytes whose digest just failed.
                        let _ = std::fs::remove_file(item.sidecar_path());
                        File::create(item.part_path()).map_err(io_err)?;
                        item.downloaded = 0;
                        item.segments.clear();
                        item.resumable = false;
                        ctl.downloaded.store(0, Ordering::Relaxed);
                        self.run_single(&item, &info, &ctl, &opts, None)
                    })
            } else {
                if !info.resumable {
                    self.ev(EngineEvent::State {
                        id,
                        state: DLState::Downloading,
                        status: "the server does not support \"resume\"".into(),
                    });
                }
                let pre = info.pre.take();
                self.run_single(&item, &info, &ctl, &opts, pre)
            };

            // A segment request came back other than 206: the server
            // ignored `Range` and restarted from byte 0. Keeping the pieces
            // would write overlapping data, so drop them and restart as a
            // plain one-connection download. Resuming an earlier run's data,
            // that restart throws data away, so ask first.
            if matches!(res, Err(RunErr::NoResume)) && (info.hls || info.dash || legacy.is_some()) {
                res = Err(RunErr::Msg(
                    "Media server returned an inconsistent byte range".into(),
                ));
            } else if matches!(res, Err(RunErr::NoResume)) && resuming {
                res = Err(RunErr::Restart { changed });
            } else if matches!(res, Err(RunErr::NoResume)) {
                item.resumable = false;
                item.segments.clear();
                item.downloaded = 0;
                ctl.downloaded.store(0, Ordering::Relaxed);
                if let Ok(f) = File::create(item.part_path()) {
                    drop(f);
                }
                // The restart discards every segment offset: drop the
                // sidecar too, or a later resume revives stale offsets over
                // the restarted file.
                let _ = std::fs::remove_file(item.sidecar_path());
                // The bytes on disk now come from THIS probe's file: adopt
                // its validators, or future resumes send a stale If-Range and
                // restart from zero every time.
                item.etag = info.etag.clone();
                item.last_modified = info.last_modified.clone();
                self.ev(EngineEvent::Validators {
                    id,
                    etag: info.etag.clone(),
                    last_modified: info.last_modified.clone(),
                });
                self.ev(EngineEvent::State {
                    id,
                    state: DLState::Downloading,
                    status: "the server does not support \"resume\"".into(),
                });
                res = if info.final_url.starts_with("ftp://") {
                    // FTP restart: the item is already non-resumable, so
                    // run_ftp re-plans a fresh single stream from byte 0.
                    self.run_ftp(&item, &info, &ctl, &opts)
                } else {
                    let pre = info.pre.take();
                    self.run_single(&item, &info, &ctl, &opts, pre)
                };
            }

            if info.hls && res.is_ok() {
                // Segments may be fragmented MP4 (.m4s) rather than
                // MPEG-TS: the concat is then a valid fMP4 and its name should
                // say .mp4, whatever probe guessed.
                if Self::is_fmp4(&item.part_path())
                    && !(item.filename.ends_with(".mp4") || item.filename.ends_with(".m4a"))
                {
                    // The part file and sidecars are named after the target,
                    // so they move with the rename, or the finish path looks
                    // for a part that isn't there.
                    let (old_part, old_side) = (item.part_path(), item.sidecar_path());
                    let old_audio = old_part.with_extension("wdmha");
                    item.filename = format!(
                        "{}.mp4",
                        item.filename.strip_suffix(".ts").unwrap_or(&item.filename)
                    );
                    let _ = std::fs::rename(&old_part, item.part_path());
                    let _ = std::fs::rename(&old_side, item.sidecar_path());
                    if old_audio.is_file() {
                        let _ =
                            std::fs::rename(&old_audio, item.part_path().with_extension("wdmha"));
                    }
                }
                // Concatenated media -> .mp4 when the name asks for it:
                // WDM's own remux (mpegts for TS/packed audio, isom for fMP4).
                // It can change the byte count (TS overhead gone) and can be
                // interrupted; both must reach `res` before the finish path
                // stats the output.
                if (item.filename.ends_with(".mp4") || item.filename.ends_with(".m4a"))
                    && !hls_matroska(item.variant.as_deref())
                {
                    match self.remux_hls(&item, &ctl) {
                        Ok(Some(sz)) => res = Ok(sz),
                        Ok(None) => {
                            // The joined stream is still MPEG-TS: say so.
                            if crate::mpegts::kind_of(&item.part_path()) == crate::mpegts::Kind::Ts
                            {
                                let (old_part, old_side) = (item.part_path(), item.sidecar_path());
                                let stem = item
                                    .filename
                                    .strip_suffix(".mp4")
                                    .or_else(|| item.filename.strip_suffix(".m4a"))
                                    .unwrap_or(&item.filename);
                                item.filename = format!("{}.ts", stem);
                                let _ = std::fs::rename(&old_part, item.part_path());
                                let _ = std::fs::rename(&old_side, item.sidecar_path());
                            }
                        }
                        Err(e) => res = Err(e),
                    }
                }
            }
        }

        // Normalize an audio-only WebM/Ogg-Matroska result so it has a
        // duration and seek index (a failed remux keeps the file as
        // downloaded). Only for stream-assembled results: a file sent whole
        // is kept byte for byte (chapters, tags, checksum), never read into
        // memory just to find out.
        if let (true, Ok(bytes)) = (assembled, res.as_mut()) {
            if matches!(crate::mkv::normalize_audio(&item.part_path()), Ok(true)) {
                *bytes = item
                    .part_path()
                    .metadata()
                    .map(|m| m.len())
                    .unwrap_or(*bytes);
            }
        }

        // Keep the downloaded source available for retries until the
        // converted file has been moved to its destination and validated.
        let format = item.variant.as_deref();
        let hls_mkv = hls_matroska(format);
        let hls_ts_aac = hls_transport_with_audio(format);
        if res.is_ok() && converted.is_none() && (convert_flv || hls_mkv || hls_ts_aac) {
            res = (|| {
                check_ctl(&ctl)?;
                let temp = tempfile::NamedTempFile::new_in(item.work_dir())
                    .map_err(io_err)?
                    .into_temp_path();
                let part = item.part_path();
                let audio = part.with_extension("wdmha");
                let bytes = if hls_mkv {
                    let audio = audio.is_file().then_some(audio.as_path());
                    crate::mpegts::remux_into(&part, audio, &temp, true)
                        .map_err(|e| RunErr::Msg(format!("Matroska conversion failed: {e}")))?
                } else if hls_ts_aac {
                    let remux = crate::mpegts::pack::mux_aac(&part, &audio, &temp, || {
                        check_ctl(&ctl).is_err()
                    });
                    check_ctl(&ctl)?;
                    remux.map_err(|e| RunErr::Msg(format!("MPEG-TS assembly failed: {e}")))?
                } else {
                    let live_recording = legacy_media::hds::Checkpoint::load(&item)
                        .is_some_and(|checkpoint| checkpoint.live);
                    crate::mpegts::flv::convert(&part, &temp, live_recording)
                        .map_err(|e| RunErr::Msg(format!("FLV conversion failed: {e}")))?
                };
                check_ctl(&ctl)?;
                converted = Some(temp);
                Ok(bytes)
            })();
        }

        match res {
            Ok(bytes) => {
                // Move .part -> final name. An `overwrite` item replaces the
                // existing destination instead of bumping to `name (n).ext`;
                // rename already replaces an existing target on every OS.
                let part = converted
                    .as_ref()
                    .map_or_else(|| item.part_path(), |t| t.to_path_buf());
                let numbered_dash = dash_destination.is_some();
                let want = if let Some(destination) = dash_destination {
                    destination
                } else if let Some(extension) = pair_extension {
                    item.save_path().with_extension(extension)
                } else if convert_flv {
                    item.save_path().with_extension("mp4")
                } else {
                    item.save_path()
                };
                let candidate = if part.is_file() { &part } else { &want };
                if !candidate
                    .metadata()
                    .is_ok_and(|m| m.is_file() && m.len() >= bytes)
                {
                    self.finish_err(
                        id,
                        &ctl,
                        format!("Output file missing or shorter than the expected {bytes} bytes"),
                    );
                    return;
                }
                if let Some(checksum) = item.checksum.as_deref().filter(|_| !checksum_verified) {
                    match checksum_error(candidate, checksum) {
                        Ok(None) => {}
                        Ok(Some(msg)) => {
                            self.finish_err(id, &ctl, msg);
                            return;
                        }
                        Err(e) => {
                            self.finish_err(id, &ctl, run_err_text(&e));
                            return;
                        }
                    }
                }
                let mut dest = if item.overwrite && !numbered_dash {
                    want.clone()
                } else {
                    util::unique_path(
                        want.parent().unwrap(),
                        want.file_name().unwrap().to_str().unwrap(),
                    )
                };
                if part.exists() {
                    // Category dirs are created lazily: "Downloads\Video"
                    // doesn't exist until the first download lands in it.
                    if let Some(d) = dest.parent() {
                        if let Err(e) = std::fs::create_dir_all(d) {
                            self.finish_err(id, &ctl, run_err_text(&io_err(e)));
                            return;
                        }
                    }
                    // AV scanners and indexers can hold a fresh file for a
                    // beat: retry the rename instead of leaving a
                    // finished download behind as `.wdmpart`. A different
                    // volume (parts_in_temp) can't rename at all, so copy and
                    // delete instead.
                    let mut moved = false;
                    let mut last_err = String::new();
                    let keep_existing = pair_extension.is_some() && !item.overwrite;
                    for _ in 0..10 {
                        // Format detection can give two pairs with different
                        // provisional extensions the same destination. Claim
                        // the name without replacing it.
                        let renamed = if keep_existing {
                            match converted.take().unwrap().persist_noclobber(&dest) {
                                Ok(()) => Ok(()),
                                Err(error) => {
                                    converted = Some(error.path);
                                    Err(error.error)
                                }
                            }
                        } else {
                            std::fs::rename(&part, &dest)
                        };
                        match renamed {
                            Ok(()) => {
                                moved = true;
                                break;
                            }
                            Err(e) => {
                                if keep_existing && e.kind() == std::io::ErrorKind::AlreadyExists {
                                    dest = util::unique_path(
                                        want.parent().unwrap(),
                                        want.file_name().unwrap().to_str().unwrap(),
                                    );
                                    continue;
                                }
                                // Another volume: Windows 17
                                // (ERROR_NOT_SAME_DEVICE), Unix EXDEV (18); a
                                // tmpfs /tmp is a different filesystem.
                                if is_cross_device(&e) {
                                    let copied = (|| -> std::io::Result<()> {
                                        let tmp = tempfile::NamedTempFile::new_in(
                                            dest.parent().unwrap(),
                                        )?;
                                        std::fs::copy(&part, tmp.path())?;
                                        if keep_existing {
                                            tmp.persist_noclobber(&dest).map_err(|e| e.error)?;
                                        } else {
                                            tmp.persist(&dest).map_err(|e| e.error)?;
                                        }
                                        Ok(())
                                    })();
                                    match copied {
                                        Ok(_) => {
                                            moved = true;
                                            let _ = std::fs::remove_file(&part);
                                        }
                                        Err(c)
                                            if keep_existing
                                                && c.kind() == std::io::ErrorKind::AlreadyExists =>
                                        {
                                            dest = util::unique_path(
                                                want.parent().unwrap(),
                                                want.file_name().unwrap().to_str().unwrap(),
                                            );
                                            continue;
                                        }
                                        Err(c) => {
                                            last_err = crate::platform::sys::file_path_hint(&c)
                                                .map_or_else(|| c.to_string(), |hint| format!("{hint} ({c})"))
                                        }
                                    }
                                    break;
                                }
                                if let Some(hint) = crate::platform::sys::file_path_hint(&e) {
                                    // A too-long/invalid path never heals by retrying.
                                    last_err = format!("{hint} ({e})");
                                    break;
                                }
                                last_err = e.to_string();
                                thread::sleep(Duration::from_millis(100));
                            }
                        }
                    }
                    // Never judge by the destination when the move didn't
                    // happen: on a Redownload that's the old file, which can
                    // look complete.
                    if !moved {
                        self.finish_err(
                            id,
                            &ctl,
                            format!(
                                "the finished file couldn't be moved to {}: {}",
                                dest.display(),
                                last_err
                            ),
                        );
                        return;
                    }
                } else if want.exists() {
                    // No part file but the destination exists: accept it only
                    // if it holds what we fetched.
                    dest = want;
                }
                if opts.use_server_time {
                    if let Some(t) = item.last_modified.as_deref().and_then(parse_http_date) {
                        if let Ok(f) = File::options().write(true).open(&dest) {
                            let _ = f.set_modified(t);
                        }
                    }
                }
                if converted.is_some() || pair_extension.is_some() {
                    let _ = std::fs::remove_file(item.part_path());
                    if hls_mkv || hls_ts_aac {
                        let _ = std::fs::remove_file(item.part_path().with_extension("wdmha"));
                    }
                }
                write_motw(&dest, item.final_url.as_deref().unwrap_or(&item.url));
                legacy_media::hds::discard_paired_sources(&item);
                let _ = std::fs::remove_file(item.sidecar_path());
                if item.sabr.is_some() || pair_extension.is_some() {
                    let _ = std::fs::remove_file(item.part_path().with_extension("wdmpv"));
                    let _ = std::fs::remove_file(item.part_path().with_extension("wdmpa"));
                }
                self.finish_task(id, &ctl);
                self.ev(EngineEvent::Complete {
                    id,
                    path: dest,
                    bytes,
                });
            }
            Err(RunErr::Stopped) => {
                self.finish_task(id, &ctl);
            }
            Err(RunErr::Paused) => {
                // run_segmented already persisted live positions to the
                // sidecar; writing item.segments here would overwrite them
                // with the stale pre-run clone.
                self.finish_incomplete_task(
                    id,
                    &ctl,
                    [EngineEvent::State {
                        id,
                        state: DLState::Paused,
                        status: "Paused".into(),
                    }],
                );
            }
            Err(RunErr::Msg(m)) => {
                self.finish_err(id, &ctl, m);
            }
            Err(RunErr::Auth(a)) => {
                self.finish_auth(id, &ctl, a);
            }
            Err(RunErr::Restart { changed }) => {
                self.finish_restart(id, &ctl, changed);
            }
            Err(RunErr::NoResume) => {
                self.finish_err(
                    id,
                    &ctl,
                    "Server returned an inconsistent byte range".into(),
                );
            }
        }
    }

    fn finish_incomplete_task(
        &self,
        id: u64,
        ctl: &TaskCtl,
        events: impl IntoIterator<Item = EngineEvent>,
    ) {
        // A stopped task can receive a late response after the queue
        // requested its replacement: its state and prompts are obsolete.
        if self.finish_task(id, ctl) && !ctl.cancel.load(Ordering::Relaxed) {
            for event in events {
                self.ev(event);
            }
        }
    }

    /// Park a resume the server can't continue: Stopped (queues leave it
    /// alone), data on disk untouched, then the event asking the user
    /// whether to download from the beginning.
    fn finish_restart(&self, id: u64, ctl: &TaskCtl, changed: bool) {
        let status = if changed { CHANGED_STATUS } else { RESTART_STATUS };
        self.finish_incomplete_task(
            id,
            ctl,
            [
                EngineEvent::State {
                    id,
                    state: DLState::Stopped,
                    status: status.into(),
                },
                EngineEvent::RestartNeeded { id, changed },
            ],
        );
    }

    fn finish_err(&self, id: u64, ctl: &TaskCtl, msg: String) {
        self.finish_incomplete_task(
            id,
            ctl,
            [EngineEvent::State {
                id,
                state: DLState::Error,
                status: msg,
            }],
        );
    }

    /// Park the item for credentials: Stopped (not Error) so resume works,
    /// a distinctive status so queues leave it alone, then the event that
    /// opens D279.
    fn finish_auth(&self, id: u64, ctl: &TaskCtl, a: AuthReq) {
        self.finish_incomplete_task(
            id,
            ctl,
            [
                EngineEvent::State {
                    id,
                    state: DLState::Stopped,
                    status: AUTH_STATUS.into(),
                },
                EngineEvent::AuthNeeded {
                    id,
                    host: a.host,
                    realm: a.realm,
                    proxy: a.proxy,
                },
            ],
        );
    }

    /// Single-stream download (no ranges, or a small file).
    fn run_single(
        &self,
        item: &DownloadItem,
        info: &ProbeInfo,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        mut pre: Option<ureq::Response>,
    ) -> Result<u64, RunErr> {
        // Single-stream grows the part file from 0: never pre-size, or
        // seek(End) would land at `total` and append a second copy.
        if let Some(d) = item.part_path().parent().map(|p| p.to_path_buf()) {
            std::fs::create_dir_all(&d).map_err(io_err)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false) // resume semantics — never wipe a partial
            .open(item.part_path())
            .map_err(io_err)?;
        let mut pos = file.seek(SeekFrom::End(0)).unwrap_or(0);
        let mut tries = 0u32;
        let mut no_resume_seen = false;
        // Bytes from an earlier run: the first answer decides whether the
        // server can continue them (a later reconnect's restart loses only
        // this run's bytes and goes ahead silently).
        let resuming = pos > 0;
        let mut first_resp = true;
        let phase = Arc::new(AtomicU8::new(seg_phase::IDLE));
        // Any exit (pause, cancel, error) leaves "Connection is closed" in
        // the Info column instead of a stale live state.
        let _pg = PhaseGuard(&phase);
        // The Info column is fed only by Progress events, so each phase
        // change pushes one; without it Connect/Send GET/Response OK never
        // render and an error leaves the row on its last state.
        let emit_phase = |ph: u8, pos: u64| {
            self.ev(EngineEvent::Progress {
                id: item.id,
                downloaded: pos,
                speed: 0,
                status: "Downloading".into(),
                segs: vec![Segment {
                    start: 0,
                    end: info.total.map(|t| t.saturating_sub(1)).unwrap_or(pos),
                    pos,
                    phase: ph,
                }],
            });
        };
        // The post-redirect target, swapped when a signed link expires.
        let mut cur = info.final_url.clone();
        let mut cur_mint_start: Option<u64> = Some(0);
        // visionOS normally needs no playback windows, but a refusal from
        // the object itself flips that object into the windowed fallback.
        let mut windowed = yt_chunk(&cur).is_some();
        let mut negotiated_end: Option<u64> = None;
        let mut window_miss_pos = u64::MAX;
        let mut window_misses = 0u32;
        'reconnect: loop {
            phase.store(seg_phase::CONNECT, Ordering::Relaxed);
            emit_phase(seg_phase::CONNECT, pos);
            // googlevideo's windowed signed URLs reject plain and
            // open-ended GETs: always send a closed range inside the mint
            // window (~40 s of media per request). Otherwise ask for the
            // resume position even when the probe classified the server as
            // non-resumable: asking costs nothing — a server the probe
            // misread answers 206 and the bytes on disk survive, one that
            // cannot resume ignores the header (200, handled below) or
            // refuses it (416, below). The probe itself always sends a
            // range, so a server that hard-fails range requests never
            // reaches this loop at all.
            let optimistic =
                !windowed && pos > 0 && !item.resumable && !no_resume_seen;
            if negotiated_end.is_some_and(|end| pos > end) {
                negotiated_end = None;
            }
            let estimated_end = negotiated_end.or_else(|| {
                windowed.then(|| yt_window_chunk(&cur)).flatten().map(|w| {
                    pos.saturating_add(w).saturating_sub(1)
                })
            });
            if windowed {
                if let Some(end) = estimated_end {
                    yt_rotate_window(
                        item,
                        &mut cur,
                        &mut cur_mint_start,
                        pos,
                        end,
                        opts,
                        "single",
                    );
                }
            }
            let request_end = estimated_end;
            let rng = if let Some(end) = request_end {
                Some(format!("bytes={}-{}", pos, end))
            } else {
                (pos > 0 && !no_resume_seen).then(|| format!("bytes={}-", pos))
            };
            let ifr = rng.as_ref().and_then(|_| if_range_value(item, opts));
            phase.store(seg_phase::SEND_GET, Ordering::Relaxed);
            emit_phase(seg_phase::SEND_GET, pos);
            // The form POST is replayed only when the probe didn't already
            // spend it through a redirect (final_url moved on to a plain GET
            // target) and we're not mid-resume.
            let post = (pos == 0 && cur == item.url)
                .then(|| item_post(item))
                .flatten();
            // A carried probe response IS the POST's body: stream it instead
            // of executing the one-time token again. Only valid at byte 0 on
            // the unredirected URL; on a resume it's dropped and the normal
            // Range GET path runs.
            let resp_res = match (pre.take(), pos == 0 && cur == info.final_url) {
                (Some(r), true) => Ok(r),
                _ => call_follow(&cur, post, |u, wants_post| {
                    let agent = agent_for_item(opts, item, u, tries > 0);
                    let mut r = item_headers(
                        if wants_post {
                            agent.post(u)
                        } else {
                            agent.get(u)
                        },
                        item,
                        u,
                        opts,
                    );
                    if let Some(rg) = &rng {
                        r = r.set("Range", rg);
                    }
                    if let Some(v) = &ifr {
                        r = r.set("If-Range", v);
                    }
                    r
                }),
            };
            let resp = match resp_res {
                Ok(r) => {
                    phase.store(seg_phase::RESP_OK, Ordering::Relaxed);
                    emit_phase(seg_phase::RESP_OK, pos);
                    // A login wall, bot check or CDN error page is not the
                    // file: refuse to write it to disk.
                    if let Some(e) = webpage_response(&r, &item.filename) {
                        phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                        emit_phase(seg_phase::CLOSED_ERR, pos);
                        return Err(e);
                    }
                    // A 200 while we hold partial data means a fresh full
                    // body: the server ignored our Range (or If-Range
                    // rejected), or the item can't resume at all. Either way
                    // truncate and take this body, never append it on top of
                    // existing bytes.
                    if pos > 0 && r.status() == 200 && resuming && first_resp {
                        // Keep the partial data and ask before restarting.
                        let changed = validators_differ(
                            (item.etag.as_deref(), item.last_modified.as_deref()),
                            (r.header("ETag"), r.header("Last-Modified")),
                            opts.ignore_time_changes,
                        );
                        return Err(RunErr::Restart { changed });
                    }
                    first_resp = false;
                    if pos > 0 && r.status() == 200 {
                        file.set_len(0).map_err(io_err)?;
                        file.seek(SeekFrom::Start(0)).map_err(io_err)?;
                        pos = 0;
                        ctl.downloaded.store(0, Ordering::Relaxed);
                        if item.resumable && !no_resume_seen {
                            self.ev(EngineEvent::State {
                                id: item.id,
                                state: DLState::Downloading,
                                status: "the server does not support \"resume\"".into(),
                            });
                        }
                        no_resume_seen = true;
                    }
                    r
                }
                Err(CallErr::Refused(m)) => {
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    emit_phase(seg_phase::CLOSED_ERR, pos);
                    return Err(RunErr::Msg(m));
                }
                Err(CallErr::Http(e)) => {
                    if matches!(e, ureq::Error::Status(403, _)) {
                        trace_forbidden(item, "single", pos, rng.as_deref());
                    }
                    // A refused optimistic range: give up the range, not the
                    // download. The retry goes out plain and its 200 is the
                    // restart decision below, so this server lands exactly
                    // where a range-ignoring one does.
                    if optimistic && matches!(e, ureq::Error::Status(416, _)) {
                        no_resume_seen = true;
                        continue 'reconnect;
                    }
                    // 401/407 that credentials can fix ends the run in the
                    // auth state; a non-Basic scheme fails fast with a precise
                    // reason, neither retried.
                    if let Some(ae) = auth_challenge(&e, &cur, opts) {
                        return Err(ae);
                    }
                    // A dead link may just be an expired signed URL:
                    // re-probe the original address for a fresh target serving
                    // this file and keep going on it.
                    if let Some(m) = dead_link(&e) {
                        // googlevideo windows 403 at their boundary: re-mint a
                        // URL at the stalled byte position.
                        if matches!(e, ureq::Error::Status(403, _)) {
                            windowed = yt_window_chunk(&cur).is_some();
                            let wanted_end = request_end.unwrap_or(pos);
                            if window_miss_pos != pos {
                                window_miss_pos = pos;
                                window_misses = 0;
                            }
                            window_misses += 1;
                            let negotiated = (window_misses > 1)
                                .then(|| {
                                    yt_negotiate_window(
                                        item,
                                        &cur,
                                        pos,
                                        wanted_end,
                                        opts,
                                    )
                                })
                                .flatten();
                            let start = negotiated
                                .is_none()
                                .then(|| yt_window_start(&cur, pos))
                                .flatten();
                            if let Some((new, proven_end, minted_start)) = negotiated.or_else(|| {
                                yt_remint_with_start(item, &cur, pos, opts, start)
                                    .map(|new| (new, wanted_end, start))
                            }) {
                                cur_mint_start = minted_start.or(cur_mint_start);
                                cur = new;
                                negotiated_end = (proven_end != wanted_end).then_some(proven_end);
                                tries += 1;
                                if tries > opts.retries {
                                    return Err(RunErr::Msg(
                                        "the download link keeps expiring".into(),
                                    ));
                                }
                                continue 'reconnect;
                            }
                        }
                        if let Some(t) = info.total {
                            if let Some(new) = probe_fresh_target(item, t, opts) {
                                if new != cur {
                                    cur = new;
                                    tries += 1;
                                    if tries > opts.retries {
                                        return Err(RunErr::Msg(
                                            "the download link keeps expiring".into(),
                                        ));
                                    }
                                    continue 'reconnect;
                                }
                            }
                        }
                        let m = if matches!(e, ureq::Error::Status(403, _)) {
                            phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                            emit_phase(seg_phase::CLOSED_ERR, pos);
                            forbidden_status(pos)
                        } else if item.url != cur {
                            "the download link has expired (refresh the download address)"
                                .to_string()
                        } else {
                            m.to_string()
                        };
                        return Err(RunErr::Msg(m));
                    }
                    tries += 1;
                    if tries > opts.retries {
                        return Err(RunErr::from(e));
                    }
                    self.ev(EngineEvent::State {
                        id: item.id,
                        state: DLState::Downloading,
                        status: format!("Connection restarted because of timeout ({})", tries),
                    });
                    wait_sliced(retry_wait(tries, retry_after(&e)), ctl)?;
                    continue 'reconnect;
                }
            };
            let compressed = http_body::encoded(&resp)?;
            if compressed && (resp.status() != 200 || info.total.is_some()) {
                return Err(RunErr::Msg(
                    "Server changed the transfer encoding or sent a partial compressed stream"
                        .into(),
                ));
            }
            let mut reader = http_body::reader(resp, pos, request_end)?;
            let mut buf = vec![0u8; CHUNK];
            let mut last_ev = Instant::now() - Duration::from_secs(1);
            let mut meter = RateMeter::new();
            meter.note(pos);
            loop {
                check_ctl(ctl)?;
                opts.quota.wait(|| check_ctl(ctl))?;
                let n = match self.limiter.read_paced(&mut reader, &mut buf, ctl) {
                    Ok(0) => {
                        // EOF is only a clean end when the full body arrived;
                        // on a known-length transfer a short
                        // read means the server cut early — reconnect.
                        match info.total {
                            Some(t) if pos < t => {
                                phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                                emit_phase(seg_phase::CLOSED_ERR, pos);
                                tries += 1;
                                if tries > opts.retries {
                                    return Err(RunErr::Msg(format!(
                                        "Incomplete: {} of {} bytes received",
                                        pos, t
                                    )));
                                }
                                self.ev(EngineEvent::State {
                                    id: item.id,
                                    state: DLState::Downloading,
                                    status: format!(
                                        "Connection restarted because of timeout ({})",
                                        tries
                                    ),
                                });
                                wait_sliced(retry_wait(tries, None), ctl)?;
                                continue 'reconnect;
                            }
                            _ => break 'reconnect,
                        }
                    }
                    Ok(n) => n,
                    Err(e) => {
                        phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                        emit_phase(seg_phase::CLOSED_ERR, pos);
                        tries += 1;
                        if tries > opts.retries {
                            return Err(RunErr::Msg(format!("Connection failed: {}", e)));
                        }
                        self.ev(EngineEvent::State {
                            id: item.id,
                            state: DLState::Downloading,
                            status: format!("Connection restarted because of timeout ({})", tries),
                        });
                        wait_sliced(retry_wait(tries, None), ctl)?;
                        continue 'reconnect;
                    }
                };
                if phase.swap(seg_phase::RECEIVING, Ordering::Relaxed) != seg_phase::RECEIVING {
                    emit_phase(seg_phase::RECEIVING, pos);
                }
                opts.quota.record(n as u64);
                file.write_all(&buf[..n]).map_err(io_err)?;
                pos += n as u64;
                ctl.downloaded.store(pos, Ordering::Relaxed);
                if last_ev.elapsed() >= Duration::from_millis(500) {
                    // Unknown-length bodies skip the size preflight: watch
                    // the volume instead so a server that never stops sending
                    // can't fill the disk.
                    if info.total.is_none() {
                        if let Some(free) = free_space(item.work_dir()) {
                            if free < DISK_FLOOR {
                                phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                                emit_phase(seg_phase::CLOSED_ERR, pos);
                                return Err(RunErr::Msg(format!(
                                    "disk nearly full in {} — stopping at {}",
                                    item.work_dir().display(),
                                    util::fmt_bytes(pos)
                                )));
                            }
                        }
                    }
                    let speed = meter.note(pos) as u64;
                    last_ev = Instant::now();
                    self.ev(EngineEvent::Progress {
                        id: item.id,
                        downloaded: pos,
                        speed,
                        status: "Downloading".into(),
                        segs: vec![Segment {
                            start: 0,
                            end: info.total.map(|t| t.saturating_sub(1)).unwrap_or(pos),
                            pos,
                            phase: phase.load(Ordering::Relaxed),
                        }],
                    });
                }
            }
        }
        // Everything the part file claims must be on disk before the
        // caller renames it, or a power cut right after the rename leaves a
        // shorter file.
        let _ = file.sync_data();
        Ok(pos)
    }

    /// A subtitle track: fetch its segments through the item's request
    /// path and write them as one file. WebVTT segments are joined into a
    /// single document (`crate::subs`), anything else kept as served.
    fn save_subtitles(
        &self,
        item: &DownloadItem,
        segs: &[(String, Option<(u64, u64)>)],
        keys: &HashMap<usize, hls_crypto::SegmentKey>,
        webvtt: bool,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<u64, RunErr> {
        if segs.is_empty() {
            return Err(RunErr::Msg("the subtitle track has no segments".into()));
        }
        let mut parts = Vec::with_capacity(segs.len());
        let mut got = 0u64;
        for (i, (u, range)) in segs.iter().enumerate() {
            check_ctl(ctl)?;
            let cipher = hls_crypto::cipher(keys.get(&i), item, opts)?;
            let resp = call_follow(u, None, |x, _| {
                let mut r =
                    item_headers(agent_for_item(opts, item, x, false).get(x), item, x, opts);
                if let Some((off, len)) = range {
                    r = r.set(
                        "Range",
                        &format!(
                            "bytes={}-{}",
                            off,
                            off.saturating_add(len.saturating_sub(1))
                        ),
                    );
                }
                r
            })
            .map_err(|e| match e {
                CallErr::Refused(m) => RunErr::Msg(m),
                CallErr::Http(e) => auth_challenge(&e, u, opts).unwrap_or_else(|| RunErr::from(e)),
            })?;
            let mut text = String::new();
            hls_crypto::segment_reader(resp, cipher, *range)?
                .take(32 * 1024 * 1024)
                .read_to_string(&mut text)
                .map_err(|e| RunErr::Msg(format!("subtitle read: {e}")))?;
            got += text.len() as u64;
            ctl.downloaded.store(got, Ordering::Relaxed);
            parts.push(text);
        }
        let out = if webvtt || parts.iter().any(|p| crate::subs::is_webvtt(p)) {
            crate::subs::merge_webvtt(&parts)
        } else {
            parts.concat()
        };
        if let Some(d) = item.part_path().parent() {
            std::fs::create_dir_all(d).map_err(io_err)?;
        }
        std::fs::write(item.part_path(), out.as_bytes()).map_err(io_err)?;
        ctl.downloaded.store(out.len() as u64, Ordering::Relaxed);
        Ok(out.len() as u64)
    }

    /// HLS (.m3u8) download, the "Download this video" path for streamed
    /// media. Parses the playlist, picks the highest-bandwidth variant, then
    /// GETs each media segment through the item-aware request path
    /// (cookies/UA/browser proxy) and appends it to the part file: a
    /// concatenated MPEG-TS (or fMP4 init+media) that players read as one
    /// file. A playlist without #EXT-X-ENDLIST is live: keep polling for new
    /// segments until the stream ends or the task stops.
    fn run_hls(
        &self,
        item: &DownloadItem,
        manifest: (String, String),
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<u64, RunErr> {
        if let Some(d) = item.part_path().parent().map(|p| p.to_path_buf()) {
            std::fs::create_dir_all(&d).map_err(io_err)?;
        }
        let mut file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false) // resume semantics: never wipe a partial
            .open(item.part_path())
            .map_err(io_err)?;
        let mut pos = file.seek(SeekFrom::End(0)).unwrap_or(0);

        let fetch_pl = |url: &str| self.fetch_manifest(item, url, opts);
        let mut tries = 0u32;
        let (mut text, mut pl_url) = manifest;
        // A subtitle rendition picked from the quality list: its WebVTT
        // segments become one subtitle file.
        if let Some(want) = item.variant.as_deref() {
            if hls_subtitles(&text, &pl_url).iter().any(|s| s.uri == want) {
                let (t, u) = fetch_pl(want)?;
                drop(file);
                let pl = hls_parse(&t, &u);
                pl.check_keys()?;
                return self.save_subtitles(item, &pl.segs, &pl.keys, true, ctl, opts);
            }
        }
        let mut audio_playlist = None;
        let variant = item.variant.as_deref();
        let selected = variant.and_then(|v| {
            v.strip_prefix(HLS_MKV_RENDITION)
                .or_else(|| v.strip_prefix(HLS_TS_AAC_RENDITION))
        });
        let variants = if let Some(uri) = selected {
            if !hls_variants(&text, &pl_url).iter().any(|(id, _)| id == uri) {
                return Err(RunErr::Msg(
                    "The selected HLS rendition is unavailable.".into(),
                ));
            }
            vec![uri.to_owned()]
        } else {
            hls_variant_choices(&text, &pl_url, variant)
        };
        if !variants.is_empty() && matches!(variant, Some(HLS_ORIGINAL_TS | HLS_MKV)) {
            return Err(RunErr::Msg(
                "Select an MPEG-TS media rendition for this format.".into(),
            ));
        }
        if !variants.is_empty() {
            let rendition = |uri: &str| {
                let (body, url) = fetch_pl(uri)?;
                let playlist = hls_parse(&body, &url);
                if playlist.protected {
                    return Err(RunErr::Msg(
                        "no supported HLS rendition for this selection".into(),
                    ));
                }
                if !body
                    .trim_start_matches('\u{feff}')
                    .trim_start()
                    .starts_with("#EXTM3U")
                    || playlist.segs.is_empty()
                {
                    return Err(RunErr::Msg(
                        "HLS rendition contains no media segments".into(),
                    ));
                }
                Ok((body, url))
            };
            let mut selected = None;
            let mut error = None;
            for uri in variants {
                check_ctl(ctl)?;
                let candidate = rendition(&uri).and_then(|(video, url)| {
                    let audio = hls_audio_uri(&text, &pl_url, &uri)
                        .map(|a| rendition(&a))
                        .transpose()?;
                    if hls_transport_with_audio(variant)
                        && !audio.as_ref().is_some_and(|(body, source)| {
                            is_packed_aac(body, &hls_parse(body, source))
                        })
                    {
                        return Err(RunErr::Msg(
                            "The selected HLS rendition requires a separate packed AAC playlist."
                                .into(),
                        ));
                    }
                    Ok((video, url, audio))
                });
                match candidate {
                    Ok(stream) => {
                        selected = Some(stream);
                        break;
                    }
                    Err(e @ (RunErr::Msg(_) | RunErr::Auth(_))) => {
                        if error.is_none() {
                            error = Some(e);
                        }
                    }
                    Err(e) => return Err(e),
                }
            }
            let (video, url, audio) = selected.ok_or_else(|| {
                error.unwrap_or_else(|| RunErr::Msg("No HLS rendition available".into()))
            })?;
            text = video;
            pl_url = url;
            audio_playlist = audio;
        }
        // A playlist of WebVTT segments (a subtitle playlist opened
        // directly) is a subtitle file too.
        {
            let pl = hls_parse(&text, &pl_url);
            pl.check_keys()?;
            if (variant == Some(HLS_ORIGINAL_TS)
                || hls_matroska(variant)
                || hls_transport_with_audio(variant))
                && !is_ts_playlist(&text, &pl)
            {
                return Err(RunErr::Msg(
                    "the selected playlist no longer contains an original MPEG-TS stream".into(),
                ));
            }
            if !pl.segs.is_empty() && pl.segs.iter().all(|(u, _)| is_vtt_url(u)) {
                drop(file);
                return self.save_subtitles(item, &pl.segs, &pl.keys, true, ctl, opts);
            }
        }

        // Resume: which segment URLs are already appended. The part file's
        // byte length is meaningless against the playlist, so the sidecar's
        // done-list is the only safe resume anchor.
        let mut seen: std::collections::HashSet<String> =
            load_sidecar_hls(item).unwrap_or_default();
        if pos > 0 && seen.is_empty() {
            // Sidecar lost: appending again would duplicate content.
            file.set_len(0).map_err(io_err)?;
            file.seek(SeekFrom::Start(0)).map_err(io_err)?;
            pos = 0;
            ctl.downloaded.store(0, Ordering::Relaxed);
        }
        // Drop the tail an interrupted segment left behind.
        if let Some(p) = lane_resume_pos(&seen, "").filter(|p| *p < pos) {
            file.set_len(p).map_err(io_err)?;
            file.seek(SeekFrom::Start(p)).map_err(io_err)?;
            pos = p;
        }
        let mut video_was_live = hls_checkpoint::has_program_dates(&seen, "");
        // Audio lane: the rendition's segments stream into a sibling
        // scratch that remux_hls muxes against the video; keys share `seen`
        // under an "a:" prefix so one sidecar resumes both lanes.
        let mut audio: Option<HlsLane> = audio_playlist
            .map(|(t, u)| -> Result<HlsLane, RunErr> {
                let apath = item.part_path().with_extension("wdmha");
                if let Some(d) = apath.parent() {
                    std::fs::create_dir_all(d).map_err(io_err)?;
                }
                let mut af = OpenOptions::new()
                    .create(true)
                    .read(true)
                    .write(true)
                    .truncate(false)
                    .open(&apath)
                    .map_err(io_err)?;
                let mut apos = af.seek(SeekFrom::End(0)).map_err(io_err)?;
                if apos > 0 && !seen.iter().any(|k| k.starts_with("a:")) {
                    af.set_len(0).map_err(io_err)?;
                    af.seek(SeekFrom::Start(0)).map_err(io_err)?;
                    apos = 0;
                }
                if let Some(p) = lane_resume_pos(&seen, "a:").filter(|p| *p < apos) {
                    af.set_len(p).map_err(io_err)?;
                    af.seek(SeekFrom::Start(p)).map_err(io_err)?;
                    apos = p;
                }
                Ok(HlsLane {
                    file: af,
                    pos: apos,
                    text: t,
                    pl_url: u,
                    endlist: false,
                    was_live: hls_checkpoint::has_program_dates(&seen, "a:"),
                })
            })
            .transpose()?;
        let mut last_ev = Instant::now() - Duration::from_secs(1);
        let mut last_bytes = pos;
        let mut v_done = false;
        // A live recording (no ENDLIST yet) that the user stops is kept and
        // finished as a file; Pause still parks it.
        let mut live = false;
        let mut target = None;
        macro_rules! live_ok {
            ($l:lifetime, $e:expr) => {
                match $e {
                    Err(RunErr::Stopped) if live && pos > 0 => {
                        ctl.cancel.store(false, Ordering::Relaxed);
                        break $l;
                    }
                    // The broadcast went away after something was recorded
                    // (network drop, playlist gone without an ENDLIST): keep
                    // the recording, instead of failing the file.
                    Err(RunErr::Msg(m)) if live && pos > 0 => {
                        net::trace(|| format!("live recording ended: {m}"));
                        break $l;
                    }
                    Err(e) => {
                        save_sidecar_hls(item, &seen);
                        return Err(e);
                    }
                    Ok(v) => v,
                }
            };
        }

        'live: loop {
            if !v_done {
                let pl = hls_parse_recording(&text, &pl_url, video_was_live);
                pl.check_keys()?;
                live = !pl.endlist;
                video_was_live |= live;
                target = pl.target.or(target);
                live_ok!('live, self.hls_drain_playlist(
                    item,
                    &pl,
                    "",
                    &mut file,
                    &mut pos,
                    audio.as_ref().map(|a| a.pos).unwrap_or(0),
                    &mut seen,
                    &mut tries,
                    &mut last_ev,
                    &mut last_bytes,
                    ctl,
                    opts,
                ));
                v_done = pl.endlist;
            }
            if let Some(a) = audio.as_mut() {
                if !a.endlist {
                    let apl = hls_parse_recording(&a.text, &a.pl_url, a.was_live);
                    apl.check_keys()?;
                    a.endlist = apl.endlist;
                    a.was_live |= !apl.endlist;
                    live_ok!('live, self.hls_drain_playlist(
                        item,
                        &apl,
                        "a:",
                        &mut a.file,
                        &mut a.pos,
                        pos,
                        &mut seen,
                        &mut tries,
                        &mut last_ev,
                        &mut last_bytes,
                        ctl,
                        opts,
                    ));
                }
            }
            let a_done = audio.as_ref().map(|a| a.endlist).unwrap_or(true);
            if v_done && a_done {
                break 'live;
            }
            // Live playlist: persist progress, then poll for new segments
            // until the broadcaster sends ENDLIST. Only open lanes refetch.
            save_sidecar_hls(item, &seen);
            self.ev(EngineEvent::Progress {
                id: item.id,
                downloaded: pos + audio.as_ref().map(|a| a.pos).unwrap_or(0),
                speed: 0,
                status: "Live stream — recording".into(),
                segs: vec![Segment {
                    start: 0,
                    end: pos,
                    pos,
                    phase: seg_phase::RECEIVING,
                }],
            });
            live_ok!('live, wait_sliced(hls_poll_wait(target), ctl));
            if !v_done {
                match fetch_pl(&pl_url) {
                    Ok((t, u)) => {
                        text = t;
                        pl_url = u;
                    }
                    Err(e) => {
                        tries += 1;
                        if tries > opts.retries {
                            live_ok!('live, Err::<(), RunErr>(e));
                        }
                        live_ok!('live, wait_sliced(retry_wait(tries, None), ctl));
                    }
                }
            }
            if let Some(a) = audio.as_mut() {
                if !a.endlist {
                    match fetch_pl(&a.pl_url) {
                        Ok((t, u)) => {
                            a.text = t;
                            a.pl_url = u;
                        }
                        Err(e) => {
                            tries += 1;
                            if tries > opts.retries {
                                live_ok!('live, Err::<(), RunErr>(e));
                            }
                            live_ok!('live, wait_sliced(retry_wait(tries, None), ctl));
                        }
                    }
                }
            }
        }
        // A recording that ended mid-segment (stop, dropped connection) is
        // cut back to its last whole segment.
        if live {
            if let Some(p) = lane_resume_pos(&seen, "").filter(|p| *p < pos) {
                if file.set_len(p).is_ok() {
                    pos = p;
                }
            }
            if let Some(a) = audio.as_mut() {
                if let Some(p) = lane_resume_pos(&seen, "a:").filter(|p| *p < a.pos) {
                    if a.file.set_len(p).is_ok() {
                        a.pos = p;
                    }
                }
            }
        }
        save_sidecar_hls(item, &seen);
        if let Some(a) = audio.as_mut() {
            let _ = a.file.sync_data();
        }
        let _ = file.sync_data();
        Ok(pos + audio.as_ref().map(|a| a.pos).unwrap_or(0))
    }

    /// Append every unseen segment of one parsed media playlist into
    /// `file`, shared by the video and audio lanes so a master's
    /// `#EXT-X-MEDIA` rendition drains in lockstep. `base_pos` folds the
    /// other lane's bytes into the reported total.
    #[allow(clippy::too_many_arguments)]
    fn hls_drain_playlist(
        &self,
        item: &DownloadItem,
        pl: &HlsPl,
        lane: &str,
        file: &mut File,
        pos: &mut u64,
        base_pos: u64,
        seen: &mut std::collections::HashSet<String>,
        tries: &mut u32,
        last_ev: &mut Instant,
        last_bytes: &mut u64,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<(), RunErr> {
        // Several segments at once when more than one is left. A playlist
        // of huge byte ranges stays on the streaming loop below so a
        // segment is never held in memory.
        // (key, url key): the stable id when the playlist has one; older
        // sidecars hold the URL form, so either marks it done. The
        // checkpoint index compacts numbered/dated identities into ranges
        // (a long live stream's sidecar would otherwise grow one key per
        // segment forever); gaps stay holes so an interrupted stretch still
        // downloads.
        let mut history = hls_checkpoint::History::load(seen, Some(lane));
        let keys = |i: usize, seg: &str, br: &Option<(u64, u64)>| {
            let url_key = stream_segment_url_key(lane, seg, *br);
            let key = pl
                .ids
                .get(i)
                .filter(|id| !id.is_empty())
                .map(|id| format!("{lane}#{id}"))
                .unwrap_or_else(|| url_key.clone());
            (key, url_key)
        };
        let pending: Vec<_> = pl
            .segs
            .iter()
            .enumerate()
            .filter_map(|(i, (seg, br))| {
                let (key, url_key) = keys(i, seg, br);
                let dur = pl.durs.get(i).copied().filter(|d| *d > 0);
                if history.contains(seen, &key, dur) {
                    return None;
                }
                if seen.contains(&url_key) {
                    if pl.keep_segment_urls {
                        history.record(seen, key, dur);
                    }
                    return None;
                }
                Some((seg.as_str(), *br, key, pl.keys.get(&i), dur))
            })
            .collect();
        let conns = (opts.max_conn as usize).clamp(1, 16).min(pending.len());
        let huge = pending
            .iter()
            .any(|(_, br, _, _, _)| br.is_some_and(|(_, l)| l > 64 << 20));
        if conns >= 2 && !huge {
            return self.hls_drain_parallel(
                item, &pending, lane, file, pos, base_pos, seen, history, tries, last_ev,
                last_bytes, ctl, opts, conns, pl,
            );
        }
        let mut audio_media = pl.dash_audio.clone();
        let mut last_save = Instant::now();
        'lane: loop {
            for (i, (seg, br)) in pl.segs.iter().enumerate() {
                // Dedup on the segment's identity (URL+range when there is
                // none): a BYTERANGE playlist legitimately points several
                // segments at one resource.
                let (key, url_key) = keys(i, seg, br);
                let dur = pl.durs.get(i).copied().filter(|d| *d > 0);
                if history.contains(seen, &key, dur) || seen.contains(&url_key) {
                    continue;
                }
                check_ctl(ctl)?;
                // Rewind point: a mid-body read error retries the whole
                // segment, and without truncating back to its start the retry
                // would append refetched bytes after the partial ones.
                let seg_start = *pos;
                let cipher = hls_crypto::cipher(pl.keys.get(&i), item, opts)?;
                let resp = match call_follow(seg, None, |u, _| {
                    let mut r =
                        item_headers(agent_for_item(opts, item, u, false).get(u), item, u, opts);
                    if let Some((o, l)) = br {
                        r = r.set(
                            "Range",
                            &format!("bytes={}-{}", o, o.saturating_add(l.saturating_sub(1))),
                        );
                    }
                    r
                }) {
                    Ok(r) => {
                        // Reject non-media responses before a byte is
                        // written: an HTML/JSON body is an error page, and a
                        // 200 to an explicit Range request means the server
                        // ignored it, so the whole resource would be spliced
                        // into the media at the segment's position.
                        let ct = r.header("Content-Type").unwrap_or("").to_lowercase();
                        let bad = ct.contains("html")
                            || ct.contains("json")
                            || (br.is_some() && r.status() == 200);
                        if bad {
                            *tries += 1;
                            if *tries > opts.retries {
                                return Err(RunErr::Msg(format!(
                                    "segment served {} ({})",
                                    r.status(),
                                    ct
                                )));
                            }
                            wait_sliced(retry_wait(*tries, None), ctl)?;
                            continue 'lane;
                        }
                        r
                    }
                    Err(e) => {
                        *tries += 1;
                        if *tries > opts.retries {
                            return Err(match e {
                                CallErr::Refused(m) => RunErr::Msg(m),
                                CallErr::Http(he) => RunErr::from(he),
                            });
                        }
                        wait_sliced(retry_wait(*tries, None), ctl)?;
                        continue 'lane;
                    }
                };
                let mut reader = hls_crypto::segment_reader(resp, cipher, *br)?;
                let mut buf = vec![0u8; CHUNK];
                loop {
                    if let Err(e) = check_ctl(ctl).and_then(|_| opts.quota.wait(|| check_ctl(ctl)))
                    {
                        file.set_len(seg_start).map_err(io_err)?;
                        file.seek(SeekFrom::Start(seg_start)).map_err(io_err)?;
                        *pos = seg_start;
                        if !pl.quiet {
                            ctl.downloaded.store(*pos + base_pos, Ordering::Relaxed);
                        }
                        return Err(e);
                    }
                    let n = match self.limiter.read_paced(&mut reader, &mut buf, ctl) {
                        Ok(0) => break,
                        Ok(n) => {
                            // A CT-less error page still announces itself:
                            // no media segment starts with '<' or '{'.
                            if *pos == seg_start
                                && !buf.is_empty()
                                && (buf[0] == b'<' || buf[0] == b'{')
                            {
                                *tries += 1;
                                if *tries > opts.retries {
                                    return Err(RunErr::Msg(
                                        "segment body is an error page".into(),
                                    ));
                                }
                                let _ = file.set_len(seg_start);
                                let _ = file.seek(SeekFrom::Start(seg_start));
                                *pos = seg_start;
                                wait_sliced(retry_wait(*tries, None), ctl)?;
                                continue 'lane;
                            }
                            n
                        }
                        Err(e) => {
                            file.set_len(seg_start).map_err(io_err)?;
                            file.seek(SeekFrom::Start(seg_start)).map_err(io_err)?;
                            *pos = seg_start;
                            if !pl.quiet {
                                ctl.downloaded.store(*pos + base_pos, Ordering::Relaxed);
                            }
                            *tries += 1;
                            if *tries > opts.retries {
                                return Err(RunErr::Msg(format!("segment failed: {}", e)));
                            }
                            // The partial segment was dropped above, or the
                            // retry would append after the truncated bytes.
                            wait_sliced(retry_wait(*tries, None), ctl)?;
                            continue 'lane;
                        }
                    };
                    opts.quota.record(n as u64);
                    file.write_all(&buf[..n]).map_err(io_err)?;
                    *pos += n as u64;
                    let reported = if audio_media.is_some() {
                        seg_start
                    } else {
                        *pos
                    } + base_pos;
                    if !pl.quiet {
                        ctl.downloaded.store(reported, Ordering::Relaxed);
                    }
                    if last_ev.elapsed() >= Duration::from_millis(500) {
                        if let Some(free) = free_space(item.work_dir()) {
                            if free < DISK_FLOOR {
                                return Err(RunErr::Msg(format!(
                                    "disk nearly full in {} — stopping at {}",
                                    item.work_dir().display(),
                                    util::fmt_bytes(*pos)
                                )));
                            }
                        }
                        let speed = (reported.saturating_sub(*last_bytes) as f64
                            / last_ev.elapsed().as_secs_f64())
                            as u64;
                        *last_bytes = reported;
                        *last_ev = Instant::now();
                        if pl.quiet {
                            continue;
                        }
                        self.ev(EngineEvent::Progress {
                            id: item.id,
                            downloaded: reported,
                            speed,
                            status: "Downloading".into(),
                            segs: vec![Segment {
                                start: 0,
                                end: reported,
                                pos: reported,
                                phase: seg_phase::RECEIVING,
                            }],
                        });
                    }
                }
                if let Some(media) = &mut audio_media {
                    let decision =
                        media.inspect(file, seg_start..*pos, seg_start, seen, || check_ctl(ctl));
                    if matches!(
                        &decision,
                        Ok(dash_recording::AudioMediaDecision::Discard) | Err(_)
                    ) {
                        file.set_len(seg_start).map_err(io_err)?;
                        *pos = seg_start;
                    }
                    file.seek(SeekFrom::Start(*pos)).map_err(io_err)?;
                    if !pl.quiet {
                        ctl.downloaded.store(*pos + base_pos, Ordering::Relaxed);
                    }
                    media.commit(seen, decision?, seg_start);
                }
                *tries = 0;
                if pl.keep_segment_urls && url_key != key {
                    seen.insert(url_key);
                }
                history.record(seen, key, dur);
                // Resume anchor: this lane's end at a segment boundary,
                // saved with the done-set (throttled; the caller saves once
                // more when the lane stops early).
                let tag = format!("{lane}#pos=");
                seen.retain(|k| !k.starts_with(&tag));
                seen.insert(format!("{tag}{}", *pos));
                if last_save.elapsed() >= Duration::from_secs(2) {
                    save_sidecar_hls(item, seen);
                    last_save = Instant::now();
                }
            }
            break 'lane;
        }
        Ok(())
    }

    /// Parallel drain: up to `conns` segments download at once (a bounded
    /// look-ahead window keeps memory small) and one writer appends them
    /// strictly in playlist order, so the part file, done-list and resume
    /// anchor look exactly as the sequential loop leaves them. A server
    /// refusing connections (429/503) shrinks the pool to what it serves.
    #[allow(clippy::too_many_arguments)]
    fn hls_drain_parallel(
        &self,
        item: &DownloadItem,
        pending: &[(
            &str,
            Option<(u64, u64)>,
            String,
            Option<&hls_crypto::SegmentKey>,
            Option<i64>,
        )],
        lane: &str,
        file: &mut File,
        pos: &mut u64,
        base_pos: u64,
        seen: &mut std::collections::HashSet<String>,
        mut history: hls_checkpoint::History<'_>,
        tries: &mut u32,
        last_ev: &mut Instant,
        last_bytes: &mut u64,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        conns: usize,
        pl: &HlsPl,
    ) -> Result<(), RunErr> {
        struct Pool {
            next: usize,
            active: usize,
            limit: usize,
            written: usize,
            done: std::collections::BTreeMap<usize, Result<Vec<u8>, RunErr>>,
        }
        let window = conns * 2;
        let st = Mutex::new(Pool {
            next: 0,
            active: 0,
            limit: conns,
            written: 0,
            done: Default::default(),
        });
        let cv = std::sync::Condvar::new();
        let abort = AtomicBool::new(false);
        // Bytes received for segments not yet written, counted in the
        // progress figures so the bar moves while segments are in flight.
        let inflight = AtomicU64::new(0);
        let stop = || -> Result<(), RunErr> {
            check_ctl(ctl)?;
            if abort.load(Ordering::Relaxed) {
                return Err(RunErr::Stopped);
            }
            Ok(())
        };
        let busy = || {
            let mut g = st.lock().unwrap();
            // The refused request is one of the active ones: the server
            // serves the others.
            g.limit = g.active.saturating_sub(1).max(1).min(g.limit);
        };
        let mut last_save = Instant::now();
        let mut pos_key: Option<String> = None;
        let mut audio_media = pl.dash_audio.clone();
        let res = std::thread::scope(|sc| {
            for _ in 0..conns {
                sc.spawn(|| loop {
                    let i = {
                        let mut g = st.lock().unwrap();
                        loop {
                            if abort.load(Ordering::Relaxed) || g.next >= pending.len() {
                                return;
                            }
                            if g.active < g.limit && g.next < g.written + window {
                                break;
                            }
                            g = cv.wait(g).unwrap();
                        }
                        g.next += 1;
                        g.active += 1;
                        g.next - 1
                    };
                    let (seg, br, _, key, _) = &pending[i];
                    let r = self.hls_fetch_segment(
                        item, seg, *br, *key, ctl, opts, &stop, &inflight, &busy,
                    );
                    let mut g = st.lock().unwrap();
                    g.active -= 1;
                    g.done.insert(i, r);
                    cv.notify_all();
                });
            }
            let mut tick = |pos: u64| -> Result<(), RunErr> {
                if last_ev.elapsed() < Duration::from_millis(500) {
                    return Ok(());
                }
                if let Some(free) = free_space(item.work_dir()) {
                    if free < DISK_FLOOR {
                        return Err(RunErr::Msg(format!(
                            "disk nearly full in {} — stopping at {}",
                            item.work_dir().display(),
                            util::fmt_bytes(pos)
                        )));
                    }
                }
                let received = if pl.dash_audio.is_none() {
                    inflight.load(Ordering::Relaxed)
                } else {
                    0
                };
                let now = pos + base_pos + received;
                let speed = (now.saturating_sub(*last_bytes) as f64
                    / last_ev.elapsed().as_secs_f64()) as u64;
                *last_bytes = now;
                *last_ev = Instant::now();
                if pl.quiet {
                    return Ok(());
                }
                ctl.downloaded.store(now, Ordering::Relaxed);
                self.ev(EngineEvent::Progress {
                    id: item.id,
                    downloaded: now,
                    speed,
                    status: "Downloading".into(),
                    segs: vec![Segment {
                        start: 0,
                        end: now,
                        pos: now,
                        phase: seg_phase::RECEIVING,
                    }],
                });
                Ok(())
            };
            let written = (|| -> Result<(), RunErr> {
                for (i, (url, range, key, _, dur)) in pending.iter().enumerate() {
                    let buf = loop {
                        stop()?;
                        let mut g = st.lock().unwrap();
                        if !g.done.contains_key(&i) {
                            g = cv.wait_timeout(g, Duration::from_millis(200)).unwrap().0;
                        }
                        if let Some(r) = g.done.remove(&i) {
                            drop(g);
                            break r?;
                        }
                        drop(g);
                        tick(*pos)?;
                    };
                    let decision = audio_media
                        .as_ref()
                        .map(|media| {
                            media.inspect(
                                &mut std::io::Cursor::new(&buf),
                                0..buf.len() as u64,
                                *pos,
                                seen,
                                stop,
                            )
                        })
                        .transpose()?;
                    let segment_start = *pos;
                    if !matches!(&decision, Some(dash_recording::AudioMediaDecision::Discard)) {
                        file.write_all(&buf).map_err(io_err)?;
                        *pos += buf.len() as u64;
                    }
                    if let (Some(media), Some(decision)) = (&mut audio_media, decision) {
                        media.commit(seen, decision, segment_start);
                    }
                    inflight.fetch_sub(buf.len() as u64, Ordering::Relaxed);
                    *tries = 0;
                    if pl.keep_segment_urls {
                        seen.insert(stream_segment_url_key(lane, url, *range));
                    }
                    history.record(seen, key.clone(), *dur);
                    // Resume anchor at this segment boundary.
                    if let Some(k) = pos_key.take() {
                        seen.remove(&k);
                    } else {
                        let tag = format!("{lane}#pos=");
                        seen.retain(|k| !k.starts_with(&tag));
                    }
                    let k = format!("{lane}#pos={}", *pos);
                    seen.insert(k.clone());
                    pos_key = Some(k);
                    if last_save.elapsed() >= Duration::from_secs(2) {
                        save_sidecar_hls(item, seen);
                        last_save = Instant::now();
                    }
                    st.lock().unwrap().written = i + 1;
                    cv.notify_all();
                    tick(*pos)?;
                }
                Ok(())
            })();
            if written.is_err() {
                abort.store(true, Ordering::Relaxed);
                cv.notify_all();
            }
            written
        });
        if !pl.quiet {
            ctl.downloaded.store(*pos + base_pos, Ordering::Relaxed);
        }
        res
    }

    /// One media segment, fetched whole into memory with the same checks
    /// as the sequential loop: an HTML/JSON body or an ignored Range is an
    /// error page, retried up to `opts.retries`; 429/503 shrink the pool
    /// (`busy`) and wait without using up a retry.
    #[allow(clippy::too_many_arguments)]
    fn hls_fetch_segment(
        &self,
        item: &DownloadItem,
        seg: &str,
        br: Option<(u64, u64)>,
        key: Option<&hls_crypto::SegmentKey>,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        stop: &dyn Fn() -> Result<(), RunErr>,
        inflight: &AtomicU64,
        busy: &dyn Fn(),
    ) -> Result<Vec<u8>, RunErr> {
        let wait = |d: Duration| -> Result<(), RunErr> {
            let until = Instant::now() + d;
            while Instant::now() < until {
                stop()?;
                thread::sleep((until - Instant::now()).min(Duration::from_millis(100)));
            }
            Ok(())
        };
        let mut tries = 0u32;
        let mut refusals = 0u32;
        let cipher = hls_crypto::cipher(key, item, opts)?;
        'seg: loop {
            stop()?;
            let resp = match call_follow(seg, None, |u, _| {
                let mut r =
                    item_headers(agent_for_item(opts, item, u, false).get(u), item, u, opts);
                if let Some((o, l)) = br {
                    r = r.set(
                        "Range",
                        &format!("bytes={}-{}", o, o.saturating_add(l.saturating_sub(1))),
                    );
                }
                r
            }) {
                Ok(r) => {
                    let ct = r.header("Content-Type").unwrap_or("").to_lowercase();
                    if ct.contains("html")
                        || ct.contains("json")
                        || (br.is_some() && r.status() == 200)
                    {
                        tries += 1;
                        if tries > opts.retries {
                            return Err(RunErr::Msg(format!(
                                "segment served {} ({})",
                                r.status(),
                                ct
                            )));
                        }
                        wait(retry_wait(tries, None))?;
                        continue 'seg;
                    }
                    r
                }
                Err(CallErr::Http(e @ ureq::Error::Status(429 | 503, _))) => {
                    refusals += 1;
                    busy();
                    if refusals > 30 {
                        return Err(RunErr::from(e));
                    }
                    wait(retry_wait(refusals.min(4) + 1, retry_after(&e)))?;
                    continue 'seg;
                }
                Err(e) => {
                    tries += 1;
                    if tries > opts.retries {
                        return Err(match e {
                            CallErr::Refused(m) => RunErr::Msg(m),
                            CallErr::Http(he) => RunErr::from(he),
                        });
                    }
                    wait(retry_wait(tries, None))?;
                    continue 'seg;
                }
            };
            let mut reader = hls_crypto::segment_reader(resp, cipher.clone(), br)?;
            let mut out: Vec<u8> = Vec::with_capacity(256 * 1024);
            let mut buf = vec![0u8; CHUNK];
            loop {
                if let Err(e) = stop() {
                    inflight.fetch_sub(out.len() as u64, Ordering::Relaxed);
                    return Err(e);
                }
                opts.quota.wait(stop)?;
                match self.limiter.read_paced(&mut reader, &mut buf, ctl) {
                    Ok(0) => return Ok(out),
                    Ok(n) => {
                        // No media segment starts with '<' or '{': a
                        // type-less error page.
                        if out.is_empty() && (buf[0] == b'<' || buf[0] == b'{') {
                            tries += 1;
                            if tries > opts.retries {
                                return Err(RunErr::Msg("segment body is an error page".into()));
                            }
                            wait(retry_wait(tries, None))?;
                            continue 'seg;
                        }
                        opts.quota.record(n as u64);
                        out.extend_from_slice(&buf[..n]);
                        inflight.fetch_add(n as u64, Ordering::Relaxed);
                    }
                    Err(e) => {
                        // Drop the partial body; the retry starts over.
                        inflight.fetch_sub(out.len() as u64, Ordering::Relaxed);
                        tries += 1;
                        if tries > opts.retries {
                            return Err(RunErr::Msg(format!("segment failed: {}", e)));
                        }
                        wait(retry_wait(tries, None))?;
                        continue 'seg;
                    }
                }
            }
        }
    }

    /// Parallel segmented download into one `.wdmpart` file.
    fn run_segmented(
        &self,
        item: &DownloadItem,
        info: &ProbeInfo,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        pre: Option<ureq::Response>,
    ) -> Result<u64, RunErr> {
        let total = info.total.unwrap();
        let saved = saved_http_segments(item, &info.final_url, total);
        let file = create_part(item, Some(total))?;
        let segs = saved
            // Start with one big piece per first-wave connection; every
            // later connection takes the back half of the biggest range left
            // (`SegTable::claim`), so all finish together.
            .unwrap_or_else(|| {
                plan_segments(total, ramp_target(Duration::ZERO, opts.max_conn) as u8)
            });
        let done_prior: u64 = segs
            .iter()
            .map(|s| s.pos.saturating_sub(s.start))
            .sum::<u64>()
            .min(total);
        ctl.downloaded.store(done_prior, Ordering::Relaxed);

        let table = Arc::new(Mutex::new(SegTable::new(&segs)));
        // The signed target all connections share, swapped for a fresh
        // redirect when the link expires mid-download.
        let refresh = Arc::new(Refresh::new(&info.final_url));
        // Windowed googlevideo lanes mint positions on the stream's
        // average byte timeline; no media index is needed for that model.
        // Stall takeover duplicates the row under a second signed-media
        // request. That is useful on ordinary file servers, but on
        // googlevideo it doubles range-window mints and the replacement
        // starts from the original mint family/state. A genuinely stuck
        // read still fails through the normal timeout and retries in the
        // worker that owns the window state.
        let allow_takeover = yt_chunk(&info.final_url).is_none();
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let failed: Arc<Mutex<Option<RunErr>>> = Arc::new(Mutex::new(None));
        let tries: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
        // 429/503 refusals seen by any connection: the server's own
        // connection limit. Once it bites, the pump keeps to the number
        // actually served and tries one more
        // now and then.
        let busy: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
        // Connections the server is answering right now.
        let serving: Arc<AtomicUsize> = Arc::new(AtomicUsize::new(0));
        // Connection threads alive.
        let workers: Arc<AtomicUsize> = Arc::new(AtomicUsize::new(0));
        // Last measured time from a range request to its first byte (ms):
        // what one more connection costs on this link.
        let setup_ms: Arc<AtomicU64> = Arc::new(AtomicU64::new(0));
        // Split ranges whose connection died; each hands its range back,
        // and past a budget the download fails.
        let split_fails: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
        let mut busy_seen = 0u32;
        let mut conn_limit: Option<usize> = None;
        let mut last_refusal = Instant::now();
        let mut last_busy: Option<Instant> = None;
        // The most connections the server answered at once: what it
        // allows, since a refusal only says "not more than that".
        let mut peak_served = 0usize;

        let ramp_t0 = Instant::now();
        let mut last_emit = Instant::now() - PROGRESS_EVERY;
        let mut handles: Vec<thread::JoinHandle<()>> = Vec::new();
        // The probe's open response (the file from byte 0): the connection
        // that takes the first row streams it, unless that row resumes past
        // byte 0, when it's dropped.
        let mut pre = pre;
        // One connection: works its range, then keeps taking ranges from
        // the table until none is left.
        let spawn_worker = |first: Claim, pre: Option<ureq::Response>| {
            let table2 = table.clone();
            let item2 = item.clone();
            let refresh2 = refresh.clone();
            let ctr = ctl.clone();
            let lim = self.limiter.clone();
            let fpath = item.part_path();
            let stop2 = stop.clone();
            let failed2 = failed.clone();
            let tries2 = tries.clone();
            let busy2 = busy.clone();
            let serving2 = serving.clone();
            let setup2 = setup_ms.clone();
            let workers2 = workers.clone();
            let split_fails2 = split_fails.clone();
            let opts2 = opts.clone();
            workers.fetch_add(1, Ordering::Relaxed);
            thread::spawn(move || {
                struct Alive(Arc<AtomicUsize>);
                impl Drop for Alive {
                    fn drop(&mut self) {
                        self.0.fetch_sub(1, Ordering::Relaxed);
                    }
                }
                let _alive = Alive(workers2);
                let mut c = first;
                let mut pre = pre;
                let mut was_served = false;
                loop {
                    let r = segment_download(
                        &item2,
                        refresh2.clone(),
                        total,
                        c.label,
                        c.end.clone(),
                        fpath.clone(),
                        c.pos.clone(),
                        c.phase.clone(),
                        ctr.clone(),
                        lim.clone(),
                        stop2.clone(),
                        &opts2,
                        tries2.clone(),
                        busy2.clone(),
                        serving2.clone(),
                        pre.take(),
                        was_served,
                        &setup2,
                        &c.gone,
                    );
                    match r {
                        Ok(SegEnd::Done | SegEnd::Replaced) => {
                            was_served = true;
                            if stop2.load(Ordering::Relaxed)
                                || ctr.cancel.load(Ordering::Relaxed)
                                || ctr.pause.load(Ordering::Relaxed)
                            {
                                break;
                            }
                            // A finished connection takes over the biggest
                            // range left at once, no idle slot.
                            let next = table2.lock().unwrap().claim();
                            match next {
                                Some(n) => c = n,
                                None => break,
                            }
                        }
                        Ok(SegEnd::Stopped) => break,
                        Ok(SegEnd::Released) => {
                            table2.lock().unwrap().release(&c.pos);
                            break;
                        }
                        Err(e) => {
                            if stop2.load(Ordering::Relaxed) {
                                break;
                            }
                            if c.split && matches!(e, RunErr::Msg(_)) {
                                // A split is an optimization: its lost
                                // connection hands the range back and the pump
                                // gives it to another one.
                                table2.lock().unwrap().release(&c.pos);
                                split_fails2.fetch_add(1, Ordering::Relaxed);
                                break;
                            }
                            // First failure wins: the user should see the
                            // cause, not a cascade.
                            let mut f = failed2.lock().unwrap();
                            if f.is_none() {
                                *f = Some(e);
                            }
                            stop2.store(true, Ordering::Relaxed);
                            break;
                        }
                    }
                }
            })
        };

        // Progress pump while workers run, and the periodic crash
        // checkpoint: the sidecar otherwise only exists after a clean
        // pause or error, so a killed process would lose all progress.
        let mut last = Instant::now();
        let mut meter = RateMeter::new();
        let mut speed: f64;
        let mut last_ckpt = Instant::now();
        let mut last_ckpt_done = done_prior;
        let mut first_tick = true;
        loop {
            if !first_tick {
                thread::sleep(PUMP_FAST);
            }
            first_tick = false;
            if ctl.pause.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
                paused.store(true, Ordering::Relaxed);
            }
            if ctl.cancel.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
            }
            // The server's connection limit, learned from what it serves: a
            // refusal caps the pump at the connections answered now; more
            // answered later lift the cap; a quiet spell earns one more try.
            let now_serving = serving.load(Ordering::Relaxed);
            peak_served = peak_served.max(now_serving);
            let refusals = busy.load(Ordering::Relaxed);
            let before = conn_limit;
            if refusals > busy_seen {
                busy_seen = refusals;
                last_refusal = Instant::now();
                last_busy = Some(Instant::now());
                conn_limit = Some(peak_served.max(1));
            }
            if let Some(l) = conn_limit {
                if now_serving > l {
                    conn_limit = Some(now_serving);
                } else if l < opts.max_conn as usize && last_refusal.elapsed() >= LIMIT_PROBE {
                    conn_limit = Some(l + 1);
                    last_refusal = Instant::now();
                }
            }
            if conn_limit != before {
                net::trace(|| {
                    format!("server connection limit {conn_limit:?} (serving {now_serving})")
                });
            }
            if split_fails.load(Ordering::Relaxed) > 8 {
                failed
                    .lock()
                    .unwrap()
                    .get_or_insert(RunErr::Msg("a download segment failed".into()));
                stop.store(true, Ordering::Relaxed);
            }
            // Fill free slots up to the ramp ceiling and the server's limit:
            // each new connection takes a range from the table, an unworked
            // piece or half of the biggest one left.
            let cooling = last_busy.is_some_and(|t| t.elapsed() < REFUSAL_PAUSE);
            if !stop.load(Ordering::Relaxed) && !cooling {
                let cap = ramp_target(ramp_t0.elapsed(), opts.max_conn)
                    .min(conn_limit.unwrap_or(usize::MAX));
                let mut g = table.lock().unwrap();
                if workers.load(Ordering::Relaxed) == 0 {
                    // Nobody is alive to own anything: a thread that died
                    // without handing its row back can't strand it.
                    g.release_all();
                }
                while workers.load(Ordering::Relaxed) < cap {
                    match g.claim() {
                        Some(c) => {
                            net::trace(|| {
                                format!(
                                    "connection {} for row {} split={}",
                                    workers.load(Ordering::Relaxed) + 1,
                                    c.label,
                                    c.split
                                )
                            });
                            let p = if c.pos.load(Ordering::Relaxed) == 0 {
                                pre.take()
                            } else {
                                None
                            };
                            handles.push(spawn_worker(c, p));
                        }
                        None => break,
                    }
                }
            }
            let seg_snap = {
                let mut g = table.lock().unwrap();
                g.note_progress();
                // A capped download sits still between grants: not a stall.
                g.takeover = allow_takeover
                    && !(self.limiter.active() || ctl.item_lim.active() || self.quota.exhausted());
                g.snapshot()
            };
            let done = seg_snap
                .iter()
                .map(|s| s.pos.min(s.end + 1).saturating_sub(s.start))
                .sum::<u64>();
            speed = meter.note(done);
            if last.elapsed() >= Duration::from_millis(500) {
                last = Instant::now();
                // A split is worth a connection only when the tail outlasts
                // that connection's setup (high latency, slow links).
                let per_conn = speed / serving.load(Ordering::Relaxed).max(1) as f64;
                let setup = Duration::from_millis(setup_ms.load(Ordering::Relaxed));
                table.lock().unwrap().min_split = split_floor(per_conn, setup);
            }
            let restarts = tries.load(Ordering::Relaxed);
            let alive = workers.load(Ordering::Relaxed);
            let status = if self.quota.exhausted() {
                "Download limit reached — resumes when the window resets".to_string()
            } else if alive
                < ramp_target(ramp_t0.elapsed(), opts.max_conn)
                    .min(conn_limit.unwrap_or(usize::MAX))
                && ramp_t0.elapsed() < RAMP_WAVE * 3
            {
                "Optional connections, connecting...".to_string()
            } else if restarts > 0 {
                format!("Connection restarted because of timeout ({})", restarts)
            } else {
                "Downloading".to_string()
            };
            if last_emit.elapsed() >= PROGRESS_EVERY {
                self.ev(EngineEvent::Progress {
                    id: item.id,
                    downloaded: done,
                    speed: speed as u64,
                    status,
                    segs: seg_snap.clone(),
                });
                last_emit = Instant::now();
            }
            // Checkpoint every ~10s when bytes moved: flush first so the
            // sidecar never claims positions still in OS buffers.
            if last_ckpt.elapsed() >= Duration::from_secs(10) && done > last_ckpt_done {
                if file.sync_data().is_ok() {
                    save_sidecar_segments(item, &seg_snap);
                    last_ckpt_done = done;
                }
                last_ckpt = Instant::now();
            }
            if failed.lock().unwrap().is_some()
                || (paused.load(Ordering::Relaxed) || ctl.cancel.load(Ordering::Relaxed))
            {
                break;
            }
            // Every byte is written: done, even if a taken-over connection
            // is still stuck in its read (it's flagged and writes nothing
            // more).
            if !table.lock().unwrap().unfinished() {
                break;
            }
        }
        let complete = !table.lock().unwrap().unfinished();
        stop.store(true, Ordering::Relaxed);
        // A finished download doesn't wait for a stalled, replaced
        // connection to time out; that thread exits alone. Pause/Stop/errors
        // give the workers a moment, then leave a straggler stuck in a silent
        // read (it sees `stop` only when its 30-300 s read deadline passes).
        join_workers(
            handles,
            if complete {
                Duration::ZERO
            } else {
                WORKER_GRACE
            },
        );

        // Flush all bytes covered by the saved snapshot.
        let snap = table.lock().unwrap().snapshot();
        file.sync_data().map_err(io_err)?;
        save_sidecar_segments(item, &snap);
        let saved: u64 = snap
            .iter()
            .map(|s| s.pos.min(s.end.saturating_add(1)).saturating_sub(s.start))
            .sum();
        // Workers can write between the last periodic Progress and the
        // terminal state: publish the same offsets used for the next resume.
        self.ev(EngineEvent::Progress {
            id: item.id,
            downloaded: saved,
            speed: 0,
            status: "Downloading".into(),
            segs: snap,
        });

        if let Some(e) = failed.lock().unwrap().take() {
            return Err(e);
        }
        if ctl.cancel.load(Ordering::Relaxed) {
            return Err(RunErr::Stopped);
        }
        if paused.load(Ordering::Relaxed) {
            return Err(RunErr::Paused);
        }
        // Completeness runs LAST: pause/cancel/errors already returned, so
        // reaching here means a clean finish where every segment must be
        // satisfied. A worker that broke early leaves holes in the file.
        if saved < total {
            return Err(RunErr::Msg(format!(
                "Incomplete: {} bytes short of the reported length",
                total - saved
            )));
        }
        Ok(total)
    }

    /// FTP download: the same segment/sidecar machinery as HTTP, with
    /// `REST pos` + `RETR` standing in for Range requests. Workers are
    /// statically partitioned (the per-connection login handshake makes
    /// mid-stream splits unattractive); a dropped data socket reconnects
    /// and RESTs at its live position.
    fn run_ftp(
        &self,
        item: &DownloadItem,
        info: &ProbeInfo,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<u64, RunErr> {
        let t = crate::ftp::parse(&item.url).map_err(RunErr::Msg)?;
        let (user, pass) = crate::ftp::credentials(item, &t);

        // Single-stream path: unknown size, no REST support, or a file
        // too small to be worth slicing.
        let (total, segmented) = match info.total {
            Some(t) if info.resumable && t > SEGMENT_UNIT && opts.max_conn > 1 => (t, true),
            _ => (info.total.unwrap_or(0), false),
        };
        let file = create_part(item, info.total)?;

        let segs: Vec<Segment> = if segmented {
            load_sidecar(item, &info.final_url, total)
                .filter(|s| {
                    let mut expect = 0u64;
                    s.iter().all(|g| {
                        let ok = g.start == expect && g.start <= g.end && g.end < total;
                        expect = g.end + 1;
                        ok
                    }) && expect == total
                })
                .unwrap_or_else(|| plan_segments(total, opts.max_conn))
        } else {
            // Non-resumable servers can't honor REST: a paused part file
            // restarts from byte 0 or its tail gets duplicated.
            let resume_at = if info.resumable { item.downloaded } else { 0 };
            vec![Segment {
                start: resume_at,
                end: if total > 0 { total - 1 } else { u64::MAX },
                pos: resume_at,
                phase: seg_phase::CONNECT,
            }]
        };
        let done_prior: u64 = segs
            .iter()
            .map(|s| s.pos.saturating_sub(s.start))
            .sum::<u64>()
            .min(total.max(1));
        ctl.downloaded.store(done_prior, Ordering::Relaxed);

        let progress: Vec<Arc<AtomicU64>> = segs
            .iter()
            .map(|s| Arc::new(AtomicU64::new(s.pos)))
            .collect();
        let phases: Vec<Arc<AtomicU8>> = segs
            .iter()
            .map(|s| {
                Arc::new(AtomicU8::new(if s.done() {
                    seg_phase::DONE
                } else {
                    seg_phase::CONNECT
                }))
            })
            .collect();
        let mut segs_live = segs.clone();
        let stop = Arc::new(AtomicBool::new(false));
        let paused = Arc::new(AtomicBool::new(false));
        let failed: Arc<Mutex<Option<RunErr>>> = Arc::new(Mutex::new(None));
        let tries: Arc<AtomicU32> = Arc::new(AtomicU32::new(0));
        let unknown = info.total.is_none();

        let pending: Vec<usize> = segs
            .iter()
            .enumerate()
            .filter(|(_, s)| !s.done())
            .map(|(i, _)| i)
            .collect();
        let mut spawned = 0usize;
        let ramp_t0 = Instant::now();
        let mut handles: Vec<thread::JoinHandle<()>> = Vec::new();
        let spawn_one = |i: usize, seg: Segment, pctr: Arc<AtomicU64>, phase: Arc<AtomicU8>| {
            let (t2, u2, p2) = (t.clone(), user.clone(), pass.clone());
            let ctr = ctl.clone();
            let lim = self.limiter.clone();
            let fpath = item.part_path();
            let stop2 = stop.clone();
            let failed2 = failed.clone();
            let tries2 = tries.clone();
            let opts2 = opts.clone();
            thread::spawn(move || {
                if let Err(e) = ftp_segment_download(
                    t2,
                    u2,
                    p2,
                    i,
                    seg,
                    fpath,
                    pctr,
                    phase,
                    ctr,
                    lim,
                    stop2.clone(),
                    &opts2,
                    tries2,
                ) {
                    if !stop2.load(Ordering::Relaxed) {
                        let mut f = failed2.lock().unwrap();
                        if f.is_none() {
                            *f = Some(e);
                        }
                    }
                    stop2.store(true, Ordering::Relaxed);
                }
            })
        };
        while spawned < pending.len() && spawned < ramp_target(Duration::ZERO, opts.max_conn) {
            let i = pending[spawned];
            handles.push(spawn_one(
                i,
                segs_live[i].clone(),
                progress[i].clone(),
                phases[i].clone(),
            ));
            spawned += 1;
        }

        let mut meter = RateMeter::new();
        let mut speed: f64;
        let mut last_ckpt = Instant::now();
        let mut last_ckpt_done = done_prior;
        let mut last_emit = Instant::now() - PROGRESS_EVERY;
        loop {
            thread::sleep(if spawned < pending.len() {
                PUMP_FAST
            } else {
                Duration::from_millis(100)
            });
            if spawned < pending.len() && !stop.load(Ordering::Relaxed) {
                let mut running = handles.iter().filter(|h| !h.is_finished()).count();
                let cap = ramp_target(ramp_t0.elapsed(), opts.max_conn);
                while spawned < pending.len() && running < cap {
                    let i = pending[spawned];
                    handles.push(spawn_one(
                        i,
                        segs_live[i].clone(),
                        progress[i].clone(),
                        phases[i].clone(),
                    ));
                    spawned += 1;
                    running += 1;
                }
            }
            if ctl.pause.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
                paused.store(true, Ordering::Relaxed);
            }
            if ctl.cancel.load(Ordering::Relaxed) {
                stop.store(true, Ordering::Relaxed);
            }
            let (done, seg_snap) = {
                let snap: Vec<Segment> = segs_live
                    .iter()
                    .enumerate()
                    .map(|(i, s)| Segment {
                        start: s.start,
                        end: s.end,
                        pos: progress[i].load(Ordering::Relaxed),
                        phase: phases[i].load(Ordering::Relaxed),
                    })
                    .collect();
                (
                    snap.iter()
                        .map(|s| s.pos.saturating_sub(s.start))
                        .sum::<u64>(),
                    snap,
                )
            };
            speed = meter.note(done);
            let restarts = tries.load(Ordering::Relaxed);
            if last_emit.elapsed() >= PROGRESS_EVERY {
                self.ev(EngineEvent::Progress {
                    id: item.id,
                    downloaded: done,
                    speed: speed as u64,
                    status: if self.quota.exhausted() {
                        "Download limit reached — resumes when the window resets".to_string()
                    } else if restarts > 0 {
                        format!("Connection restarted because of timeout ({})", restarts)
                    } else {
                        "Downloading".to_string()
                    },
                    segs: seg_snap,
                });
                last_emit = Instant::now();
            }
            if last_ckpt.elapsed() >= Duration::from_secs(10) && done > last_ckpt_done {
                let _ = file.sync_data();
                for (i, s) in segs_live.iter_mut().enumerate() {
                    s.pos = progress[i].load(Ordering::Relaxed);
                }
                save_sidecar_segments(item, &segs_live);
                last_ckpt = Instant::now();
                last_ckpt_done = done;
            }
            if failed.lock().unwrap().is_some()
                || (paused.load(Ordering::Relaxed) || ctl.cancel.load(Ordering::Relaxed))
            {
                break;
            }
            if spawned >= pending.len() && handles.iter().all(|h| h.is_finished()) {
                break;
            }
        }
        join_workers(handles, WORKER_GRACE);
        let _ = file.sync_data();
        for (i, s) in segs_live.iter_mut().enumerate() {
            s.pos = progress[i].load(Ordering::Relaxed);
        }
        save_sidecar_segments(item, &segs_live);

        if let Some(e) = failed.lock().unwrap().take() {
            return Err(e);
        }
        if ctl.cancel.load(Ordering::Relaxed) {
            return Err(RunErr::Stopped);
        }
        if paused.load(Ordering::Relaxed) {
            return Err(RunErr::Paused);
        }
        if !unknown && segs_live.iter().any(|s| s.pos <= s.end) {
            return Err(RunErr::Msg(
                "Incomplete: server closed the stream early".into(),
            ));
        }
        Ok(if unknown {
            ctl.downloaded.load(Ordering::Relaxed)
        } else {
            total
        })
    }
}

// ----------------------------------------------------------------------

/// One FTP connection pair (control + PASV data) pulling `[pos..=end]`.
/// Each reconnect re-logs-in and re-RESTs at the live position; the data
/// socket is the only fragile half.
#[allow(clippy::too_many_arguments)]
fn ftp_segment_download(
    t: crate::ftp::FtpTarget,
    user: String,
    pass: String,
    idx: usize,
    seg: Segment,
    fpath: std::path::PathBuf,
    pctr: Arc<AtomicU64>,
    phase: Arc<AtomicU8>,
    ctl: Arc<TaskCtl>,
    lim: Arc<Limiter>,
    stop: Arc<AtomicBool>,
    opts: &EngOpts,
    tries_ctr: Arc<AtomicU32>,
) -> Result<(), RunErr> {
    let _pg = PhaseGuard(&phase);
    let mut pos = pctr.load(Ordering::Relaxed);
    let mut tries = 0u32;
    // Open-ended single stream (no SIZE): end is u64::MAX, so run until
    // the server closes the data socket.
    let open_ended = seg.end == u64::MAX;
    // Options -> Proxy / Socks: FTP proxy, HTTP gateway, SOCKS, PASV.
    let fo = net::ftp_opts(
        &opts.proxy,
        &format!("ftp://{}:{}{}", t.host, t.port, t.path),
    );
    while (open_ended || pos <= seg.end) && !stop.load(Ordering::Relaxed) {
        phase.store(seg_phase::CONNECT, Ordering::Relaxed);
        let (f, mut data) = match crate::ftp::open_stream(&t, &user, &pass, pos, &fo) {
            Ok(v) => v,
            Err(e) => {
                // Auth is always fatal (park for D279); transients retry.
                if matches!(e, RunErr::Auth(_) | RunErr::NoResume) || tries >= opts.retries {
                    return Err(e);
                }
                tries += 1;
                tries_ctr.fetch_add(1, Ordering::Relaxed);
                wait_sliced(retry_wait(tries, None), &ctl)?;
                continue;
            }
        };
        phase.store(seg_phase::RESP_OK, Ordering::Relaxed);
        let mut file = OpenOptions::new()
            .write(true)
            .open(&fpath)
            .map_err(|e| RunErr::Msg(e.to_string()))?;
        file.seek(SeekFrom::Start(pos))
            .map_err(|e| RunErr::Msg(e.to_string()))?;
        let mut buf = vec![0u8; CHUNK];
        loop {
            if stop.load(Ordering::Relaxed)
                || ctl.cancel.load(Ordering::Relaxed)
                || ctl.pause.load(Ordering::Relaxed)
            {
                pctr.store(pos, Ordering::Relaxed);
                return Ok(());
            }
            let remain = if open_ended {
                CHUNK
            } else {
                (seg.end + 1 - pos).min(CHUNK as u64) as usize
            };
            if remain == 0 {
                break;
            }
            opts.quota.wait(|| check_ctl(&ctl))?;
            match lim.read_paced(&mut data, &mut buf[..remain], &ctl) {
                Ok(0) => break, // server closed the data socket
                Ok(n) => {
                    phase.store(seg_phase::RECEIVING, Ordering::Relaxed);
                    opts.quota.record(n as u64);
                    file.write_all(&buf[..n])
                        .map_err(|e| RunErr::Msg(e.to_string()))?;
                    pos += n as u64;
                    pctr.store(pos, Ordering::Relaxed);
                    ctl.downloaded.fetch_add(n as u64, Ordering::Relaxed);
                }
                Err(e) => {
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    if tries >= opts.retries {
                        return Err(RunErr::Msg(format!("Segment {} failed: {}", idx + 1, e)));
                    }
                    tries += 1;
                    tries_ctr.fetch_add(1, Ordering::Relaxed);
                    wait_sliced(retry_wait(tries, None), &ctl)?;
                    break; // reconnect + REST pos
                }
            }
        }
        drop(data);
        if let Some(mut f) = f {
            let _ = f.finish_transfer();
            f.quit();
        }
        // Socket closed at end-of-range is done; open-ended streams always
        // end here. Bytes still owed: reconnect and REST at pos.
        if open_ended || pos > seg.end {
            break;
        }
        tries += 1;
        tries_ctr.fetch_add(1, Ordering::Relaxed);
        if tries > opts.retries {
            return Err(RunErr::Msg(format!(
                "Segment {} stalled: server closed early",
                idx + 1
            )));
        }
        wait_sliced(retry_wait(tries, None), &ctl)?;
    }
    pctr.store(
        if open_ended {
            pos
        } else {
            pos.min(seg.end + 1)
        },
        Ordering::Relaxed,
    );
    phase.store(
        if stop.load(Ordering::Relaxed) {
            seg_phase::CLOSED
        } else {
            seg_phase::DONE
        },
        Ordering::Relaxed,
    );
    Ok(())
}

// ----------------------------------------------------------------------

pub struct ProbeInfo {
    pub final_url: String,
    pub filename: String,
    pub content_type: Option<String>,
    pub total: Option<u64>,
    pub resumable: bool,
    pub etag: Option<String>,
    pub last_modified: Option<String>,
    /// HLS playlist: takes the `run_hls` path, never segment/single.
    pub hls: bool,
    /// MPEG-DASH manifest: takes the native `run_dash` path.
    pub dash: bool,
    /// The probe's own response, carried into the fetch when a captured
    /// one-time POST answered directly at item.url: the POST token is
    /// already spent, so the body must stream from THIS response rather
    /// than re-POSTing and executing the token a second time.
    #[doc(hidden)]
    pub pre: Option<ureq::Response>,
    /// `name=value` pairs from the probe's Set-Cookie headers (joined with
    /// "; "), for the host of `final_url`.
    pub set_cookie: Option<String>,
    /// The Digest session the probe had to answer, if any.
    pub digest: Option<Arc<crate::digest::DigestAuth>>,
    /// The NTLM/Negotiate session the probe had to answer, if any.
    pub ntlm: Option<Arc<crate::ntlm::NtlmAuth>>,
}

/// Whether the bytes were produced by concatenating media stream pieces.
/// A plain googlevideo object is false even though the transfer itself is
/// sliced into authorized range windows: those ranges still describe one
/// immutable file and must finish byte-for-byte intact.
fn stream_assembled(info: &ProbeInfo) -> bool {
    info.hls || info.dash
}

struct PairOutput {
    extension: &'static str,
    path: tempfile::TempPath,
    bytes: u64,
}

pub enum RunErr {
    Stopped,
    Paused,
    /// A Range request got a non-206 response: the server ignored it and
    /// sent the whole file again. Restart unsegmented.
    NoResume,
    /// Credentials needed (401 Basic or proxy 407). Not a failure: the
    /// item parks in `AUTH_STATUS` and the UI opens D279.
    Auth(AuthReq),
    /// A resume found the server unable to continue the data on disk
    /// (`changed` = its validators differ): ask before restarting.
    Restart {
        changed: bool,
    },
    Msg(String),
}

impl From<ureq::Error> for RunErr {
    fn from(e: ureq::Error) -> Self {
        if let Some(m) = dead_link(&e) {
            return RunErr::Msg(m.into());
        }
        RunErr::Msg(e.to_string())
    }
}

impl From<String> for RunErr {
    fn from(e: String) -> Self {
        RunErr::Msg(e)
    }
}

fn io_err(e: std::io::Error) -> RunErr {
    RunErr::Msg(match crate::platform::sys::file_path_hint(&e) {
        Some(hint) => format!("{hint} ({e})"),
        None => format!("Disk error: {}", e),
    })
}

fn check_ctl(ctl: &Arc<TaskCtl>) -> Result<(), RunErr> {
    if ctl.pause.load(Ordering::Relaxed) {
        return Err(RunErr::Paused);
    }
    if ctl.cancel.load(Ordering::Relaxed) {
        return Err(RunErr::Stopped);
    }
    Ok(())
}

/// Render a RunErr for the status column (probe errors only ever carry
/// Msg/Auth; the auth arm is handled before this is reached). `pub` for
/// wdm-ui's D130 ZIP-preview error row.
///
pub fn run_err_text(e: &RunErr) -> String {
    match e {
        RunErr::Msg(m) => m.clone(),
        RunErr::Auth(_) => AUTH_STATUS.into(),
        RunErr::Stopped => "Stopped".into(),
        RunErr::Paused => "Paused".into(),
        RunErr::NoResume | RunErr::Restart { changed: false } => RESTART_STATUS.into(),
        RunErr::Restart { changed: true } => CHANGED_STATUS.into(),
    }
}

/// The server's validators no longer describe the bytes on disk: an ETag
/// that differs, or a Last-Modified that differs unless "ignore
/// modification time changes" is on. A missing side proves nothing.
fn validators_differ(
    old: (Option<&str>, Option<&str>),
    new: (Option<&str>, Option<&str>),
    ignore_time: bool,
) -> bool {
    // A weak ETag ("W/...") names the same file as its strong form here.
    let norm = |v: &str| v.trim().trim_start_matches("W/").to_string();
    let differ = |a: Option<&str>, b: Option<&str>| matches!((a, b), (Some(a), Some(b)) if norm(a) != norm(b));
    differ(old.0, new.0) || (!ignore_time && differ(old.1, new.1))
}

/// The single agent constructor for every engine HTTP path: the caller's
/// timeouts and redirect policy plus live proxy resolution. `patient` =
/// the post-retry 300 s read deadline.
fn agent_for(opts: &EngOpts, url: &str, patient: bool) -> ureq::Agent {
    agent_via(&opts.proxy, url, patient, opts.ntlm.as_ref())
}

fn agent_via(
    proxy: &net::SharedProxy,
    url: &str,
    patient: bool,
    ntlm: Option<&Arc<crate::ntlm::NtlmAuth>>,
) -> ureq::Agent {
    let mut b = ureq::AgentBuilder::new()
        .timeout_connect(CONNECT_TIMEOUT)
        .timeout_read(if patient {
            READ_TIMEOUT_PATIENT
        } else {
            READ_TIMEOUT
        })
        // Never forward Authorization/Cookie across a cross-host redirect:
        // a signed CDN bounce must not leak site creds.
        .redirect_auth_headers(ureq::RedirectAuthHeaders::SameHost)
        // Redirects are followed by hand in `call_follow`: ureq's internal
        // follower retains our manually set headers (including
        // Proxy-Authorization, which would ride inside a TLS tunnel to a
        // redirect target) and would silently downgrade https to http.
        // Hop-by-hop requests re-scope every header.
        .redirects(0);
    if let Some(n) = ntlm {
        b = b.middleware(crate::ntlm::NtlmMiddleware(n.clone()));
    }
    net::agent(proxy, url, b)
}

/// `SharedProxy` for the proxy the browser used for this item, once the
/// download switched to the browser's route. `None` -> callers use
/// `opts.proxy`.
fn item_shared_proxy(opts: &EngOpts, item: &DownloadItem) -> Option<net::SharedProxy> {
    if !opts.browser_route {
        return None;
    }
    let spec = item.browser_proxy.as_deref()?.trim();
    let (scheme, ep) = net::parse_endpoint(spec, 8080)?;
    let mut cfg = crate::model::ProxyCfg {
        mode: crate::model::ProxyMode::Manual,
        ..Default::default()
    };
    match scheme.as_deref() {
        Some("socks4" | "socks4a") => {
            cfg.socks4_proxy_dns = scheme.as_deref() == Some("socks4a");
            cfg.socks = Some(crate::model::SocksCfg { ep, version: 4 });
        }
        Some("socks5" | "socks5h" | "socks") => {
            cfg.socks = Some(crate::model::SocksCfg { ep, version: 5 })
        }
        _ => cfg.main = ep,
    }
    Some(net::shared_proxy(&cfg))
}

fn agent_for_item(opts: &EngOpts, item: &DownloadItem, url: &str, patient: bool) -> ureq::Agent {
    match item_shared_proxy(opts, item) {
        Some(sp) => agent_via(&sp, url, patient, opts.ntlm.as_ref()),
        None => agent_for(opts, url, patient),
    }
}

/// `Proxy-Authorization` header for one request URL: the item's browser
/// proxy when it has one, else the app's live snapshot.
fn proxy_auth_for(opts: &EngOpts, item: &DownloadItem, url: &str) -> Option<String> {
    match item_shared_proxy(opts, item) {
        Some(sp) => net::proxy_auth_header(&sp, url),
        None => net::proxy_auth_header(&opts.proxy, url),
    }
}

/// The form POST payload for the first request, if the item came from a
/// browser form submission (extension capture).
fn item_post(item: &DownloadItem) -> Option<(&str, &str)> {
    let body = item.post_body.as_deref().filter(|b| !b.is_empty())?;
    let ctype = match item.post_type.as_deref() {
        Some("raw") => "application/octet-stream",
        // The request's own Content-Type (multipart boundary included);
        // `b64:` = the body travels base64-encoded.
        Some(t) if t.contains('/') => t,
        _ => "application/x-www-form-urlencoded",
    };
    Some((body, ctype))
}

/// `If-Range` validator for a resume. `ignore_time_changes` skips only the
/// Last-Modified leg: an ETag can't change on a mere mtime bump, so keeping
/// it guards real content changes for free.
fn if_range_value(item: &DownloadItem, opts: &EngOpts) -> Option<String> {
    // A weak ETag ("W/...") may not be used in If-Range (RFC 9110): a strict
    // server answers 200 and the resume looks refused. The date stands in.
    if let Some(v) = item
        .etag
        .as_ref()
        .filter(|v| !v.is_empty() && !v.trim_start().starts_with("W/"))
    {
        return Some(v.clone());
    }
    if opts.ignore_time_changes {
        None
    } else {
        item.last_modified.clone()
    }
}

/// A 401 offering Digest (or NTLM/Negotiate), credentials at hand and no
/// such session yet: probe again answering the challenge. The session
/// rides out on `ProbeInfo` so every later request of the download reuses
/// it.
fn probe_with_digest(
    e: &ureq::Error,
    item: &DownloadItem,
    opts: &EngOpts,
) -> Option<Result<ProbeInfo, RunErr>> {
    let ureq::Error::Status(401, resp) = e else {
        return None;
    };
    let offers = resp.all("WWW-Authenticate");
    if crate::digest::parse_challenge(offers.clone()).is_none() {
        let scheme = crate::ntlm::offered(&offers)?;
        if opts.ntlm.is_some() {
            return None; // answered and still refused: ask the user
        }
        let (user, pass) = digest_creds(item)?;
        let mut o = opts.clone();
        o.ntlm = Some(crate::ntlm::NtlmAuth::new(
            util::host_of(resp.get_url()),
            scheme,
            &user,
            &pass,
        ));
        return Some(probe(item, &o));
    }
    if opts.digest.is_some() {
        return None;
    }
    let chal = crate::digest::parse_challenge(offers)?;
    let (user, pass) = digest_creds(item)?;
    let mut o = opts.clone();
    o.digest = Some(Arc::new(crate::digest::DigestAuth::new(
        util::host_of(resp.get_url()),
        user,
        pass,
        chal,
    )));
    Some(probe(item, &o))
}

/// The item came from the browser with a proxy of its own that differs from
/// the app's route, and the option allows falling back to it.
fn browser_fallback(item: &DownloadItem, opts: &EngOpts) -> bool {
    if opts.browser_route
        || item
            .browser_proxy
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
    {
        return false;
    }
    let allowed = opts
        .proxy
        .read()
        .map(|s| s.cfg.browser_proxy)
        .unwrap_or(true);
    allowed
        && item_shared_proxy(
            &EngOpts {
                browser_route: true,
                ..opts.clone()
            },
            item,
        )
        .is_some()
}

/// The proxy serving `url` for this item: its browser route when in force,
/// else the app's.
fn item_proxy(opts: &EngOpts, item: &DownloadItem, url: &str) -> Option<net::ProxySpec> {
    match item_shared_proxy(opts, item) {
        Some(sp) => net::resolve(&sp, url),
        None => net::resolve(&opts.proxy, url),
    }
}

/// What a refusing proxy offered: the 407's headers, or, for an https
/// CONNECT (reported by ureq without them), asked of the proxy directly.
fn proxy_offers(e: &ureq::Error, proxy: &net::ProxySpec, url: &str) -> Option<Vec<String>> {
    match e {
        ureq::Error::Status(407, resp) => Some(
            resp.all("Proxy-Authenticate")
                .into_iter()
                .map(String::from)
                .collect(),
        ),
        _ if e.kind() == ureq::ErrorKind::ProxyUnauthorized => {
            let u = url::Url::parse(url).ok()?;
            let target = format!("{}:{}", u.host_str()?, u.port_or_known_default()?);
            Some(crate::authrelay::fetch_offers(&proxy.ep, &target))
        }
        _ => None,
    }
}

/// A proxy 407 that turns out to want NTLM, Negotiate or Digest (first time
/// seen) while a proxy login is at hand: probe again, now through the
/// authenticating relay.
fn probe_via_relay(
    e: &ureq::Error,
    item: &DownloadItem,
    opts: &EngOpts,
) -> Option<Result<ProbeInfo, RunErr>> {
    let proxy = item_proxy(opts, item, &item.url)?;
    if proxy.proto != net::ProxyProto::Http
        || crate::authrelay::scheme_for(&proxy.ep.host, proxy.ep.port).is_some()
    {
        return None;
    }
    let offers = proxy_offers(e, &proxy, &item.url)?;
    let refs: Vec<&str> = offers.iter().map(String::as_str).collect();
    crate::authrelay::note_offers(&proxy.ep.host, proxy.ep.port, &refs)?;
    if proxy.ep.user.is_empty() {
        return None; // the 407 prompt asks for the login
    }
    Some(probe(item, opts))
}

/// Credentials for a Digest answer: the item's stored site login, else the
/// URL's own `user:pass@` part.
fn digest_creds(item: &DownloadItem) -> Option<(String, String)> {
    if let Some(l) = &item.login {
        return Some(l.clone());
    }
    let u = url::Url::parse(&item.url).ok()?;
    if u.username().is_empty() {
        return None;
    }
    let dec = |s: &str| util::percent_decode(s).unwrap_or_else(|| s.to_string());
    Some((dec(u.username()), dec(u.password().unwrap_or(""))))
}

/// Map a failed request to the interactive-auth outcome when one applies:
/// 401/407 with a `Basic` challenge, or a 401 `Digest` one, -> `RunErr::Auth`;
/// a challenge naming only schemes we don't speak -> a precise Msg instead
/// of a bare status code. Anything else -> None (normal error handling).
fn auth_challenge(e: &ureq::Error, url: &str, opts: &EngOpts) -> Option<RunErr> {
    match e {
        ureq::Error::Status(401, resp) => Some(match basic_realm(resp.all("WWW-Authenticate")) {
            Ok(realm) => RunErr::Auth(AuthReq {
                host: util::host_of(url),
                realm,
                proxy: false,
            }),
            Err(scheme) => match crate::digest::parse_challenge(resp.all("WWW-Authenticate")) {
                // Digest needs the user's login, or it was refused.
                Some(c) => RunErr::Auth(AuthReq {
                    host: util::host_of(url),
                    realm: c.realm,
                    proxy: false,
                }),
                // NTLM/Negotiate (Windows servers) likewise, with no realm.
                None if crate::ntlm::offered(&resp.all("WWW-Authenticate")).is_some() => {
                    RunErr::Auth(AuthReq {
                        host: util::host_of(url),
                        realm: String::new(),
                        proxy: false,
                    })
                }
                None if scheme.eq_ignore_ascii_case("Bearer") => RunErr::Msg(
                    "The server requires a Bearer token. Refresh the download from your signed-in browser.".into()
                ),
                None => RunErr::Msg(format!(
                    "the server requires {} authentication — not supported",
                    scheme
                )),
            },
        }),
        ureq::Error::Status(407, resp) => Some(match basic_realm(resp.all("Proxy-Authenticate")) {
            Ok(realm) => RunErr::Auth(AuthReq {
                host: proxy_host(opts, url),
                realm,
                proxy: true,
            }),
            // NTLM / Negotiate / Digest: the relay answers once a login is
            // known, so ask for it.
            Err(_)
                if crate::ntlm::offered(&resp.all("Proxy-Authenticate")).is_some()
                    || crate::digest::parse_challenge(resp.all("Proxy-Authenticate")).is_some() =>
            {
                RunErr::Auth(AuthReq {
                    host: proxy_host(opts, url),
                    realm: crate::digest::parse_challenge(resp.all("Proxy-Authenticate"))
                        .map(|c| c.realm)
                        .unwrap_or_default(),
                    proxy: true,
                })
            }
            Err(scheme) => RunErr::Msg(format!(
                "the proxy requires {} authentication — not supported",
                scheme
            )),
        }),
        // https over a CONNECT proxy: the 407 arrives inside the tunnel
        // setup, surfaced by ureq as ProxyUnauthorized with no headers.
        _ if e.kind() == ureq::ErrorKind::ProxyUnauthorized => Some(RunErr::Auth(AuthReq {
            host: proxy_host(opts, url),
            realm: String::new(),
            proxy: true,
        })),
        _ => None,
    }
}

/// The proxy serving `url` under the live snapshot, labelling the 407
/// prompt ("Realm:" falls back to this host).
fn proxy_host(opts: &EngOpts, url: &str) -> String {
    net::resolve(&opts.proxy, url)
        .map(|p| p.ep.host)
        .unwrap_or_default()
}

/// Scan `WWW-Authenticate`/`Proxy-Authenticate` values for a `Basic`
/// challenge (any case or spacing, possibly among several). Ok(realm) when
/// one is offered, Err(first scheme name) otherwise for the "not
/// supported" status line.
fn basic_realm(values: Vec<&str>) -> Result<String, String> {
    let mut first_scheme: Option<String> = None;
    for v in values {
        for part in v.split(',') {
            let p = part.trim();
            if p.is_empty() {
                continue;
            }
            let scheme = p.split_whitespace().next().unwrap_or(p);
            // A param fragment of a previous challenge (`realm="x"` split
            // at a comma inside the quotes) has '=' in token 1: not a scheme
            // name, so skip it as a candidate but still let a Basic marker
            // in it count.
            let looks_scheme = !scheme.contains('=');
            if looks_scheme && first_scheme.is_none() {
                first_scheme = Some(scheme.to_string());
            }
            if scheme.eq_ignore_ascii_case("basic") || p.to_ascii_lowercase().starts_with("basic ")
            {
                return Ok(realm_of(p));
            }
        }
    }
    Err(first_scheme.unwrap_or_else(|| "unknown".into()))
}

/// The `realm` value (quoted or token) from one challenge; empty when absent.
fn realm_of(challenge: &str) -> String {
    let c = challenge.to_ascii_lowercase();
    let Some(i) = c.find("realm") else {
        return String::new();
    };
    let rest = challenge[i + 5..].trim_start();
    let Some(rest) = rest.strip_prefix('=') else {
        return String::new();
    };
    let rest = rest.trim_start();
    if let Some(r) = rest.strip_prefix('"') {
        r.split('"').next().unwrap_or("").to_string()
    } else {
        rest.split(|c: char| c == ',' || c.is_whitespace())
            .next()
            .unwrap_or("")
            .to_string()
    }
}

fn basic_auth(u: &str, p: &str) -> String {
    let b64 = base64_encode(format!("{}:{}", u, p).as_bytes());
    format!("Basic {}", b64)
}

pub fn base64_encode(b: &[u8]) -> String {
    const T: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for c in b.chunks(3) {
        let n = c.iter().fold(0u32, |a, &x| (a << 8) | x as u32) << (8 * (3 - c.len()));
        for i in 0..4 {
            if i <= c.len() {
                s.push(T[((n >> (18 - 6 * i)) & 63) as usize] as char);
            } else {
                s.push('=');
            }
        }
    }
    s
}

/// HTTP deflate, a zlib stream. Requires its checksum and end marker
/// before reporting EOF, including for chunked bodies with no
/// Content-Length.
struct DeflateBody<R> {
    input: std::io::BufReader<R>,
    decoder: flate2::Decompress,
    finished: bool,
}

impl<R: Read> DeflateBody<R> {
    fn new(input: R) -> Self {
        Self {
            input: std::io::BufReader::new(input),
            decoder: flate2::Decompress::new(true),
            finished: false,
        }
    }
}

impl<R: Read> Read for DeflateBody<R> {
    fn read(&mut self, out: &mut [u8]) -> std::io::Result<usize> {
        use std::io::{BufRead, Error, ErrorKind};
        while !self.finished && !out.is_empty() {
            let input = self.input.fill_buf()?;
            let before_in = self.decoder.total_in();
            let before_out = self.decoder.total_out();
            let status = self
                .decoder
                .decompress(input, out, flate2::FlushDecompress::None)
                .map_err(|e| Error::new(ErrorKind::InvalidData, e))?;
            let consumed = (self.decoder.total_in() - before_in) as usize;
            let produced = (self.decoder.total_out() - before_out) as usize;
            self.input.consume(consumed);
            self.finished = status == flate2::Status::StreamEnd;
            if produced != 0 {
                return Ok(produced);
            }
            if !self.finished && consumed == 0 {
                return Err(Error::new(
                    ErrorKind::UnexpectedEof,
                    "Incomplete HTTP deflate stream",
                ));
            }
        }
        Ok(0)
    }
}

/// Probe a URL: final location, filename, size, range support.
pub fn probe(item: &DownloadItem, opts: &EngOpts) -> Result<ProbeInfo, RunErr> {
    // FTP never reaches ureq: its probe is a control-channel login plus
    // SIZE/MDTM/REST sequence (src/ftp.rs).
    if item.url.starts_with("ftp://") {
        return crate::ftp::probe(item, &net::ftp_opts(&opts.proxy, &item.url));
    }
    let mut fname = util::filename_from_url(&item.url);
    let final_url;
    let mut total = None;
    let mut resumable = false;
    // Both match arms assign these before any read.
    let mut etag: Option<String>;
    let mut last_modified: Option<String>;
    let mut hls = is_hls(&item.url, "");
    let mut dash = is_dash(&item.url, "");
    // A Content-Disposition name is the server's word on the file name;
    // only a URL-derived name may take its extension from the type.
    let mut cd_named = false;
    let ctype: Option<String>;
    let encoded;

    // A ranged GET answers both questions at once: 206 carries
    // Content-Range (support + total), 200 carries Content-Length (size but
    // no ranges). The agent is rebuilt per target so the proxy decision
    // tracks the URL actually fetched (a redirect can land elsewhere).
    let ranged_probe = |url: &str, jar: &[String]| -> Result<ureq::Response, CallErr> {
        // Cookies already received ride along: a server that set them
        // expects them on the very next request.
        let mut o = opts.clone();
        if !jar.is_empty() {
            o.resp_cookies = Some((util::host_of(url), jar.join("; ")));
        }
        call_follow(url, None, |u, _| {
            let mut req = agent_for_item(&o, item, u, false)
                .get(u)
                .set("Range", "bytes=0-0");
            if dailymotion_director(u) {
                req = req.timeout(DAILYMOTION_DIRECTOR_TIMEOUT);
            }
            item_headers(req, item, u, &o)
        })
    };

    let mut pre = None;
    let mut jar: Vec<String> = Vec::new();
    net::trace(|| format!("probe {}", item.url));
    // The first request is a GET from byte 0. Its
    // headers answer what a HEAD would (size, ranges, name, type) and its
    // body becomes the first connection's data, so there is no HEAD round
    // trip and servers that never answer HEAD cost nothing. A form POST
    // keeps its own request.
    let post = item_post(item);
    let mut via_head = false;
    let conditional = item.sync_file.as_ref().and_then(|file| {
        let target = file.validator_url.as_deref()?;
        (post.is_none()
            && !hls
            && !dash
            && (file.etag.is_some() || file.last_modified.is_some())
            && item
                .save_path()
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() == file.bytes))
        .then_some((file, target))
    });
    // A fresh probe streams the file into the first worker. A resumed
    // transfer already has that prefix, so only ask for metadata at a gap.
    let resume_at = saved_http_checkpoint(item).and_then(|segments| {
        if !segments.iter().any(|s| s.pos > s.start) {
            return None;
        }
        Some(segments.iter().find(|s| !s.done()).map_or(0, |s| s.pos))
    });
    // googlevideo refuses open-ended ranges even inside a valid signed
    // window. Its metadata probe needs only Content-Range, and the fallback
    // probe already asks for byte zero; skip the guaranteed failed request.
    let range = resume_at.map_or_else(
        || {
            if yt_chunk(&item.url).is_some() {
                "bytes=0-0".to_owned()
            } else {
                "bytes=0-".to_owned()
            }
        },
        |pos| format!("bytes={pos}-{pos}"),
    );
    let mut head = call_follow(&item.url, post, |u, wants_post| {
        let mut req = if wants_post {
            agent_for_item(opts, item, u, false).post(u)
        } else {
            agent_for_item(opts, item, u, false)
                .get(u)
                .set("Range", &range)
        };
        if post.is_none() && dailymotion_director(u) {
            req = req.timeout(DAILYMOTION_DIRECTOR_TIMEOUT);
        }
        let mut req = item_headers(req, item, u, opts);
        if let Some((file, _)) = conditional.filter(|(_, target)| u == *target) {
            if let Some(etag) = &file.etag {
                req = req.set("If-None-Match", etag);
            } else if let Some(date) = &file.last_modified {
                req = req.set("If-Modified-Since", date);
            }
        }
        req
    });
    // An empty file satisfies no range (416): ask the plain question.
    if post.is_none() && matches!(head, Err(CallErr::Http(ureq::Error::Status(416, _)))) {
        via_head = true;
        head = call_follow(&item.url, None, |u, _| {
            item_headers(agent_for_item(opts, item, u, false).head(u), item, u, opts)
        });
    }
    net::trace(|| match &head {
        Ok(r) => format!("probe answer {}", r.status()),
        Err(CallErr::Http(e)) => format!("probe failed: {e}"),
        Err(CallErr::Refused(m)) => format!("probe refused: {m}"),
    });
    if matches!(&head, Err(CallErr::Http(ureq::Error::Status(403, _)))) {
        trace_forbidden(
            item,
            "probe",
            resume_at.unwrap_or(0),
            (!via_head && post.is_none()).then_some(range.as_str()),
        );
    }
    match head {
        Ok(resp) => {
            if resp.status() == 304 {
                let Some((file, validator_url)) = conditional.filter(|(file, target)| {
                    resp.get_url() == *target
                        && item
                            .save_path()
                            .metadata()
                            .is_ok_and(|m| m.is_file() && m.len() == file.bytes)
                }) else {
                    return Err(RunErr::Msg(
                        "Server returned no file for this download".into(),
                    ));
                };
                return Ok(ProbeInfo {
                    final_url: validator_url.into(),
                    filename: item.filename.clone(),
                    content_type: None,
                    total: Some(file.bytes),
                    resumable: item.resumable,
                    etag: file.etag.clone(),
                    last_modified: file.last_modified.clone(),
                    hls: false,
                    dash: false,
                    pre: None,
                    set_cookie: None,
                    digest: opts.digest.clone(),
                    ntlm: opts.ntlm.clone(),
                });
            }
            encoded = http_body::encoded(&resp)?;
            final_url = resp.get_url().to_string();
            merge_set_cookies(&mut jar, &resp);
            hls = hls || is_hls(&final_url, resp.header("Content-Type").unwrap_or(""));
            dash = dash || is_dash(&final_url, resp.header("Content-Type").unwrap_or(""));
            if let Some(cd) = resp.header("Content-Disposition") {
                if let Some(f) = util::filename_from_cd(cd) {
                    fname = f;
                    cd_named = true;
                }
            }
            ctype = resp.header("Content-Type").map(|v| v.to_string());
            // A 206 to `bytes=0-` names the size in Content-Range (its
            // Content-Length is the part sent, which a server may cap);
            // a 200 sends the whole file.
            let ranged = resp.status() == 206;
            total = if ranged {
                resp.header("Content-Range")
                    .and_then(|cr| cr.rsplit('/').next())
                    .and_then(|v| v.parse().ok())
            } else {
                resp.header("Content-Length").and_then(|v| v.parse().ok())
            };
            etag = resp.header("ETag").map(|v| v.to_string());
            last_modified = resp.header("Last-Modified").map(|v| v.to_string());
            let single = http_body::single_only(&resp)
                || (resp.status() == 200
                    && !resp.has("Content-Length")
                    && !resp.has("Transfer-Encoding")
                    && !via_head);
            resumable = !single
                && (ranged
                    || resp
                        .header("Accept-Ranges")
                        .map(|v| v.eq_ignore_ascii_case("bytes"))
                        .unwrap_or(false));
            // No 206 and no Accept-Ranges: some servers still honor ranges.
            // Only a real 206 is proof.
            if !encoded
                && !resumable
                && !single
                && post.is_none()
                && !hls
                && !dash
                && !has_manifest_selection(item)
            {
                if let Ok(r2) = ranged_probe(&final_url, &jar) {
                    merge_set_cookies(&mut jar, &r2);
                    if r2.status() == 206
                        && !http_body::encoded(&r2)?
                        && !http_body::single_only(&r2)
                    {
                        resumable = true;
                        if total.is_none() {
                            total = r2
                                .header("Content-Range")
                                .and_then(|cr| cr.rsplit('/').next().and_then(|v| v.parse().ok()));
                        }
                        if etag.is_none() {
                            etag = r2.header("ETag").map(|v| v.to_string());
                        }
                        if last_modified.is_none() {
                            last_modified = r2.header("Last-Modified").map(|v| v.to_string());
                        }
                    }
                }
            }
            // A captured form POST spent its one-time token in THIS request:
            // when it answered directly (no redirect to a plain GET target),
            // keep the response and let the fetch stream its body instead of
            // POSTing twice. The probe GET's body is the file from byte 0
            // too, so the first connection streams it instead of asking again.
            let tiny_metadata = range == "bytes=0-0" && resp.status() == 206;
            let keep = if post.is_some() {
                final_url == item.url
            } else {
                !via_head && !(ranged && resume_at.is_some()) && !tiny_metadata
            };
            if keep && (200..300).contains(&resp.status()) && !((encoded || single) && ranged) {
                pre = Some(resp);
            }
        }
        Err(CallErr::Http(he)) => {
            // A Digest challenge with credentials at hand: probe again,
            // answering it.
            if let Some(r) = probe_with_digest(&he, item, opts) {
                return r;
            }
            // A proxy wanting NTLM/Negotiate/Digest: probe again through the
            // authenticating relay.
            if let Some(r) = probe_via_relay(&he, item, opts) {
                return r;
            }
            // An auth failure on the HEAD still needs the prompt: the ranged
            // GET would just 401/407 again with the same headers.
            if let Some(ae) = auth_challenge(&he, &item.url, opts) {
                return Err(ae);
            }
            // The first answer failed, so the ranged GET has to answer
            // everything; a dead link stays a dead link, not a generic
            // "Cannot connect". Its connection closes first (drop), or a
            // server limiting connections would count it against the retry.
            // Dailymotion's director randomly wedges individual reads even
            // when the signed playlist is valid; match yt-dlp's three-try
            // shape, but with short timeouts so a dead read doesn't cost 30s.
            let retry_director = dailymotion_director(&item.url);
            let mut probe_answer = ranged_probe(&item.url, &jar);
            if retry_director {
                for _ in 1..3 {
                    if probe_answer.is_ok() {
                        break;
                    }
                    probe_answer = ranged_probe(&item.url, &jar);
                }
            }
            let resp = match probe_answer {
                Ok(r) => r,
                Err(e) => {
                    // A windowed googlevideo URL may 403 even bytes=0-0 on a
                    // stale mint: re-mint at the resume position and probe
                    // that instead.
                    let resume_pos = resume_at.unwrap_or(item.downloaded);
                    let start = yt_window_start(&item.url, resume_pos);
                    let retry = yt_remint_with_start(item, &item.url, resume_pos, opts, start)
                        .and_then(|u| ranged_probe(&u, &jar).ok())
                        // A signed address that expired: the one the browser
                        // started from redirects to a fresh one.
                        .or_else(|| {
                            item.orig_url
                                .as_deref()
                                .filter(|o| *o != item.url)
                                .and_then(|o| ranged_probe(o, &jar).ok())
                        });
                    match retry {
                        Some(r) => r,
                        None => {
                            if let CallErr::Http(ref he2) = e {
                                if let Some(r) = probe_with_digest(he2, item, opts) {
                                    return r;
                                }
                                if let Some(r) = probe_via_relay(he2, item, opts) {
                                    return r;
                                }
                            }
                            return Err(match e {
                                CallErr::Http(ureq::Error::Status(429 | 503, _)) => {
                                    RunErr::Msg(BUSY_STATUS.to_string())
                                }
                                CallErr::Http(e) => auth_challenge(&e, &item.url, opts)
                                    .unwrap_or_else(|| {
                                        RunErr::Msg(
                                            dead_link(&e).unwrap_or("Cannot connect").to_string(),
                                        )
                                    }),
                                CallErr::Refused(m) => RunErr::Msg(m),
                            });
                        }
                    }
                }
            };
            encoded = http_body::encoded(&resp)?;
            final_url = resp.get_url().to_string();
            merge_set_cookies(&mut jar, &resp);
            hls = hls || is_hls(&final_url, resp.header("Content-Type").unwrap_or(""));
            dash = dash || is_dash(&final_url, resp.header("Content-Type").unwrap_or(""));
            if let Some(cd) = resp.header("Content-Disposition") {
                if let Some(f) = util::filename_from_cd(cd) {
                    fname = f;
                    cd_named = true;
                }
            }
            ctype = resp.header("Content-Type").map(|v| v.to_string());
            if resp.status() == 206 {
                resumable = !http_body::single_only(&resp);
                if let Some(cr) = resp.header("Content-Range") {
                    if let Some(t) = cr.rsplit('/').next().and_then(|v| v.parse::<u64>().ok()) {
                        total = Some(t);
                    }
                }
            }
            // On a 206 Content-Length is the range's length: with an
            // unknown total (`bytes 0-0/*`) the size stays unknown and the
            // single stream resumes with open-ended ranges.
            if total.is_none() && resp.status() != 206 {
                total = resp.header("Content-Length").and_then(|v| v.parse().ok());
            }
            etag = resp.header("ETag").map(|v| v.to_string());
            last_modified = resp.header("Last-Modified").map(|v| v.to_string());
        }
        Err(CallErr::Refused(m)) => return Err(RunErr::Msg(m)),
    }

    if encoded {
        total = None;
        resumable = false;
    }

    // The part is preallocated and may have holes: a changed length or lost
    // range support cannot safely fall back to resuming it at EOF.
    if resume_at.is_some() && (!resumable || total != item.total) {
        return Err(RunErr::Restart {
            changed: total.is_some() && total != item.total,
        });
    }

    if !cd_named && !hls && !dash {
        if let Some(ct) = &ctype {
            fname = util::name_for_content_type(&fname, ct);
        }
    }

    net::trace(|| format!("probe done: total={total:?} resumable={resumable} final={final_url}"));
    Ok(ProbeInfo {
        final_url,
        // The playlist name isn't the deliverable, the muxed stream is
        // (.mp4, remuxed natively): rename here so the Info event and the
        // app's record both carry the real output name.
        filename: if hls {
            hls_filename(&fname)
        } else if dash {
            hls_out_name(&fname, true)
        } else {
            fname
        },
        content_type: ctype,
        total,
        resumable,
        etag,
        hls,
        dash,
        last_modified,
        pre,
        set_cookie: (!jar.is_empty()).then(|| jar.join("; ")),
        digest: opts.digest.clone(),
        ntlm: opts.ntlm.clone(),
    })
}

/// Why a hand-followed request never reached a final response.
enum CallErr {
    /// A genuine HTTP/transport failure; callers still route these through
    /// `auth_challenge` / `dead_link` / `retry_after`.
    Http(ureq::Error),
    /// Redirect refused by policy (downgrade, hop cap). Terminal: retrying
    /// would hit the same wall.
    Refused(String),
}

/// Follow redirects by hand (ureq's own follower is disabled). Every hop
/// is a fresh request from `mk(url, wants_post)`, with `item_headers`
/// re-scoping Basic auth, cookies, Referer and, crucially,
/// `Proxy-Authorization`, which ureq would otherwise retain and send
/// *inside* a TLS tunnel to an unrelated target. `post` is the captured
/// form body: sent on the first request and replayed across hops only
/// while the chain keeps the method (307/308; other 3xx drop to GET).
fn call_follow(
    url: &str,
    mut post: Option<(&str, &str)>,
    mut mk: impl FnMut(&str, bool) -> ureq::Request,
) -> Result<ureq::Response, CallErr> {
    let mut cur = url.to_string();
    // ~10 hops: signed CDN chains (shortener -> edge -> signed blob)
    // outlast six; the downgrade guard still bounds the chain.
    for _ in 0..=9 {
        let req = mk(&cur, post.is_some());
        let resp = match post {
            Some((body, ctype)) => match ctype.strip_prefix("b64:") {
                // A binary form body, base64 on the way in.
                Some(ct) => req
                    .set("Content-Type", ct)
                    .send_bytes(&crate::ntlm::base64_decode(body).unwrap_or_default()),
                None => req.set("Content-Type", ctype).send_string(body),
            },
            None => req.call(),
        };
        let resp = match resp {
            Ok(r) => {
                crate::cookies::jar().absorb(&cur, &r.all("Set-Cookie"));
                r
            }
            Err(e) => {
                if let ureq::Error::Status(_, r) = &e {
                    crate::cookies::jar().absorb(&cur, &r.all("Set-Cookie"));
                }
                return Err(CallErr::Http(e));
            }
        };
        let st = resp.status();
        if !matches!(st, 300 | 301 | 302 | 303 | 307 | 308) {
            return Ok(resp);
        }
        if !matches!(st, 307 | 308) {
            post = None;
        }
        let Some(loc) = resp
            .header("Location")
            .map(str::trim)
            .filter(|loc| !loc.is_empty())
        else {
            return Ok(resp);
        };
        let next = url::Url::parse(&cur).ok().and_then(|b| b.join(loc).ok());
        // A 3xx without a usable Location is just an odd response: hand it
        // back and let the caller's status checks decide.
        let Some(next) = next else {
            return Ok(resp);
        };
        if next.scheme() == "http"
            && url::Url::parse(&cur)
                .map(|u| u.scheme() == "https")
                .unwrap_or(false)
        {
            return Err(CallErr::Refused(format!(
                "the server tried to downgrade the download to plain http ({})",
                next.host_str().unwrap_or("?")
            )));
        }
        cur = next.to_string();
    }
    Err(CallErr::Refused("too many redirects".into()))
}

fn create_part(item: &DownloadItem, total: Option<u64>) -> Result<File, RunErr> {
    if let Some(d) = item.part_path().parent().map(|p| p.to_path_buf()) {
        std::fs::create_dir_all(&d).map_err(io_err)?;
    }
    let f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false) // resume semantics — never wipe a partial
        .open(item.part_path())
        .map_err(io_err)?;
    if let Some(t) = total {
        // Pre-size so segment writers can seek anywhere, and truncate a
        // stale oversized part or its tail garbage survives the rename.
        if f.metadata().map(|m| m.len()).unwrap_or(0) != t {
            f.set_len(t).map_err(io_err)?;
        }
    }
    Ok(f)
}

/// How many connections may run `elapsed` after a segmented download
/// started: a burst of `RAMP_BURST`, doubling every `RAMP_WAVE`, capped by
/// `max_conn`. It limits concurrency only; a slot freed by a finished piece
/// is refilled at once.
fn ramp_target(elapsed: Duration, max_conn: u8) -> usize {
    let waves = (elapsed.as_millis() / RAMP_WAVE.as_millis()).min(6) as u32;
    (RAMP_BURST << waves).min(max_conn.max(1) as usize)
}

/// Cut a file into planned pieces: at least `MIN_PIECE` each, no more than
/// the configured max or the hard cap of 32, bounds aligned to the
/// 10,240-byte unit. The mid-stream splitter re-carves what is left.
fn plan_segments(total: u64, max_conn: u8) -> Vec<Segment> {
    if total <= SEGMENT_UNIT {
        return vec![Segment {
            start: 0,
            end: total.saturating_sub(1),
            pos: 0,
            phase: seg_phase::IDLE,
        }];
    }
    let want = total
        .div_ceil(MIN_PIECE)
        .max(1)
        .min(max_conn.max(1) as u64)
        .min(HARD_CAP_SEGS);
    // Round the step up to a whole unit so boundaries stay aligned, with
    // saturating math: a hostile Content-Length near u64::MAX must not wrap
    // into an unbounded segment loop.
    let step = total.div_ceil(want).saturating_add(SEGMENT_UNIT - 1) / SEGMENT_UNIT * SEGMENT_UNIT;
    let mut out = Vec::new();
    let mut start = 0u64;
    while start < total {
        let end = start.saturating_add(step).saturating_sub(1).min(total - 1);
        out.push(Segment {
            start,
            end,
            pos: start,
            phase: seg_phase::IDLE,
        });
        start = end + 1;
    }
    out
}

/// One range handed to a connection: the live cells its worker reads and
/// writes, shared with the table so a split can shrink `end` mid-read.
#[derive(Clone)]
struct Claim {
    pos: Arc<AtomicU64>,
    end: Arc<AtomicU64>,
    phase: Arc<AtomicU8>,
    /// Carved off another connection's range: losing it only hands the
    /// range back.
    split: bool,
    /// 1-based row number, for messages.
    label: usize,
    /// Set when another connection took this range over: stop at the next
    /// read without writing.
    gone: Arc<AtomicBool>,
}

#[cfg(test)]
thread_local! {
    static SPLIT_FAULT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The live segment table of one segmented download. Rows tile
/// `[0,total)` in order; a split inserts its new row right after the
/// parent. Workers hold `Claim`s (the row's cells), never indices, so
/// inserts can't misdirect them.
struct SegTable {
    starts: Vec<u64>,
    progress: Vec<Arc<AtomicU64>>,
    ends: Vec<Arc<AtomicU64>>,
    phases: Vec<Arc<AtomicU8>>,
    /// A connection is working on this row.
    owned: Vec<bool>,
    /// Per row: the position last seen by the pump, when it last moved
    /// (stall detection), and the takeover signal of its claim.
    seen: Vec<u64>,
    moved: Vec<Instant>,
    gone: Vec<Arc<AtomicBool>>,
    /// Stalled rows may be taken over (off while a speed limit or the
    /// download quota holds reads back).
    takeover: bool,
    /// Bytes a row must have left before it is split (both halves). Starts
    /// at 2 x SPLIT_MIN; the pump raises it to what a new connection costs on
    /// this link (see `split_floor`).
    min_split: u64,
}

impl SegTable {
    fn new(segs: &[Segment]) -> Self {
        SegTable {
            starts: segs.iter().map(|s| s.start).collect(),
            progress: segs
                .iter()
                .map(|s| Arc::new(AtomicU64::new(s.pos)))
                .collect(),
            ends: segs
                .iter()
                .map(|s| Arc::new(AtomicU64::new(s.end)))
                .collect(),
            phases: segs
                .iter()
                .map(|s| {
                    Arc::new(AtomicU8::new(if s.done() {
                        seg_phase::DONE
                    } else {
                        seg_phase::CONNECT
                    }))
                })
                .collect(),
            owned: vec![false; segs.len()],
            seen: segs.iter().map(|s| s.pos).collect(),
            moved: vec![Instant::now(); segs.len()],
            gone: segs
                .iter()
                .map(|_| Arc::new(AtomicBool::new(false)))
                .collect(),
            takeover: true,
            min_split: 2 * SPLIT_MIN,
        }
    }

    fn left(&self, i: usize) -> u64 {
        (self.ends[i].load(Ordering::Relaxed) + 1)
            .saturating_sub(self.progress[i].load(Ordering::Relaxed))
    }

    fn take(&mut self, i: usize, split: bool) -> Claim {
        self.owned[i] = true;
        self.moved[i] = Instant::now();
        self.phases[i].store(seg_phase::CONNECT, Ordering::Relaxed);
        Claim {
            pos: self.progress[i].clone(),
            end: self.ends[i].clone(),
            phase: self.phases[i].clone(),
            split,
            label: i + 1,
            gone: self.gone[i].clone(),
        }
    }

    /// The pump's per-tick look at every row: remember when each last
    /// moved.
    fn note_progress(&mut self) {
        let now = Instant::now();
        for i in 0..self.starts.len() {
            let p = self.progress[i].load(Ordering::Relaxed);
            if p != self.seen[i] {
                self.seen[i] = p;
                self.moved[i] = now;
            }
        }
    }

    /// The next range for a free connection:
    /// an unfinished row nobody works on first, then the rest of a stalled
    /// row, else the back half of the row with the most bytes left (its
    /// connection stops at the new boundary).
    fn claim(&mut self) -> Option<Claim> {
        let n = self.starts.len();
        if let Some(i) = (0..n).find(|&i| !self.owned[i] && self.left(i) > 0) {
            return Some(self.take(i, false));
        }
        if let Some(c) = self.take_over_stalled() {
            return Some(c);
        }
        if n >= MAX_ROWS {
            return None;
        }
        let (_, i) = (0..n)
            .filter(|&i| self.owned[i])
            .map(|i| (self.left(i), i))
            .filter(|&(rem, _)| rem >= self.min_split)
            .max()?;
        #[cfg(test)]
        if SPLIT_FAULT.with(|f| f.get()) {
            thread::sleep(Duration::from_millis(2));
        }
        // The selection pass measured a moving target: the row's connection
        // keeps writing through these loads, so re-measure the remainder
        // against the position actually used for the split point. A stale
        // remainder can land `at` past the row's end, and an inverted or
        // overlapping row corrupts the table and the terminal accounting
        // (CI: subtract with overflow in the saved total).
        let end = self.ends[i].load(Ordering::Relaxed);
        let pos = self.progress[i].load(Ordering::Relaxed);
        let rem = end.saturating_add(1).saturating_sub(pos);
        if rem < self.min_split {
            return None;
        }
        let at = pos + rem / 2;
        // Shrink the parent first: its worker sees the bound on its next
        // read (at most one 64 KiB chunk away, far below SPLIT_MIN).
        self.ends[i].store(at - 1, Ordering::Relaxed);
        self.starts.insert(i + 1, at);
        self.progress.insert(i + 1, Arc::new(AtomicU64::new(at)));
        self.ends.insert(i + 1, Arc::new(AtomicU64::new(end)));
        self.phases
            .insert(i + 1, Arc::new(AtomicU8::new(seg_phase::CONNECT)));
        self.owned.insert(i + 1, false);
        self.seen.insert(i + 1, at);
        self.moved.insert(i + 1, Instant::now());
        self.gone.insert(i + 1, Arc::new(AtomicBool::new(false)));
        Some(self.take(i + 1, true))
    }

    /// A row whose connection hasn't moved for `STALL_TAKEOVER` (a dead
    /// flow, or a server that never answered): a free connection takes the
    /// rest over. The row gets fresh cells (the stalled worker keeps its old
    /// ones, flagged `gone`, and stops at its next read without writing), so
    /// nothing is counted twice.
    fn take_over_stalled(&mut self) -> Option<Claim> {
        if !self.takeover {
            return None;
        }
        let i = (0..self.starts.len())
            .filter(|&i| self.owned[i] && self.left(i) > 0)
            .filter(|&i| self.moved[i].elapsed() >= STALL_TAKEOVER)
            .max_by_key(|&i| self.left(i))?;
        let pos = self.progress[i].load(Ordering::Relaxed);
        let end = self.ends[i].load(Ordering::Relaxed);
        self.gone[i].store(true, Ordering::Relaxed);
        self.progress[i] = Arc::new(AtomicU64::new(pos));
        self.ends[i] = Arc::new(AtomicU64::new(end));
        self.phases[i] = Arc::new(AtomicU8::new(seg_phase::CONNECT));
        self.gone[i] = Arc::new(AtomicBool::new(false));
        self.seen[i] = pos;
        Some(self.take(i, true))
    }

    /// The row's connection is gone without finishing it.
    fn release(&mut self, pos: &Arc<AtomicU64>) {
        if let Some(i) = self.progress.iter().position(|p| Arc::ptr_eq(p, pos)) {
            self.owned[i] = false;
        }
    }

    /// No connection is alive: nothing can still own a row.
    fn release_all(&mut self) {
        self.owned.iter_mut().for_each(|o| *o = false);
    }

    fn unfinished(&self) -> bool {
        (0..self.starts.len()).any(|i| self.left(i) > 0)
    }

    fn snapshot(&self) -> Vec<Segment> {
        (0..self.starts.len())
            .map(|i| Segment {
                start: self.starts[i],
                end: self.ends[i].load(Ordering::Relaxed),
                pos: self.progress[i].load(Ordering::Relaxed),
                phase: self.phases[i].load(Ordering::Relaxed),
            })
            .collect()
    }
}

/// The least a row must have left to be worth splitting: a new connection
/// takes `setup` before its first byte, and meanwhile the row's own
/// connection keeps going at `per_conn` bytes/s, so splitting less than
/// twice that just moves the finish later. Never below two SPLIT_MINs.
fn split_floor(per_conn: f64, setup: Duration) -> u64 {
    let cost = 2.0 * per_conn.max(0.0) * setup.as_secs_f64();
    (cost as u64).max(2 * SPLIT_MIN)
}

/// How a connection's range ended without an error.
#[derive(Debug, PartialEq, Eq)]
enum SegEnd {
    /// Every byte of the range is written.
    Done,
    /// Stop / pause / cancel.
    Stopped,
    /// The server is full ("too many connections") while other
    /// connections are served: the range goes back to the table.
    Released,
    /// Another connection took the stalled range over.
    Replaced,
}

/// Counts a connection the server is answering while it's alive.
struct Served<'a>(&'a AtomicUsize);
impl<'a> Served<'a> {
    fn new(c: &'a AtomicUsize) -> Self {
        c.fetch_add(1, Ordering::Relaxed);
        Served(c)
    }
}
impl Drop for Served<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

#[derive(serde::Serialize, serde::Deserialize, Default)]
struct Sidecar {
    url: String,
    total: Option<u64>,
    segs: Vec<Segment>,
    /// HLS resume anchor: media-segment URLs already appended to the part
    /// file (byte offsets don't map onto playlist entries).
    #[serde(default)]
    hls_done: Vec<String>,
}

fn save_sidecar_segments(item: &DownloadItem, segs: &[Segment]) {
    // Remove / Delete wiped the part file: writing the sidecar now would
    // leave offsets with no bytes behind them for a later add to trust.
    if !item.part_path().exists() {
        return;
    }
    let sc = Sidecar {
        // The item's own address: a signed redirect target changes on every
        // probe, so keying on it threw resumes away.
        url: item
            .resume_address
            .clone()
            .unwrap_or_else(|| item.url.clone()),
        total: item.total,
        segs: segs.to_vec(),
        hls_done: vec![],
    };
    persist_sidecar(item, &sc);
}

fn persist_sidecar(item: &DownloadItem, checkpoint: &Sidecar) {
    let _ = persist_sidecar_checked(item, checkpoint);
}

fn persist_sidecar_checked(item: &DownloadItem, checkpoint: &Sidecar) -> Result<(), RunErr> {
    // Replacing a flushed temporary file preserves the previous checkpoint
    // if the process dies during serialization or writing.
    let mut tmp = tempfile::NamedTempFile::new_in(item.work_dir()).map_err(io_err)?;
    serde_json::to_writer(&mut tmp, checkpoint)
        .map_err(|e| RunErr::Msg(format!("Could not write download checkpoint: {e}")))?;
    tmp.as_file().sync_all().map_err(io_err)?;
    tmp.persist(item.sidecar_path())
        .map_err(|e| io_err(e.error))?;
    Ok(())
}

pub(crate) fn saved_http_checkpoint(item: &DownloadItem) -> Option<Vec<Segment>> {
    let url = item.final_url.as_deref().unwrap_or(&item.url);
    let total = item.total?;
    if total <= SEGMENT_UNIT
        || !item.resumable
        || !matches!(url.split_once("://"), Some(("http" | "https", _)))
        || item_post(item).is_some()
        || is_hls(url, "")
        || is_dash(url, "")
        || is_hls(&item.url, "")
        || is_dash(&item.url, "")
        || has_manifest_selection(item)
    {
        return None;
    }
    saved_http_segments(item, url, total)
}

pub(crate) fn hds_selection(variant: Option<&str>) -> Option<&str> {
    variant.filter(|value| legacy_media::hds::is_selection(Some(value)))
}

pub(crate) fn saved_hds_progress(item: &DownloadItem) -> Option<u64> {
    let mut source = item.clone();
    source.filename = legacy_media::hds_work_name(item);
    legacy_media::hds::Checkpoint::load(&source)?.durable_bytes(&source)
}

/// Validate the checkpoint against the original part before create_part can
/// preallocate a replacement: the segments must cover the file exactly once.
fn saved_http_segments(item: &DownloadItem, url: &str, total: u64) -> Option<Vec<Segment>> {
    if !item
        .part_path()
        .metadata()
        .is_ok_and(|m| m.is_file() && m.len() == total)
    {
        return None;
    }
    load_sidecar(item, url, total).filter(|s| {
        if s.is_empty() || s.len() > MAX_ROWS {
            return false;
        }
        let mut expect = 0u64;
        let tiled = s.iter().all(|g| {
            let ok = g.start == expect
                && g.start <= g.end
                && g.end < total
                && g.pos >= g.start
                && g.pos <= g.end.saturating_add(1);
            expect = g.end.saturating_add(1);
            ok
        });
        tiled && expect == total
    })
}

fn load_sidecar(item: &DownloadItem, url: &str, total: u64) -> Option<Vec<Segment>> {
    let s = std::fs::read_to_string(item.sidecar_path()).ok()?;
    let sc: Sidecar = serde_json::from_str(&s).ok()?;
    // A sidecar from another URL or a different-sized file must not map its
    // offsets onto this download: the item's address (current sidecars) or
    // the probed final URL (older ones).
    if sc.total != Some(total)
        || (sc.url != url
            && sc.url != item.url
            && item.resume_address.as_deref() != Some(sc.url.as_str()))
    {
        return None;
    }
    Some(sc.segs)
}

fn save_sidecar_hls(item: &DownloadItem, done: &std::collections::HashSet<String>) {
    let _ = save_sidecar_hls_checked(item, done);
}

fn save_sidecar_hls_checked(
    item: &DownloadItem,
    done: &std::collections::HashSet<String>,
) -> Result<(), RunErr> {
    let sc = Sidecar {
        url: item.url.clone(),
        total: None,
        segs: vec![],
        hls_done: done.iter().cloned().collect(),
    };
    persist_sidecar_checked(item, &sc)
}

/// A segment lane's byte position at its last finished segment, as
/// recorded in the HLS/DASH sidecar (`""` = video lane, `"a:"` = audio).
fn lane_resume_pos(seen: &std::collections::HashSet<String>, lane: &str) -> Option<u64> {
    let tag = format!("{lane}#pos=");
    seen.iter().find_map(|k| k.strip_prefix(&tag)?.parse().ok())
}

const LIVE_WEBM_CURRENT: &str = "#live-webm-current=";
const LIVE_WEBM_FIRST: &str = "#live-webm-first=";
const LIVE_WEBM_RETIRED: &str = "#live-webm-retired=";
const LIVE_WEBM_AUDIO: &str = "#live-webm-audio=";
const LIVE_WEBM_PERIOD: &str = "#live-webm-period=";
const LIVE_WEBM_EPOCH: &str = "#live-webm-epoch=";
const LIVE_WEBM_SOURCE_EPOCH: &str = "#live-webm-source-epoch=";
const LIVE_WEBM_WRITTEN: &str = "#live-webm-written=";
const LIVE_WEBM_INDEXED: &str = "#live-webm-indexed=";

fn live_webm_checkpoint<'a>(
    seen: &'a std::collections::HashSet<String>,
    tag: &str,
) -> Option<&'a str> {
    seen.iter().find_map(|key| key.strip_prefix(tag))
}

fn webm_media_path(rep: &crate::dash::Rep) -> Option<&str> {
    rep.segs.last()?.0.split(['?', '#']).next()
}

fn indexed_webm_resource(rep: &crate::dash::Rep) -> Option<String> {
    use sha2::Digest;
    if !rep.webm() || rep.index.is_none() {
        return None;
    }
    Some(to_hex(&sha2::Sha256::digest(
        webm_media_path(rep)?.as_bytes(),
    )))
}

fn retired_dash_lanes(
    seen: &std::collections::HashSet<String>,
    audio_carry: bool,
) -> Vec<dash_recording::RetiredLane> {
    let period_start = live_webm_checkpoint(seen, dash_recording::PERIOD_START)
        .and_then(|start| start.parse().ok());
    let mut lanes = Vec::new();
    for (audio, lane) in [(false, ""), (true, "a:")] {
        let marker = format!("{lane}{LIVE_WEBM_INDEXED}");
        let mut discovered = std::collections::HashSet::new();
        for key in seen.iter().filter_map(|entry| {
            entry
                .strip_prefix(LIVE_WEBM_CURRENT)
                .or_else(|| entry.strip_prefix(LIVE_WEBM_RETIRED))
        }) {
            let Some(resource) = LiveWebmKey::parse(key).map(|key| key.lane(audio)) else {
                continue;
            };
            if !resource.is_empty()
                && webm_lane_initialized(seen, key, audio)
                && discovered.insert(resource)
            {
                lanes.push(dash_recording::RetiredLane {
                    resource: resource.to_owned(),
                    audio,
                    namespace: webm_resource_namespace(seen, Some(key), audio).map(str::to_owned),
                    period_start: if audio && audio_carry {
                        period_start
                    } else {
                        None
                    },
                });
            }
        }
        if let Some(resource) = live_webm_checkpoint(seen, &marker) {
            if discovered.insert(resource) {
                lanes.push(dash_recording::RetiredLane {
                    resource: resource.to_owned(),
                    audio,
                    namespace: None,
                    period_start: if audio && audio_carry {
                        period_start
                    } else {
                        None
                    },
                });
            }
        }
    }
    lanes
}

struct LiveWebmSource {
    video: String,
    audio: Option<String>,
    format: String,
}

#[derive(Clone, Copy)]
struct LiveWebmKey<'a> {
    video: &'a str,
    audio: &'a str,
    format: &'a str,
}

impl<'a> LiveWebmKey<'a> {
    fn parse(key: &'a str) -> Option<Self> {
        let mut fields = key.split('/');
        let parsed = Self {
            video: fields.next()?,
            audio: fields.next()?,
            format: fields.next()?,
        };
        fields.next().is_none().then_some(parsed)
    }

    fn lane(self, audio: bool) -> &'a str {
        if audio {
            self.audio
        } else {
            self.video
        }
    }
}

impl LiveWebmSource {
    fn from_reps(video: &crate::dash::Rep, audio: Option<&crate::dash::Rep>) -> Option<Self> {
        use sha2::Digest;
        let mut format = sha2::Sha256::new();
        for rep in std::iter::once(video).chain(audio) {
            format.update(rep.codecs.as_bytes());
            format.update([0]);
            format.update(rep.width.unwrap_or_default().to_be_bytes());
            format.update(rep.height.unwrap_or_default().to_be_bytes());
        }
        Some(Self {
            video: indexed_webm_resource(video)?,
            audio: match audio {
                Some(rep) => Some(indexed_webm_resource(rep)?),
                None => None,
            },
            format: to_hex(&format.finalize()),
        })
    }

    fn key(&self) -> String {
        format!(
            "{}/{}/{}",
            self.video,
            self.audio.as_deref().unwrap_or(""),
            self.format
        )
    }

    fn changes(&self, previous: &str) -> Option<[bool; 2]> {
        let old = LiveWebmKey::parse(previous)?;
        let audio = self.audio.as_deref().unwrap_or("");
        (old.format == self.format && old.audio.is_empty() == audio.is_empty())
            .then_some([old.video != self.video, old.audio != audio])
    }

    fn was_retired(&self, seen: &std::collections::HashSet<String>, changes: [bool; 2]) -> bool {
        seen.iter()
            .filter_map(|entry| entry.strip_prefix(LIVE_WEBM_RETIRED))
            .filter_map(LiveWebmKey::parse)
            .any(|old| {
                (changes[0] && old.video == self.video)
                    || (changes[1] && self.audio.as_deref() == Some(old.audio))
            })
    }
}

fn webm_range_id(resource: Option<&str>, start: u64) -> String {
    match resource {
        Some(resource) => format!("webm-source={resource}/{start}"),
        None => format!("webm-start={start}"),
    }
}

fn mark_webm_source(
    seen: &mut std::collections::HashSet<String>,
    previous: Option<&str>,
    next: &str,
) {
    if let Some(previous) = previous {
        seen.remove(&format!("{LIVE_WEBM_CURRENT}{previous}"));
        seen.insert(format!("{LIVE_WEBM_RETIRED}{previous}"));
    } else {
        seen.insert(format!("{LIVE_WEBM_FIRST}{next}"));
    }
    seen.insert(format!("{LIVE_WEBM_CURRENT}{next}"));
}

fn webm_resource_namespace<'a>(
    seen: &'a std::collections::HashSet<String>,
    current: Option<&'a str>,
    audio: bool,
) -> Option<&'a str> {
    let current = LiveWebmKey::parse(current?)?;
    let first = LiveWebmKey::parse(live_webm_checkpoint(seen, LIVE_WEBM_FIRST)?)?;
    if !audio {
        return (first.video != current.video).then_some(current.video);
    }
    if first.audio == current.audio {
        return None;
    }
    let alias = format!("{LIVE_WEBM_AUDIO}{}/", current.audio);
    live_webm_checkpoint(seen, &alias).or(Some(current.video))
}

fn webm_lane_initialized(
    seen: &std::collections::HashSet<String>,
    current: &str,
    audio: bool,
) -> bool {
    let init = webm_range_id(webm_resource_namespace(seen, Some(current), audio), 0);
    let lane = if audio { "a:" } else { "" };
    seen.contains(&format!("{lane}#{init}"))
}

fn webm_lanes_initialized(
    seen: &std::collections::HashSet<String>,
    current: &str,
    has_audio: bool,
) -> bool {
    webm_lane_initialized(seen, current, false)
        && (!has_audio || webm_lane_initialized(seen, current, true))
}

fn live_webm_epochs(
    seen: &std::collections::HashSet<String>,
    lane: &str,
) -> Vec<crate::mkv::RecordingEpoch> {
    let prefix = format!("{lane}{LIVE_WEBM_EPOCH}");
    seen.iter()
        .filter_map(|entry| {
            let mut fields = entry.strip_prefix(&prefix)?.split('/');
            Some(crate::mkv::RecordingEpoch {
                offset: fields.next()?.parse().ok()?,
                sequence: fields.next()?.parse().ok()?,
                shift_ms: fields.next()?.parse().ok(),
            })
        })
        .collect()
}

fn webm_source_epoch(lane: &str, resource: &str) -> String {
    format!("{lane}{LIVE_WEBM_SOURCE_EPOCH}{resource}/")
}

/// Restore the original timing when another part of this resource appears.
/// A fresh initialization is needed whenever the scratch lane changes
/// sources.
fn prepare_webm_append(
    playlist: &mut HlsPl,
    seen: &mut std::collections::HashSet<String>,
    lane: &str,
    resource: &str,
    position: u64,
) {
    if !playlist
        .ids
        .iter()
        .skip(1)
        .any(|id| !seen.contains(&format!("{lane}#{id}")))
    {
        return;
    }
    let prefix = format!("{lane}{LIVE_WEBM_WRITTEN}");
    let previous = seen
        .iter()
        .filter_map(|key| {
            let (offset, source) = key.strip_prefix(&prefix)?.split_once('/')?;
            let offset = offset.parse::<u64>().ok()?;
            // A checkpoint can mention an initialization not yet on disk.
            (offset < position).then_some((offset, source))
        })
        .max_by_key(|&(offset, _)| offset);
    if previous.is_some_and(|(_, source)| source == resource) {
        return;
    }
    let init_written = seen.contains(&format!("{lane}#{}", playlist.ids[0]));
    if init_written && previous.is_none() {
        // Older checkpoints have no per-chunk marker; their current resource
        // is physically last and cannot have out-of-order additions.
        return;
    }
    if let Some(epoch) = live_webm_checkpoint(seen, &webm_source_epoch(lane, resource)) {
        let physical = format!("{lane}{LIVE_WEBM_EPOCH}{position}/");
        let entry = format!("{physical}{epoch}");
        let written = format!("{prefix}{position}/");
        seen.retain(|key| !key.starts_with(&physical) && !key.starts_with(&written));
        seen.insert(entry);
        seen.insert(format!("{written}{resource}"));
        if init_written {
            playlist.ids[0] = format!("webm-init={position}");
        }
    }
}

/// A refreshed MPD can still advertise an older resource while its encoder
/// or CDN publishes the remaining clusters. Representation IDs can recur
/// across periods, so match entries by resource.
fn previous_webm_representations<'a>(
    mpd: &'a crate::dash::Mpd,
    seen: &std::collections::HashSet<String>,
    current: &str,
    lane: &str,
    kind: crate::dash::Kind,
) -> Vec<(&'a crate::dash::Rep, String, Option<String>)> {
    let audio = !lane.is_empty();
    let Some(current) = LiveWebmKey::parse(current) else {
        return Vec::new();
    };
    let known: HashMap<_, _> = seen
        .iter()
        .filter_map(|entry| {
            let key = entry.strip_prefix(LIVE_WEBM_RETIRED)?;
            let resource = LiveWebmKey::parse(key)?.lane(audio);
            if resource.is_empty()
                || resource == current.lane(audio)
                || live_webm_checkpoint(seen, &webm_source_epoch(lane, resource)).is_none()
            {
                return None;
            }
            Some((resource, webm_resource_namespace(seen, Some(key), audio)))
        })
        .collect();
    let mut emitted = std::collections::HashSet::new();
    let mut reps = Vec::new();
    for rep in mpd.period_reps.iter().rev().flatten() {
        if rep.kind != kind || rep.protected {
            continue;
        }
        let Some(resource) = indexed_webm_resource(rep) else {
            continue;
        };
        if let Some(namespace) = known
            .get(resource.as_str())
            .filter(|_| emitted.insert(resource.clone()))
        {
            reps.push((rep, resource, namespace.map(str::to_owned)));
        }
    }
    reps
}

struct LiveDashPlan {
    segments: Vec<crate::dash::Segment>,
    resource: Option<String>,
    namespace: Option<String>,
    live_edge: bool,
}

struct LiveDashSelection {
    mpd: crate::dash::Mpd,
    refresh_url: String,
    video: crate::dash::Rep,
    audio: Option<crate::dash::Rep>,
    audio_init: Option<PreparedDashAudioInit>,
}

struct PreparedDashAudioInit {
    checkpoint: dash_recording::AudioInitialization,
    staged: Option<File>,
    continues_lane: bool,
}

impl PreparedDashAudioInit {
    fn commit(
        &mut self,
        lane: &mut File,
        position: &mut u64,
        seen: &mut std::collections::HashSet<String>,
    ) -> Result<(), RunErr> {
        if *position == 0 {
            let bytes = self
                .staged
                .as_mut()
                .ok_or_else(|| RunErr::Msg("Missing DASH audio initialization data".into()))?;
            let size = std::io::copy(bytes, lane).map_err(io_err)?;
            if size != self.checkpoint.bytes {
                return Err(RunErr::Msg(
                    "Incomplete DASH audio initialization data".into(),
                ));
            }
            lane.sync_data().map_err(io_err)?;
            *position = size;
            seen.retain(|key| !key.starts_with("a:#pos="));
            seen.insert(format!("a:#pos={position}"));
        }
        self.staged = None;
        let (url, range) = &self.checkpoint.observed;
        seen.insert(stream_segment_url_key("a:", url, *range));
        self.checkpoint.checkpoint(seen)
    }
}

impl LiveDashSelection {
    fn format(&self) -> String {
        dash_track_format(&self.video, self.audio.as_ref())
    }
}

enum LiveDashOutcome {
    Complete(u64),
    Rollover(Box<LiveDashSelection>),
}

fn dash_track_format(video: &crate::dash::Rep, audio: Option<&crate::dash::Rep>) -> String {
    use sha2::Digest;
    let mut shape = sha2::Sha256::new();
    for rep in std::iter::once(video).chain(audio) {
        shape.update(rep.mime.trim().to_ascii_lowercase());
        shape.update([0]);
        let mut codecs: Vec<_> = rep.codecs.split(',').map(str::trim).collect();
        codecs.sort_unstable();
        for codec in codecs {
            shape.update(codec.to_ascii_lowercase());
            shape.update([0]);
        }
        shape.update(rep.width.unwrap_or_default().to_be_bytes());
        shape.update(rep.height.unwrap_or_default().to_be_bytes());
    }
    to_hex(&shape.finalize())
}

fn live_period_start(mpd: &crate::dash::Mpd) -> Option<i64> {
    mpd.period_starts
        .last()
        .copied()
        .flatten()
        .filter(|s| s.is_finite() && *s >= 0.0)
        .map(|s| (s * 1000.0).round() as i64)
}

fn dash_audio_timeline(
    mpd: &crate::dash::Mpd,
    audio: &crate::dash::Rep,
    initialization: Option<&PreparedDashAudioInit>,
) -> Option<String> {
    use sha2::Digest;
    let shift = live_period_start(mpd)?.checked_sub(audio.presentation_offset_ms)?;
    let mut identity = sha2::Sha256::new();
    let (media, init, range) = if let Some(index) = &audio.index {
        (
            webm_media_path(audio)?,
            index.init.0.split(['?', '#']).next()?,
            index.init.1,
        )
    } else {
        let (init, range) = initialization
            .map(|init| &init.checkpoint.source)
            .or_else(|| audio.segment_initialization())?;
        identity.update(b"segments\0");
        identity.update(audio.lang.as_deref().unwrap_or_default().as_bytes());
        identity.update([0]);
        (audio.id.as_str(), init.as_str(), *range)
    };
    for value in [media, init, audio.codecs.as_str(), audio.mime.as_str()] {
        identity.update(value.as_bytes());
        identity.update([0]);
    }
    if let Some((start, len)) = range {
        identity.update(start.to_be_bytes());
        identity.update(len.to_be_bytes());
    }
    Some(format!("{}/{shift}", to_hex(&identity.finalize())))
}

fn remember_dash_period(
    seen: &mut std::collections::HashSet<String>,
    mpd: &crate::dash::Mpd,
    audio: Option<&crate::dash::Rep>,
    initialization: Option<&PreparedDashAudioInit>,
) {
    let entry = audio.and_then(|rep| dash_audio_timeline(mpd, rep, initialization));
    seen.retain(|key| {
        !key.starts_with(dash_recording::AUDIO_RESOURCE)
            && !key.starts_with(dash_recording::PERIOD_START)
    });
    if let Some(entry) = entry {
        seen.insert(format!("{}{entry}", dash_recording::AUDIO_RESOURCE));
    }
    if let Some(start) = live_period_start(mpd) {
        seen.insert(format!("{}{start}", dash_recording::PERIOD_START));
    }
}

fn dash_recording_cut(
    seen: &std::collections::HashSet<String>,
    end_ms: Option<i64>,
) -> Option<crate::mkv::RecordingCut> {
    let start_ms = live_webm_checkpoint(seen, dash_recording::AUDIO_START)
        .and_then(|value| value.parse().ok());
    let end_ms = end_ms.filter(|end| start_ms.is_none_or(|start| *end > start));
    if start_ms.is_none() && end_ms.is_none() {
        return None;
    }
    let video_shift_ms = live_webm_checkpoint(seen, dash_recording::VIDEO_SHIFT)
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    let audio_shift_ms = live_webm_checkpoint(seen, dash_recording::AUDIO_RESOURCE)
        .and_then(|value| value.rsplit_once('/'))
        .and_then(|(_, shift)| shift.parse().ok())
        .unwrap_or(video_shift_ms);
    Some(crate::mkv::RecordingCut {
        start_ms,
        end_ms,
        video_shift_ms,
        audio_shift_ms,
    })
}

fn dash_audio_carry(
    seen: &std::collections::HashSet<String>,
    next: &LiveDashSelection,
) -> Option<dash_recording::AudioCarry> {
    if lane_resume_pos(seen, "a:")? == 0 {
        return None;
    }
    let boundary_ms = live_period_start(&next.mpd)?;
    let previous_start = live_webm_checkpoint(seen, dash_recording::PERIOD_START)?
        .parse::<i64>()
        .ok()?;
    if boundary_ms <= previous_start {
        return None;
    }
    if next
        .audio_init
        .as_ref()
        .is_some_and(|init| !init.continues_lane)
    {
        return None;
    }
    let next_time = dash_audio_timeline(&next.mpd, next.audio.as_ref()?, next.audio_init.as_ref())?;
    if live_webm_checkpoint(seen, dash_recording::AUDIO_RESOURCE)? != next_time {
        return None;
    }
    let namespace =
        webm_resource_namespace(seen, live_webm_checkpoint(seen, LIVE_WEBM_CURRENT), true)
            .map(str::to_owned);
    let sequence = live_webm_epochs(seen, "a:")
        .iter()
        .map(|epoch| epoch.sequence)
        .max()
        .unwrap_or_default();
    Some(dash_recording::AudioCarry {
        boundary_ms,
        namespace,
        sequence,
    })
}

fn declared_webm_boundary(
    seen: &std::collections::HashSet<String>,
    start: Option<i64>,
    lane: &str,
) -> Option<i64> {
    let last = live_webm_checkpoint(seen, &format!("{lane}{LIVE_WEBM_PERIOD}"))
        .and_then(|n| n.parse().ok())
        .unwrap_or(0);
    start.filter(|&n| n > last)
}

fn activate_webm_source(
    seen: &mut std::collections::HashSet<String>,
    previous: Option<&str>,
    next: &str,
    changes: [bool; 2],
    video: (&crate::dash::Rep, u64),
    audio: Option<(&crate::dash::Rep, u64)>,
    period_start: Option<i64>,
) {
    if let Some(current) = LiveWebmKey::parse(next) {
        if !current.audio.is_empty() && previous.is_some() {
            let ns = if changes[1] {
                Some(current.audio)
            } else {
                webm_resource_namespace(seen, previous, true)
            };
            // Early builds used the paired video's hash for audio offsets:
            // keep that namespace when an existing audio lane continues alone.
            if let Some(ns) = ns {
                seen.insert(format!("{LIVE_WEBM_AUDIO}{}/{ns}", current.audio));
            }
        }
    }
    mark_webm_source(seen, previous, next);
    let base = live_webm_checkpoint(seen, dash_recording::SEQUENCE_BASE)
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or_default();
    let sequence = base.saturating_add(
        seen.iter()
            .filter(|key| key.starts_with(LIVE_WEBM_RETIRED))
            .count() as u64,
    );
    for (index, lane) in std::iter::once(video).chain(audio).enumerate() {
        if changes[index] {
            let (rep, position) = lane;
            let lane = if index == 0 { "" } else { "a:" };
            let shift = if previous.is_none() {
                period_start
            } else {
                declared_webm_boundary(seen, period_start, lane)
            };
            if let Some(start) = shift {
                let prefix = format!("{lane}{LIVE_WEBM_PERIOD}");
                seen.retain(|key| !key.starts_with(&prefix));
                seen.insert(format!("{prefix}{start}"));
            }
            let time = shift
                .and_then(|start| start.checked_sub(rep.presentation_offset_ms))
                .map(|ms| ms.to_string())
                .unwrap_or_default();
            let epoch = format!("{lane}{LIVE_WEBM_EPOCH}{position}/");
            seen.retain(|key| !key.starts_with(&epoch));
            seen.insert(format!("{epoch}{sequence}/{time}"));
            if let Some(source) = LiveWebmKey::parse(next) {
                let tag = webm_source_epoch(lane, source.lane(index == 1));
                seen.insert(format!("{tag}{sequence}/{time}"));
            }
        }
    }
}

fn lane_key(key: &str, lane: &str) -> bool {
    if lane.is_empty() {
        !key.starts_with("a:")
    } else {
        key.starts_with(lane)
    }
}

/// Open a segment lane's file for appending: a lane with no sidecar record
/// starts empty; one with a recorded position drops whatever an interrupted
/// segment left after it.
fn open_lane(
    path: &std::path::Path,
    seen: &std::collections::HashSet<String>,
    lane: &str,
) -> Result<(File, u64), RunErr> {
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d).map_err(io_err)?;
    }
    let mut f = OpenOptions::new()
        .create(true)
        .read(true)
        .write(true)
        .truncate(false)
        .open(path)
        .map_err(io_err)?;
    let mut pos = f.seek(SeekFrom::End(0)).map_err(io_err)?;
    let started = seen.iter().any(|k| lane_key(k, lane));
    let keep = if started {
        lane_resume_pos(seen, lane)
            .map(|p| p.min(pos))
            .unwrap_or(pos)
    } else {
        0
    };
    if keep < pos {
        f.set_len(keep).map_err(io_err)?;
        pos = keep;
    }
    f.seek(SeekFrom::Start(pos)).map_err(io_err)?;
    Ok((f, pos))
}

fn load_sidecar_hls(item: &DownloadItem) -> Option<std::collections::HashSet<String>> {
    let s = std::fs::read_to_string(item.sidecar_path()).ok()?;
    let sc: Sidecar = serde_json::from_str(&s).ok()?;
    // Same provenance rule as segment sidecars: a list written for a
    // different playlist must not mark these segments done.
    if sc.url != item.url {
        return None;
    }
    Some(sc.hls_done.into_iter().collect())
}

pub(crate) fn discard_dash_checkpoints(item: &DownloadItem) {
    if let Some(parts) =
        load_sidecar_hls(item).and_then(|seen| dash_recording::RecordingParts::load(&seen).ok())
    {
        parts.discard(item);
    }
}

// --------------------------------------------------------------------- HLS
fn stream_segment_url_key(lane: &str, url: &str, range: Option<(u64, u64)>) -> String {
    match range {
        Some((offset, len)) => format!("{lane}{url}#br={offset}-{len}"),
        None => format!("{lane}{url}"),
    }
}

#[derive(Default)]
struct HlsPl {
    /// (url, byterange): `Some((offset, len))` when the segment is an
    /// `#EXT-X-BYTERANGE` sub-range of its resource.
    segs: Vec<(String, Option<(u64, u64)>)>,
    /// A stable identity per `segs` entry for the resume done-set: media
    /// sequence number, index offset, or time span when available. Empty
    /// entries use the request URL and byte range.
    ids: Vec<String>,
    /// Retain both identities when DASH supplies a timeline in some
    /// snapshots.
    keep_segment_urls: bool,
    dash_audio: Option<dash_recording::AudioMedia>,
    quiet: bool,
    endlist: bool,
    protected: bool,
    keys: HashMap<usize, hls_crypto::SegmentKey>,
    /// `#EXT-X-TARGETDURATION` in seconds; paces live re-polls.
    target: Option<f64>,
    /// Each segment's EXTINF in microseconds, parallel to `segs` (0 where
    /// unknown): the span a program-date identity covers.
    durs: Vec<i64>,
}

impl HlsPl {
    fn note_key(&mut self, state: &hls_crypto::PlaylistKeys, sequence: Option<u64>) {
        match state.segment(sequence) {
            Ok(Some(key)) => {
                self.keys.insert(self.segs.len(), key);
            }
            Ok(None) => {}
            Err(()) => self.protected = true,
        }
    }

    fn check_keys(&self) -> Result<(), RunErr> {
        if self.protected {
            return Err(RunErr::Msg(
                "protected or unsupported HLS encryption".into(),
            ));
        }
        Ok(())
    }
}

/// How long to wait before re-polling a live playlist: half the target
/// duration (RFC 8216 6.3.4 allows down to that), clamped to 1-10 s.
fn hls_poll_wait(target: Option<f64>) -> Duration {
    let half = target.filter(|t| t.is_finite() && *t > 0.0).unwrap_or(6.0) / 2.0;
    Duration::from_secs_f64(half.clamp(1.0, 10.0))
}

/// One `#EXT-X-MEDIA` media playlist draining into its own file, the audio
/// lane. Video keeps the part file; the rendition lands in `part.wdmha` and
/// remux_hls muxes the pair.
struct HlsLane {
    file: File,
    pos: u64,
    text: String,
    pl_url: String,
    endlist: bool,
    was_live: bool,
}

/// Parse a media playlist into segment URLs (resolved against the
/// playlist's own URL), plus end-of-list and encryption flags.
fn hls_parse(text: &str, base: &str) -> HlsPl {
    hls_parse_recording(text, base, false)
}

fn hls_parse_recording(text: &str, base: &str, was_live: bool) -> HlsPl {
    let mut out = HlsPl::default();
    let mut keys = hls_crypto::PlaylistKeys::default();
    // Media sequence number of the next media segment (RFC 8216 6.3.5).
    let mut seq: u64 = 0;
    let explicit_sequence = text
        .lines()
        .any(|l| l.trim_start().starts_with("#EXT-X-MEDIA-SEQUENCE:"));
    let live_window = !text.lines().any(|l| l.trim() == "#EXT-X-ENDLIST");
    // ENDLIST closes an existing live window without renumbering its
    // segments; a fresh VOD keeps its sequence-based checkpoints.
    let use_dates = (live_window || was_live) && !explicit_sequence;
    let mut wall_time: Option<i64> = None;
    let mut duration = None;
    let mut before_anchor = Vec::new();
    // The init section is identified by its address without the query (the
    // signature), plus its range.
    let strip = |u: &str| u.split(['?', '#']).next().unwrap_or(u).to_string();
    let base = url::Url::parse(base);
    // fMP4/CMAF media needs its `#EXT-X-MAP` init section in front of the
    // first segment it applies to, and again when the map changes (a repeat
    // adds nothing to the concatenation).
    let mut last_map: Option<(String, Option<(u64, u64)>)> = None;
    // #EXT-X-BYTERANGE:<len>[@<off>] applies to the next URI line; without
    // @off it continues from the previous segment's end — but only within
    // the same resource (compared without the query: signed URLs rotate).
    // A new resource without an explicit offset is invalid per RFC 8216;
    // starting it at 0 is the only reading that can't silently splice
    // bytes out of the middle of an unrelated file.
    let mut pending: Option<(Option<u64>, u64)> = None;
    let mut next_off = 0u64;
    let mut range_uri: Option<String> = None;
    for ln in text.lines() {
        let ln = ln.trim();
        if ln.is_empty() {
            continue;
        }
        if ln.starts_with("#EXT-X-ENDLIST") {
            out.endlist = true;
            continue;
        }
        if let Some(t) = ln.strip_prefix("#EXT-X-TARGETDURATION:") {
            out.target = t.trim().parse().ok();
            continue;
        }
        if let Some(t) = ln.strip_prefix("#EXT-X-MEDIA-SEQUENCE:") {
            seq = t.trim().parse().unwrap_or(0);
            continue;
        }
        if let Some(date) = ln.strip_prefix("#EXT-X-PROGRAM-DATE-TIME:") {
            wall_time = crate::dash::iso_datetime(date)
                .filter(|v| v.is_finite())
                .map(|v| (v * 1_000_000.0).round() as i64);
            if let Some(mut time) = wall_time {
                for (segment, length) in before_anchor.drain(..).rev() {
                    let Some(previous) = time.checked_sub(length) else {
                        break;
                    };
                    time = previous;
                    out.ids[segment] = format!("pdt={time}");
                }
            }
            continue;
        }
        if let Some(info) = ln.strip_prefix("#EXTINF:") {
            duration = info
                .split(',')
                .next()
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite() && *v > 0.0)
                .map(|v| (v * 1_000_000.0).round() as i64);
            continue;
        }
        if ln == "#EXT-X-DISCONTINUITY" {
            wall_time = None;
            before_anchor.clear();
            continue;
        }
        if let Some(attrs) = ln.strip_prefix("#EXT-X-MAP:") {
            let kv = hls_attrs(attrs);
            let get = |k: &str| kv.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
            let uri = get("URI").and_then(|u| base.as_ref().ok()?.join(&u).ok());
            let range = get("BYTERANGE").and_then(|br| {
                let (len_s, off_s) = br.split_once('@').unwrap_or((&br, "0"));
                let len: u64 = len_s.trim().parse().ok()?;
                let off: u64 = off_s.trim().parse().ok()?;
                (len > 0).then_some((off, len))
            });
            if let Some(u) = uri {
                let map = (u.to_string(), range);
                if last_map.as_ref() != Some(&map) {
                    out.ids.push(match range {
                        Some((o, l)) => format!("map={}#br={o}-{l}", strip(&map.0)),
                        None => format!("map={}", strip(&map.0)),
                    });
                    out.note_key(&keys, None);
                    out.segs.push(map.clone());
                    out.durs.push(0);
                    last_map = Some(map);
                }
            }
            continue;
        }
        if let Some(attrs) = ln.strip_prefix("#EXT-X-KEY:") {
            keys.update(attrs, base.as_ref().ok());
            continue;
        }
        if let Some(br) = ln.strip_prefix("#EXT-X-BYTERANGE:") {
            let (len_s, off_s) = br.split_once('@').unwrap_or((br, ""));
            let len: u64 = len_s.trim().parse().unwrap_or(0);
            let off: Option<u64> = if off_s.is_empty() {
                None
            } else {
                Some(off_s.trim().parse().unwrap_or(0))
            };
            pending = (len > 0).then_some((off, len));
            continue;
        }
        if ln.starts_with('#') {
            continue;
        }
        let u = base.as_ref().ok().and_then(|b| b.join(ln).ok());
        if let Some(u) = u {
            let r = pending.take().map(|(off, len)| {
                let start = match off {
                    Some(o) => o,
                    None if range_uri.as_deref() == Some(strip(u.as_str()).as_str()) => next_off,
                    None => 0,
                };
                (start, len)
            });
            if let Some((off, len)) = r {
                next_off = off.saturating_add(len);
                range_uri = Some(strip(u.as_str()));
            } else {
                range_uri = None;
            }
            out.note_key(&keys, Some(seq));
            out.segs.push((u.to_string(), r));
            out.durs.push(duration.unwrap_or(0));
            out.ids.push(if use_dates {
                wall_time.map(|t| format!("pdt={t}")).unwrap_or_default()
            } else {
                format!("sq={seq}")
            });
            // A playlist may place its first date on a later segment; save
            // the preceding durations within this continuity section.
            if use_dates && wall_time.is_none() {
                if let Some(length) = duration {
                    before_anchor.push((out.ids.len() - 1, length));
                } else {
                    before_anchor.clear();
                }
            }
            wall_time = wall_time
                .zip(duration.take())
                .and_then(|(t, d)| t.checked_add(d));
            seq = seq.saturating_add(1);
        }
    }
    // Use URL identities where a live window supplies neither a sequence
    // number nor a date.
    if use_dates && out.ids.iter().all(String::is_empty) {
        out.ids.clear();
    }
    out
}

/// `K=V[,K=V...]` attribute list from an EXT-X tag, splitting on commas
/// outside quotes only: `NAME="a,b"` must not break the parse.
fn hls_attrs(s: &str) -> Vec<(String, String)> {
    let mut parts = Vec::new();
    let mut cur = String::new();
    let mut inq = false;
    for c in s.chars() {
        match c {
            '"' => {
                inq = !inq;
                cur.push(c);
            }
            ',' if !inq => parts.push(std::mem::take(&mut cur)),
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        parts.push(cur);
    }
    parts
        .iter()
        .filter_map(|p| {
            p.split_once('=')
                .map(|(k, v)| (k.trim().to_string(), v.trim().trim_matches('"').to_string()))
        })
        .collect()
}

/// `#EXT-X-MEDIA:TYPE=AUDIO` rendition of the *chosen* variant's
/// `AUDIO=` group, resolved absolute: a master that splits audio out would
/// otherwise download into a silent video. `DEFAULT=YES` wins, then
/// `AUTOSELECT=YES`, then the group's first rendition. `None` when the
/// variant has no AUDIO group (embedded or no audio).
fn hls_audio_uri(text: &str, base: &str, variant_uri: &str) -> Option<String> {
    let base = url::Url::parse(base).ok()?;
    // (group, default, autoselect, resolved uri). A rendition without a URI
    // is real too: its audio is muxed into the variant itself.
    let mut rends: Vec<(String, bool, bool, Option<String>)> = Vec::new();
    let mut audio_group: Option<String> = None;
    let mut pending_audio: Option<String> = None;
    for ln in text.lines() {
        let ln = ln.trim();
        if let Some(attrs) = ln.strip_prefix("#EXT-X-MEDIA") {
            let kv = hls_attrs(attrs.trim_start_matches(':'));
            let get = |k: &str| kv.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
            if get("TYPE") == Some("AUDIO") {
                if let Some(g) = get("GROUP-ID") {
                    let uri = match get("URI") {
                        Some(u) => match base.join(u) {
                            Ok(uu) => Some(uu.to_string()),
                            Err(_) => continue,
                        },
                        None => None,
                    };
                    rends.push((
                        g.to_string(),
                        get("DEFAULT") == Some("YES"),
                        get("AUTOSELECT") == Some("YES"),
                        uri,
                    ));
                }
            }
            continue;
        }
        if let Some(attrs) = ln.strip_prefix("#EXT-X-STREAM-INF") {
            let kv = hls_attrs(attrs.trim_start_matches(':'));
            pending_audio = kv
                .iter()
                .find(|(a, _)| a == "AUDIO")
                .map(|(_, v)| v.to_string());
            continue;
        }
        if !ln.is_empty() && !ln.starts_with('#') {
            // The URI line belongs to the STREAM-INF above it: match the
            // *chosen* variant to learn which AUDIO group it uses.
            if let Some(g) = pending_audio.take() {
                if base.join(ln).map(|u| u.to_string()).ok().as_deref() == Some(variant_uri) {
                    audio_group = Some(g);
                }
            }
        }
    }
    let gid = audio_group?;
    rends
        .iter()
        .find(|(g, d, ..)| g == &gid && *d)
        .or_else(|| rends.iter().find(|(g, _, a, _)| g == &gid && *a))
        .or_else(|| rends.iter().find(|(g, ..)| g == &gid))
        // The default rendition being in-band means the variant already
        // carries the main audio: fetching an alternate would replace it.
        .and_then(|(.., u)| u.clone())
}

/// Master playlist -> variant URI with the highest BANDWIDTH, or `None`
/// when this isn't a master playlist. Every `#EXT-X-STREAM-INF` variant:
/// resolved URI plus attributes.
fn hls_variants(text: &str, base: &str) -> Vec<(String, Vec<(String, String)>)> {
    let Ok(base) = url::Url::parse(base) else {
        return vec![];
    };
    let mut out = vec![];
    let mut pending: Option<Vec<(String, String)>> = None;
    for ln in text.lines() {
        let ln = ln.trim();
        if let Some(attrs) = ln.strip_prefix("#EXT-X-STREAM-INF:") {
            pending = Some(hls_attrs(attrs));
            continue;
        }
        if ln.is_empty() || ln.starts_with('#') {
            continue;
        }
        if let Some(a) = pending.take() {
            if let Ok(u) = base.join(ln) {
                out.push((u.to_string(), a));
            }
        }
    }
    out
}

fn hls_bw(a: &[(String, String)]) -> u64 {
    a.iter()
        .find(|(k, _)| k == "BANDWIDTH")
        .and_then(|(_, v)| v.parse().ok())
        .unwrap_or(0)
}

/// The variant to download: the one picked in the quality list when it is
/// in this master playlist, else the highest bandwidth.
fn hls_variant_choices(text: &str, base: &str, want: Option<&str>) -> Vec<String> {
    let mut vs = hls_variants(text, base);
    if let Some(w) = want {
        if let Some((u, _)) = vs.iter().find(|(u, _)| u == w) {
            return vec![u.clone()];
        }
    }
    vs.sort_by_key(|(_, attrs)| std::cmp::Reverse(hls_bw(attrs)));
    vs.into_iter().map(|(uri, _)| uri).collect()
}

/// The HLS quality list: one row per variant, best first.
/// Strong URL/layout hints that a media playlist is audio-only. Master
/// playlists declare audio renditions explicitly; a player can instead hand
/// us a bare media playlist such as SoundCloud's `/aac_160k/.../playlist`.
fn hls_audio_playlist_hint(base: &str) -> bool {
    let path = url::Url::parse(base)
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_else(|_| base.split(['?', '#']).next().unwrap_or("").to_ascii_lowercase());
    path.split('/').any(|part| {
        part.starts_with("aac") || part.starts_with("mp3") || part.starts_with("opus") || part.contains("audio")
    })
}

pub fn hls_ladder(text: &str, base: &str) -> Vec<crate::dash::Quality> {
    let mut rows: Vec<crate::dash::Quality> = hls_variants(text, base)
        .into_iter()
        .map(|(u, a)| {
            let get = |k: &str| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
            let bw = hls_bw(&a);
            let height = get("RESOLUTION")
                .and_then(|r| r.split_once(['x', 'X']))
                .and_then(|(_, h)| h.parse::<u32>().ok());
            let codecs = get("CODECS").unwrap_or("").to_ascii_lowercase();
            let audio_only = height.is_none()
                && !codecs.is_empty()
                && !["avc", "hvc", "hev", "vp9", "vp09", "av01"]
                    .iter()
                    .any(|c| codecs.contains(c));
            let tag = if codecs.contains("av01") {
                " AV1"
            } else if codecs.contains("hvc") || codecs.contains("hev") {
                " HEVC"
            } else if codecs.contains("vp09") || codecs.contains("vp9") {
                " VP9"
            } else {
                ""
            };
            let label = match height {
                Some(h) => format!("MP4 {}{tag}", crate::dash::quality_name(h)),
                None if audio_only => format!("M4A {} kbps", bw.div_ceil(1000)),
                None => format!("MP4 {} kbps{tag}", bw.div_ceil(1000)),
            };
            crate::dash::Quality {
                id: u,
                label,
                height,
                bandwidth: bw,
                audio_only,
                size: None,
                subtitle: false,
                lang: None,
            }
        })
        .collect();
    rows.sort_by(|a, b| {
        (a.audio_only, b.height, b.bandwidth).cmp(&(b.audio_only, a.height, a.bandwidth))
    });
    rows.dedup_by(|a, b| a.id == b.id);
    // Subtitle renditions last, one row each.
    for s in hls_subtitles(text, base) {
        if rows.iter().any(|r| r.id == s.uri) {
            continue;
        }
        let lang = s.lang.clone().filter(|l| !l.is_empty() && l != "und");
        let mut label = format!(
            "VTT {}",
            lang.as_deref()
                .map(str::to_ascii_uppercase)
                .unwrap_or_else(|| "subtitles".into())
        );
        if !s.name.is_empty() && !s.name.eq_ignore_ascii_case(lang.as_deref().unwrap_or("")) {
            label.push_str(" · ");
            label.push_str(&s.name);
        }
        if s.forced {
            label.push_str(" (forced)");
        }
        rows.push(crate::dash::Quality {
            id: s.uri,
            label,
            height: None,
            bandwidth: 0,
            audio_only: false,
            size: None,
            subtitle: true,
            lang,
        });
    }
    // A player can start directly on a media playlist without a master.
    if rows.is_empty()
        && text
            .lines()
            .any(|line| line.trim_start().starts_with("#EXTINF:"))
    {
        let media = hls_parse(text, base);
        if !media.protected && !media.segs.is_empty() {
            let subtitle = media.segs.iter().all(|(uri, _)| is_vtt_url(uri));
            let audio_only = !subtitle && hls_audio_playlist_hint(base);
            rows.push(crate::dash::Quality {
                id: base.to_owned(),
                label: if subtitle {
                    "VTT subtitles"
                } else if audio_only {
                    "M4A audio"
                } else {
                    "HLS stream"
                }
                .into(),
                height: None,
                bandwidth: 0,
                audio_only,
                size: None,
                subtitle,
                lang: None,
            });
            if is_ts_playlist(text, &media) {
                rows.push(crate::dash::Quality {
                    id: HLS_ORIGINAL_TS.into(),
                    label: "MPEG-TS (original)".into(),
                    ..rows[0].clone()
                });
                rows.push(crate::dash::Quality {
                    id: HLS_MKV.into(),
                    label: "Matroska (MKV)".into(),
                    ..rows[0].clone()
                });
            }
        }
    }
    rows
}

const HLS_MKV: &str = "wdm:hls-mkv";
const HLS_MKV_RENDITION: &str = "wdm:hls-mkv:";
const HLS_TS_AAC_RENDITION: &str = "wdm:hls-ts-aac:";
const HLS_ORIGINAL_TS: &str = "wdm:hls-original-ts";

fn hls_matroska(variant: Option<&str>) -> bool {
    variant.is_some_and(|value| value == HLS_MKV || value.starts_with(HLS_MKV_RENDITION))
}

fn hls_transport_with_audio(variant: Option<&str>) -> bool {
    variant.is_some_and(|value| value.starts_with(HLS_TS_AAC_RENDITION))
}

fn is_packed_aac(text: &str, playlist: &HlsPl) -> bool {
    !playlist.protected
        && !playlist.segs.is_empty()
        && !text
            .lines()
            .any(|line| line.trim_start().starts_with("#EXT-X-MAP:"))
        && playlist.segs.iter().all(|(uri, _)| {
            url::Url::parse(uri).is_ok_and(|url| {
                let path = url.path().to_ascii_lowercase();
                path.ends_with(".aac") || path.ends_with(".adts")
            })
        })
}

fn is_ts_playlist(text: &str, playlist: &HlsPl) -> bool {
    !playlist.protected
        && !playlist.segs.is_empty()
        && !text
            .lines()
            .any(|line| line.trim_start().starts_with("#EXT-X-MAP:"))
        && playlist.segs.iter().all(|(u, _)| {
            url::Url::parse(u).is_ok_and(|u| u.path().to_ascii_lowercase().ends_with(".ts"))
        })
}

/// One `#EXT-X-MEDIA:TYPE=SUBTITLES` rendition of a master playlist.
struct HlsSubtitle {
    uri: String,
    name: String,
    lang: Option<String>,
    forced: bool,
}

/// Every subtitle rendition a master playlist offers (resolved URIs).
fn hls_subtitles(text: &str, base: &str) -> Vec<HlsSubtitle> {
    let Ok(b) = url::Url::parse(base) else {
        return vec![];
    };
    text.lines()
        .filter_map(|l| l.trim().strip_prefix("#EXT-X-MEDIA:"))
        .map(hls_attrs)
        .filter(|a| a.iter().any(|(k, v)| k == "TYPE" && v == "SUBTITLES"))
        .filter_map(|a| {
            let get = |k: &str| a.iter().find(|(n, _)| n == k).map(|(_, v)| v.clone());
            Some(HlsSubtitle {
                uri: b.join(&get("URI")?).ok()?.to_string(),
                name: get("NAME").unwrap_or_default(),
                lang: get("LANGUAGE"),
                forced: get("FORCED").is_some_and(|v| v == "YES"),
            })
        })
        .collect()
}

/// The quality list for a stream manifest (HLS master playlist or DASH
/// MPD): what the browser's "Download this video" panel shows, one row per
/// variant or representation. Runs in the native-messaging host
/// process, so a slow manifest never blocks the app's UI.
pub fn media_ladder(msg: &serde_json::Value) -> serde_json::Value {
    use serde_json::json;
    let s = |k: &str| {
        msg.get(k)
            .and_then(|v| v.as_str())
            .filter(|v| !v.is_empty())
    };
    let Some(url) = s("url") else {
        return json!({"ok": false, "err": "no url"});
    };
    if !(url.starts_with("http://") || url.starts_with("https://")) {
        return json!({"ok": false, "err": "unsupported url"});
    }
    // The manifest the page's player already fetched (the extension
    // captures it): no second request, which a one-time token would refuse
    // anyway.
    let (fin, text) = match s("body").filter(|b| b.len() <= 4 * 1024 * 1024) {
        Some(b) => {
            let base = s("body_url")
                .filter(|u| u.starts_with("http://") || u.starts_with("https://"))
                .unwrap_or(url);
            (base.to_string(), b.to_string())
        }
        None => match fetch_ladder_manifest(url, &s) {
            Ok(v) => v,
            Err(e) => return json!({"ok": false, "err": e}),
        },
    };
    if s("format") == Some("hds")
        || matches!(
            legacy_media::Kind::from_url(&fin),
            Some(legacy_media::Kind::Hds)
        )
    {
        if let Some(ladder) = legacy_media::hds::ladder(&text) {
            return ladder;
        }
    }
    let (kind, rows) = if text
        .trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("#EXTM3U")
    {
        let rows = hls_ladder(&text, &fin);
        if rows.is_empty() && hls_parse(&text, &fin).protected {
            return json!({"ok": false, "err": "protected", "protected": true, "kind": "hls", "rows": []});
        }
        ("hls", rows)
    } else if let Some(m) = crate::dash::parse_mpd(&text, &fin) {
        if crate::dash::all_protected(&m) {
            return json!({"ok": false, "err": "protected", "protected": true});
        }
        ("dash", crate::dash::dash_ladder(&m))
    } else {
        return json!({"ok": false, "err": "not a stream manifest"});
    };
    let mut reply = ladder_reply(kind, &rows);
    if kind == "hls"
        && text
            .lines()
            .any(|l| l.trim().starts_with("#EXT-X-STREAM-INF:"))
    {
        let separate_audio = text
            .lines()
            .filter_map(|l| l.trim().strip_prefix("#EXT-X-MEDIA:"))
            .map(hls_attrs)
            .any(|a| {
                a.iter().any(|(k, v)| k == "TYPE" && v == "AUDIO")
                    && a.iter().any(|(k, _)| k == "URI")
            });
        reply["self_contained_renditions"] = json!(!separate_audio);
        if separate_audio {
            for (row, info) in reply["rows"].as_array_mut().unwrap().iter_mut().zip(&rows) {
                if !info.subtitle && !info.audio_only {
                    if let Some(uri) = hls_audio_uri(&text, &fin, &info.id) {
                        row["audio_rendition"] = json!(uri);
                    }
                }
            }
        }
    } else if kind == "hls" && is_packed_aac(&text, &hls_parse(&text, &fin)) {
        reply["packed_aac"] = json!(true);
    }
    reply
}

fn dailymotion_director(url: &str) -> bool {
    util::host_of(url).eq_ignore_ascii_case("cdndirector.dailymotion.com")
}

fn dailymotion_noise_step(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

fn dailymotion_noise_text(seed: &mut u64, min: usize, max: usize) -> String {
    const LETTERS: &[u8] = b"bcdfghjklmnpqrstvwxz";
    let len = min + (dailymotion_noise_step(seed) as usize % (max - min + 1));
    (0..len)
        .map(|_| LETTERS[dailymotion_noise_step(seed) as usize % LETTERS.len()] as char)
        .collect()
}

fn dailymotion_noise_headers() -> Vec<(String, String)> {
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e3779b97f4a7c15);
    let mut seed = now ^ SEQ.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed);
    if seed == 0 {
        seed = 0x2f6e2b1fd213ad89;
    }
    let count = 2 + (dailymotion_noise_step(&mut seed) as usize % 7);
    (0..count)
        .map(|_| (
            dailymotion_noise_text(&mut seed, 8, 24),
            dailymotion_noise_text(&mut seed, 16, 32),
        ))
        .collect()
}

/// Fetch a manifest for `media_ladder` with the page's request context.
fn fetch_ladder_manifest<'a>(
    url: &str,
    s: &dyn Fn(&str) -> Option<&'a str>,
) -> Result<(String, String), String> {
    let dm_director = dailymotion_director(url);
    let mut b = ureq::AgentBuilder::new()
        // The Dailymotion director either answers quickly or wedges the read;
        // don't hold the extension's browser-side fallback hostage for a
        // minute while the retry shapes run.
        .timeout(if dm_director {
            DAILYMOTION_DIRECTOR_TIMEOUT
        } else {
            Duration::from_secs(20)
        })
        .redirects(8)
        .tls_config(net::tls_config())
        .resolver(net::resolve_v4_first);
    if let Some(p) = s("proxy").and_then(|p| ureq::Proxy::new(p).ok()) {
        b = b.proxy(p);
    }
    let agent = b.build();
    // The browser's jar only goes to the host it was read for (or its media
    // family); without `cookie_url` it isn't sent at all.
    let jar_host = s("cookie_url").map(util::host_of).unwrap_or_default();
    let req_host = util::host_of(url);
    let jar_ok = !jar_host.is_empty()
        && (jar_host.eq_ignore_ascii_case(&req_host)
            || media_family(&req_host).is_some_and(|f| media_family(&jar_host) == Some(f)));
    let build_request = |noise: bool| {
        let mut req = agent.get(url).set(
            "User-Agent",
            s("user_agent").unwrap_or("Mozilla/5.0 (Windows NT 10.0; Win64; x64) WDM/1.0"),
        );
        if let Some(r) = s("referer") {
            req = req.set("Referer", r);
        }
        if let Some(c) = s("cookies").filter(|_| jar_ok) {
            req = req.set("Cookie", c);
        }
        if noise {
            for (name, value) in dailymotion_noise_headers() {
                req = req.set(&name, &value);
            }
        }
        req
    };
    // Dailymotion's manifest director intermittently rejects ordinary
    // non-browser clients at its edge. yt-dlp's durable workaround is a
    // spray of meaningless consonant-only headers on the FIRST director
    // request (not only after a refusal); unlike TLS impersonation that is
    // portable here. Other hosts keep the normal header shape.
    let mut result = build_request(dm_director).call();
    if result.is_err() && dm_director {
        for _ in 0..2 {
            result = build_request(true).call();
            if result.is_ok() {
                break;
            }
        }
    }
    let resp = result.map_err(|e| e.to_string())?;
    let fin = resp.get_url().to_string();
    let mut text = String::new();
    http_body::reader(resp, 0, None)
        .map_err(|e| run_err_text(&e))?
        .take(4 * 1024 * 1024 + 1)
        .read_to_string(&mut text)
        .map_err(|_| "unreadable manifest".to_string())?;
    if text.len() > 4 * 1024 * 1024 {
        return Err("Manifest exceeds 4 MiB".into());
    }
    Ok((fin, text))
}

fn ladder_reply(kind: &str, rows: &[crate::dash::Quality]) -> serde_json::Value {
    use serde_json::json;
    json!({
        "ok": true,
        "kind": kind,
        "rows": rows.iter().map(|q| json!({
            "id": q.id,
            "label": q.label,
            "height": q.height,
            "bandwidth": q.bandwidth,
            "audio_only": q.audio_only,
            "size": q.size,
            "subtitle": q.subtitle,
            "lang": q.lang,
        })).collect::<Vec<_>>(),
    })
}

fn has_manifest_selection(item: &DownloadItem) -> bool {
    item.variant
        .as_deref()
        .is_some_and(|v| !v.is_empty() && v != "wdm:flv-mp4")
        && (item.url.starts_with("https://") || item.url.starts_with("http://"))
}

fn read_manifest(r: ureq::Response) -> Result<(String, String), RunErr> {
    let url = r.get_url().to_owned();
    let mut text = String::new();
    const LIMIT: u64 = 16 * 1024 * 1024;
    http_body::reader(r, 0, None)?
        .take(LIMIT + 1)
        .read_to_string(&mut text)
        .map_err(|e| RunErr::Msg(format!("Manifest read: {e}")))?;
    if text.len() as u64 > LIMIT {
        return Err(RunErr::Msg("Manifest exceeds 16 MiB".into()));
    }
    Ok((text, url))
}

/// Does this response/URL describe an HLS playlist?
fn is_hls(url: &str, mime: &str) -> bool {
    // Save a plain `.m3u` audio playlist as a file, unless it's served
    // as Apple's HLS type.
    let path = url::Url::parse(url)
        .map(|u| u.path().to_ascii_lowercase())
        .unwrap_or_default();
    if path.ends_with(".m3u") && !mime.to_ascii_lowercase().contains("vnd.apple.mpegurl") {
        return false;
    }
    mime.to_ascii_lowercase().contains("mpegurl")
        || url::Url::parse(url)
            .map(|u| u.path().to_ascii_lowercase().ends_with(".m3u8"))
            .unwrap_or_else(|_| {
                url.split(['?', '#'])
                    .next()
                    .unwrap_or("")
                    .ends_with(".m3u8")
            })
}

/// `.m3u8` isn't the file users want, the concatenated stream is. The
/// target is MP4: WDM remuxes TS and fMP4 itself (`mpegts`).
fn hls_filename(name: &str) -> String {
    hls_out_name(name, true)
}
fn hls_download_name(name: &str, variant: Option<&str>) -> String {
    match variant {
        variant if hls_matroska(variant) => std::path::Path::new(name)
            .with_extension("mkv")
            .to_string_lossy()
            .into_owned(),
        variant if variant == Some(HLS_ORIGINAL_TS) || hls_transport_with_audio(variant) => {
            hls_out_name(name, false)
        }
        _ => hls_out_name(name, true),
    }
}
fn hls_out_name(name: &str, have_ff: bool) -> String {
    // A subtitle track picked from the quality list keeps its own type.
    let lower = name.to_ascii_lowercase();
    if [".vtt", ".ttml", ".srt", ".dfxp", ".m4a"]
        .iter()
        .any(|e| lower.ends_with(e))
    {
        return name.to_string();
    }
    let ext = if have_ff { "mp4" } else { "ts" };
    match name.rfind('.') {
        Some(i) => format!("{}.{}", &name[..i], ext),
        None => format!("{}.{}", name, ext),
    }
}

/// A WebVTT segment URL (`.vtt` / `.webvtt` path).
fn is_vtt_url(u: &str) -> bool {
    let path = url::Url::parse(u)
        .map(|x| x.path().to_ascii_lowercase())
        .unwrap_or_else(|_| {
            u.split(['?', '#'])
                .next()
                .unwrap_or("")
                .to_ascii_lowercase()
        });
    path.ends_with(".vtt") || path.ends_with(".webvtt")
}

/// Does this response/URL describe an MPEG-DASH manifest?
fn is_dash(url: &str, mime: &str) -> bool {
    mime.to_ascii_lowercase().contains("dash")
        || url::Url::parse(url)
            .map(|u| u.path().to_ascii_lowercase().ends_with(".mpd"))
            .unwrap_or_else(|_| url.split(['?', '#']).next().unwrap_or("").ends_with(".mpd"))
}

impl Engine {
    /// MPEG-DASH (.mpd), entirely in WDM: SegmentTemplate/Timeline/List/
    /// Base, multi-period presentations and live recordings.
    fn run_dash(
        &self,
        item: &DownloadItem,
        manifest: (String, String),
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<u64, RunErr> {
        match self.run_dash_native(item, manifest, ctl, opts)? {
            Some(n) => Ok(n),
            None => Err(RunErr::Msg("unsupported DASH manifest".into())),
        }
    }

    /// GET a manifest (bounded) through the item's request path.
    fn fetch_manifest(
        &self,
        item: &DownloadItem,
        url: &str,
        opts: &EngOpts,
    ) -> Result<(String, String), RunErr> {
        let retry_director = dailymotion_director(url);
        let tries = if retry_director { 3 } else { 1 };
        let mut answer = None;
        for attempt in 0..tries {
            let result = call_follow(url, None, |u, _| {
                let mut req = agent_for_item(opts, item, u, false).get(u);
                if dailymotion_director(u) {
                    req = req.timeout(DAILYMOTION_DIRECTOR_TIMEOUT);
                }
                item_headers(req, item, u, opts)
            });
            let last = attempt + 1 == tries;
            if result.is_ok() || last {
                answer = Some(result);
                break;
            }
        }
        match answer.unwrap() {
            Ok(r) => read_manifest(r),
            Err(CallErr::Refused(m)) => Err(RunErr::Msg(m)),
            Err(CallErr::Http(e)) => {
                Err(auth_challenge(&e, url, opts).unwrap_or_else(|| RunErr::from(e)))
            }
        }
    }

    /// Download one DASH lane's segments into `path`, resumable through the
    /// sidecar under `prefix`. Returns the lane's size.
    #[allow(clippy::too_many_arguments)]
    fn dash_lane(
        &self,
        item: &DownloadItem,
        prefix: &str,
        path: &std::path::Path,
        rep: &crate::dash::Rep,
        base: u64,
        seen: &mut std::collections::HashSet<String>,
        tries: &mut u32,
        last_ev: &mut Instant,
        last_bytes: &mut u64,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<u64, RunErr> {
        check_ctl(ctl)?;
        let indexed = self.dash_indexed_segments(item, rep, opts, None);
        let marker_prefix = format!("{prefix}#dash-index=");
        let marker = indexed.as_ref().map(|segments| {
            // Retain resume progress when the CDN renews query parameters;
            // a different set of byte ranges needs a fresh lane.
            use sha2::Digest;
            let mut hash = sha2::Sha256::new();
            for (url, range) in segments {
                let path = url.split(['?', '#']).next().unwrap_or(url);
                hash.update(format!("{path}\n{range:?}\n"));
            }
            format!("{marker_prefix}{}", to_hex(&hash.finalize()))
        });
        let previous = seen.iter().find(|s| s.starts_with(&marker_prefix));
        let valid_lane = previous.is_none()
            || lane_resume_pos(seen, prefix)
                .is_some_and(|pos| path.metadata().is_ok_and(|m| m.len() >= pos));
        if marker.as_ref() != previous || !valid_lane {
            seen.retain(|key| !lane_key(key, prefix));
        }
        let (mut f, mut pos) = open_lane(path, seen, prefix)?;
        if let Some(marker) = marker {
            seen.insert(marker);
        }
        let segs = indexed.unwrap_or_else(|| rep.segs.clone());
        let pl = HlsPl {
            // A VOD representation's segment list is fixed: its index is the
            // identity, whatever token the URLs carry this time.
            ids: (0..segs.len()).map(|i| format!("n={i}")).collect(),
            segs,
            endlist: true,
            ..Default::default()
        };
        let r = self.hls_drain_playlist(
            item, &pl, prefix, &mut f, &mut pos, base, seen, tries, last_ev, last_bytes, ctl, opts,
        );
        let _ = f.sync_data();
        r.map(|_| pos)
    }

    fn dash_indexed_segments(
        &self,
        item: &DownloadItem,
        rep: &crate::dash::Rep,
        opts: &EngOpts,
        recording_ended: Option<bool>,
    ) -> Option<Vec<crate::dash::Segment>> {
        const INDEX_LIMIT: u64 = 1024 * 1024;
        let index = rep.index.as_ref()?;
        let media = &rep.segs.last()?.0;
        let (url, range) = &index.index;
        let (init_url, init_range) = &index.init;
        if init_url == media && init_range.is_none() {
            return None;
        }
        let bytes = if let Some((start, len)) = *range {
            if len == 0 || len > INDEX_LIMIT {
                return None;
            }
            fetch_range_at(item, url, start, start.checked_add(len - 1)?, opts)
                .ok()?
                .0
        } else {
            let resp = call_follow(url, None, |u, _| {
                item_headers(agent_for_item(opts, item, u, false).get(u), item, u, opts)
            })
            .ok()?;
            if !http_body::whole_response(&resp) {
                return None;
            }
            let mut bytes = Vec::new();
            http_body::reader(resp, 0, None)
                .ok()?
                .take(INDEX_LIMIT + 1)
                .read_to_end(&mut bytes)
                .ok()?;
            if bytes.len() as u64 > INDEX_LIMIT {
                return None;
            }
            bytes
        };
        if rep.webm() {
            let (0, len) = (*init_range).filter(|&(_, len)| len > 0 && len <= INDEX_LIMIT)? else {
                return None;
            };
            if init_url != media {
                return None;
            }
            let (init, total) = fetch_range_at(item, media, 0, len - 1, opts).ok()?;
            let ranges = if let Some(ended) = recording_ended {
                let offsets = crate::mkv::webm_cluster_offsets(&init, &bytes, total)?;
                let last = *offsets.last()?;
                let index_start = (url == media)
                    .then(|| range.map(|(start, _)| start))
                    .flatten()
                    .filter(|&start| start > last);
                let bound = index_start.or(total).filter(|&end| end > last);
                let probe_len = bound.map_or(12, |end| (end - last).min(12));
                let tail =
                    fetch_range_at(item, media, last, last.checked_add(probe_len - 1)?, opts)
                        .ok()
                        .and_then(|(header, _)| crate::mkv::webm_cluster_size(&header));
                let last_len = match tail {
                    Some(Some(size)) => bound.is_none_or(|end| size <= end - last).then_some(size),
                    Some(None) if ended || index_start.is_some() => bound.map(|end| end - last),
                    _ => None,
                };
                if ended && last_len.is_none() {
                    return None;
                }
                let mut ranges = vec![(0, len)];
                ranges.extend(crate::mkv::cluster_spans(&offsets));
                ranges.extend(last_len.map(|n| (last, n)));
                ranges
            } else {
                crate::mkv::webm_cluster_ranges(&init, &bytes, total?)?
            };
            return Some(
                ranges
                    .into_iter()
                    .map(|range| (media.clone(), Some(range)))
                    .collect(),
            );
        }
        let origin = range.map_or(0, |(start, _)| start);
        let ranges = crate::isom::sidx_ranges(&bytes, origin, url != media, |start, len| {
            let end = start.checked_add(len - 1)?;
            fetch_range_at(item, url, start, end, opts)
                .ok()
                .map(|(bytes, _)| bytes)
        })?;
        if let Some((start, len)) = init_range.filter(|_| init_url == media) {
            if ranges[0].0 < start.checked_add(len)? {
                return None;
            }
        }
        // An external index may honor Range even when its media origin does
        // not: check before choosing an indexed plan and touching the lane.
        if url != media {
            let start = ranges[0].0;
            fetch_range_at(item, media, start, start, opts).ok()?;
        }
        let mut segments = Vec::with_capacity(ranges.len() + 1);
        segments.push(index.init.clone());
        segments.extend(ranges.into_iter().map(|range| (media.clone(), Some(range))));
        Some(segments)
    }

    /// The downloaded video lane and its audio lane become one progressive
    /// file: `isom` for MP4 pairs, Matroska when either side is WebM; a lone
    /// fragmented MP4 is repacked.
    fn mux_dash_lanes(
        &self,
        item: &DownloadItem,
        part: &std::path::Path,
        ha: &std::path::Path,
        has_audio: bool,
        audio_optional: bool,
        audio_edits: Option<&crate::isom::AudioEdits>,
    ) -> Result<u64, RunErr> {
        let tmp = part.with_extension("wdmmux");
        let mp4 = |p: &std::path::Path| Self::sniff_container(p) == "mp4";
        // A live recording stopped before its audio lane got any media keeps
        // the video rather than failing the whole file.
        let has_audio = has_audio
            && !(audio_optional && mp4(ha) && matches!(crate::isom::has_media_data(ha), Ok(false)));
        let mut merged = false;
        if has_audio && ha.is_file() {
            let r = if mp4(part) && mp4(ha) {
                crate::isom::merge_with_audio_edits(&[part, ha], &tmp, audio_edits)
            } else {
                crate::mkv::merge_with_audio_edits(&[part, ha], &tmp, audio_edits)
            };
            match r {
                Ok(_) => {
                    std::fs::rename(&tmp, part).map_err(io_err)?;
                    let _ = std::fs::remove_file(ha);
                    merged = true;
                }
                Err(e) => {
                    // Refused: the video is still the download, and the audio
                    // is saved beside it, not an Error with both lanes hidden
                    // among the parts.
                    let _ = std::fs::remove_file(&tmp);
                    net::trace(|| format!("dash mux refused ({e}); audio kept beside the video"));
                    keep_audio_beside(item, ha);
                }
            }
        }
        if !merged && mp4(part) {
            // Video-only fMP4: repack so the index sits up front; a failed
            // repack keeps the playable fragmented file.
            if crate::isom::merge(&[part], &tmp).is_ok() && tmp.is_file() {
                std::fs::rename(&tmp, part).map_err(io_err)?;
            } else {
                let _ = std::fs::remove_file(&tmp);
            }
        }
        Ok(part.metadata().map(|m| m.len()).unwrap_or(0))
    }

    /// Native DASH: fetch and parse the MPD, download the chosen video
    /// representation and its audio partner segment by segment (resumable
    /// through the sidecar like HLS), then mux in-process. Multi-period
    /// presentations download one lane per period and stream and are joined
    /// sample by sample; live manifests record until the stream ends or the
    /// user stops. `Ok(None)` = not a manifest WDM can read.
    fn run_dash_native(
        &self,
        item: &DownloadItem,
        manifest: (String, String),
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<Option<u64>, RunErr> {
        let (text, mpd_url) = manifest;
        let Some(mut mpd) = crate::dash::parse_mpd(&text, &mpd_url) else {
            return Ok(None);
        };
        let mut seen = load_sidecar_hls(item).unwrap_or_default();
        let live_recording = mpd.dynamic
            || dash_recording::has_parts(&seen)
            || (item.part_path().is_file()
                && (live_webm_checkpoint(&seen, LIVE_WEBM_CURRENT).is_some()
                    || live_webm_checkpoint(&seen, dash_recording::FORMAT).is_some()));
        let mut refresh_url = mpd.location.take().unwrap_or_else(|| mpd_url.clone());
        if mpd.dynamic && refresh_url != mpd_url {
            // A broadcast's entry URL can calculate a new event clock on each
            // request: use its stable snapshot before resolving media.
            check_ctl(ctl)?;
            if let Ok((text, fetched_url)) = self.fetch_manifest(item, &refresh_url, opts) {
                if let Some(mut updated) = crate::dash::parse_mpd(&text, &fetched_url)
                    .filter(|update| update.period_reps.iter().any(|reps| !reps.is_empty()))
                {
                    refresh_url = updated.location.take().unwrap_or(fetched_url);
                    mpd = updated;
                }
            }
        }
        if crate::dash::all_protected(&mpd) {
            return Err(RunErr::Msg(
                "protected (DRM) DASH stream — not supported".into(),
            ));
        }
        // A live presentation grows in its newest period.
        if live_recording {
            if let Some(last) = mpd.period_reps.last() {
                mpd.reps = last.clone();
            }
        }
        // A text track picked from the quality list: a subtitle file.
        if let Some(rep) = item.variant.as_deref().and_then(|v| {
            mpd.reps
                .iter()
                .find(|r| r.id == v && crate::dash::subtitle_file(r))
        }) {
            let webvtt = crate::subs::extension(&rep.mime, &rep.codecs) == "vtt";
            return self
                .save_subtitles(item, &rep.segs, &HashMap::new(), webvtt, ctl, opts)
                .map(Some);
        }
        let Some((video, audio)) = crate::dash::pick(&mpd, item.variant.as_deref()) else {
            return Ok(None);
        };
        let (video, audio) = (video.clone(), audio.cloned());
        if live_recording {
            return self
                .run_dash_live(
                    item,
                    ctl,
                    opts,
                    LiveDashSelection {
                        mpd,
                        refresh_url,
                        video,
                        audio,
                        audio_init: None,
                    },
                    seen,
                )
                .map(Some);
        }
        let part = item.part_path();
        let ha = part.with_extension("wdmha");
        let mut tries = 0u32;
        let mut last_ev = Instant::now() - Duration::from_secs(1);
        let mut last_bytes = 0u64;

        if mpd.periods > 1 {
            // One lane file per period and stream, joined at the end.
            let mut lanes: Vec<(String, std::path::PathBuf, crate::dash::Rep)> = vec![];
            let mut periods = Vec::new();
            for (k, reps) in mpd.period_reps.iter().enumerate() {
                let v = if k == 0 {
                    Some(video.clone())
                } else {
                    crate::dash::pick_like(reps, &video).cloned()
                };
                let Some(v) = v else {
                    return Err(RunErr::Msg(format!(
                        "period {} has no matching video",
                        k + 1
                    )));
                };
                lanes.push((
                    format!("p{k}v:"),
                    part.with_extension(format!("wdmp{k}v")),
                    v,
                ));
                if let Some(a) = &audio {
                    let a2 = if k == 0 {
                        Some(a.clone())
                    } else {
                        crate::dash::pick_like(reps, a).cloned()
                    };
                    if let Some(a2) = a2 {
                        lanes.push((
                            format!("p{k}a:"),
                            part.with_extension(format!("wdmp{k}a")),
                            a2,
                        ));
                    }
                }
                let start_ms =
                    mpd.period_starts[k].map(|seconds| (seconds * 1000.0).round() as i64);
                periods.push((lanes.len(), start_ms));
            }
            let mut base = 0u64;
            for (prefix, path, rep) in &lanes {
                match self.dash_lane(
                    item,
                    prefix,
                    path,
                    rep,
                    base,
                    &mut seen,
                    &mut tries,
                    &mut last_ev,
                    &mut last_bytes,
                    ctl,
                    opts,
                ) {
                    Ok(n) => base += n,
                    Err(e) => {
                        save_sidecar_hls(item, &seen);
                        return Err(e);
                    }
                }
            }
            save_sidecar_hls(item, &seen);
            check_ctl(ctl)?;
            let files: Vec<&std::path::Path> = lanes.iter().map(|l| l.1.as_path()).collect();
            let tmp = part.with_extension("wdmmux");
            if files
                .iter()
                .any(|file| Self::sniff_container(file) == "WebM")
            {
                crate::mkv::merge_periods(&files, &periods, &tmp)
                    .map_err(|e| RunErr::Msg(format!("remux: {e}")))?;
            } else {
                let groups = files
                    .iter()
                    .enumerate()
                    .map(|(i, file)| crate::isom::parse(file, i))
                    .collect::<Result<Vec<_>, _>>()
                    .map_err(|e| RunErr::Msg(format!("remux: {e}")))?;
                let tracks = crate::isom::concat_periods(groups)
                    .map_err(|e| RunErr::Msg(format!("remux: {e}")))?;
                crate::isom::write(&tracks, &files, &tmp)
                    .map_err(|e| RunErr::Msg(format!("remux: {e}")))?;
            }
            std::fs::rename(&tmp, &part).map_err(io_err)?;
            for f in files {
                let _ = std::fs::remove_file(f);
            }
            return Ok(Some(part.metadata().map(|m| m.len()).unwrap_or(0)));
        }

        let vpos = match self.dash_lane(
            item,
            "",
            &part,
            &video,
            0,
            &mut seen,
            &mut tries,
            &mut last_ev,
            &mut last_bytes,
            ctl,
            opts,
        ) {
            Ok(n) => n,
            Err(e) => {
                save_sidecar_hls(item, &seen);
                return Err(e);
            }
        };
        if let Some(a) = &audio {
            if let Err(e) = self.dash_lane(
                item,
                "a:",
                &ha,
                a,
                vpos,
                &mut seen,
                &mut tries,
                &mut last_ev,
                &mut last_bytes,
                ctl,
                opts,
            ) {
                save_sidecar_hls(item, &seen);
                return Err(e);
            }
        }
        save_sidecar_hls(item, &seen);
        check_ctl(ctl)?;
        self.mux_dash_lanes(item, &part, &ha, audio.is_some(), false, None)
            .map(Some)
    }

    fn prepare_live_dash_audio_init(
        &self,
        item: &DownloadItem,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        audio: Option<&crate::dash::Rep>,
        seen: &std::collections::HashSet<String>,
    ) -> Result<Option<PreparedDashAudioInit>, RunErr> {
        use sha2::Digest;

        let Some(segment) = audio.and_then(|rep| rep.segment_initialization()) else {
            return Ok(None);
        };
        let path = item.part_path().with_extension("wdmha");
        let recorded_pos = lane_resume_pos(seen, "a:")
            .unwrap_or_default()
            .min(path.metadata().map_or(0, |info| info.len()));
        let recorded = dash_recording::AudioInitialization::load(seen, recorded_pos);
        if let Some(init) = recorded
            .as_ref()
            .filter(|init| init.observed == *segment || init.source == *segment)
        {
            let mut checkpoint = init.clone();
            checkpoint.observed = segment.clone();
            return Ok(Some(PreparedDashAudioInit {
                checkpoint,
                staged: None,
                continues_lane: true,
            }));
        }

        check_ctl(ctl)?;
        let (url, range) = segment;
        let response = call_follow(url, None, |url, _| {
            let mut request = item_headers(
                agent_for_item(opts, item, url, false).get(url),
                item,
                url,
                opts,
            );
            if let Some((offset, len)) = *range {
                request = request.set(
                    "Range",
                    &format!(
                        "bytes={offset}-{}",
                        offset.saturating_add(len.saturating_sub(1))
                    ),
                );
            }
            request
        })
        .map_err(|err| match err {
            CallErr::Http(err) => RunErr::from(err),
            CallErr::Refused(err) => RunErr::Msg(err),
        })?;
        if range.is_none() && !http_body::whole_response(&response) {
            return Err(RunErr::Msg(
                "Incomplete DASH audio initialization response".into(),
            ));
        }
        let content_type = response
            .header("Content-Type")
            .unwrap_or("")
            .to_ascii_lowercase();
        if content_type.contains("html") || content_type.contains("json") {
            return Err(RunErr::Msg(
                "The DASH audio initialization URL returned an error page".into(),
            ));
        }
        let mut reader = hls_crypto::segment_reader(response, None, *range)?;
        let folder = path.parent().unwrap_or_else(|| item.work_dir());
        std::fs::create_dir_all(folder).map_err(io_err)?;
        let mut staged = tempfile::tempfile_in(folder).map_err(io_err)?;
        let mut digest = sha2::Sha256::new();
        let mut bytes = 0u64;
        let mut buffer = vec![0; CHUNK];
        loop {
            opts.quota.wait(|| check_ctl(ctl))?;
            check_ctl(ctl)?;
            let count = self
                .limiter
                .read_paced(&mut reader, &mut buffer, ctl)
                .map_err(|error| {
                    RunErr::Msg(format!("Could not read DASH audio initialization: {error}"))
                })?;
            if count == 0 {
                break;
            }
            if bytes == 0 && matches!(buffer[0], b'<' | b'{') {
                return Err(RunErr::Msg(
                    "The DASH audio initialization URL returned an error page".into(),
                ));
            }
            if free_space(folder).is_some_and(|free| free < DISK_FLOOR) {
                return Err(RunErr::Msg(format!(
                    "Disk nearly full in {}",
                    folder.display()
                )));
            }
            opts.quota.record(count as u64);
            staged.write_all(&buffer[..count]).map_err(io_err)?;
            digest.update(&buffer[..count]);
            bytes += count as u64;
        }
        if bytes == 0 {
            return Err(RunErr::Msg("Empty DASH audio initialization".into()));
        }
        staged.seek(SeekFrom::Start(0)).map_err(io_err)?;
        let sha256 = to_hex(&digest.finalize());
        let same_bytes = recorded
            .as_ref()
            .is_some_and(|init| init.bytes == bytes && init.sha256 == sha256);
        // Older sidecars can vouch for an exact URL and range: check the
        // committed file prefix before adopting the new digest metadata.
        let legacy_match = if recorded.is_none()
            && recorded_pos >= bytes
            && seen.contains(&stream_segment_url_key("a:", url, *range))
        {
            let mut prefix = File::open(&path).map_err(io_err)?;
            let mut digest = sha2::Sha256::new();
            let mut remaining = bytes;
            while remaining > 0 {
                let count = remaining.min(buffer.len() as u64) as usize;
                prefix.read_exact(&mut buffer[..count]).map_err(io_err)?;
                digest.update(&buffer[..count]);
                remaining -= count as u64;
            }
            to_hex(&digest.finalize()) == sha256
        } else {
            false
        };
        let source = recorded
            .filter(|_| same_bytes)
            .map_or_else(|| segment.clone(), |init| init.source);
        Ok(Some(PreparedDashAudioInit {
            checkpoint: dash_recording::AudioInitialization {
                source,
                observed: segment.clone(),
                bytes,
                sha256,
            },
            staged: Some(staged),
            continues_lane: same_bytes || legacy_match,
        }))
    }

    fn run_dash_live(
        &self,
        item: &DownloadItem,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        mut selection: LiveDashSelection,
        mut seen: std::collections::HashSet<String>,
    ) -> Result<u64, RunErr> {
        let mut parts = dash_recording::RecordingParts::load(&seen)?;
        parts.finish_pending(item, &mut seen)?;
        let _ = parts.finish_revision(item, &mut seen);
        self.report_dash_parts(item, &parts.saved);
        let initialize_audio = |audio: Option<&crate::dash::Rep>, seen: &_| {
            let mut attempt = 0;
            loop {
                match self.prepare_live_dash_audio_init(item, ctl, opts, audio, seen) {
                    Err(RunErr::Paused) => return Err(RunErr::Paused),
                    Err(RunErr::Stopped) => return Err(RunErr::Stopped),
                    Err(_) if attempt < opts.retries => {
                        attempt += 1;
                        wait_sliced(retry_wait(attempt, None), ctl)?;
                    }
                    result => return result,
                }
            }
        };
        loop {
            if selection.audio_init.is_none() {
                selection.audio_init = initialize_audio(selection.audio.as_ref(), &seen)?;
            }
            let format = selection.format();
            let format_changed = match live_webm_checkpoint(&seen, dash_recording::FORMAT) {
                Some(recorded) => recorded != format,
                None => live_webm_checkpoint(&seen, LIVE_WEBM_CURRENT).is_some_and(|old| {
                    LiveWebmSource::from_reps(&selection.video, selection.audio.as_ref())
                        .is_none_or(|next| next.changes(old).is_none())
                }),
            };
            let audio_pos = lane_resume_pos(&seen, "a:").unwrap_or_default();
            let replaced_audio = audio_pos > 0
                && match &selection.audio_init {
                    Some(init) => !init.continues_lane,
                    None => dash_recording::AudioInitialization::load(&seen, audio_pos).is_some(),
                };
            if format_changed || replaced_audio {
                if lane_resume_pos(&seen, "").is_some_and(|pos| pos > 0) {
                    self.archive_live_dash_part(item, &mut parts, &mut seen, &selection)?;
                } else {
                    parts.reset_lanes(item, &mut seen)?;
                }
            }
            if lane_resume_pos(&seen, "a:").unwrap_or_default() == 0
                && selection
                    .audio_init
                    .as_ref()
                    .is_some_and(|init| init.staged.is_none())
            {
                selection.audio_init = initialize_audio(selection.audio.as_ref(), &seen)?;
            }
            seen.retain(|entry| !entry.starts_with(dash_recording::FORMAT));
            seen.insert(format!("{}{format}", dash_recording::FORMAT));
            match self.run_dash_live_part(item, ctl, opts, selection, &mut seen, &mut parts)? {
                LiveDashOutcome::Complete(bytes) => {
                    parts.retire_finished_parts(item);
                    return Ok(bytes);
                }
                LiveDashOutcome::Rollover(next) => selection = *next,
            }
        }
    }

    fn report_dash_parts(&self, item: &DownloadItem, parts: &[dash_recording::RecordedPart]) {
        if !parts.is_empty() {
            self.report_recorded_parts(parts.iter().filter_map(|part| {
                let path = item.save_dir.join(&part.name);
                path.metadata()
                    .is_ok_and(|file| file.is_file() && file.len() == part.bytes)
                    .then_some(RecordedDownloadPart {
                        id: item.id,
                        path,
                        bytes: part.bytes,
                    })
            }));
        }
    }

    fn archive_live_dash_part(
        &self,
        item: &DownloadItem,
        parts: &mut dash_recording::RecordingParts,
        seen: &mut std::collections::HashSet<String>,
        next: &LiveDashSelection,
    ) -> Result<(), RunErr> {
        let audio_carry = dash_audio_carry(seen, next);
        let cut = dash_recording_cut(
            seen,
            audio_carry
                .as_ref()
                .map(|carry| carry.boundary_ms)
                .or_else(|| {
                    live_webm_checkpoint(seen, dash_recording::AUDIO_START)?;
                    live_period_start(&next.mpd)
                }),
        );
        let part = item.part_path();
        let audio = part.with_extension("wdmha");
        let (file, video_pos) = open_lane(&part, seen, "")?;
        drop(file);
        let audio = if lane_resume_pos(seen, "a:").is_some_and(|pos| pos > 0) {
            let (file, pos) = open_lane(&audio, seen, "a:")?;
            drop(file);
            (pos > 0).then_some(audio)
        } else {
            None
        };
        let clipped_video =
            seen.contains("#live-dash-index") && Self::sniff_container(&part) == "WebM";
        let clipped_audio = seen.contains("a:#live-dash-index")
            && audio
                .as_ref()
                .is_some_and(|path| Self::sniff_container(path) == "WebM");
        let audio_pos = audio
            .as_ref()
            .map_or(0, |_| lane_resume_pos(seen, "a:").unwrap_or(0));
        let retired = if next.mpd.dynamic
            && (clipped_video || clipped_audio)
            && (audio_carry.is_none()
                || free_space(item.work_dir())
                    .is_none_or(|free| free >= DISK_FLOOR.saturating_add(audio_pos)))
        {
            let lanes = retired_dash_lanes(seen, audio_carry.is_some());
            (!lanes.is_empty()).then_some(dash_recording::RetiredMedia {
                lanes,
                cut,
                positions: [video_pos, audio_pos],
            })
        } else {
            None
        };
        let media_seen = seen.clone();
        parts.archive(item, seen, audio_carry, retired, |destination| {
            Self::render_live_dash_part(&part, audio.as_deref(), &media_seen, cut, destination)
        })?;
        self.report_dash_parts(item, &parts.saved[parts.saved.len() - 1..]);
        Ok(())
    }

    fn render_live_dash_part(
        part: &std::path::Path,
        audio: Option<&std::path::Path>,
        seen: &std::collections::HashSet<String>,
        cut: Option<crate::mkv::RecordingCut>,
        destination: &std::path::Path,
    ) -> Result<&'static str, RunErr> {
        let clipped_video =
            seen.contains("#live-dash-index") && Self::sniff_container(part) == "WebM";
        let audio_webm = audio.is_some_and(|path| Self::sniff_container(path) == "WebM");
        let clipped_audio = seen.contains("a:#live-dash-index") && audio_webm;
        let audio_edits = match audio {
            Some(path) => dash_recording::packet_edits(path, audio_webm, seen)?,
            None => None,
        };
        let paths: Vec<_> = std::iter::once(part).chain(audio).collect();
        let remux_err = |e: &dyn std::fmt::Display| {
            RunErr::Msg(format!("Could not finish DASH recording part: {e}"))
        };
        if clipped_video || clipped_audio || cut.is_some() {
            let mut lanes = vec![(part, clipped_video, live_webm_epochs(seen, ""))];
            if let Some(audio) = audio {
                lanes.push((audio, clipped_audio, live_webm_epochs(seen, "a:")));
            }
            crate::mkv::merge_recording(&lanes, destination, cut, audio_edits.as_ref())
                .map_err(|e| remux_err(&e))?;
            return Ok("mkv");
        }
        if paths
            .iter()
            .any(|path| Self::sniff_container(path) == "WebM")
        {
            crate::mkv::merge_with_audio_edits(&paths, destination, audio_edits.as_ref())
                .map_err(|e| remux_err(&e))?;
            Ok("mkv")
        } else {
            crate::isom::merge_with_audio_edits(&paths, destination, audio_edits.as_ref())
                .map_err(|e| remux_err(&e))?;
            Ok("mp4")
        }
    }

    fn refresh_retired_dash_parts(
        &self,
        item: &DownloadItem,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        mpd: &crate::dash::Mpd,
        parts: &mut dash_recording::RecordingParts,
        seen: &mut std::collections::HashSet<String>,
    ) -> Result<(), RunErr> {
        match parts.finish_revision(item, seen) {
            Ok(Some(index)) => self.report_dash_parts(item, &parts.saved[index..=index]),
            Ok(None) => {}
            Err(_) => return Ok(()),
        }
        for retired in parts.retired.clone() {
            let scratch = retired.item(item);
            if !std::fs::symlink_metadata(scratch.work_dir())
                .is_ok_and(|info| info.file_type().is_dir())
            {
                continue;
            }
            let Some(mut scratch_seen) = load_sidecar_hls(&scratch) else {
                continue;
            };
            let part = scratch.part_path();
            let audio = part.with_extension("wdmha");
            for source in &retired.media.lanes {
                check_ctl(ctl)?;
                let rep = mpd
                    .period_reps
                    .iter()
                    .zip(&mpd.period_starts)
                    .rev()
                    .filter(|(_, start)| {
                        source.period_start.is_none_or(|expected| {
                            start.is_some_and(|start| (start * 1000.0).round() as i64 == expected)
                        })
                    })
                    .flat_map(|(reps, _)| reps)
                    .find(|rep| {
                        !rep.protected
                            && (rep.kind == crate::dash::Kind::Audio) == source.audio
                            && indexed_webm_resource(rep).as_ref() == Some(&source.resource)
                    });
                let Some(segments) = rep.and_then(|rep| {
                    self.dash_indexed_segments(&scratch, rep, opts, Some(!mpd.dynamic))
                }) else {
                    continue;
                };
                let (lane, path) = if source.audio {
                    ("a:", &audio)
                } else {
                    ("", &part)
                };
                let ids: Vec<_> = segments
                    .iter()
                    .map(|(_, range)| {
                        webm_range_id(
                            source.namespace.as_deref(),
                            range.expect("indexed WebM range").0,
                        )
                    })
                    .collect();
                if ids
                    .iter()
                    .skip(1)
                    .all(|id| scratch_seen.contains(&format!("{lane}#{id}")))
                {
                    continue;
                }
                let Ok((mut file, mut pos)) = open_lane(path, &scratch_seen, lane) else {
                    continue;
                };
                let mut playlist = HlsPl {
                    segs: segments,
                    ids,
                    quiet: true,
                    endlist: true,
                    ..Default::default()
                };
                prepare_webm_append(
                    &mut playlist,
                    &mut scratch_seen,
                    lane,
                    &source.resource,
                    pos,
                );
                let mut bytes = pos;
                let result = self.hls_drain_playlist(
                    &scratch,
                    &playlist,
                    lane,
                    &mut file,
                    &mut pos,
                    0,
                    &mut scratch_seen,
                    &mut 0,
                    &mut Instant::now(),
                    &mut bytes,
                    ctl,
                    opts,
                );
                file.sync_data().map_err(io_err)?;
                save_sidecar_hls_checked(&scratch, &scratch_seen)?;
                if matches!(result, Err(RunErr::Paused | RunErr::Stopped)) {
                    return result;
                }
            }
            let positions = [
                lane_resume_pos(&scratch_seen, "").unwrap_or(0),
                lane_resume_pos(&scratch_seen, "a:").unwrap_or(0),
            ];
            if positions == retired.media.positions {
                continue;
            }
            let Ok((file, _)) = open_lane(&part, &scratch_seen, "") else {
                continue;
            };
            drop(file);
            if positions[1] > 0 {
                let Ok((file, _)) = open_lane(&audio, &scratch_seen, "a:") else {
                    continue;
                };
                drop(file);
            }
            let result = parts.revise(item, seen, retired.index, positions, |destination| {
                Self::render_live_dash_part(
                    &part,
                    (positions[1] > 0).then_some(audio.as_path()),
                    &scratch_seen,
                    retired.media.cut,
                    destination,
                )
                .map(|_| ())
            });
            match result {
                Ok(Some(index)) => self.report_dash_parts(item, &parts.saved[index..=index]),
                Ok(None) => {}
                Err(_) => break,
            }
        }
        Ok(())
    }

    /// Record through compatible refreshes, or hand the next format back to
    /// the recording loop after checkpointing the current lanes.
    fn run_dash_live_part(
        &self,
        item: &DownloadItem,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
        selection: LiveDashSelection,
        seen: &mut std::collections::HashSet<String>,
        parts: &mut dash_recording::RecordingParts,
    ) -> Result<LiveDashOutcome, RunErr> {
        let LiveDashSelection {
            mpd: first,
            mut refresh_url,
            video,
            audio,
            mut audio_init,
        } = selection;
        let known_format = dash_track_format(&video, audio.as_ref());
        let part = item.part_path();
        let ha = part.with_extension("wdmha");
        let mut current = live_webm_checkpoint(seen, LIVE_WEBM_CURRENT).map(str::to_string);
        if current.as_ref().is_some_and(|key| {
            key.split('/').nth(1).is_some_and(|lane| !lane.is_empty()) != audio.is_some()
        }) {
            return Err(RunErr::Msg(
                "The live DASH manifest no longer offers the recorded WebM tracks".into(),
            ));
        }
        let (mut vf, mut vpos) = open_lane(&part, seen, "")?;
        let mut alane = match audio {
            Some(_) => Some(open_lane(&ha, seen, "a:")?),
            None => None,
        };
        // A recording must keep its addressing mode across refreshes: a
        // temporary index failure must never append the entire media file.
        let use_index = |rep: &crate::dash::Rep, pos, marker| {
            if pos > 0 {
                seen.contains(marker)
            } else {
                rep.index.is_some()
            }
        };
        let indexed_video = use_index(&video, vpos, "#live-dash-index");
        let indexed_audio = audio.as_ref().is_some_and(|rep| {
            use_index(
                rep,
                alane.as_ref().map_or(0, |(_, pos)| *pos),
                "a:#live-dash-index",
            )
        });
        let clipped_video = indexed_video && video.webm();
        let clipped_audio = indexed_audio && audio.as_ref().is_some_and(|rep| rep.webm());
        let resource = (clipped_video && (audio.is_none() || clipped_audio))
            .then(|| LiveWebmSource::from_reps(&video, audio.as_ref()))
            .flatten();
        let mut finish_existing = false;
        if let Some(next) = &resource {
            let key = next.key();
            if current.as_ref() != Some(&key) {
                let changes = match current.as_deref() {
                    None => Some([true, audio.is_some()]),
                    Some(old) => next.changes(old).filter(|&changes| {
                        !next.was_retired(seen, changes)
                            && webm_lanes_initialized(seen, old, audio.is_some())
                    }),
                };
                if let Some(changes) = changes {
                    activate_webm_source(
                        seen,
                        current.as_deref(),
                        &key,
                        changes,
                        (&video, vpos),
                        audio
                            .as_ref()
                            .zip(alane.as_ref())
                            .map(|(rep, (_, pos))| (rep, *pos)),
                        live_period_start(&first),
                    );
                    current = Some(key);
                } else {
                    finish_existing = true;
                }
            }
        } else if current.is_some() {
            return Err(RunErr::Msg(
                "The live DASH manifest no longer offers the recorded WebM format".into(),
            ));
        }
        if indexed_video {
            seen.insert("#live-dash-index".into());
            if vpos == 0 {
                seen.insert("#pos=0".into());
            }
        }
        if indexed_audio {
            seen.insert("a:#live-dash-index".into());
            if alane.as_ref().is_some_and(|(_, pos)| *pos == 0) {
                seen.insert("a:#pos=0".into());
            }
        }
        if live_webm_checkpoint(seen, dash_recording::VIDEO_SHIFT).is_none() {
            if let Some(shift) = live_period_start(&first)
                .and_then(|start| start.checked_sub(video.presentation_offset_ms))
            {
                seen.insert(format!("{}{shift}", dash_recording::VIDEO_SHIFT));
            }
        }
        remember_dash_period(seen, &first, audio.as_ref(), audio_init.as_ref());
        let mut tries = 0u32;
        let mut last_ev = Instant::now() - Duration::from_secs(1);
        let mut last_bytes = vpos;
        let mut mpd = first;
        let (mut vrep, mut arep) = (video, audio);
        let mut rollover: Option<Box<LiveDashSelection>> = None;
        // Stop with something recorded = finish the file.
        macro_rules! live {
            ($l:lifetime, $e:expr) => {
                match $e {
                    Err(RunErr::Stopped) if vpos > 0 => {
                        ctl.cancel.store(false, Ordering::Relaxed);
                        rollover = None;
                        break $l;
                    }
                    Err(e) => {
                        save_sidecar_hls(item, &seen);
                        return Err(e);
                    }
                    Ok(v) => v,
                }
            };
        }
        // A live recording starts at the live edge: the first
        // round takes only the init section and the newest few segments, so
        // video and audio advance together. The skipped backlog is marked
        // done so later rounds don't fetch it.
        const LIVE_EDGE_SEGMENTS: usize = 3;
        let playlist = |segs: Vec<crate::dash::Segment>,
                        indexed_webm: bool,
                        namespace: Option<&str>,
                        timed_audio: Option<(&crate::dash::SegmentTimeline, &str)>,
                        first: bool,
                        lane: &str,
                        seen: &mut std::collections::HashSet<String>| {
            let stable_audio = if lane == "a:" && indexed_audio && !indexed_webm {
                use sha2::Digest;
                segs.last()
                    .and_then(|(url, _)| url.split(['?', '#']).next())
                    .map(|media| to_hex(&sha2::Sha256::digest(media.as_bytes())))
            } else {
                None
            };
            let mut pl = HlsPl {
                endlist: true,
                keep_segment_urls: timed_audio.is_some(),
                ..Default::default()
            };
            if indexed_webm && segs.len() == 1 {
                // Only initialization bytes are available so far.
                return pl;
            }
            let skip_end = if first {
                segs.len().saturating_sub(LIVE_EDGE_SEGMENTS)
            } else {
                0
            };
            for (i, (url, range)) in segs.into_iter().enumerate() {
                // The published length of the last subrange can change when
                // a later cue appears; its start is the stable key.
                let id = if indexed_webm {
                    webm_range_id(namespace, range.expect("indexed WebM range").0)
                } else if let Some(source) = &stable_audio {
                    if i == 0 {
                        format!("dash-audio-init={source}")
                    } else {
                        range
                            .map(|(start, _)| format!("dash-audio-start={source}/{start}"))
                            .unwrap_or_default()
                    }
                } else if let Some((timeline, source)) = timed_audio {
                    i.checked_sub(1)
                        .and_then(|index| timeline.span(index))
                        .map(|(start, duration)| {
                            let nominal = if timeline.is_nominal() {
                                "/nominal"
                            } else {
                                ""
                            };
                            format!(
                                "dash-audio-time={source}{nominal}/{}/{start}/{duration}",
                                timeline.timescale,
                            )
                        })
                        .unwrap_or_default()
                } else {
                    String::new()
                };
                if i > 0 && i < skip_end {
                    if id.is_empty() || pl.keep_segment_urls {
                        seen.insert(stream_segment_url_key(lane, &url, range));
                    }
                    if !id.is_empty() {
                        seen.insert(format!("{lane}#{id}"));
                    }
                } else {
                    if indexed_webm || stable_audio.is_some() || pl.keep_segment_urls {
                        pl.ids.push(id);
                    }
                    pl.segs.push((url, range));
                }
            }
            pl
        };
        let mut first_video = vpos == 0 && mpd.dynamic && !dash_recording::has_parts(seen);
        let mut first_audio = first_video && alane.as_ref().is_some_and(|(_, pos)| *pos == 0);
        let mut index_failures = 0u32;
        'live: loop {
            if finish_existing {
                break 'live;
            }
            live!('live, check_ctl(ctl));
            if current.is_none() {
                for (lane, rep) in [("", Some(&vrep)), ("a:", arep.as_ref())] {
                    let marker = format!("{lane}{LIVE_WEBM_INDEXED}");
                    if live_webm_checkpoint(seen, &marker).is_none() {
                        if let Some(resource) = rep.and_then(indexed_webm_resource) {
                            seen.insert(format!("{marker}{resource}"));
                        }
                    }
                }
            }
            let plan = |rep: &crate::dash::Rep, indexed| {
                if indexed {
                    self.dash_indexed_segments(item, rep, opts, Some(!mpd.dynamic))
                } else {
                    Some(rep.segs.clone())
                }
            };
            let video_segments = plan(&vrep, indexed_video);
            let audio_segments = arep.as_ref().and_then(|rep| plan(rep, indexed_audio));
            let missing_index =
                video_segments.is_none() || (arep.is_some() && audio_segments.is_none());
            // When both lanes change together, check that both indexes offer
            // media before committing either initialization section.
            let pair_waiting = current.as_ref().is_some_and(|key| {
                arep.is_some()
                    && !webm_lane_initialized(seen, key, false)
                    && !webm_lane_initialized(seen, key, true)
                    && (video_segments.as_ref().is_none_or(|s| s.len() < 2)
                        || audio_segments.as_ref().is_none_or(|s| s.len() < 2))
            });
            let lane_plans =
                |rep: &crate::dash::Rep,
                 latest: Option<Vec<crate::dash::Segment>>,
                 lane: &str,
                 live_edge: bool,
                 seen: &std::collections::HashSet<String>| {
                    let mut plans = Vec::new();
                    if let Some(current) = current.as_deref() {
                        for (previous, resource, namespace) in
                            previous_webm_representations(&mpd, seen, current, lane, rep.kind)
                        {
                            if let Some(segments) =
                                self.dash_indexed_segments(item, previous, opts, Some(!mpd.dynamic))
                            {
                                plans.push(LiveDashPlan {
                                    segments,
                                    resource: Some(resource),
                                    namespace,
                                    live_edge: false,
                                });
                            }
                        }
                    }
                    if let Some(segments) = latest {
                        let audio = !lane.is_empty();
                        plans.push(LiveDashPlan {
                            segments,
                            resource: current
                                .as_deref()
                                .and_then(LiveWebmKey::parse)
                                .map(|key| key.lane(audio).to_owned()),
                            namespace: webm_resource_namespace(seen, current.as_deref(), audio)
                                .map(str::to_owned),
                            live_edge,
                        });
                    }
                    plans
                };
            let advanced = |segments: &Option<Vec<crate::dash::Segment>>, clipped| {
                !pair_waiting
                    && segments
                        .as_ref()
                        .is_some_and(|s| s.len() > usize::from(clipped))
            };
            let video_advanced = advanced(&video_segments, clipped_video);
            for plan in lane_plans(
                &vrep,
                video_segments.filter(|_| !pair_waiting),
                "",
                first_video,
                seen,
            ) {
                let mut vpl = playlist(
                    plan.segments,
                    clipped_video,
                    plan.namespace.as_deref(),
                    None,
                    plan.live_edge,
                    "",
                    seen,
                );
                if let Some(resource) = plan.resource {
                    prepare_webm_append(&mut vpl, seen, "", &resource, vpos);
                }
                let apos = alane.as_ref().map_or(0, |l| l.1);
                live!('live, self.hls_drain_playlist(
                    item, &vpl, "", &mut vf, &mut vpos, apos, seen, &mut tries, &mut last_ev,
                    &mut last_bytes, ctl, opts,
                ));
            }
            first_video &= !video_advanced;
            if let (Some(rep), Some((af, ap))) = (arep.as_ref(), alane.as_mut()) {
                let audio_advanced = advanced(&audio_segments, clipped_audio);
                if let Some(init) = &mut audio_init {
                    let starting_audio = *ap == 0;
                    live!('live, init.commit(af, ap, seen));
                    if starting_audio {
                        ctl.downloaded.store(vpos + *ap, Ordering::Relaxed);
                        live!('live, save_sidecar_hls_checked(item, seen));
                    }
                }
                let source = dash_audio_timeline(&mpd, rep, audio_init.as_ref());
                let timed_audio = rep
                    .segment_timeline
                    .as_ref()
                    .filter(|_| !rep.id.is_empty())
                    .zip(source.as_deref());
                for plan in lane_plans(
                    rep,
                    audio_segments.filter(|_| !pair_waiting),
                    "a:",
                    first_audio,
                    seen,
                ) {
                    let live_edge_at = (plan.live_edge
                        && plan.segments.len() > LIVE_EDGE_SEGMENTS + 1)
                        .then_some(*ap);
                    let mut apl = playlist(
                        plan.segments,
                        clipped_audio,
                        plan.namespace.as_deref(),
                        timed_audio,
                        plan.live_edge,
                        "a:",
                        seen,
                    );
                    if let Some(source) = source.as_deref().filter(|_| audio_init.is_some()) {
                        apl.dash_audio = Some(dash_recording::AudioMedia::new(
                            source,
                            rep.webm(),
                            live_edge_at,
                            seen,
                        ));
                    }
                    if let Some(resource) = plan.resource {
                        prepare_webm_append(&mut apl, seen, "a:", &resource, *ap);
                    }
                    live!('live, self.hls_drain_playlist(
                        item, &apl, "a:", af, ap, vpos, seen, &mut tries, &mut last_ev,
                        &mut last_bytes, ctl, opts,
                    ));
                }
                first_audio &= !audio_advanced;
            }
            let refreshed = self.refresh_retired_dash_parts(item, ctl, opts, &mpd, parts, seen);
            if matches!(refreshed, Err(RunErr::Paused | RunErr::Stopped)) {
                live!('live, refreshed);
            }
            save_sidecar_hls(item, seen);
            if rollover.is_some() {
                break 'live;
            }
            if missing_index {
                index_failures += 1;
                if !mpd.dynamic || index_failures > opts.retries {
                    return Err(RunErr::Msg(
                        "Could not read the live DASH segment index".into(),
                    ));
                }
            } else {
                index_failures = 0;
            }
            if !mpd.dynamic {
                break 'live;
            }
            let mut handoff_polls = 0;
            'refresh: loop {
                let wait = Duration::from_secs_f64(mpd.min_update.unwrap_or(2.0).clamp(1.0, 10.0));
                live!('live, wait_sliced(wait, ctl));
                let (text, fetched_url) = match self.fetch_manifest(item, &refresh_url, opts) {
                    Ok(t) => t,
                    Err(e) => {
                        tries += 1;
                        if tries > opts.retries {
                            save_sidecar_hls(item, seen);
                            return Err(e);
                        }
                        continue;
                    }
                };
                let Some(mut m) = crate::dash::parse_mpd(&text, &fetched_url) else {
                    continue;
                };
                refresh_url = m.location.take().unwrap_or(fetched_url);
                if let Some(last) = m.period_reps.last() {
                    m.reps = last.clone();
                }
                let Some(next_video) = crate::dash::pick_like(&m.reps, &vrep)
                    .or_else(|| crate::dash::pick(&m, None).map(|(video, _)| video))
                else {
                    if m.dynamic {
                        continue;
                    }
                    break 'live;
                };
                let next_audio = if next_video.kind == crate::dash::Kind::Video
                    && !next_video.muxed()
                {
                    arep.as_ref()
                        .and_then(|old| crate::dash::pick_like(&m.reps, old))
                        .or_else(|| {
                            crate::dash::pick(&m, Some(&next_video.id)).and_then(|(_, audio)| audio)
                        })
                        .or_else(|| {
                            // A partial update can briefly omit a track within
                            // one period.
                            (m.dynamic
                                && live_period_start(&m) <= live_period_start(&mpd)
                                && dash_track_format(next_video, None)
                                    == dash_track_format(&vrep, None))
                            .then_some(arep.as_ref())
                            .flatten()
                        })
                } else {
                    None
                };
                let next_init = loop {
                    match self.prepare_live_dash_audio_init(item, ctl, opts, next_audio, seen) {
                        Ok(init) => break init,
                        Err(RunErr::Paused) => return Err(RunErr::Paused),
                        Err(RunErr::Stopped) => live!('live, Err::<(), _>(RunErr::Stopped)),
                        Err(error) => {
                            tries += 1;
                            if tries > opts.retries {
                                live!('live, Err::<(), _>(error));
                            }
                            if m.dynamic {
                                continue 'refresh;
                            }
                            live!('live, wait_sliced(retry_wait(tries, None), ctl));
                        }
                    }
                };
                let replaced_audio = alane.as_ref().is_some_and(|(_, pos)| *pos > 0)
                    && match &next_init {
                        Some(init) => !init.continues_lane,
                        None => audio_init.is_some(),
                    };
                if dash_track_format(next_video, next_audio) != known_format || replaced_audio {
                    let video = next_video.clone();
                    let audio = next_audio.cloned();
                    let outgoing =
                        m.period_reps
                            .iter()
                            .enumerate()
                            .rev()
                            .find_map(|(period, reps)| {
                                if replaced_audio
                                    && (period + 1 == m.period_reps.len()
                                        || m.period_starts.get(period) != mpd.period_starts.last())
                                {
                                    return None;
                                }
                                let v = crate::dash::pick_like(reps, &vrep)?;
                                let a = arep.as_ref().and_then(|a| crate::dash::pick_like(reps, a));
                                let same_source = (!clipped_video
                                    || webm_media_path(&vrep) == webm_media_path(v))
                                    && (!clipped_audio
                                        || arep.as_ref().and_then(webm_media_path)
                                            == a.and_then(webm_media_path));
                                (same_source && dash_track_format(v, a) == known_format)
                                    .then(|| (v.clone(), a.cloned()))
                            });
                    let dynamic = m.dynamic;
                    rollover = Some(Box::new(LiveDashSelection {
                        mpd: m,
                        refresh_url: refresh_url.clone(),
                        video,
                        audio,
                        audio_init: next_init,
                    }));
                    if let Some((video, audio)) = outgoing {
                        let verified = rollover
                            .as_ref()
                            .and_then(|next| next.audio_init.as_ref())
                            .filter(|init| {
                                init.continues_lane
                                    && audio.as_ref().and_then(|rep| rep.segment_initialization())
                                        == Some(&init.checkpoint.observed)
                            });
                        let previous_init = if let Some(init) = verified {
                            Ok(Some(PreparedDashAudioInit {
                                checkpoint: init.checkpoint.clone(),
                                staged: None,
                                continues_lane: true,
                            }))
                        } else {
                            self.prepare_live_dash_audio_init(item, ctl, opts, audio.as_ref(), seen)
                        };
                        match previous_init {
                            Ok(Some(init)) if init.continues_lane || audio_init.is_none() => {
                                audio_init = Some(init);
                            }
                            Ok(None) if audio_init.is_none() => {}
                            Err(RunErr::Paused) => return Err(RunErr::Paused),
                            Err(RunErr::Stopped) => live!('live, Err::<(), _>(RunErr::Stopped)),
                            _ => break 'live,
                        }
                        (vrep, arep) = (video, audio);
                        mpd.dynamic = dynamic;
                        continue 'live;
                    }
                    break 'live;
                }
                let changed_source = |previous: &crate::dash::Rep, next: &crate::dash::Rep| {
                    !next.webm() || webm_media_path(previous) != webm_media_path(next)
                };
                let changed = (clipped_video && changed_source(&vrep, next_video))
                    || (clipped_audio
                        && arep
                            .as_ref()
                            .zip(next_audio)
                            .is_some_and(|(a, b)| changed_source(a, b)));
                if changed {
                    let Some(next) = LiveWebmSource::from_reps(next_video, next_audio) else {
                        break 'live;
                    };
                    let key = next.key();
                    let Some(previous) = &current else {
                        break 'live;
                    };
                    let Some(changes) = next
                        .changes(previous)
                        .filter(|_| webm_lanes_initialized(seen, previous, arep.is_some()))
                    else {
                        break 'live;
                    };
                    if next.was_retired(seen, changes) {
                        if m.dynamic {
                            continue;
                        }
                        break 'live;
                    }
                    let start = live_period_start(&m);
                    if m.dynamic
                        && arep.is_some()
                        && changes[0] != changes[1]
                        && declared_webm_boundary(seen, start, if changes[0] { "" } else { "a:" })
                            .is_none()
                        && handoff_polls < opts.retries.max(1)
                    {
                        // Give an undated manifest time to publish the other
                        // lane.
                        handoff_polls += 1;
                        continue;
                    }
                    activate_webm_source(
                        seen,
                        Some(previous),
                        &key,
                        changes,
                        (next_video, vpos),
                        next_audio
                            .zip(alane.as_ref())
                            .map(|(rep, (_, pos))| (rep, *pos)),
                        start,
                    );
                    current = Some(key);
                }
                audio_init = next_init;
                remember_dash_period(seen, &m, next_audio, audio_init.as_ref());
                (vrep, arep) = (next_video.clone(), next_audio.cloned());
                mpd = m;
                break;
            }
        }
        save_sidecar_hls(item, seen);
        let _ = vf.sync_data();
        let audio_bytes = alane.as_ref().map_or(0, |(_, pos)| *pos);
        drop(vf);
        drop(alane);
        if let Some(next) = rollover {
            return Ok(LiveDashOutcome::Rollover(next));
        }
        let cut = dash_recording_cut(seen, None);
        let audio_edits = if audio_bytes > 0 {
            dash_recording::packet_edits(&ha, Self::sniff_container(&ha) == "WebM", seen)?
        } else {
            None
        };
        if clipped_video || clipped_audio || cut.is_some() {
            let tmp = part.with_extension("wdmmux");
            let mut lanes = vec![(part.as_path(), clipped_video, live_webm_epochs(seen, ""))];
            if audio_bytes > 0 {
                lanes.push((ha.as_path(), clipped_audio, live_webm_epochs(seen, "a:")));
            }
            let size = match crate::mkv::merge_recording(&lanes, &tmp, cut, audio_edits.as_ref()) {
                Ok(size) => size,
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    return Err(RunErr::Msg(format!("could not finish WebM recording: {e}")));
                }
            };
            std::fs::rename(&tmp, &part).map_err(io_err)?;
            let _ = std::fs::remove_file(&ha);
            return Ok(LiveDashOutcome::Complete(size));
        }
        let r = self.mux_dash_lanes(item, &part, &ha, arep.is_some(), true, audio_edits.as_ref());
        let _ = std::fs::remove_file(&ha);
        r.map(LiveDashOutcome::Complete)
    }

    /// Download and remux two separately addressed tracks.
    fn run_pair(
        &self,
        item: &DownloadItem,
        audio: &str,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<PairOutput, RunErr> {
        // `ctl.downloaded` grows silently through fetch_file: poll it so the
        // dialog shows real bytes instead of a frozen 0.
        let stop = Arc::new(AtomicBool::new(false));
        let pump = {
            let engine = self.clone();
            let ctl2 = ctl.clone();
            let s2 = stop.clone();
            let id = item.id;
            std::thread::spawn(move || {
                let mut last = ctl2.downloaded.load(Ordering::Relaxed);
                let mut at = Instant::now();
                while !s2.load(Ordering::Relaxed) {
                    std::thread::sleep(Duration::from_millis(500));
                    let pos = ctl2.downloaded.load(Ordering::Relaxed);
                    let speed = (pos.saturating_sub(last) as f64
                        / at.elapsed().as_secs_f64().max(0.001))
                        as u64;
                    last = pos;
                    at = Instant::now();
                    engine.ev(EngineEvent::Progress {
                        id,
                        downloaded: pos,
                        speed,
                        status: "Downloading".into(),
                        segs: vec![Segment {
                            start: 0,
                            end: pos,
                            pos,
                            phase: seg_phase::RECEIVING,
                        }],
                    });
                }
            })
        };
        let r = self.fetch_pair(item, audio, ctl, opts);
        stop.store(true, Ordering::Relaxed);
        let _ = pump.join();
        r
    }

    /// Container guess from magic bytes, so error messages name what the
    /// muxer actually found instead of a bare parse failure.
    fn sniff_container(p: &std::path::Path) -> &'static str {
        let mut b = [0u8; 12];
        let n = File::open(p).and_then(|mut f| f.read(&mut b)).unwrap_or(0);
        if n >= 4 && b[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
            "WebM"
        } else if n >= 8 && &b[4..8] == b"ftyp" {
            "mp4"
        } else if n >= 1 && b[0] == 0x47 {
            "MPEG-TS"
        } else if n == 0 {
            "empty"
        } else {
            "unrecognized"
        }
    }

    /// Stage the muxed output and keep the original tracks until delivery
    /// succeeds.
    fn fetch_pair(
        &self,
        item: &DownloadItem,
        audio: &str,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<PairOutput, RunErr> {
        let pv = item.part_path().with_extension("wdmpv");
        let pa = item.part_path().with_extension("wdmpa");
        // Resume: what the lanes already hold counts as downloaded.
        let have = |p: &std::path::Path| p.metadata().map(|m| m.len()).unwrap_or(0);
        ctl.downloaded
            .store(have(&pv) + have(&pa), Ordering::Relaxed);
        // Both requests keep the primary URL as the scope for captured
        // credentials.
        std::thread::scope(|sc| {
            let lane = sc.spawn(|| self.fetch_file(audio, item, &pa, ctl, opts));
            let v = self.fetch_file(&item.url, item, &pv, ctl, opts);
            let a = lane
                .join()
                .unwrap_or_else(|_| Err(RunErr::Msg("audio download failed".into())));
            v.and(a)
        })?;
        check_ctl(ctl)?;
        let path = tempfile::NamedTempFile::new_in(item.work_dir())
            .map_err(io_err)?
            .into_temp_path();
        use crate::mpegts::{kind_of, pack, Kind};
        let (video_kind, audio_kind) = (kind_of(&pv), kind_of(&pa));
        let (extension, muxed) = match (video_kind, audio_kind) {
            (Kind::Ts, Kind::Adts) => (
                "ts",
                pack::mux_aac(&pv, &pa, &path, || check_ctl(ctl).is_err()),
            ),
            (Kind::Mp4, Kind::Mp4) => ("mp4", crate::isom::merge(&[&pv, &pa], &path)),
            _ => ("mkv", crate::mkv::merge(&[&pv, &pa], &path)),
        };
        check_ctl(ctl)?;
        let bytes = muxed.map_err(|error| {
            RunErr::Msg(format!(
                "Cannot merge video ({}) and audio ({}): {error}",
                Self::sniff_container(&pv),
                if audio_kind == Kind::Adts {
                    "AAC"
                } else {
                    Self::sniff_container(&pa)
                }
            ))
        })?;
        Ok(PairOutput {
            extension,
            path,
            bytes,
        })
    }

    /// Stream one URL straight to a file, the pair merge's raw download.
    fn fetch_file(
        &self,
        url: &str,
        item: &DownloadItem,
        path: &std::path::Path,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<(), RunErr> {
        // The scratch file lands in work_dir, which for a fresh category
        // dir doesn't exist yet: create it like run_single does.
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(io_err)?;
        }
        // googlevideo's signed URLs reject plain GETs: every request must
        // carry a closed Range (plain GET -> 403, ranged -> 206). Chunk
        // through the file, re-minting at the stalled position when a window
        // is spent.
        if is_otf(url) {
            return self.fetch_otf(url, item, path, ctl, opts);
        }
        if util::host_of(url).ends_with("googlevideo.com") {
            return self.fetch_windowed(url, item, path, ctl, opts);
        }
        // Resume a lane from its scratch file's end.
        let have = path.metadata().map(|m| m.len()).unwrap_or(0);
        let resp = match call_follow(url, None, |u, _| {
            let r = item_headers(agent_for_item(opts, item, u, false).get(u), item, u, opts);
            if have > 0 {
                r.set("Range", &format!("bytes={}-", have))
            } else {
                r
            }
        }) {
            Ok(r) => r,
            // Asked past the end of a lane that was already complete.
            Err(CallErr::Http(ureq::Error::Status(416, _))) if have > 0 => return Ok(()),
            Err(CallErr::Http(e)) => {
                // A signed media URL can die between sniff and start: remint
                // once, then re-enter through the windowed path.
                if matches!(e, ureq::Error::Status(403, _)) {
                    if let Some(new) = yt_remint(item, url, 0, opts) {
                        return self.fetch_file(&new, item, path, ctl, opts);
                    }
                    // Bilibili's upos CDN is the clearest non-YouTube case of
                    // a signed object that refuses both plain GETs and
                    // open-ended ranges but serves exact closed ranges. The
                    // windowed lane already implements those bounded reads;
                    // use it as a fallback rather than declaring the pair
                    // undownloadable after the plain probe shape fails. Ask
                    // byte zero first: on these CDNs a range beyond EOF can
                    // answer 200 with the whole object, and a finished resume
                    // lane must not be needlessly restarted.
                    if have > 0 {
                        let complete = call_follow(url, None, |u, _| {
                            item_headers(
                                agent_for_item(opts, item, u, false)
                                    .get(u)
                                    .set("Range", "bytes=0-0"),
                                item,
                                u,
                                opts,
                            )
                        })
                        .ok()
                        .and_then(|r| {
                            r.header("Content-Range")
                                .and_then(http_body::content_range)
                                .and_then(|(_, _, total)| total)
                        })
                        .is_some_and(|total| total == have);
                        if complete {
                            return Ok(());
                        }
                    }
                    return self.fetch_windowed(url, item, path, ctl, opts);
                }
                return Err(e.into());
            }
            Err(CallErr::Refused(m)) => return Err(RunErr::Msg(m)),
        };
        if !(200..300).contains(&resp.status()) {
            return Err(RunErr::Msg(format!("HTTP {}", resp.status())));
        }
        let append = have > 0 && resp.status() == 206;
        if have > 0 && !append {
            // The server ignored the range: start the lane over.
            ctl.downloaded.fetch_sub(have, Ordering::Relaxed);
        }
        let mut rd = http_body::reader(resp, if append { have } else { 0 }, None)?;
        let mut f = if append {
            OpenOptions::new().append(true).open(path).map_err(io_err)?
        } else {
            File::create(path).map_err(io_err)?
        };
        let mut buf = vec![0u8; CHUNK];
        loop {
            check_ctl(ctl)?;
            opts.quota.wait(|| check_ctl(ctl))?;
            let n = self
                .limiter
                .read_paced(&mut rd, &mut buf, ctl)
                .map_err(io_err)?;
            if n == 0 {
                break;
            }
            opts.quota.record(n as u64);
            f.write_all(&buf[..n]).map_err(io_err)?;
            ctl.downloaded.fetch_add(n as u64, Ordering::Relaxed);
        }
        Ok(())
    }

    /// Sequential closed-range GETs through a windowed googlevideo URL.
    /// Each request stays inside the mint window; a 403 means the window was
    /// spent, so `yt_remint` a fresh URL at the byte position. 416 past the
    /// first byte is the file's real end.
    ///
    /// A YouTube OTF ("on the fly") stream has no single file: segment 0 is
    /// the init segment and says how many follow (`Segment-Count`, a header
    /// or inside the segment), then `&sq=1..=N` are appended in order. The
    /// next segment number is kept beside the scratch file, so a paused lane
    /// continues where it stopped.
    fn fetch_otf(
        &self,
        url: &str,
        item: &DownloadItem,
        path: &std::path::Path,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<(), RunErr> {
        if let Some(d) = path.parent() {
            std::fs::create_dir_all(d).map_err(io_err)?;
        }
        let mark = std::path::PathBuf::from(format!("{}.sq", path.display()));
        let saved: Option<(u64, u64)> = std::fs::read_to_string(&mark).ok().and_then(|t| {
            let (n, c) = t.trim().split_once('/')?;
            Some((n.parse().ok()?, c.parse().ok()?))
        });
        let (mut next, mut count) = match saved {
            Some((n, c)) if path.is_file() => (n, Some(c)),
            _ => (0, None),
        };
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(next == 0)
            .open(path)
            .map_err(io_err)?;
        f.seek(SeekFrom::End(0)).map_err(io_err)?;
        let sep = if url.contains('?') { '&' } else { '?' };
        let mut tries = 0u32;
        while count.is_none_or(|c| next <= c) {
            check_ctl(ctl)?;
            let seg = format!("{url}{sep}sq={next}");
            let resp = match call_follow(&seg, None, |u, _| {
                item_headers(
                    agent_for_item(opts, item, u, tries > 0).get(u),
                    item,
                    u,
                    opts,
                )
            }) {
                Ok(r) => r,
                Err(CallErr::Refused(m)) => return Err(RunErr::Msg(m)),
                Err(CallErr::Http(e)) => {
                    if let Some(a) = auth_challenge(&e, &seg, opts) {
                        return Err(a);
                    }
                    tries += 1;
                    if tries > opts.retries {
                        return Err(RunErr::from(e));
                    }
                    wait_sliced(retry_wait(tries, None), ctl)?;
                    continue;
                }
            };
            let header_count = resp
                .header("Segment-Count")
                .and_then(|v| v.trim().parse::<u64>().ok());
            let mut body = vec![];
            resp.into_reader()
                .take(256 * 1024 * 1024)
                .read_to_end(&mut body)
                .map_err(|e| RunErr::Msg(format!("segment {next}: {e}")))?;
            if count.is_none() {
                count = header_count.or_else(|| otf_segment_count(&body));
                if count.is_none() {
                    return Err(RunErr::Msg(
                        "the stream doesn't say how many segments it has".into(),
                    ));
                }
            }
            f.write_all(&body).map_err(io_err)?;
            ctl.downloaded
                .fetch_add(body.len() as u64, Ordering::Relaxed);
            next += 1;
            tries = 0;
            let _ = std::fs::write(&mark, format!("{next}/{}", count.unwrap_or(0)));
        }
        let _ = f.sync_data();
        let _ = std::fs::remove_file(&mark);
        Ok(())
    }

    fn fetch_windowed(
        &self,
        url: &str,
        item: &DownloadItem,
        path: &std::path::Path,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<(), RunErr> {
        // Resume from whatever an earlier run left in the scratch file (a
        // finished lane answers 416 at its end and is done).
        let mut f = OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(false)
            .open(path)
            .map_err(io_err)?;
        let mut pos = f.seek(SeekFrom::End(0)).map_err(io_err)?;
        let mut cur = url.to_string();
        let mut cur_mint_start: Option<u64> = Some(0);
        // As in the parallel lanes, visionOS starts in ordinary ranged
        // mode and flips into windows only if the object itself refuses.
        let mut windowed = yt_chunk(&cur).is_some();
        let mut negotiated_end: Option<u64> = None;
        let mut window_miss_pos = u64::MAX;
        let mut window_misses = 0u32;
        let mut tries = 0u32;
        loop {
            check_ctl(ctl)?;
            if negotiated_end.is_some_and(|end| pos > end) {
                negotiated_end = None;
            }
            let estimated_end = windowed
                .then(|| yt_window_chunk(&cur))
                .flatten()
                .map(|w| pos.saturating_add(w).saturating_sub(1))
                .unwrap_or_else(|| pos + (8 << 20) - 1);
            if windowed {
                yt_rotate_window(
                    item,
                    &mut cur,
                    &mut cur_mint_start,
                    pos,
                    estimated_end,
                    opts,
                    "media",
                );
            }
            let end = negotiated_end.unwrap_or(estimated_end);
            let rng = format!("bytes={}-{}", pos, end);
            match call_follow(&cur, None, |u, _| {
                item_headers(
                    agent_for_item(opts, item, u, false)
                        .get(u)
                        .set("Range", &rng),
                    item,
                    u,
                    opts,
                )
            }) {
                Ok(r) => {
                    if r.status() == 416 && pos > 0 {
                        break; // request passed EOF — file complete
                    }
                    if !(200..300).contains(&r.status()) {
                        return Err(RunErr::Msg(format!("HTTP {}", r.status())));
                    }
                    // A 200 answers the WHOLE resource from byte 0: at
                    // pos > 0 appending it splices a duplicate of everything
                    // already on disk. At pos == 0 it IS the file: take it and
                    // stop, because looping for another window would refetch
                    // the same body and append it twice.
                    let whole_body = r.status() == 200;
                    let range = r.header("Content-Range").and_then(http_body::content_range);
                    if range.is_some_and(|(from, to, _)| from != pos || to > end) {
                        return Err(RunErr::Msg("Invalid media response byte range".into()));
                    }
                    let expected_end = range.map(|(_, to, _)| to.saturating_add(1));
                    let mut rd = http_body::reader(r, if whole_body { 0 } else { pos }, Some(end))?;
                    if whole_body && pos > 0 {
                        f.set_len(0).map_err(io_err)?;
                        f.rewind().map_err(io_err)?;
                        ctl.downloaded.fetch_sub(pos, Ordering::Relaxed);
                        pos = 0;
                    }
                    let mut buf = vec![0u8; CHUNK];
                    let start = pos;
                    let failure = loop {
                        check_ctl(ctl)?;
                        opts.quota.wait(|| check_ctl(ctl))?;
                        let n = match self.limiter.read_paced(&mut rd, &mut buf, ctl) {
                            Ok(0) if expected_end.is_some_and(|to| pos < to) => {
                                break Some("incomplete response body".into());
                            }
                            Ok(0) if pos == start && !whole_body => {
                                break Some("empty response body".into());
                            }
                            Ok(0) => break None,
                            Ok(n) => n,
                            Err(e) => break Some(e.to_string()),
                        };
                        if expected_end.is_some_and(|to| n as u64 > to.saturating_sub(pos)) {
                            return Err(RunErr::Msg("Oversized media response byte range".into()));
                        }
                        opts.quota.record(n as u64);
                        f.write_all(&buf[..n]).map_err(io_err)?;
                        pos += n as u64;
                        ctl.downloaded.fetch_add(n as u64, Ordering::Relaxed);
                    };
                    if let Some(error) = failure {
                        drop(rd);
                        tries += 1;
                        if tries > opts.retries {
                            return Err(RunErr::Msg(format!(
                                "Media transfer interrupted at byte {pos}: {error}"
                            )));
                        }
                        net::trace(|| format!("media range retry {tries} at {pos}"));
                        wait_sliced(retry_wait(tries, None), ctl)?;
                        continue;
                    }
                    if whole_body || range.is_some_and(|(_, _, total)| total == Some(pos)) {
                        break;
                    }
                    tries = 0;
                }
                Err(CallErr::Http(ureq::Error::Status(416, _))) if pos > 0 => break,
                Err(CallErr::Http(e)) => {
                    if matches!(e, ureq::Error::Status(403, _)) {
                        windowed = yt_window_chunk(&cur).is_some();
                        trace_forbidden(item, "media", pos, Some(&rng));
                        if window_miss_pos != pos {
                            window_miss_pos = pos;
                            window_misses = 0;
                        }
                        window_misses += 1;
                        // If the byte-linear estimate is still wrong,
                        // negotiate once instead of re-minting the same bad
                        // start until the retry budget is gone.
                        let negotiated = (window_misses > 1)
                            .then(|| {
                                yt_negotiate_window(item, &cur, pos, end, opts)
                            })
                            .flatten();
                        let start = negotiated
                            .is_none()
                            .then(|| yt_window_start(&cur, pos))
                            .flatten();
                        if let Some((new, proven_end, minted_start)) = negotiated.or_else(|| {
                            yt_remint_with_start(item, &cur, pos, opts, start)
                                .map(|new| (new, end, start))
                        }) {
                            cur_mint_start = minted_start.or(cur_mint_start);
                            cur = new;
                            negotiated_end = (proven_end != end).then_some(proven_end);
                            tries += 1;
                            if tries > opts.retries {
                                return Err(RunErr::Msg("the download link keeps expiring".into()));
                            }
                            continue;
                        }
                    }
                    if let Some(ae) = auth_challenge(&e, &cur, opts) {
                        return Err(ae);
                    }
                    if let Some(m) = dead_link(&e) {
                        return Err(RunErr::Msg(if matches!(e, ureq::Error::Status(403, _)) {
                            forbidden_status(pos)
                        } else {
                            m.to_string()
                        }));
                    }
                    tries += 1;
                    if tries > opts.retries {
                        return Err(RunErr::from(e));
                    }
                    wait_sliced(retry_wait(tries, retry_after(&e)), ctl)?;
                }
                Err(CallErr::Refused(m)) => return Err(RunErr::Msg(m)),
            }
        }
        Ok(())
    }

    /// First box of an ISO BMFF file is `ftyp`, how fragmented MP4 segments
    /// (.m4s) and their concatenation announce themselves.
    fn is_fmp4(path: &std::path::Path) -> bool {
        let mut b = [0u8; 8];
        File::open(path)
            .and_then(|mut f| f.read_exact(&mut b))
            .map(|_| &b[4..8] == b"ftyp")
            .unwrap_or(false)
    }

    /// HLS download finished: the joined lane (MPEG-TS, packed AAC or
    /// fragmented MP4) and its separate audio lane, if any, become one
    /// progressive .mp4 with WDM's own demuxer and muxer (`mpegts`,
    /// `isom`), with no external tools. Returns the new size; `Ok(None)` =
    /// the remux couldn't be done and the joined stream stays as it is.
    fn remux_hls(&self, item: &DownloadItem, ctl: &Arc<TaskCtl>) -> Result<Option<u64>, RunErr> {
        check_ctl(ctl)?;
        let src = item.part_path().to_path_buf();
        let mp4 = src.with_extension("mp4part");
        let audio = src.with_extension("wdmha");
        let has_audio = audio.is_file() && audio.metadata().map(|m| m.len() > 0).unwrap_or(false);
        match crate::mpegts::remux(&src, has_audio.then_some(audio.as_path()), &mp4) {
            Ok(_) if mp4.is_file() => {
                let sz = mp4.metadata().map(|m| m.len()).ok();
                std::fs::rename(&mp4, &src).map_err(io_err)?;
                if has_audio {
                    let _ = std::fs::remove_file(&audio);
                }
                Ok(sz)
            }
            _ => {
                let _ = std::fs::remove_file(&mp4);
                if has_audio {
                    // Never drop the audio: save it beside the video's
                    // destination, not hidden among the parts.
                    keep_audio_beside(item, &audio);
                }
                Ok(None)
            }
        }
    }
}

/// Any connection still mid-flight when the worker exits counts as closed,
/// covering `?`-propagated pause/stop/error paths the explicit stores don't
/// reach. DONE / CLOSED_ERR set earlier win.
struct PhaseGuard<'a>(&'a AtomicU8);
impl<'a> Drop for PhaseGuard<'a> {
    fn drop(&mut self) {
        if !matches!(
            self.0.load(Ordering::Relaxed),
            seg_phase::DONE | seg_phase::CLOSED_ERR
        ) {
            self.0.store(seg_phase::CLOSED, Ordering::Relaxed);
        }
    }
}

fn segment_download(
    item: &DownloadItem,
    refresh: Arc<Refresh>,
    total: u64,
    label: usize,
    seg_end: Arc<AtomicU64>,
    fpath: std::path::PathBuf,
    pctr: Arc<AtomicU64>,
    phase: Arc<AtomicU8>,
    ctl: Arc<TaskCtl>,
    lim: Arc<Limiter>,
    stop: Arc<AtomicBool>,
    opts: &EngOpts,
    tries_ctr: Arc<AtomicU32>,
    busy: Arc<AtomicU32>,
    serving: Arc<AtomicUsize>,
    mut pre: Option<ureq::Response>,
    was_served: bool,
    setup_ms: &AtomicU64,
    gone: &AtomicBool,
) -> Result<SegEnd, RunErr> {
    // Refused right after this connection's previous range: the server may
    // not have seen that socket close yet, so one quick retry.
    let mut refusal_retry = was_served;
    // Messages number rows from 1.
    let idx = label.saturating_sub(1);
    let _pg = PhaseGuard(&phase);
    // `pctr`, not `seg.pos`: the struct field freezes at spawn while the
    // cell tracks every write, so a re-queued split worker resumes where the
    // dead one left off instead of re-downloading its range.
    let mut pos = pctr.load(Ordering::Relaxed);
    let mut tries = 0u32;
    // `seg_end` is live: a mid-stream split shrinks it while a request is in
    // flight, and this worker drains out at the new boundary.
    let end = || seg_end.load(Ordering::Relaxed);
    // A windowed googlevideo URL mints ~60 s of media per position: this
    // segment carries its own re-minted target once the shared one 403s
    // (each position needs its own window, so `refresh` can't be shared).
    let mut cur_own: Option<String> = None;
    // URLs handed in by the probe/player start at media time zero. Once a
    // lane re-mints, this tracks the integer startTimeSecs actually used.
    let mut cur_mint_start: Option<u64> = Some(0);
    // Usually false for visionOS. If its object nevertheless answers 403,
    // this lane adopts the byte-linear windowed fallback from then on.
    let mut windowed = yt_chunk(&refresh.current()).is_some();
    let mut negotiated_end: Option<u64> = None;
    let mut window_miss_pos = u64::MAX;
    let mut window_misses = 0u32;
    while pos <= end() && !stop.load(Ordering::Relaxed) {
        if gone.load(Ordering::Relaxed) {
            return Ok(SegEnd::Replaced);
        }
        phase.store(seg_phase::CONNECT, Ordering::Relaxed);
        // The current signed target; it can change between reconnects when
        // another worker refreshed an expired link.
        let mut cur = cur_own.clone().unwrap_or_else(|| refresh.current());
        // The request rebuilds per (re)connect AND per redirect hop, so an
        // Options proxy change reaches a running download on its next
        // request, and Proxy-Authorization never rides a retained header into
        // a TLS tunnel. googlevideo additionally demands the request END
        // inside the minted window: clamp to ~40 s of media per request.
        if negotiated_end.is_some_and(|end| pos > end) {
            negotiated_end = None;
        }
        let estimated_end = windowed
            .then(|| yt_window_chunk(&cur))
            .flatten()
            .map(|w| end().min(pos.saturating_add(w).saturating_sub(1)))
            .unwrap_or_else(end);
        if windowed {
            let before = cur.clone();
            yt_rotate_window(
                item,
                &mut cur,
                &mut cur_mint_start,
                pos,
                estimated_end,
                opts,
                &format!("seg {label}"),
            );
            if cur != before {
                cur_own = Some(cur.clone());
            }
        }
        let req_end = negotiated_end.unwrap_or(estimated_end);
        let rng = format!("bytes={}-{}", pos, req_end);
        // Serve this range only while the file matches the first probe; a
        // changed file answers 200 and restarts cleanly.
        let ifr = if_range_value(item, opts);
        phase.store(seg_phase::SEND_GET, Ordering::Relaxed);
        // The probe's own response (the file from byte 0) stands in for this
        // first request when the range starts there.
        let kept = pre.take().filter(|_| pos == 0);
        let from_probe = kept.is_some();
        if !from_probe {
            net::trace(|| format!("seg {label} GET {rng}"));
        }
        let asked = Instant::now();
        let answer = match kept {
            Some(r) => Ok(r),
            None => call_follow(&cur, None, |u, _| {
                let mut r = item_headers(
                    agent_for_item(opts, item, u, tries > 0)
                        .get(u)
                        .set("Range", &rng),
                    item,
                    u,
                    opts,
                );
                if let Some(v) = &ifr {
                    r = r.set("If-Range", v);
                }
                r
            }),
        };
        net::trace(|| match &answer {
            Ok(r) => format!("seg {label} answer {}", r.status()),
            Err(CallErr::Http(e)) => format!("seg {label} error: {e}"),
            Err(CallErr::Refused(m)) => format!("seg {label} refused: {m}"),
        });
        match answer {
            Ok(resp) => {
                // A range request must answer 206. Anything else (normally
                // 200) means the server ignored Range (or If-Range rejected a
                // changed file) and is streaming from byte 0; writing here
                // would clobber other segments' data. The probe's own 200
                // starts at byte 0 too, which is fine here.
                if http_body::encoded(&resp)?
                    || (resp.status() != 206 && !(from_probe && resp.status() == 200))
                {
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    return Err(RunErr::NoResume);
                }
                // A 206 must start at the offset this worker asked for: a
                // misaligned Content-Range still splices the wrong bytes into
                // the shared file.
                if let Some(cr) = resp.header("Content-Range") {
                    if let Some(o) = cr
                        .strip_prefix("bytes ")
                        .and_then(|s| s.split('-').next())
                        .and_then(|s| s.trim().parse::<u64>().ok())
                    {
                        if o != pos {
                            phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                            return Err(RunErr::NoResume);
                        }
                    }
                }
                // A 206 whose body is a web page is a wall, not data.
                if let Some(e) = webpage_response(&resp, &item.filename) {
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    return Err(e);
                }
                phase.store(seg_phase::RESP_OK, Ordering::Relaxed);
                // The server is answering this connection: what the pump's
                // learned connection limit counts.
                let _served = Served::new(&serving);
                let mut reader = http_body::reader(resp, pos, (!from_probe).then_some(req_end))?;
                let mut file = OpenOptions::new()
                    .write(true)
                    .open(&fpath)
                    .map_err(|e| RunErr::Msg(e.to_string()))?;
                file.seek(SeekFrom::Start(pos))
                    .map_err(|e| RunErr::Msg(e.to_string()))?;
                let mut buf = vec![0u8; CHUNK];
                let mut first_data = true;
                loop {
                    if stop.load(Ordering::Relaxed)
                        || ctl.cancel.load(Ordering::Relaxed)
                        || ctl.pause.load(Ordering::Relaxed)
                    {
                        pctr.store(pos, Ordering::Relaxed);
                        return Ok(SegEnd::Stopped);
                    }
                    let remain = end().saturating_add(1).saturating_sub(pos) as usize;
                    if remain == 0 {
                        break;
                    }
                    opts.quota.wait(|| check_ctl(&ctl))?;
                    match lim.read_paced(&mut reader, &mut buf[..remain.min(CHUNK)], &ctl) {
                        Ok(0) => {
                            // A window-clamped request ends its body at
                            // req_end, a clean boundary, not a stall: the next
                            // iteration asks for the following window.
                            if pos > req_end {
                                break;
                            }
                            // 206 with an empty body is a stall, not a finish:
                            // count it like a read error so the outer loop
                            // reconnects with backoff instead of spinning on a
                            // broken origin.
                            phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                            if tries >= opts.retries {
                                return Err(RunErr::Msg(format!(
                                    "Segment {} stalled: empty responses",
                                    idx + 1
                                )));
                            }
                            tries += 1;
                            tries_ctr.fetch_add(1, Ordering::Relaxed);
                            wait_sliced(retry_wait(tries, None), &ctl)?;
                            break;
                        }
                        Ok(_) if gone.load(Ordering::Relaxed) => {
                            // Taken over while this read was stuck: the other
                            // connection owns these bytes now.
                            net::trace(|| format!("seg {label} replaced (stalled)"));
                            return Ok(SegEnd::Replaced);
                        }
                        Ok(n) => {
                            if first_data {
                                first_data = false;
                                if !from_probe {
                                    setup_ms.store(
                                        asked.elapsed().as_millis() as u64,
                                        Ordering::Relaxed,
                                    );
                                }
                                net::trace(|| format!("seg {label} first data at {pos}"));
                            }
                            phase.store(seg_phase::RECEIVING, Ordering::Relaxed);
                            opts.quota.record(n as u64);
                            file.write_all(&buf[..n])
                                .map_err(|e| RunErr::Msg(e.to_string()))?;
                            pos += n as u64;
                            pctr.store(pos, Ordering::Relaxed);
                            ctl.downloaded.fetch_add(n as u64, Ordering::Relaxed);
                        }
                        Err(e) => {
                            phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                            if tries >= opts.retries {
                                return Err(RunErr::Msg(format!(
                                    "Segment {} failed: {}",
                                    idx + 1,
                                    e
                                )));
                            }
                            tries += 1;
                            tries_ctr.fetch_add(1, Ordering::Relaxed);
                            wait_sliced(retry_wait(tries, None), &ctl)?;
                            break; // reconnect
                        }
                    }
                }
            }
            Err(CallErr::Http(ureq::Error::Status(416, _))) => {
                // 416 inside `while pos <= end()` means the server refuses a
                // range it should still serve: a permanent failure, not
                // "already have it".
                phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                return Err(RunErr::Msg(format!(
                    "Segment {}: server rejected the range (416)",
                    idx + 1
                )));
            }
            Err(CallErr::Refused(m)) => {
                phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                return Err(RunErr::Msg(format!("Segment {}: {}", idx + 1, m)));
            }
            Err(CallErr::Http(e)) => {
                if matches!(e, ureq::Error::Status(403, _)) {
                    trace_forbidden(item, "segment", pos, Some(&rng));
                }
                // Digest nonce expired mid-download (stale=true or a new
                // nonce): adopt it and reconnect instead of re-asking.
                if let (Some(d), ureq::Error::Status(401, resp)) = (opts.digest.as_ref(), &e) {
                    if let Some(c) = crate::digest::parse_challenge(resp.all("WWW-Authenticate")) {
                        if tries < opts.retries && d.refresh(c) {
                            tries += 1;
                            tries_ctr.fetch_add(1, Ordering::Relaxed);
                            continue;
                        }
                    }
                }
                // Auth needs the user: the first worker to hit it wins and
                // parks the whole item (no per-segment dialog storm).
                if let Some(ae) = auth_challenge(&e, &cur, opts) {
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    return Err(ae);
                }
                // A dead link may just be an expired signed URL: one worker
                // re-asks the original address; if it now leads to a fresh
                // target for this file, everyone swaps and retries instead of
                // dying.
                if let Some(m) = dead_link(&e) {
                    // A windowed googlevideo URL mints fresh ones at the
                    // stalled byte position, per segment, so `refresh` stays
                    // untouched.
                    if matches!(e, ureq::Error::Status(403, _)) {
                        windowed = yt_window_chunk(&cur).is_some();
                        if window_miss_pos != pos {
                            window_miss_pos = pos;
                            window_misses = 0;
                        }
                        window_misses += 1;
                        // If the byte-linear estimate is still wrong,
                        // negotiate once instead of re-minting the same bad
                        // start until the retry budget is gone.
                        let negotiated = (window_misses > 1)
                            .then(|| {
                                yt_negotiate_window(item, &cur, pos, req_end, opts)
                            })
                            .flatten();
                        let start = negotiated
                            .is_none()
                            .then(|| yt_window_start(&cur, pos))
                            .flatten();
                        if let Some((new, proven_end, minted_start)) = negotiated.or_else(|| {
                            yt_remint_with_start(item, &cur, pos, opts, start)
                                .map(|new| (new, req_end, start))
                        }) {
                            cur_mint_start = minted_start.or(cur_mint_start);
                            cur_own = Some(new);
                            negotiated_end = (proven_end != req_end).then_some(proven_end);
                            tries += 1;
                            tries_ctr.fetch_add(1, Ordering::Relaxed);
                            if tries > opts.retries {
                                phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                                return Err(RunErr::Msg(format!(
                                    "Segment {}: the download link keeps expiring",
                                    idx + 1
                                )));
                            }
                            continue;
                        }
                    }
                    if refresh.try_refresh(item, &cur, total, opts) {
                        tries += 1;
                        tries_ctr.fetch_add(1, Ordering::Relaxed);
                        if tries > opts.retries {
                            return Err(RunErr::Msg(format!(
                                "Segment {}: the download link keeps expiring",
                                idx + 1
                            )));
                        }
                        continue;
                    }
                    let m = if matches!(e, ureq::Error::Status(403, _)) {
                        forbidden_status(pos)
                    } else if item.url != cur {
                        "the download link has expired (refresh the download address)".to_string()
                    } else {
                        m.to_string()
                    };
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    return Err(RunErr::Msg(format!("Segment {}: {}", idx + 1, m)));
                }
                // Close the failed answer's connection before any waiting: a
                // server that limits connections counts it while open, so
                // holding it through a back-off made the retry (and every new
                // connection) be refused too.
                let busy_answer = matches!(e, ureq::Error::Status(429 | 503, _));
                let hinted = retry_after(&e);
                let what = e.to_string();
                drop(e);
                if busy_answer {
                    // "Too many connections": the server is up but full, and
                    // the pump stops opening more (see `busy`). While another
                    // connection is served this one isn't needed: its range
                    // goes back to the table and a served connection takes it
                    // over. Answers to requests sent together can
                    // beat the accepted ones' data, so wait a moment.
                    busy.fetch_add(1, Ordering::Relaxed);
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    if refusal_retry {
                        refusal_retry = false;
                        wait_sliced(REFUSAL_RETRY, &ctl)?;
                        continue;
                    }
                    if served_soon(&serving, &ctl)? {
                        net::trace(|| format!("seg {label} released (server full)"));
                        pctr.store(pos, Ordering::Relaxed);
                        return Ok(SegEnd::Released);
                    }
                    // Nobody is served: an outage, retried like one.
                }
                if tries >= opts.retries {
                    phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                    return Err(RunErr::Msg(format!("Segment {}: {}", idx + 1, what)));
                }
                tries += 1;
                tries_ctr.fetch_add(1, Ordering::Relaxed);
                phase.store(seg_phase::CLOSED_ERR, Ordering::Relaxed);
                wait_sliced(retry_wait(tries, hinted), &ctl)?;
            }
        }
    }
    // Clamp the position into this worker's (possibly shrunken) range:
    // bytes an in-flight request carried past a split boundary belong to
    // the child's accounting, not ours.
    pctr.store(pos.min(end().saturating_add(1)), Ordering::Relaxed);
    // Out of the while loop: stop/pause with bytes left means the
    // connection really did close; otherwise the range is done.
    let stopped = stop.load(Ordering::Relaxed) && pos <= end();
    phase.store(
        if stopped {
            seg_phase::CLOSED
        } else {
            seg_phase::DONE
        },
        Ordering::Relaxed,
    );
    Ok(if stopped {
        SegEnd::Stopped
    } else {
        SegEnd::Done
    })
}

/// A refused connection: is another one being served (now, or within
/// `SERVED_WAIT`)? Then the server is full, not down.
fn served_soon(serving: &AtomicUsize, ctl: &Arc<TaskCtl>) -> Result<bool, RunErr> {
    let t0 = Instant::now();
    loop {
        if serving.load(Ordering::Relaxed) > 0 {
            return Ok(true);
        }
        if t0.elapsed() >= SERVED_WAIT {
            return Ok(false);
        }
        check_ctl(ctl)?;
        thread::sleep(Duration::from_millis(50));
    }
}

// ----------------------------------------------------------------------

/// A separate audio lane that couldn't be muxed into the video is saved
/// next to the destination as `<name>.audio.<ext>`, never left hidden among
/// the parts (possibly in the temp folder).
fn keep_audio_beside(item: &DownloadItem, audio: &std::path::Path) -> Option<std::path::PathBuf> {
    let ext = match crate::mpegts::kind_of(audio) {
        crate::mpegts::Kind::Mp4 => "m4a",
        crate::mpegts::Kind::Adts => "aac",
        crate::mpegts::Kind::Ts => "ts",
        crate::mpegts::Kind::Unknown => match Engine::sniff_container(audio) {
            "WebM" => "weba",
            _ => "audio",
        },
    };
    let stem = item
        .filename
        .rsplit_once('.')
        .map(|(s, _)| s)
        .unwrap_or(&item.filename);
    let _ = std::fs::create_dir_all(&item.save_dir);
    let name = format!("{stem}.audio.{ext}");
    let dest = util::unique_path(&item.save_dir, &name);
    if std::fs::rename(audio, &dest).is_err() {
        std::fs::copy(audio, &dest).ok()?;
        let _ = std::fs::remove_file(audio);
    }
    Some(dest)
}

/// How long Pause/Stop/an error waits for connection threads to wind down
/// before leaving stragglers (stuck in a blocking read) behind.
const WORKER_GRACE: Duration = Duration::from_secs(3);

/// Join the finished worker threads, waiting up to `grace` for the rest;
/// any still running after that exit on their own (each writes at most one
/// more chunk, at its own offset, after `stop`).
fn join_workers(handles: Vec<thread::JoinHandle<()>>, grace: Duration) {
    let until = Instant::now() + grace;
    for h in handles {
        while !h.is_finished() && Instant::now() < until {
            thread::sleep(Duration::from_millis(20));
        }
        if h.is_finished() {
            let _ = h.join();
        }
    }
}

/// Free space each volume needs before a download of `total` bytes starts:
/// the work dir only what the part file doesn't already hold (a pre-sized
/// resumed part reserves its space), the destination on another volume the
/// whole file.
fn space_needs(item: &DownloadItem, total: u64) -> Vec<(std::path::PathBuf, u64)> {
    let have = item
        .part_path()
        .metadata()
        .map(|m| m.len().min(total))
        .unwrap_or(0);
    let mut dirs = vec![(item.work_dir().to_path_buf(), total - have)];
    if item.save_dir != *item.work_dir() {
        dirs.push((item.save_dir.clone(), total));
    }
    dirs
}

/// A rename that failed because source and destination are on different
/// volumes (Windows ERROR_NOT_SAME_DEVICE, Unix EXDEV).
fn is_cross_device(e: &std::io::Error) -> bool {
    e.kind() == std::io::ErrorKind::CrossesDevices
        || (cfg!(windows) && e.raw_os_error() == Some(17))
        || (cfg!(unix) && e.raw_os_error() == Some(18))
}

const FORBIDDEN_STATUS: &str = "Access forbidden: the server refused the download request (HTTP 403)";

fn forbidden_status(pos: u64) -> String {
    if pos == 0 {
        FORBIDDEN_STATUS.to_string()
    } else {
        format!("{FORBIDDEN_STATUS} at byte {pos}")
    }
}

// This trace event omits URLs, cookies, and response contents.
fn trace_forbidden(item: &DownloadItem, stage: &str, pos: u64, range: Option<&str>) {
    net::trace(|| format!(
        "http_forbidden item={} stage={stage} offset={pos} range={}",
        item.id, range.unwrap_or("none")
    ));
}

/// HTTP statuses that are not ordinary transient connection errors.
fn dead_link(e: &ureq::Error) -> Option<&'static str> {
    match e {
        ureq::Error::Status(404, _) => Some("the file is gone (404 Not Found)"),
        ureq::Error::Status(410, _) => Some("the file is gone (410 Gone)"),
        ureq::Error::Status(401, _) => Some("the server demands authorization (401)"),
        ureq::Error::Status(403, _) => Some(FORBIDDEN_STATUS),
        _ => None,
    }
}

/// A server-provided wait hint on 429/503 (`Retry-After: seconds`), capped
/// at five minutes.
fn retry_after(e: &ureq::Error) -> Option<Duration> {
    let ureq::Error::Status(code, resp) = e else {
        return None;
    };
    if *code != 429 && *code != 503 {
        return None;
    }
    let secs: u64 = resp.header("Retry-After")?.trim().parse().ok()?;
    Some(Duration::from_secs(secs.min(300)))
}

// ----------------------------------------------------------------------

/// Fetch `[start..=end]` of the item's URL with its full request context
/// (cookies, UA, referer, proxy), the remote-zip-preview building block.
fn fetch_range(
    item: &DownloadItem,
    start: u64,
    end: u64,
    opts: &EngOpts,
) -> Result<Vec<u8>, RunErr> {
    fetch_range_at(item, &item.url, start, end, opts).map(|(bytes, _)| bytes)
}

fn fetch_range_at(
    item: &DownloadItem,
    url: &str,
    start: u64,
    end: u64,
    opts: &EngOpts,
) -> Result<(Vec<u8>, Option<u64>), RunErr> {
    use std::io::Read as _;
    let rng = format!("bytes={}-{}", start, end);
    match call_follow(url, None, |u, _| {
        item_headers(
            agent_for_item(opts, item, u, false)
                .get(u)
                .set("Range", &rng),
            item,
            u,
            opts,
        )
    }) {
        Ok(resp) => {
            if resp.status() != 206 {
                return Err(RunErr::Msg(format!(
                    "the server does not support range requests (HTTP {})",
                    resp.status()
                )));
            }
            let len = end
                .checked_sub(start)
                .and_then(|n| n.checked_add(1))
                .filter(|n| *n <= 16 * 1024 * 1024)
                .ok_or_else(|| RunErr::Msg("Invalid archive preview byte range".into()))?;
            let total = resp
                .header("Content-Range")
                .and_then(http_body::content_range)
                .and_then(|(_, _, total)| total);
            let mut out = Vec::new();
            http_body::exact_range(resp, start, len)?
                .read_to_end(&mut out)
                .map_err(|e| RunErr::Msg(e.to_string()))?;
            Ok((out, total))
        }
        Err(CallErr::Http(e)) => Err(dead_link(&e)
            .map(|m| RunErr::Msg(m.into()))
            .unwrap_or_else(|| RunErr::Msg(e.to_string()))),
        Err(CallErr::Refused(m)) => Err(RunErr::Msg(m)),
    }
}

const ZIP_DIRECTORY_LIMIT: u64 = 8 * 1024 * 1024;

fn zip64_directory(
    item: &DownloadItem,
    opts: &EngOpts,
    locator: crate::zip_preview::Zip64Locator,
    tail: &[u8],
    tail_base: u64,
) -> Result<crate::zip_preview::Directory, RunErr> {
    let locator_pos = tail_base + locator.tail_pos as u64;
    let before_locator = &tail[..locator.tail_pos];
    if let Some(directory) = locator.directory_before(before_locator, locator_pos) {
        return Ok(directory);
    }

    // A long extensible sector can put the fixed record before the tail.
    let invalid = || RunErr::Msg("Invalid Zip64 directory location".into());
    let record_end = locator
        .record_offset
        .checked_add(crate::zip_preview::ZIP64_FIXED_LEN as u64)
        .filter(|end| *end <= locator_pos && locator.record_offset < tail_base)
        .ok_or_else(invalid)?;
    let record = fetch_range(item, locator.record_offset, record_end - 1, opts)?;
    if let Some(directory) = locator.read_directory(&record, locator.record_offset, locator_pos) {
        return Ok(directory);
    }

    // An embedded archive can have both a relative locator and a long
    // extension: scan only the bounded interval where its record can start.
    let start = locator
        .record_offset
        .max(locator_pos.saturating_sub(ZIP_DIRECTORY_LIMIT));
    let mut preceding = fetch_range(item, start, tail_base - 1, opts)?;
    preceding.extend_from_slice(before_locator);
    locator
        .directory_before(&preceding, locator_pos)
        .ok_or_else(invalid)
}

/// D130 "Preview": fetch a remote ZIP's index using HTTP byte ranges.
pub fn zip_listing(
    item: &DownloadItem,
    opts: &EngOpts,
) -> Result<Vec<crate::zip_preview::ZipEntry>, RunErr> {
    if !item.url.starts_with("http") {
        return Err(RunErr::Msg("archive preview needs an http(s) URL".into()));
    }
    let total = match item.total {
        Some(t) => t,
        None => probe(item, opts)?.total.ok_or_else(|| {
            RunErr::Msg("the server did not report a size — cannot locate the zip index".into())
        })?,
    };
    if total == 0 {
        return Err(RunErr::Msg("Empty archive".into()));
    }
    let tail_len = total.min(66 * 1024);
    let tail_base = total - tail_len;
    let tail = fetch_range(item, tail_base, total - 1, opts)?;
    let eocd = crate::zip_preview::find_eocd(&tail)
        .ok_or_else(|| RunErr::Msg("not a zip archive — no end-of-directory record".into()))?;
    let directory = match crate::zip_preview::Zip64Locator::find(&tail, eocd)
        .map_err(|message| RunErr::Msg(message.into()))?
    {
        Some(locator) => zip64_directory(item, opts, locator, &tail, tail_base)?,
        None => eocd
            .directory(tail_base + eocd.tail_pos as u64)
            .map_err(|message| RunErr::Msg(message.into()))?,
    };
    if directory.size > ZIP_DIRECTORY_LIMIT {
        return Err(RunErr::Msg("the zip directory is implausibly large".into()));
    }
    if directory.count > directory.size / 46 {
        return Err(RunErr::Msg("Invalid zip directory entry count".into()));
    }
    let end = directory.offset + directory.size;
    let cd = if directory.size == 0 {
        Vec::new()
    } else if directory.offset >= tail_base {
        let start = (directory.offset - tail_base) as usize;
        tail[start..(end - tail_base) as usize].to_vec()
    } else {
        fetch_range(item, directory.offset, end - 1, opts)?
    };
    let entries = crate::zip_preview::parse_dir(&cd);
    if entries.len() as u64 != directory.count {
        return Err(RunErr::Msg("could not parse the zip directory".into()));
    }
    Ok(entries)
}

/// Wait before reconnect try `tries` (1-based): first immediate, then
/// exponential to a 30 s ceiling. A `Retry-After` hint wins.
fn retry_wait(tries: u32, hinted: Option<Duration>) -> Duration {
    if let Some(h) = hinted {
        return h.min(Duration::from_secs(300));
    }
    if tries <= 1 {
        return Duration::ZERO;
    }
    Duration::from_millis(
        500u64
            .saturating_mul(1 << tries.saturating_sub(2).min(6))
            .min(30_000),
    )
}

/// Sleep in short slices so Pause/Stop/exit take effect promptly even inside
/// a long `Retry-After` or deep backoff.
fn wait_sliced(d: Duration, ctl: &Arc<TaskCtl>) -> Result<(), RunErr> {
    let deadline = Instant::now() + d;
    loop {
        check_ctl(ctl)?;
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        thread::sleep((deadline - now).min(Duration::from_millis(100)));
    }
}

/// The response claims to be a web page while we asked for a file: a login
/// wall, CDN error page or bot check. Never write that to disk pretending it
/// is the download.
fn webpage_response(resp: &ureq::Response, filename: &str) -> Option<RunErr> {
    let ct = resp
        .header("Content-Type")
        .unwrap_or("")
        .to_ascii_lowercase();
    if !(ct.starts_with("text/html") || ct.starts_with("application/xhtml+xml")) {
        return None;
    }
    // A real HTML download is fine: the file itself is a page.
    if matches!(
        util::ext_of(filename).as_str(),
        "htm" | "html" | "xhtml" | "shtml" | "mhtml" | "php" | "asp" | "aspx" | "jsp"
    ) {
        return None;
    }
    // Content-Disposition means the server deliberately named a file.
    if resp.header("Content-Disposition").is_some() {
        return None;
    }
    Some(RunErr::Msg(
        "the server sent a web page instead of the file — the link may have expired".into(),
    ))
}

/// RFC 7231 IMF-fixdate ("Sun, 06 Nov 1994 08:49:37 GMT") -> SystemTime, to
/// stamp finished files with the server's timestamp.
fn parse_http_date(s: &str) -> Option<std::time::SystemTime> {
    let comma = s.find(',')? + 1;
    let mut it = s[comma..].split_whitespace();
    let day: i64 = it.next()?.parse().ok()?;
    let mon = match it.next()? {
        "Jan" => 1,
        "Feb" => 2,
        "Mar" => 3,
        "Apr" => 4,
        "May" => 5,
        "Jun" => 6,
        "Jul" => 7,
        "Aug" => 8,
        "Sep" => 9,
        "Oct" => 10,
        "Nov" => 11,
        "Dec" => 12,
        _ => return None,
    };
    let year: i64 = it.next()?.parse().ok()?;
    let hms: Vec<i64> = it
        .next()?
        .split(':')
        .map(|p| p.parse().ok())
        .collect::<Option<_>>()?;
    if hms.len() != 3 {
        return None;
    }
    // Days since the Unix epoch (Hinnant's civil calendar math).
    let y = if mon <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (mon + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    if days < 0 {
        return None;
    }
    let secs = days as u64 * 86_400 + hms[0] as u64 * 3600 + hms[1] as u64 * 60 + hms[2] as u64;
    Some(std::time::UNIX_EPOCH + Duration::from_secs(secs))
}

/// Free bytes on the volume holding `dir` (deepest existing ancestor), or
/// `None` when the platform can't tell. Never blocks a download.
#[cfg(windows)]
fn free_space(dir: &std::path::Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::fileapi::GetDiskFreeSpaceExW;
    use winapi::um::winnt::ULARGE_INTEGER;
    let mut d = dir;
    while !d.is_dir() {
        d = d.parent()?;
    }
    let wide: Vec<u16> = d.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut avail: ULARGE_INTEGER = unsafe { std::mem::zeroed() };
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return None;
    }
    Some(unsafe { *avail.QuadPart() })
}

#[cfg(not(windows))]
fn free_space(dir: &std::path::Path) -> Option<u64> {
    crate::platform::sys::free_space(dir)
}

/// Mark a finished file with a Mark-of-the-Web ADS so SmartScreen, Office
/// Protected View and Explorer treat it like any other internet download:
/// the interception path bypassed the browser pipeline that would stamp it.
/// Values are control-char stripped so a hostile URL can't smuggle extra
/// ZoneTransfer keys into the stream.
#[cfg(windows)]
fn write_motw(path: &std::path::Path, url: &str) {
    fn clean(s: &str) -> String {
        s.chars().filter(|c| !c.is_control()).take(2048).collect()
    }
    let scheme = url::Url::parse(url)
        .map(|u| u.scheme().to_string())
        .unwrap_or_else(|_| "http".into());
    let referrer = format!("{}://{}", scheme, util::host_of(url));
    let content = format!(
        "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl={}\r\nHostUrl={}\r\n",
        clean(&referrer),
        clean(url)
    );
    let mut ads = path.as_os_str().to_os_string();
    ads.push(":Zone.Identifier");
    let _ = std::fs::write(ads, content);
}

#[cfg(not(windows))]
fn write_motw(path: &std::path::Path, url: &str) {
    crate::platform::sys::quarantine(path, url)
}

// ─── Expired signed-link refresh ──────────────────────────────────────
/// A dead-link answer is not always the end: the user's address often
/// redirects to a signed CDN target that expires mid-download. The first
/// worker to hit it re-asks the ORIGINAL address; if that now leads to a
/// different target serving the same byte count, every connection swaps to
/// it and retries.
struct Refresh {
    /// The URL requests currently aim at (starts as the probe's final_url).
    target: Mutex<String>,
    /// Last failed refresh attempt; `REFRESH_EVERY` rate-limits probing an
    /// origin that isn't producing a usable target.
    failed_at: Mutex<Option<Instant>>,
    /// Serializes refreshes so eight segments don't all probe at once.
    gate: Mutex<()>,
}

impl Refresh {
    fn new(final_url: &str) -> Self {
        Refresh {
            target: Mutex::new(final_url.to_string()),
            failed_at: Mutex::new(None),
            gate: Mutex::new(()),
        }
    }

    fn current(&self) -> String {
        self.target.lock().unwrap().clone()
    }

    /// `used` is the target the dead response came from. True when the
    /// target changed (this call's refresh or another worker's), so the
    /// caller should retry on `current()`.
    fn try_refresh(&self, item: &DownloadItem, used: &str, total: u64, opts: &EngOpts) -> bool {
        let _g = self.gate.lock().unwrap();
        if *self.target.lock().unwrap() != used {
            return true; // another connection already switched targets
        }
        if self
            .failed_at
            .lock()
            .unwrap()
            .map(|t| t.elapsed() < REFRESH_EVERY)
            .unwrap_or(false)
        {
            return false;
        }
        match probe_fresh_target(item, total, opts) {
            Some(new) if new != used => {
                *self.target.lock().unwrap() = new;
                *self.failed_at.lock().unwrap() = None;
                true
            }
            _ => {
                *self.failed_at.lock().unwrap() = Some(Instant::now());
                false
            }
        }
    }
}

/// Conservative inclusive byte end authorized by a mint made at
/// `start_secs`. Point probes put the grant at roughly sixty average
/// seconds plus a small byte margin. Use fifty-five so rounding or a
/// changed representation causes an early re-mint rather than a 403.
fn yt_authorization_end(url: &str, start_secs: u64) -> Option<u64> {
    let clen = url_clen(url)?;
    let dur_ms = url_dur_ms(url)?;
    let byte = u128::from(clen)
        .saturating_mul(u128::from(start_secs.saturating_add(55)))
        .saturating_mul(1000)
        / u128::from(dur_ms.max(1));
    Some(
        u64::try_from(byte.saturating_sub(1))
            .unwrap_or(u64::MAX)
            .min(clen.saturating_sub(1)),
    )
}

/// Mint start for reaching byte `pos`: the average-bitrate time with ten
/// seconds of backoff. Exact linear time lands almost on the lower edge;
/// the backoff covers integer rounding and googlevideo's byte margin while
/// retaining most of the sixty-second lookahead.
fn yt_window_start(url: &str, pos: u64) -> Option<u64> {
    yt_linear_secs(url, pos).map(|secs| secs.saturating_sub(10))
}

/// Rotate a windowed googlevideo URL before the next range leaves its
/// authorized byte window. This is normal YouTube operation, not a retry:
/// long streams need one mint per window regardless of network health, so
/// it must not consume the user's retry budget.
fn yt_rotate_window(
    item: &DownloadItem,
    cur: &mut String,
    mint_start: &mut Option<u64>,
    pos: u64,
    wanted_end: u64,
    opts: &EngOpts,
    label: &str,
) {
    if yt_window_chunk(cur).is_none() {
        return;
    }
    let Some(start_secs) = yt_window_start(cur, pos) else {
        return;
    };
    let wanted_end = url_clen(cur)
        .and_then(|clen| clen.checked_sub(1))
        .map_or(wanted_end, |eof| wanted_end.min(eof));
    let Some(authorized_end) = yt_authorization_end(cur, mint_start.unwrap_or(0)) else {
        return;
    };
    if pos <= authorized_end && wanted_end <= authorized_end {
        return;
    }
    if let Some(new) = yt_remint_with_start(item, cur, pos, opts, Some(start_secs)) {
        net::trace(|| {
            format!("{label} remint at byte {pos} for range end {wanted_end}")
        });
        *cur = new;
        *mint_start = Some(start_secs);
    }
}

/// A fresh signed URL for the same YouTube stream (`itag`) at byte `pos`,
/// asked of YouTube the way the player does mid-playback. Plain-URL clients
/// first; then the web clients, whose signature and `n` challenges WDM
/// solves with the player script (`crate::youtube`), using the browser's
/// session for gated videos. `start_secs` is normally the conservative
/// byte-linear window start; without one, the same linear estimate is used
/// as a fallback.
fn yt_remint_with_start(
    item: &DownloadItem,
    url: &str,
    pos: u64,
    opts: &EngOpts,
    start_secs: Option<u64>,
) -> Option<String> {
    let vid = item.video_id()?;
    if !util::host_of(url).ends_with("googlevideo.com") {
        return None;
    }
    let q = |k: &str| -> Option<String> {
        url.split('?').nth(1)?.split('&').find_map(|p| {
            p.split_once('=')
                .and_then(|(n, v)| (n == k).then(|| v.to_string()))
        })
    };
    let itag: u64 = q("itag")?.parse().ok()?;
    // Byte pos -> average media seconds needs clen+dur, but at pos 0 the
    // start is just 0, so a URL missing those params can still be re-minted.
    let start = start_secs.or_else(|| yt_window_start(url, pos))?;
    let api = "https://www.youtube.com/youtubei/v1/player?prettyPrint=false";
    let agent = agent_for_item(opts, item, api, false);
    crate::youtube::stream_url_with_client(
        &agent,
        &vid,
        itag,
        item.cookies.as_deref(),
        start,
        q("c").as_deref(),
    )
    .ok()
}

fn yt_remint(item: &DownloadItem, url: &str, pos: u64, opts: &EngOpts) -> Option<String> {
    yt_remint_with_start(item, url, pos, opts, None)
}

/// Whole-second average-bitrate time of byte `pos` in a googlevideo stream.
fn yt_linear_secs(url: &str, pos: u64) -> Option<u64> {
    if pos == 0 {
        return Some(0);
    }
    let q = |k: &str| -> Option<f64> {
        url.split('?').nth(1)?.split('&').find_map(|p| {
            p.split_once('=')
                .and_then(|(n, v)| (n == k).then(|| v.parse().ok()).flatten())
        })
    };
    let (clen, dur) = (q("clen")?, q("dur")?);
    (clen > 0.0 && dur > 0.0).then(|| (pos as f64 * dur / clen) as u64)
}

/// Ask googlevideo whether one byte is inside a mint's authorized window.
/// The response body is dropped unread; this is a validation probe only.
fn yt_probe_byte(item: &DownloadItem, url: &str, pos: u64, opts: &EngOpts) -> bool {
    let range = format!("bytes={pos}-{pos}");
    call_follow(url, None, |u, _| {
        item_headers(
            agent_for_item(opts, item, u, false)
                .get(u)
                .set("Range", &range),
            item,
            u,
            opts,
        )
    })
    .is_ok_and(|r| r.status() == 206)
}

/// Re-mint and validate a googlevideo URL before trusting it for another
/// large range. Integer `startTimeSecs` rounding can still place a mint on
/// the wrong side of the byte-linear lower edge, so probe the position and
/// shave the requested end back to the authorized boundary when needed.
/// This keeps a bad estimate from consuming the few retries the real
/// transfer has.
fn yt_negotiate_window(
    item: &DownloadItem,
    cur: &str,
    pos: u64,
    wanted_end: u64,
    opts: &EngOpts,
) -> Option<(String, u64, Option<u64>)> {
    if wanted_end < pos || yt_window_chunk(cur).is_none() {
        return None;
    }
    let linear = yt_linear_secs(cur, pos)?;
    let mut starts = vec![linear];
    for back in [5, 10, 20] {
        starts.push(linear.saturating_sub(back));
    }
    starts.dedup();
    for start in starts {
        let new = yt_remint_with_start(item, cur, pos, opts, Some(start))?;
        if !yt_probe_byte(item, &new, pos, opts) {
            continue;
        }
        if wanted_end == pos || yt_probe_byte(item, &new, wanted_end, opts) {
            return Some((new, wanted_end, Some(start)));
        }
        // Authorization is contiguous in the measured byte-linear windows.
        // Find the furthest accepted byte rather than repeatedly failing
        // the same oversized data request.
        let (mut low, mut high) = (pos, wanted_end);
        while low < high {
            let mid = low + (high - low + 1) / 2;
            if yt_probe_byte(item, &new, mid, opts) {
                low = mid;
            } else {
                high = mid - 1;
            }
        }
        return Some((new, low, Some(start)));
    }
    None
}

/// The `clen` (content length) a signed media URL carries.
fn url_clen(url: &str) -> Option<u64> {
    url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == "clen")?
        .1
        .parse()
        .ok()
}

/// Whole milliseconds of media duration carried by a signed googlevideo URL.
fn url_dur_ms(url: &str) -> Option<u64> {
    let secs: f64 = url::Url::parse(url)
        .ok()?
        .query_pairs()
        .find(|(k, _)| k == "dur")?
        .1
        .parse()
        .ok()?;
    (secs > 0.0).then(|| (secs * 1000.0).round() as u64)
}

fn paired_url_clen(video: &str, audio: &str) -> Option<u64> {
    url_clen(video)?.checked_add(url_clen(audio)?)
}

/// A YouTube OTF stream URL (`source=yt_otf` / `otf=1`) with segments
/// still to ask for (`sq` not given).
fn is_otf(url: &str) -> bool {
    if !util::host_of(url).ends_with("googlevideo.com") {
        return false;
    }
    let q = url.split('?').nth(1).unwrap_or("");
    let has = |k: &str, v: Option<&str>| {
        q.split('&').any(|p| match p.split_once('=') {
            Some((n, x)) => n == k && v.is_none_or(|v| x == v),
            None => p == k && v.is_none(),
        })
    };
    (has("source", Some("yt_otf")) || has("otf", Some("1")) || url.contains("/source/yt_otf/"))
        && !has("sq", None)
}

/// `Segment-Count: N` written inside an OTF init segment.
fn otf_segment_count(body: &[u8]) -> Option<u64> {
    let key = b"Segment-Count: ";
    let at = body.windows(key.len()).position(|w| w == key)? + key.len();
    let digits: String = body[at..]
        .iter()
        .take_while(|b| b.is_ascii_digit())
        .map(|&b| b as char)
        .collect();
    digits.parse().ok()
}

/// Byte span of ~40 s of media for a windowed googlevideo URL, safely
/// inside the ~60 s mint window and below the server's per-response cap.
/// Closed ranges are mandatory there (plain or open-ended GETs answer
/// 403). `None` for non-googlevideo or unparseable links.
fn yt_window_chunk(url: &str) -> Option<u64> {
    if !util::host_of(url).ends_with("googlevideo.com") {
        return None;
    }
    let q = |k: &str| -> Option<f64> {
        url.split('?').nth(1)?.split('&').find_map(|p| {
            p.split_once('=')
                .and_then(|(n, v)| (n == k).then(|| v.parse().ok()).flatten())
        })
    };
    let (clen, dur) = (q("clen")?, q("dur")?);
    (clen > 0.0 && dur > 0.0)
        .then(|| ((clen / dur) * 40.0).clamp(1.0, 8.0 * 1024.0 * 1024.0) as u64)
}

fn yt_chunk(url: &str) -> Option<u64> {
    // visionOS mints usually behave as ordinary resumable objects in live
    // probes (yt-dlp downloads them with plain 10 MiB ranges). Treat them
    // as windows only after that particular object actually refuses a
    // range; until then the window machinery would only add useless re-mints.
    if url::Url::parse(url)
        .ok()
        .and_then(|u| {
            u.query_pairs()
                .find(|(k, _)| k == "c")
                .map(|(_, v)| v.into_owned())
        })
        .is_some_and(|c| c.eq_ignore_ascii_case("visionos"))
    {
        return None;
    }
    yt_window_chunk(url)
}

/// Re-ask the user's address with a range probe: a fresh signed link
/// answers 206 for the same file. Anything else means the link is really
/// dead, not just expired.
fn probe_fresh_target(item: &DownloadItem, total: u64, opts: &EngOpts) -> Option<String> {
    let resp = call_follow(&item.url, None, |u, _| {
        item_headers(
            agent_for_item(opts, item, u, false)
                .get(u)
                .set("Range", "bytes=0-0"),
            item,
            u,
            opts,
        )
    })
    .ok()?;
    if resp.status() != 206 {
        return None;
    }
    let t: u64 = resp
        .header("Content-Range")?
        .rsplit('/')
        .next()?
        .parse()
        .ok()?;
    (t == total).then(|| resp.get_url().to_string())
}

/// Basic auth belongs to the host the login was stored for: a refresh
/// target on a CDN host must not receive the origin site's credentials.
fn auth_for(item: &DownloadItem, url: &str) -> Option<String> {
    let (u, p) = item.login.as_ref()?;
    (util::host_of(url) == util::host_of(&item.url)).then(|| basic_auth(u, p))
}

/// Hosts whose media URLs are session-bound to another domain's page
/// cookies. YouTube signs googlevideo/videoplayback links against the watch
/// page's session, so the page's cookies must ride to the CDN or the replay
/// 403s. Kept deliberately
/// small: add a platform only when its CDN is proven to key signed URLs to
/// the page domain's session.
fn media_family(host: &str) -> Option<&'static str> {
    const FAMILIES: &[(&str, &[&str])] = &[
        (
            "youtube.com",
            &[
                "youtube.com",
                "googlevideo.com",
                "youtubei.com",
                "ytimg.com",
                "ggpht.com",
                "youtube.googleapis.com",
            ],
        ),
        // Session-bound video CDNs. These are deliberately exact vendor
        // families: a page jar may ride to the vendor's media CDN, but never
        // to an unrelated embedded host.
        ("meta", &["facebook.com", "workplace.com", "fb.watch", "fbcdn.net", "instagram.com", "cdninstagram.com"]),
        ("x", &["x.com", "twitter.com", "twimg.com"]),
        ("reddit", &["reddit.com", "redditmedia.com", "redd.it", "redditstatic.com"]),
        ("tiktok", &[
            "tiktok.com", "tiktokv.com", "tiktokcdn.com", "tiktokcdn-us.com",
            "tiktokd.net", "tiktokd.org", "ttlivecdn.com", "musical.ly", "muscdn.com",
        ]),
        ("dailymotion", &["dailymotion.com", "dai.ly", "dmcdn.net"]),
        ("vimeo", &["vimeo.com", "vimeocdn.com"]),
        ("vk", &["vk.com", "vk.ru", "vkvideo.ru", "vk-cdn.net", "vkusercdn.com", "userapi.com"]),
        ("ok", &["ok.ru", "okcdn.ru", "mycdn.me"]),
        ("rumble", &["rumble.com", "rumble.cloud", "rmbl.ws"]),
        ("soundcloud", &["soundcloud.com", "sndcdn.com", "soundcloud.cloud"]),
        ("pinterest", &["pinterest.com", "pinimg.com"]),
        ("odysee", &["odysee.com", "lbry.tv", "odycdn.com"]),
        ("bilibili", &[
            "bilibili.com", "b23.tv", "bilivideo.com", "acgvideo.com",
            // Bilibili's signed upos object store is a dedicated Akamai
            // subdomain; do not widen this to all of akamaized.net.
            "upos-hz-mirrorakam.akamaized.net",
        ]),
    ];
    FAMILIES.iter().find_map(|(fam, kin)| {
        kin.iter()
            .any(|k| host == *k || host.ends_with(&format!(".{}", k)))
            .then_some(*fam)
    })
}

/// The browser's cookie jar follows the same rule as Basic auth: it belongs
/// to the host it was captured for, so a refreshed or redirected target on
/// another host never sees it, except when request and capture host are in
/// one session-bound media family (YouTube's page cookies must reach
/// googlevideo.com).
fn cookies_for<'a>(item: &'a DownloadItem, url: &str) -> Option<&'a str> {
    let c = item.cookies.as_deref()?;
    if c.trim().is_empty() {
        return None;
    }
    let req = util::host_of(url);
    // The host the browser read the jar for: it goes there, or to that
    // host's media family, and nowhere else.
    if let Some(cap) = item.cookie_host.as_deref() {
        return (req.eq_ignore_ascii_case(cap)
            || media_family(&req).is_some_and(|f| media_family(cap) == Some(f)))
        .then_some(c);
    }
    if req == util::host_of(&item.url) {
        return Some(c);
    }
    // The jar was captured for the referer page: it reaches a session-family
    // CDN request only when both hosts share a family.
    let reff = item
        .referer
        .as_deref()
        .map(util::host_of)
        .unwrap_or_default();
    if !reff.is_empty() && media_family(&req).is_some() && media_family(&req) == media_family(&reff)
    {
        return Some(c);
    }
    None
}

/// Headers every request for an item carries: the per-item User-Agent
/// (falling back to the global), host-scoped Basic auth, proxy auth,
/// Referer, and the browser-captured Cookie header (same host rule).
/// ureq's `SameHost` redirect policy also strips Authorization and Cookie
/// when a redirect leaves the host.
fn item_headers(
    req: ureq::Request,
    item: &DownloadItem,
    url: &str,
    opts: &EngOpts,
) -> ureq::Request {
    let ua = item.user_agent.as_deref().unwrap_or(&opts.ua);
    let mut r = req.set("User-Agent", ua).set("Accept-Encoding", "identity");
    // yt-dlp's Dailymotion workaround applies to the actual download too,
    // not only to quality-list extraction: the director intermittently
    // blocks ordinary non-browser header shapes. Consonant-only names cannot
    // collide with real HTTP headers.
    if dailymotion_director(url) {
        for (name, value) in dailymotion_noise_headers() {
            r = r.set(&name, &value);
        }
    }
    for (n, v) in browser_headers(item, url) {
        r = r.set(&n, &v);
    }
    // A host doing NTLM gets its Authorization from the handshake
    // (NtlmMiddleware), never a Basic header with the password.
    let ntlm_here = opts
        .ntlm
        .as_ref()
        .is_some_and(|n| n.host.eq_ignore_ascii_case(&util::host_of(url)));
    if let Some(a) = auth_for(item, url).filter(|_| !ntlm_here) {
        r = r.set("Authorization", &a);
    }
    if let Some(pa) = proxy_auth_for(opts, item, url) {
        r = r.set("Proxy-Authorization", &pa);
    }
    // Referer belongs to the host the link was taken from: a redirect to
    // another host must not learn which page the download came from.
    if let Some(ref_) = &item.referer {
        if util::host_of(url) == util::host_of(&item.url) {
            r = r.set("Referer", ref_);
        }
    }
    // Browser-captured jar plus whatever the server set on the probe
    // response, the latter only for the host that set it.
    let server = opts
        .resp_cookies
        .as_ref()
        .filter(|(h, _)| *h == util::host_of(url))
        .map(|(_, c)| c.as_str());
    let given = match (cookies_for(item, url), server) {
        (Some(b), Some(s)) => Some(format!("{}; {}", b, s)),
        (Some(b), None) => Some(b.to_string()),
        (None, Some(s)) => Some(s.to_string()),
        (None, None) => None,
    };
    // Plus WDM's own cookie store (what servers set on earlier requests);
    // the browser's values win on a name clash.
    if let Some(c) = crate::cookies::jar().merge_into(url, given.as_deref()) {
        r = r.set("Cookie", &c);
    }
    // Digest: a fresh answer (own nonce count + client nonce) for this
    // exact request, replacing any Basic header set above.
    if let Some(d) = opts
        .digest
        .as_ref()
        .filter(|d| d.host == util::host_of(url))
    {
        let method = r.method().to_string();
        r = r.set(
            "Authorization",
            &d.header(&method, &crate::digest::request_target(url)),
        );
    }
    r
}

/// The browser's own request headers (Accept, Accept-Language, Origin,
/// `X-...`) for requests to the host the download came from, never across a
/// redirect to another host. Names WDM manages itself are left out.
fn browser_headers(item: &DownloadItem, url: &str) -> Vec<(String, String)> {
    let Some(lines) = item.req_headers.as_deref() else {
        return vec![];
    };
    if util::host_of(url) != util::host_of(&item.url) {
        return vec![];
    }
    lines
        .lines()
        .filter_map(|l| l.split_once(':'))
        .map(|(n, v)| (n.trim().to_string(), v.trim().to_string()))
        .filter(|(n, _)| {
            let l = n.to_ascii_lowercase();
            !n.is_empty()
                && !matches!(
                    l.as_str(),
                    "user-agent"
                        | "referer"
                        | "cookie"
                        | "range"
                        | "if-range"
                        | "authorization"
                        | "host"
                        | "content-length"
                        | "connection"
                        | "accept-encoding"
                )
                && !l.starts_with("proxy-")
        })
        .collect()
}

/// Fold a response's Set-Cookie headers into `jar` as `name=value` pairs
/// (attributes dropped; a later value for a name replaces the earlier one).
fn merge_set_cookies(jar: &mut Vec<String>, resp: &ureq::Response) {
    for h in resp.all("Set-Cookie") {
        let pair = h.split(';').next().unwrap_or("").trim();
        let Some((name, _)) = pair.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if name.is_empty() {
            continue;
        }
        jar.retain(|c| c.split_once('=').map(|(n, _)| n.trim()) != Some(name));
        jar.push(pair.to_string());
    }
}

fn to_hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

fn checksum_error(path: &std::path::Path, expected: &str) -> Result<Option<String>, RunErr> {
    let (algo, digest) = expected
        .split_once(':')
        .ok_or_else(|| RunErr::Msg("Invalid expected checksum".into()))?;
    let actual = hash_file(path, algo)
        .map_err(|e| RunErr::Msg(format!("Checksum verification failed: {e}")))?;
    Ok((!actual.eq_ignore_ascii_case(digest))
        .then(|| format!("checksum mismatch: expected {expected}, got {actual}")))
}

/// Stream-hash a finished file (downloads can be GBs, so never read whole).
/// `algo` is the normalized value from `normalize_checksum`
/// (md5/sha1/sha256); anything else falls back to sha256 rather than
/// silently passing.
fn hash_file(path: &std::path::Path, algo: &str) -> std::io::Result<String> {
    use sha2::Digest;
    let mut f = File::open(path)?;
    let mut buf = vec![0u8; 1 << 18];
    let mut m5 = md5::Context::new();
    let mut s1 = sha1::Sha1::new();
    let mut s2 = sha2::Sha256::new();
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        match algo {
            "md5" => m5.consume(&buf[..n]),
            "sha1" => s1.update(&buf[..n]),
            _ => s2.update(&buf[..n]),
        }
    }
    Ok(match algo {
        "md5" => format!("{:x}", m5.finalize()),
        "sha1" => to_hex(&s1.finalize()),
        _ => to_hex(&s2.finalize()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use std::sync::atomic::AtomicUsize;

    #[test]
    fn paired_media_content_lengths_must_fit() {
        assert_eq!(
            paired_url_clen(
                "https://example.test/v?clen=13",
                "https://example.test/a?clen=29"
            ),
            Some(42)
        );
        assert_eq!(
            paired_url_clen(
                "https://example.test/v?clen=18446744073709551615",
                "https://example.test/a?clen=1"
            ),
            None
        );
    }

    #[test]
    fn googlevideo_file_is_not_stream_assembled() {
        let probe = |hls, dash| ProbeInfo {
            final_url: "https://rr1---sn-example.googlevideo.com/videoplayback?itag=251".into(),
            filename: "audio.webm".into(),
            content_type: Some("audio/webm".into()),
            total: Some(1024),
            resumable: true,
            etag: None,
            last_modified: None,
            hls,
            dash,
            pre: None,
            set_cookie: None,
            digest: None,
            ntlm: None,
        };
        assert!(!stream_assembled(&probe(false, false)));
        assert!(stream_assembled(&probe(true, false)));
        assert!(stream_assembled(&probe(false, true)));
    }

    #[test]
    fn youtube_windows_are_byte_linear_and_visionos_is_plain() {
        let url = |client: &str, clen: u64, dur: &str| {
            format!(
                "https://r1---sn-test.googlevideo.com/videoplayback?itag=251&clen={clen}&dur={dur}&c={client}"
            )
        };

        // One kilobyte per media second makes the model easy to audit: the
        // mint starts ten seconds behind the byte position's average time,
        // requests cover forty seconds, and the conservative authorization
        // end is fifty-five seconds after the mint start.
        let legacy = url("ANDROID", 120_000, "120.000");
        assert_eq!(yt_chunk(&legacy), Some(40_000));
        assert_eq!(yt_window_start(&legacy, 0), Some(0));
        assert_eq!(yt_window_start(&legacy, 60_000), Some(50));
        assert_eq!(yt_authorization_end(&legacy, 50), Some(104_999));
        assert_eq!(yt_authorization_end(&legacy, 100), Some(119_999));

        // High-bitrate streams stay below the per-response byte ceiling.
        let fast = url("ANDROID", 1_000_000_000, "10.000");
        assert_eq!(yt_chunk(&fast), Some(8 * 1024 * 1024));

        // visionOS URLs are ordinary ranged objects in live probes and in
        // yt-dlp. They must not enter the closed-window/re-mint machinery.
        let visionos = url("VISIONOS", 120_000, "120.000");
        assert_eq!(yt_chunk(&visionos), None);
        // After a live refusal the fallback can still size windows for the
        // same URL; that decision is deliberately per-lane, not URL-static.
        assert_eq!(yt_window_chunk(&visionos), Some(40_000));
        assert_eq!(yt_chunk("https://example.test/file.bin?clen=120000&dur=120"), None);
    }

    #[test]
    fn oversized_save_folder_has_actionable_error() {
        let dir = tempfile::tempdir().unwrap();
        // One 400-unit component: over the 255 limit of NTFS/ext4 alike.
        let deep = dir.path().join("x".repeat(400));
        let mut it = DownloadItem::new(
            1,
            "https://example.test/f.bin".into(),
            deep,
            "General".into(),
        );
        it.filename = "f.bin".into();
        let err = create_part(&it, None).unwrap_err();
        let text = run_err_text(&err);
        assert!(text.contains("Choose a shorter"), "{text}");
    }

    fn item_with(url: &str, referer: Option<&str>, cookies: Option<&str>) -> DownloadItem {
        let mut it = DownloadItem::new(1, url.into(), PathBuf::from("d"), "General".into());
        it.referer = referer.map(|r| r.to_string());
        it.cookies = cookies.map(|c| c.to_string());
        it
    }

    /// A browser jar goes only to the host it was read for (or that host's
    /// media family): a page's cookies never reach a link on another site,
    /// whatever the item's URL.
    #[test]
    fn cookies_follow_their_capture_host() {
        let mut it = item_with(
            "https://evil.test/f.zip",
            Some("https://forum.test/t/1"),
            Some("sid=1"),
        );
        it.cookie_host = Some("forum.test".into());
        assert_eq!(
            cookies_for(&it, "https://evil.test/f.zip"),
            None,
            "not to the link's host"
        );
        assert_eq!(cookies_for(&it, "https://forum.test/a"), Some("sid=1"));
        it.cookie_host = Some("www.youtube.com".into());
        assert_eq!(
            cookies_for(&it, "https://r3---sn.googlevideo.com/videoplayback"),
            Some("sid=1")
        );
        assert_eq!(cookies_for(&it, "https://evil.test/x"), None);
        // An older item without a capture host keeps the item-host rule.
        it.cookie_host = None;
        assert_eq!(cookies_for(&it, "https://evil.test/f.zip"), Some("sid=1"));
    }

    fn pacing_task(limit: Option<u64>) -> TaskCtl {
        TaskCtl {
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            downloaded: AtomicU64::new(0),
            item_lim: Limiter::new(limit.unwrap_or(0), limit.is_some()),
        }
    }

    #[test]
    fn limiter_below_old_minimum_paces_small_reads() {
        let l = Limiter::new(1, true);
        let ctl = pacing_task(None);
        let n = l.read_size(CHUNK, &ctl);
        assert_eq!(n, 20);
        l.pace(n, &ctl);
        let at = Instant::now();
        l.pace(n, &ctl);
        assert!(at.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn limiter_cancel_breaks_the_wait() {
        // A cancelled task must escape the wait immediately; the caller's
        // own check_ctl terminates it.
        let l = Limiter::new(1, true);
        let ctl = pacing_task(None);
        ctl.cancel.store(true, Ordering::Relaxed);
        let t = Instant::now();
        l.pace(CHUNK, &ctl);
        assert!(t.elapsed() < Duration::from_secs(2));
    }

    #[test]
    fn cookies_for_media_family() {
        // googlevideo item with youtube-page cookies: the jar rides to the CDN
        // because request host and referer host share a family.
        let it = item_with(
            "https://rr1.googlevideo.com/videoplayback?itag=22",
            Some("https://www.youtube.com/watch?v=x"),
            Some("SID=1"),
        );
        assert_eq!(
            cookies_for(&it, "https://rr1.googlevideo.com/videoplayback?itag=22"),
            Some("SID=1")
        );
        // A non-family referer still scopes cookies strictly.
        let it2 = item_with(
            "https://cdn.othercdn.net/f.bin",
            Some("https://page.example.com/v"),
            Some("k=v"),
        );
        assert_eq!(
            cookies_for(&it2, "https://cdn.othercdn.net/f.bin"),
            Some("k=v")
        );
        assert!(cookies_for(&it2, "https://elsewhere.net/f.bin").is_none());
        // Bilibili page cookies reach its media CDN and dedicated upos
        // object-store host, but not Akamai in general.
        let bili = item_with(
            "https://upos-hz-mirrorakam.akamaized.net/upgcxcode/v.m4s",
            Some("https://www.bilibili.com/video/BV1test"),
            Some("SESSDATA=1"),
        );
        assert_eq!(
            cookies_for(&bili, "https://upos-hz-mirrorakam.akamaized.net/upgcxcode/v.m4s"),
            Some("SESSDATA=1")
        );
        assert_eq!(
            cookies_for(&bili, "https://upos-sz-mirrorcosov.bilivideo.com/upgcxcode/v.m4s"),
            Some("SESSDATA=1")
        );
        assert!(cookies_for(&bili, "https://unrelated.akamaized.net/v").is_none());
        // And a youtube referer's jar never leaks to foreign hosts.
        assert!(cookies_for(&it, "https://tracker.example/x").is_none());

        // The same vendor-family rule carries cookies for the dedicated
        // site extractors' session-bound CDNs.
        for (capture, media) in [
            ("www.x.com", "video.twimg.com"),
            ("www.reddit.com", "v.redd.it"),
            ("www.instagram.com", "x.cdninstagram.com"),
            ("www.facebook.com", "video.fcdn.fbcdn.net"),
            ("www.tiktok.com", "sf16.tiktokcdn.com"),
            ("www.dailymotion.com", "static2.dmcdn.net"),
            ("vimeo.com", "vod-progressive.vimeocdn.com"),
            ("vk.com", "vd1.vkusercdn.com"),
            ("ok.ru", "vdok.mycdn.me"),
            ("rumble.com", "hugh.cdn.rumble.cloud"),
            ("soundcloud.com", "cf-media.sndcdn.com"),
            ("soundcloud.com", "playback.media-streaming.soundcloud.cloud"),
            ("pinterest.com", "v1.pinimg.com"),
            ("odysee.com", "player.odycdn.com"),
        ] {
            let mut it = item_with(&format!("https://{media}/v"), None, Some("sid=1"));
            it.cookie_host = Some(capture.into());
            assert_eq!(
                cookies_for(&it, &format!("https://{media}/v")),
                Some("sid=1"),
                "{capture} cookies should reach {media}"
            );
        }
    }

    fn opts_with(ignore: bool) -> EngOpts {
        EngOpts {
            max_conn: 4,
            retries: 5,
            ua: "t".into(),
            use_server_time: false,
            ignore_time_changes: ignore,
            proxy: net::shared_proxy(&crate::model::ProxyCfg::default()),
            quota: crate::quota::Quota::disabled(),
            resp_cookies: None,
            digest: None,
            ntlm: None,
            browser_route: false,
            prepared: None,
        }
    }

    #[test]
    fn hls_parse_media_playlist() {
        let pl = hls_parse(
            "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:9.9,\nseg0.ts\n#EXTINF:9.9,\n/v/seg1.ts\n#EXT-X-ENDLIST\n",
            "https://cdn.example.com/p/master.m3u8",
        );
        assert_eq!(
            pl.segs,
            vec![
                ("https://cdn.example.com/p/seg0.ts".to_string(), None),
                ("https://cdn.example.com/v/seg1.ts".to_string(), None)
            ]
        );
        assert!(pl.endlist);
        assert!(!pl.protected);
    }

    /// fMP4/CMAF playlists: the `#EXT-X-MAP` init section lands in
    /// front of its first segment, again only when the map changes.
    #[test]
    fn hls_parse_ext_x_map() {
        let pl = hls_parse(
            concat!(
                "#EXTM3U\n#EXT-X-TARGETDURATION:4\n",
                "#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4,\ns1.m4s\n#EXTINF:4,\ns2.m4s\n",
                "#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:4,\ns3.m4s\n",
                "#EXT-X-DISCONTINUITY\n#EXT-X-MAP:URI=\"v2/init.mp4\",BYTERANGE=\"720@0\"\n",
                "#EXTINF:4,\nv2/s4.m4s\n#EXT-X-ENDLIST\n",
            ),
            "https://cdn.e.com/h/pl.m3u8",
        );
        let urls: Vec<_> = pl.segs.iter().map(|(u, r)| (u.as_str(), *r)).collect();
        assert_eq!(
            urls,
            vec![
                ("https://cdn.e.com/h/init.mp4", None),
                ("https://cdn.e.com/h/s1.m4s", None),
                ("https://cdn.e.com/h/s2.m4s", None),
                ("https://cdn.e.com/h/s3.m4s", None),
                ("https://cdn.e.com/h/v2/init.mp4", Some((0, 720))),
                ("https://cdn.e.com/h/v2/s4.m4s", None),
            ]
        );
        assert_eq!(pl.target, Some(4.0));
    }

    #[test]
    fn live_program_dates_identify_the_same_segment_after_url_rotation() {
        let base = "https://example.test/live.m3u8";
        let one = hls_parse("#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:2026-01-01T00:00:00Z\n#EXTINF:1.25,\na.ts?s=1\n#EXTINF:2,\nb.ts?s=1",base);
        let two = hls_parse(
            "#EXTM3U\n#EXT-X-PROGRAM-DATE-TIME:2026-01-01T01:00:01.250+01:00\n#EXTINF:2,\nb.ts?s=2",
            base,
        );
        assert_ne!(one.ids[0], one.ids[1]);
        assert_eq!(one.ids[1], two.ids[0]);
    }

    #[test]
    fn hls_backfills_dates_within_one_continuity_section() {
        let base = "https://example.test/live.m3u8";
        let manifest = concat!(
            "#EXTM3U\n#EXTINF:1,\nbefore.ts\n#EXT-X-DISCONTINUITY\n",
            "#EXTINF:1,\nafter.ts\n",
            "#EXT-X-PROGRAM-DATE-TIME:2026-01-01T00:00:01Z\n#EXTINF:1,\nanchor.ts\n"
        );
        let pl = hls_parse(manifest, base);
        assert!(pl.ids[0].is_empty());
        let time = crate::dash::iso_datetime("2026-01-01T00:00:00Z").unwrap() as i64;
        assert_eq!(pl.ids[1], format!("pdt={}", time * 1_000_000));
        assert_eq!(pl.ids[2], format!("pdt={}", (time + 1) * 1_000_000));
    }

    #[test]
    fn live_hls_endlist_keeps_program_date_identity_on_refresh_and_resume() {
        let initial = concat!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n",
            "#EXT-X-PROGRAM-DATE-TIME:2026-01-01T00:00:00Z\n",
            "#EXTINF:1,\nfirst.ts?sig=old\n"
        );
        let ended = concat!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n",
            "#EXTINF:1,\nfirst.ts?sig=new\n",
            "#EXT-X-PROGRAM-DATE-TIME:2026-01-01T00:00:01Z\n",
            "#EXTINF:1,\nlast.ts\n#EXT-X-ENDLIST\n"
        );
        let first = b"first whole segment";
        let last = b"last whole segment";
        for resume in [false, true] {
            let (base, log) = static_server_log(vec![
                (
                    "/live.m3u8",
                    "application/vnd.apple.mpegurl",
                    ended.as_bytes().to_vec(),
                ),
                ("/first.ts?sig=old", "video/mp2t", first.to_vec()),
                ("/first.ts?sig=new", "video/mp2t", first.to_vec()),
                ("/last.ts", "video/mp2t", last.to_vec()),
            ]);
            let dir = tempfile::tempdir().unwrap();
            let url = format!("{base}/live.m3u8");
            assert_eq!(hls_parse(ended, &url).ids, ["sq=0", "sq=1"]);
            let item = DownloadItem::new(1, url.clone(), dir.path().into(), "General".into());
            let manifest = if resume {
                let pl = hls_parse(initial, &url);
                let seen = [format!("#{}", pl.ids[0]), format!("#pos={}", first.len())]
                    .into_iter()
                    .collect();
                std::fs::write(item.part_path(), first).unwrap();
                save_sidecar_hls(&item, &seen);
                ended
            } else {
                initial
            };
            let (tx, _rx) = mpsc::channel();
            let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
            let ctl = Arc::new(TaskCtl {
                cancel: AtomicBool::new(false),
                pause: AtomicBool::new(false),
                downloaded: AtomicU64::new(0),
                item_lim: Limiter::new(0, false),
            });
            assert!(engine
                .run_hls(&item, (manifest.into(), url), &ctl, &opts_with(false))
                .is_ok());
            assert_eq!(
                std::fs::read(item.part_path()).unwrap(),
                [first.as_slice(), last.as_slice()].concat(),
                "duplicated footage on resume={resume}"
            );
            let log = log.lock().unwrap();
            assert!(!log.iter().any(|path| path == "/first.ts?sig=new"));
            assert_eq!(log.iter().filter(|path| *path == "/last.ts").count(), 1);
        }
    }

    #[test]
    fn hls_resume_compacts_legacy_numbered_history_without_skipping_a_gap() {
        let manifest = concat!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:19999\n",
            "#EXTINF:1,\nalready.ts\n#EXTINF:1,\ngap.ts\n",
            "#EXTINF:1,\nalready-after-gap.ts\n#EXTINF:1,\nnew.ts\n#EXT-X-ENDLIST\n",
        );
        let (base, log) = static_server_log(vec![
            ("/gap.ts", "video/mp2t", b"gap".to_vec()),
            ("/new.ts", "video/mp2t", b"new".to_vec()),
        ]);
        let url = format!("{base}/live.m3u8");
        let dir = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(1, url.clone(), dir.path().into(), "General".into());
        let mut seen: std::collections::HashSet<_> =
            (0..20_000).map(|number| format!("#sq={number}")).collect();
        seen.extend(["#sq=20001".to_owned(), "#pos=9".to_owned()]);
        std::fs::write(item.part_path(), b"committed").unwrap();
        save_sidecar_hls(&item, &seen);
        let (tx, _rx) = mpsc::channel();
        let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let ctl = Arc::new(TaskCtl {
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            downloaded: AtomicU64::new(0),
            item_lim: Limiter::new(0, false),
        });
        assert!(engine
            .run_hls(&item, (manifest.into(), url), &ctl, &opts_with(false))
            .is_ok());
        assert_eq!(std::fs::read(item.part_path()).unwrap(), b"committedgapnew");
        let mut paths = log.lock().unwrap().clone();
        paths.sort();
        assert_eq!(paths, ["/gap.ts", "/new.ts"]);
        let persisted = load_sidecar_hls(&item).unwrap();
        assert_eq!(lane_resume_pos(&persisted, ""), Some(15));
        assert_eq!(persisted.len(), 2, "one sequence run and one offset");
    }

    #[test]
    fn hls_poll_wait_follows_target_duration() {
        assert_eq!(hls_poll_wait(Some(6.0)), Duration::from_secs(3));
        assert_eq!(hls_poll_wait(Some(1.0)), Duration::from_secs(1));
        assert_eq!(hls_poll_wait(Some(60.0)), Duration::from_secs(10));
        assert_eq!(hls_poll_wait(None), Duration::from_secs(3));
    }

    #[test]
    fn hls_parse_byterange() {
        // #EXT-X-BYTERANGE: explicit offset, then implicit continuation
        // from the previous segment's end while the resource is the same
        // (query ignored: signed URLs rotate). A different resource with
        // no explicit offset is invalid input and starts at 0 rather than
        // splicing bytes out of its middle.
        let pl = hls_parse(
            "#EXTM3U\n#EXT-X-BYTERANGE:100@500\nv.mp4\n#EXT-X-BYTERANGE:200\nv.mp4?sig=2\n#EXT-X-BYTERANGE:50\nw.mp4\n#EXT-X-ENDLIST\n",
            "https://cdn.e.com/x/pl.m3u8",
        );
        assert_eq!(
            pl.segs,
            vec![
                ("https://cdn.e.com/x/v.mp4".to_string(), Some((500, 100))),
                ("https://cdn.e.com/x/v.mp4?sig=2".to_string(), Some((600, 200))),
                ("https://cdn.e.com/x/w.mp4".to_string(), Some((0, 50))),
            ]
        );
        assert!(pl.endlist);
    }

    #[test]
    fn hls_parse_live_and_encrypted() {
        // no ENDLIST -> live; METHOD=NONE is declared-but-clear
        let live = hls_parse(
            "#EXTM3U\n#EXT-X-KEY:METHOD=NONE\na.ts\nb.ts\n",
            "https://x/pl.m3u8",
        );
        assert!(!live.endlist);
        assert!(!live.protected);
        assert_eq!(live.segs.len(), 2);
        // The media sequence supplies the IV for an identity-format key.
        let enc = hls_parse(
            "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k.key\"\na.ts\n#EXT-X-ENDLIST\n",
            "https://x/pl.m3u8",
        );
        assert!(!enc.protected);
        assert!(enc.keys.contains_key(&0));
    }

    #[test]
    fn hls_variant_picks_top_bandwidth() {
        let hls_variant_pick = |text: &str, base: &str, want: Option<&str>| {
            hls_variant_choices(text, base, want).into_iter().next()
        };
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=800000\nlo.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=5000000\nhi.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=1600000\nmid.m3u8\n";
        assert_eq!(
            hls_variant_pick(master, "https://cdn.e.com/m/index.m3u8", None),
            Some("https://cdn.e.com/m/hi.m3u8".to_string())
        );
        // The quality picked in the browser wins when it is listed...
        assert_eq!(
            hls_variant_pick(
                master,
                "https://cdn.e.com/m/index.m3u8",
                Some("https://cdn.e.com/m/mid.m3u8")
            ),
            Some("https://cdn.e.com/m/mid.m3u8".to_string())
        );
        // ...and a stale pick falls back to the best one.
        assert_eq!(
            hls_variant_pick(
                master,
                "https://cdn.e.com/m/index.m3u8",
                Some("https://x/gone.m3u8")
            ),
            Some("https://cdn.e.com/m/hi.m3u8".to_string())
        );
        // AVERAGE-BANDWIDTH is not BANDWIDTH.
        let avg = "#EXTM3U\n#EXT-X-STREAM-INF:AVERAGE-BANDWIDTH=9000000,BANDWIDTH=1000000\na.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=2000000\nb.m3u8\n";
        assert_eq!(
            hls_variant_pick(avg, "https://h/m.m3u8", None),
            Some("https://h/b.m3u8".to_string())
        );
        // not a master playlist
        assert_eq!(
            hls_variant_pick("#EXTM3U\nseg.ts\n", "https://x/m.m3u8", None),
            None
        );
    }

    #[test]
    fn hls_ladder_rows() {
        let master = concat!(
            "#EXTM3U\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=1400000,RESOLUTION=842x480,CODECS=\"avc1.4d401e,mp4a.40.2\"\n480/i.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=6000000,RESOLUTION=1920x1080,CODECS=\"hvc1.2.4.L123,mp4a.40.2\"\n1080/i.m3u8\n",
            "#EXT-X-I-FRAME-STREAM-INF:BANDWIDTH=100000,URI=\"iframe.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=64000,CODECS=\"mp4a.40.2\"\naudio/i.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720,CODECS=\"avc1.4d401f,mp4a.40.2\"\n720/i.m3u8\n",
        );
        let rows = hls_ladder(master, "https://cdn.e.com/s/master.m3u8");
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.label.as_str(), r.id.as_str()))
            .collect();
        assert_eq!(
            got,
            vec![
                ("MP4 1080p HD HEVC", "https://cdn.e.com/s/1080/i.m3u8"),
                ("MP4 720p HD", "https://cdn.e.com/s/720/i.m3u8"),
                ("MP4 480p", "https://cdn.e.com/s/480/i.m3u8"),
                ("M4A 64 kbps", "https://cdn.e.com/s/audio/i.m3u8"),
            ]
        );
        assert!(rows[3].audio_only);
    }

    #[test]
    fn hls_original_ts_handles_key_rotation_sequence_ivs_and_clear_segments() {
        use aes::cipher::{block_padding::Pkcs7, BlockEncryptMut, KeyIvInit};
        let packet = |n: u8| {
            let mut b = vec![n; 188 * 5];
            for p in b.chunks_mut(188) {
                p[0] = 0x47;
            }
            b
        };
        let encrypt = |plain: &[u8], key: [u8; 16], iv: u128| {
            let mut padded = plain.to_vec();
            padded.resize(plain.len() + 16, 0);
            cbc::Encryptor::<aes::Aes128>::new(&key.into(), &iv.to_be_bytes().into())
                .encrypt_padded_mut::<Pkcs7>(&mut padded, plain.len())
                .unwrap()
                .to_vec()
        };
        let pl = concat!("#EXTM3U\n#EXT-X-MEDIA-SEQUENCE:257\n",
            "#EXT-X-KEY:METHOD=AES-128,URI=\"a.key\"\n#EXTINF:2,\n1.ts\n#EXTINF:2,\n2.ts\n",
            "#EXT-X-KEY:METHOD=AES-128,KEYFORMAT=\"identity\",IV=0xB,URI=\"b.key\"\n#EXTINF:2,\n3.ts\n",
            "#EXT-X-KEY:METHOD=NONE\n#EXTINF:2,\n4.ts\n#EXT-X-ENDLIST\n");
        let dir = tempfile::tempdir().unwrap();
        let (base, log) = static_server_log(vec![
            ("/play", "application/octet-stream", pl.as_bytes().to_vec()),
            ("/a.key", "application/octet-stream", vec![1; 16]),
            ("/b.key", "application/octet-stream", vec![2; 16]),
            ("/1.ts", "video/mp2t", encrypt(&packet(1), [1; 16], 257)),
            ("/2.ts", "video/mp2t", encrypt(&packet(2), [1; 16], 258)),
            ("/3.ts", "video/mp2t", encrypt(&packet(3), [2; 16], 11)),
            ("/4.ts", "video/mp2t", packet(4)),
        ]);
        let item = |id| {
            let mut item = DownloadItem::new(
                id,
                format!("{base}/play"),
                dir.path().into(),
                "Video".into(),
            );
            item.variant = Some(HLS_ORIGINAL_TS.into());
            item.filename = format!("movie{id}.ts");
            item
        };
        let want = [packet(1), packet(2), packet(3), packet(4)].concat();
        let path = run_item(item(90)).unwrap();
        assert_eq!(path.extension().unwrap(), "ts");
        assert_eq!(std::fs::read(path).unwrap(), want);
        {
            let log = log.lock().unwrap();
            assert_eq!(log.iter().filter(|p| *p == "/play").count(), 1);
            assert_eq!(log.iter().filter(|p| *p == "/a.key").count(), 1);
            assert_eq!(log.iter().filter(|p| *p == "/b.key").count(), 1);
        }
        let resumed = item(91);
        std::fs::write(resumed.part_path(), &want[..packet(1).len() * 2]).unwrap();
        let seen = [
            "#sq=257".into(),
            "#sq=258".into(),
            format!("#pos={}", packet(1).len() * 2),
        ]
        .into_iter()
        .collect();
        save_sidecar_hls(&resumed, &seen);
        log.lock().unwrap().clear();
        assert_eq!(std::fs::read(run_item(resumed).unwrap()).unwrap(), want);
        assert!(!log
            .lock()
            .unwrap()
            .iter()
            .any(|p| p == "/a.key" || p == "/1.ts" || p == "/2.ts"));
    }

    #[test]
    fn hls_uses_clear_rendition_when_preferred_stream_requires_a_license() {
        let master = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=300\nmissing.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=200\nhi.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=100\nlo.m3u8\n";
        let blocked = "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,KEYFORMAT=\"com.apple.streamingkeydelivery\",URI=\"skd://fixture\"\n#EXTINF:1,\nprotected.ts\n#EXT-X-ENDLIST\n";
        let clear = "#EXTM3U\n#EXTINF:1,\nsub.vtt\n#EXT-X-ENDLIST\n";
        let (base, log) = static_server_log(vec![
            (
                "/master.m3u8",
                "application/vnd.apple.mpegurl",
                master.as_bytes().to_vec(),
            ),
            (
                "/hi.m3u8",
                "application/vnd.apple.mpegurl",
                blocked.as_bytes().to_vec(),
            ),
            (
                "/lo.m3u8",
                "application/vnd.apple.mpegurl",
                clear.as_bytes().to_vec(),
            ),
            (
                "/sub.vtt",
                "text/vtt",
                b"WEBVTT\n\n00:00:00.000 --> 00:00:01.000\nclear\n".to_vec(),
            ),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let mut item = DownloadItem::new(
            95,
            format!("{base}/master.m3u8"),
            dir.path().into(),
            "Video".into(),
        );
        item.filename = "clip.vtt".into();
        assert!(std::fs::read_to_string(run_item(item.clone()).unwrap())
            .unwrap()
            .contains("clear"));
        item.variant = Some(format!("{base}/hi.m3u8"));
        item.filename = "explicit.vtt".into();
        assert!(run_item(item)
            .unwrap_err()
            .contains("no supported HLS rendition"));
        assert!(!log.lock().unwrap().iter().any(|p| p == "/protected.ts"));
    }

    #[test]
    fn hls_ladder_distinguishes_vp9_renditions() {
        let master = "#EXTM3U
#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=1280x720,CODECS=\"avc1.4d401f,mp4a.40.2\"
avc.m3u8
#EXT-X-STREAM-INF:BANDWIDTH=1000,RESOLUTION=1280x720,CODECS=\"vp09.00.40.08,mp4a.40.2\"
vp9.m3u8
";
        let rows = hls_ladder(master, "https://cdn.example/master.m3u8");
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(labels, vec!["MP4 720p HD", "MP4 720p HD VP9"]);
    }

    #[test]
    fn hls_panel_offers_a_standalone_media_playlist() {
        let url = "https://media.invalid/stream.m3u8";
        let media = "#EXTM3U\n#EXT-X-TARGETDURATION:4\n#EXTINF:4,\nclip.ts\n#EXT-X-ENDLIST\n";
        let inspect = |body: &str| media_ladder(&serde_json::json!({ "url": url, "body": body }));
        let response = inspect(media);
        let rows = response["rows"].as_array().unwrap();
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[2]["id"], HLS_MKV);
        assert_eq!(rows[0]["id"], url);
        assert_eq!(rows[1]["id"], HLS_ORIGINAL_TS);
        assert_eq!(rows[0]["label"], "HLS stream");
        assert!(rows[0]["height"].is_null());
        let encrypted = media.replace("#EXTINF", "#EXT-X-KEY:METHOD=AES-128,URI=\"key\"\n#EXTINF");
        assert_eq!(inspect(&encrypted)["rows"].as_array().unwrap().len(), 3);
        let protected = encrypted.replace("METHOD=AES-128", "METHOD=SAMPLE-AES");
        assert_eq!(inspect(&protected)["protected"], true);
        assert!(inspect(&protected)["rows"].as_array().unwrap().is_empty());
        assert!(inspect("#EXTM3U\n")["rows"].as_array().unwrap().is_empty());
        let audio = media_ladder(&serde_json::json!({
            "url": "https://media-streaming.example/aac_160k/id/playlist.m3u8",
            "body": "#EXTM3U\n#EXT-X-TARGETDURATION:10\n#EXTINF:10,\ndata0.m4s\n#EXT-X-ENDLIST\n",
        }));
        assert_eq!(audio["rows"][0]["audio_only"], true);
        assert_eq!(audio["rows"][0]["label"], "M4A audio");
        assert_eq!(hls_download_name("track.m4a", None), "track.m4a");
    }

    #[test]
    fn dailymotion_noise_headers_keep_ytdlp_shape() {
        let headers = dailymotion_noise_headers();
        assert!((2..=8).contains(&headers.len()));
        for (name, value) in headers {
            assert!((8..=24).contains(&name.len()));
            assert!((16..=32).contains(&value.len()));
            assert!(name.bytes().all(|b| b"bcdfghjklmnpqrstvwxz".contains(&b)));
            assert!(value.bytes().all(|b| b"bcdfghjklmnpqrstvwxz".contains(&b)));
        }
    }

    /// A manifest the page already fetched is parsed as given, with no
    /// request (the host here doesn't even resolve).
    #[test]
    fn media_ladder_uses_captured_body() {
        let v = media_ladder(&serde_json::json!({
            "url": "https://media.invalid/s/master.m3u8",
            "body": "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720\n720/i.m3u8\n",
        }));
        assert_eq!(v["ok"], true, "{v}");
        assert_eq!(v["kind"], "hls");
        assert_eq!(v["self_contained_renditions"], true);
        assert_eq!(v["rows"][0]["id"], "https://media.invalid/s/720/i.m3u8");
        let redirected = media_ladder(&serde_json::json!({
            "url": "https://media.invalid/s/master.m3u8",
            "body_url": "https://cdn.invalid/final/master.m3u8",
            "body": "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720\n720/i.m3u8\n",
        }));
        assert_eq!(redirected["rows"][0]["id"], "https://cdn.invalid/final/720/i.m3u8");
        let split = media_ladder(&serde_json::json!({"url":"https://media.invalid/m.m3u8",
            "body":"#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"g\",URI=\"a.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=200000,AUDIO=\"g\"\nv.m3u8"}));
        assert_eq!(split["self_contained_renditions"], false);
        let v = media_ladder(&serde_json::json!({
            "url": "https://media.invalid/s/x.m3u8", "body": "<html>not a manifest</html>",
        }));
        assert_eq!(v["err"], "not a stream manifest");
    }

    #[test]
    fn hls_attrs_quote_safe() {
        let kv = hls_attrs("TYPE=AUDIO,NAME=\"eng, main\",DEFAULT=YES,URI=\"a/e.m3u8\"");
        let get = |k: &str| kv.iter().find(|(a, _)| a == k).map(|(_, v)| v.as_str());
        assert_eq!(get("TYPE"), Some("AUDIO"));
        assert_eq!(get("NAME"), Some("eng, main"));
        assert_eq!(get("DEFAULT"), Some("YES"));
        assert_eq!(get("URI"), Some("a/e.m3u8"));
    }

    /// A master that splits audio into `#EXT-X-MEDIA` renditions resolves
    /// the chosen variant's AUDIO group to a playlist URI: DEFAULT=YES wins,
    /// AUTOSELECT is the fallback, and a variant with no AUDIO attribute
    /// returns None (embedded audio, nothing extra to fetch).
    #[test]
    fn hls_audio_uri_picks_default_in_variant_group() {
        let master = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"English\",DEFAULT=NO,AUTOSELECT=YES,URI=\"a/eng.m3u8\"\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"French\",DEFAULT=YES,URI=\"a/fra.m3u8\"\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"other\",NAME=\"Alt\",DEFAULT=YES,URI=\"a/alt.m3u8\"\n",
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"sub\",NAME=\"en\",URI=\"s/en.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=5000000,AUDIO=\"aud\",RESOLUTION=1920x1080\n",
            "v/hi.m3u8\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=1500000,AUDIO=\"aud\"\n",
            "v/lo.m3u8\n"
        );
        let base = "https://cdn.e.com/m/index.m3u8";
        // The hi variant is chosen (top bandwidth) -> group "aud" ->
        // DEFAULT=YES is the French rendition.
        assert_eq!(
            hls_audio_uri(master, base, "https://cdn.e.com/m/v/hi.m3u8"),
            Some("https://cdn.e.com/m/a/fra.m3u8".to_string())
        );
        // Same group on the lo variant -> same rendition.
        assert_eq!(
            hls_audio_uri(master, base, "https://cdn.e.com/m/v/lo.m3u8"),
            Some("https://cdn.e.com/m/a/fra.m3u8".to_string())
        );
        // A variant the master doesn't list -> no group -> no audio.
        assert_eq!(
            hls_audio_uri(master, base, "https://cdn.e.com/m/v/ghost.m3u8"),
            None
        );
    }

    #[test]
    fn hls_audio_uri_autoselect_fallback_and_none() {
        // No DEFAULT=YES -> AUTOSELECT=YES wins over a plain rendition.
        let master = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"a\",DEFAULT=NO,URI=\"a/x.m3u8\"\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"b\",AUTOSELECT=YES,URI=\"a/y.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=100,AUDIO=\"aud\"\n",
            "v.m3u8\n"
        );
        assert_eq!(
            hls_audio_uri(master, "https://h/m.m3u8", "https://h/v.m3u8"),
            Some("https://h/a/y.m3u8".to_string())
        );
        // Variant without AUDIO= -> burned-in or silent by design; nothing
        // to fetch.
        let no_grp = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",URI=\"a/x.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=100\n",
            "v.m3u8\n"
        );
        assert_eq!(
            hls_audio_uri(no_grp, "https://h/m.m3u8", "https://h/v.m3u8"),
            None
        );
        // The DEFAULT rendition has no URI (its audio is inside the
        // variant): the alternate language must not replace it.
        let in_band = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Main\",DEFAULT=YES,AUTOSELECT=YES\n",
            "#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"aud\",NAME=\"Dub\",AUTOSELECT=YES,URI=\"a/dub.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=100,AUDIO=\"aud\"\n",
            "v.m3u8\n"
        );
        assert_eq!(
            hls_audio_uri(in_band, "https://h/m.m3u8", "https://h/v.m3u8"),
            None
        );
    }

    #[test]
    fn hls_detection_and_naming() {
        assert!(is_hls("https://x/a/b.m3u8?sig=1", ""));
        assert!(is_hls("https://x/a/b", "application/vnd.apple.mpegurl"));
        assert!(is_hls("https://x/a/b", "audio/x-mpegurl"));
        // a plain .m3u (mp3 links) is a file, not a stream
        assert!(!is_hls("https://x/radio/list.m3u", "audio/x-mpegurl"));
        assert!(is_hls(
            "https://x/live/list.m3u",
            "application/vnd.apple.mpegurl"
        ));
        assert!(!is_hls("https://x/a/b.mp4", "video/mp4"));
        assert_eq!(hls_out_name("movie.m3u8", false), "movie.ts");
        assert_eq!(hls_out_name("movie.m3u8", true), "movie.mp4");
        assert_eq!(hls_out_name("noext", false), "noext.ts");
    }

    #[test]
    fn basic_realm_parsing() {
        // canonical challenge
        assert_eq!(
            basic_realm(vec!["Basic realm=\"wdm-test\""]).unwrap(),
            "wdm-test"
        );
        // any case/spacing
        assert_eq!(basic_realm(vec!["basic   realm=x"]).unwrap(), "x");
        assert_eq!(basic_realm(vec!["BASIC Realm=\"y\""]).unwrap(), "y");
        // multiple challenges: Basic among them wins
        assert_eq!(
            basic_realm(vec!["Negotiate", "Basic realm=\"z\""]).unwrap(),
            "z"
        );
        // realm-less Basic is still Basic
        assert_eq!(basic_realm(vec!["Basic"]).unwrap(), "");
        // unsupported-only reports the first scheme name
        assert_eq!(
            basic_realm(vec!["Digest realm=\"a\", qop=auth"]),
            Err("Digest".into())
        );
        assert_eq!(basic_realm(vec!["NTLM"]), Err("NTLM".into()));
        assert_eq!(basic_realm(vec![]), Err("unknown".into()));
    }

    #[test]
    fn realm_of_forms() {
        assert_eq!(realm_of("Basic realm=\"corp intranet\""), "corp intranet");
        assert_eq!(realm_of("Basic realm=token, other=1"), "token");
        assert_eq!(realm_of("Basic"), "");
    }

    #[test]
    fn if_range_gating() {
        let mut it = DownloadItem::new(1, "http://a/f".into(), PathBuf::from("d"), "G".into());
        // no validators -> nothing sent
        assert_eq!(if_range_value(&it, &opts_with(false)), None);
        assert_eq!(if_range_value(&it, &opts_with(true)), None);
        // Last-Modified only: sent when OFF, skipped when ON
        it.last_modified = Some("T1".into());
        assert_eq!(
            if_range_value(&it, &opts_with(false)).as_deref(),
            Some("T1")
        );
        assert_eq!(if_range_value(&it, &opts_with(true)), None);
        // ETag always wins and is never skipped: a real change is still
        // caught while an mtime-only bump resumes.
        it.etag = Some("\"e1\"".into());
        assert_eq!(
            if_range_value(&it, &opts_with(false)).as_deref(),
            Some("\"e1\"")
        );
        assert_eq!(
            if_range_value(&it, &opts_with(true)).as_deref(),
            Some("\"e1\"")
        );
        // A weak ETag never goes out as If-Range: the date does.
        it.etag = Some("W/\"e1\"".into());
        assert_eq!(
            if_range_value(&it, &opts_with(false)).as_deref(),
            Some("T1")
        );
    }


    /// Reproduces the CI panic `attempt to subtract with overflow` at the
    /// terminal snapshot: races claim() splits against advancing workers,
    /// exactly what a 2 MiB loopback download does.
    #[test]
    fn segtable_split_race_keeps_structure() {
        SPLIT_FAULT.with(|f| f.set(true));
        for round in 0..400 {
            let total = 2u64 << 20;
            let segs = plan_segments(total, 1);
            let mut t = SegTable::new(&segs);
            let cells = Arc::new(Mutex::new(Vec::<(Arc<AtomicU64>, Arc<AtomicU64>)>::new()));
            let stopf = Arc::new(AtomicBool::new(false));
            let hammer = thread::spawn({
                let cells = cells.clone();
                let sf = stopf.clone();
                move || {
                    while !sf.load(Ordering::Relaxed) {
                        if let Ok(g) = cells.lock() {
                            for (p, e) in g.iter() {
                                let pos = p.load(Ordering::Relaxed);
                                let end = e.load(Ordering::Relaxed);
                                if pos <= end {
                                    let n = 65536u64.min(end + 1 - pos);
                                    p.store(pos + n, Ordering::Relaxed);
                                }
                            }
                        }
                    }
                }
            });
            let mut violations: Vec<String> = Vec::new();
            for _ in 0..300 {
                if let Some(cl) = t.claim() {
                    cells
                        .lock()
                        .unwrap()
                        .push((cl.pos.clone(), cl.end.clone()));
                }
                let snap = t.snapshot();
                let mut expect = 0u64;
                for (i, s) in snap.iter().enumerate() {
                    if s.pos < s.start {
                        violations.push(format!(
                            "round {round} row {i}: pos {} < start {} (end {})",
                            s.pos, s.start, s.end
                        ));
                    }
                    if s.start != expect {
                        violations.push(format!(
                            "round {round} TILING row {i}: start {} != expect {} (end {} pos {})",
                            s.start, expect, s.end, s.pos
                        ));
                    }
                    if s.end < s.start {
                        violations.push(format!(
                            "round {round} INVERTED row {i}: start {} end {} pos {}",
                            s.start, s.end, s.pos
                        ));
                    }
                    expect = s.end.saturating_add(1);
                }
                if !violations.is_empty() {
                    break;
                }
                if t.starts.len() >= MAX_ROWS {
                    break;
                }
            }
            stopf.store(true, Ordering::Relaxed);
            hammer.join().unwrap();
            assert!(violations.is_empty(), "{}", violations.join("\n"));
        }
        SPLIT_FAULT.with(|f| f.set(false));
    }

    /// The split selection measures rows while their connections keep
    /// writing: by the time claim() computes the split point, the position
    /// can be anywhere, so the math must produce valid rows or no split.
    /// Regression for the CI overflow panic.
    #[test]
    fn segtable_split_with_advanced_position_stays_valid() {
        let total = 2u64 << 20;
        for (name, at_pos) in [
            ("fresh row", 0u64),
            ("halfway", total / 2),
            ("remainder at the floor", total - 2 * SPLIT_MIN),
            ("remainder below the floor", total - SPLIT_MIN),
            ("in-flight overshoot", total + 65536),
        ] {
            let segs = plan_segments(total, 1);
            let mut t = SegTable::new(&segs);
            let c = t.claim().expect("first claim");
            c.pos.store(at_pos, Ordering::Relaxed);
            let _ = t.claim();
            let snap = t.snapshot();
            let mut expect = 0u64;
            for s in &snap {
                assert!(
                    s.pos >= s.start,
                    "{name}: pos {} must not precede start {}",
                    s.pos,
                    s.start
                );
                assert!(
                    s.end >= s.start,
                    "{name}: inverted row start {} end {}",
                    s.start,
                    s.end
                );
                assert_eq!(s.start, expect, "{name}: rows must tile contiguously");
                expect = s.end + 1;
            }
            assert_eq!(expect, total, "{name}: rows must cover the file once");
        }
    }

    #[test]
    fn plan_segments_min_piece_and_tiling() {
        let tiles = |segs: &[Segment], total: u64| {
            let mut expect = 0;
            for s in segs {
                assert_eq!(s.start, expect);
                assert!(s.end >= s.start);
                assert_eq!(s.start % SEGMENT_UNIT, 0, "bounds stay unit-aligned");
                expect = s.end + 1;
            }
            assert_eq!(expect, total);
        };
        // A 1 MiB file is a handful of real pieces, not 15 slivers.
        let one = plan_segments(1 << 20, 16);
        assert_eq!(one.len(), 4);
        tiles(&one, 1 << 20);
        // Big files still fan out to the configured maximum...
        let big = plan_segments(200 << 20, 16);
        assert_eq!(big.len(), 16);
        tiles(&big, 200 << 20);
        // ...and never past the hard cap.
        assert_eq!(plan_segments(10 << 30, 255).len(), HARD_CAP_SEGS as usize);
        // Small files stay a single request.
        assert_eq!(plan_segments(100 * 1024, 16).len(), 1);
        assert_eq!(plan_segments(SEGMENT_UNIT, 16).len(), 1);
        assert_eq!(plan_segments(3 << 20, 1).len(), 1);
    }

    /// A sidecar belongs to the item's own address, so a signed redirect
    /// target re-minted on the next probe still finds it. None is written
    /// once the part file is gone.
    #[test]
    fn stream_checkpoint_replacement_keeps_the_last_complete_snapshot_readable() {
        let dir = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(
            61,
            "https://example.test/recording.mpd".into(),
            dir.path().into(),
            "Video".into(),
        );
        let snapshot = |source| {
            (0..2048)
                .map(|part| format!("#webm-source={source}/{part}"))
                .collect::<std::collections::HashSet<_>>()
        };
        let first = snapshot("first");
        let second = snapshot("second");
        save_sidecar_hls(&item, &first);
        let snapshots_written = AtomicBool::new(false);
        thread::scope(|scope| {
            scope.spawn(|| {
                for _ in 0..12 {
                    save_sidecar_hls(&item, &second);
                    save_sidecar_hls(&item, &first);
                }
                snapshots_written.store(true, Ordering::Release);
            });
            loop {
                let actual = load_sidecar_hls(&item).expect("complete recording checkpoint");
                assert!(actual == first || actual == second);
                if snapshots_written.load(Ordering::Acquire) {
                    break;
                }
                thread::yield_now();
            }
        });
        save_sidecar_hls(&item, &second);
        assert_eq!(load_sidecar_hls(&item), Some(second));
    }

    #[test]
    fn sidecar_keyed_by_item_address() {
        let dir = std::env::temp_dir().join(format!("wdm_sc_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut it = DownloadItem::new(
            5,
            "https://site.test/get/f.zip".into(),
            dir.clone(),
            "General".into(),
        );
        it.part_dir = Some(dir.clone());
        it.final_url = Some("https://cdn.test/f.zip?sig=old".into());
        it.total = Some(100);
        let segs = vec![Segment {
            start: 0,
            end: 99,
            pos: 40,
            phase: 0,
        }];
        save_sidecar_segments(&it, &segs);
        assert!(!it.sidecar_path().exists(), "no part file, no sidecar");
        std::fs::write(it.part_path(), vec![0u8; 100]).unwrap();
        save_sidecar_segments(&it, &segs);
        let back =
            load_sidecar(&it, "https://cdn.test/f.zip?sig=new", 100).expect("re-signed target");
        assert_eq!(back[0].pos, 40);
        assert!(
            load_sidecar(&it, "https://cdn.test/f.zip?sig=new", 101).is_none(),
            "size changed"
        );
        it.resume_address = Some(it.url.clone());
        it.url = "https://other.example/new-link.zip".into();
        assert_eq!(load_sidecar(&it, &it.url, 100).unwrap()[0].pos, 40);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_segmented_file_restarts_once_and_failed_checksums_preserve_the_destination() {
        let root = tempfile::tempdir().unwrap();
        let body = vec![71u8; 100_000];
        let size = body.len() as u64;
        let good = format!("md5:{:x}", md5::compute(&body));
        let (url, _) = range_server(body.clone(), false);
        for expected in [good.as_str(), "md5:00000000000000000000000000000000"] {
            let mut item =
                DownloadItem::new(9, url.clone(), root.path().to_owned(), "General".into());
            item.filename = "movie.bin".into();
            item.overwrite = true;
            item.total = Some(size);
            item.checksum = Some(expected.to_owned());
            let dest = item.save_path();
            std::fs::write(&dest, b"previous download").unwrap();
            std::fs::write(item.part_path(), vec![0; size as usize]).unwrap();
            save_sidecar_segments(
                &item,
                &[Segment {
                    start: 0,
                    end: size - 1,
                    pos: size,
                    phase: 0,
                }],
            );
            let result = run_item(item);
            if expected == good {
                assert_eq!(result.unwrap(), dest);
                assert_eq!(std::fs::read(&dest).unwrap(), body);
            } else {
                assert!(result.unwrap_err().contains("checksum mismatch"));
                assert_eq!(std::fs::read(&dest).unwrap(), b"previous download");
            }
        }
    }

    /// A sidecar left behind without its part file (deleted, quarantined,
    /// re-added) describes zeros: it must not mark rows done, or the file
    /// completes with holes.
    #[test]
    fn stale_sidecar_without_part_is_ignored() {
        let body: Vec<u8> = (0..(2u32 << 20))
            .map(|i| (i.wrapping_mul(3) ^ (i >> 4)) as u8)
            .collect();
        let n = body.len() as u64;
        let srv = speed_server(body.clone(), 0, Duration::ZERO, 0, false, 0, None);
        let dir = std::env::temp_dir().join(format!("wdm_stale_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let it = DownloadItem::new(9, srv.url.clone(), dir.clone(), "General".into());
        let sc = Sidecar {
            url: it.url.clone(),
            total: Some(n),
            segs: vec![
                Segment {
                    start: 0,
                    end: n / 2 - 1,
                    pos: n / 2,
                    phase: 0,
                },
                Segment {
                    start: n / 2,
                    end: n - 1,
                    pos: n / 2,
                    phase: 0,
                },
            ],
            hls_done: vec![],
        };
        std::fs::write(it.sidecar_path(), serde_json::to_string(&sc).unwrap()).unwrap();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(it, opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        assert_eq!(
            std::fs::read(&path).unwrap(),
            body,
            "every byte fetched, no zero half"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn weak_etag_and_cross_device() {
        assert!(!validators_differ(
            (Some("W/\"a1\""), None),
            (Some("\"a1\""), None),
            false
        ));
        assert!(validators_differ(
            (Some("\"a1\""), None),
            (Some("\"a2\""), None),
            false
        ));
        let xdev = std::io::Error::from_raw_os_error(if cfg!(windows) { 17 } else { 18 });
        assert!(is_cross_device(&xdev));
        assert!(!is_cross_device(&std::io::Error::from(
            std::io::ErrorKind::PermissionDenied
        )));
    }

    /// A free connection takes an unworked row
    /// first, then the back half of the row with the most bytes left; a
    /// released row is taken again; tails below two SPLIT_MINs stay whole.
    #[test]
    fn seg_table_claims_unworked_then_halves_the_biggest() {
        let mb = 1u64 << 20;
        let segs = plan_segments(16 * mb, 2);
        assert_eq!(segs.len(), 2);
        let mut t = SegTable::new(&segs);
        let half = segs[1].start; // ~8 MiB, unit-aligned
        let a = t.claim().unwrap();
        let b = t.claim().unwrap();
        assert!(!a.split && !b.split);
        assert_eq!(
            (a.pos.load(Ordering::Relaxed), b.pos.load(Ordering::Relaxed)),
            (0, half)
        );
        // Row 1 has moved 2 MiB: the next connection halves row 2 (it has the
        // most left).
        a.pos.store(2 * mb, Ordering::Relaxed);
        let c = t.claim().unwrap();
        assert!(c.split);
        let at = half + (16 * mb - half) / 2;
        assert_eq!(c.pos.load(Ordering::Relaxed), at);
        assert_eq!(
            b.end.load(Ordering::Relaxed),
            at - 1,
            "parent shrinks to the split"
        );
        assert_eq!(c.end.load(Ordering::Relaxed), 16 * mb - 1);
        // Rows still tile the file, in order.
        let snap = t.snapshot();
        let mut expect = 0;
        for s in &snap {
            assert_eq!(s.start, expect);
            expect = s.end + 1;
        }
        assert_eq!(expect, 16 * mb);
        // A released row is the next connection's, whole.
        t.release(&c.pos);
        let d = t.claim().unwrap();
        assert!(!d.split);
        assert!(Arc::ptr_eq(&d.pos, &c.pos));
        // A tail under two SPLIT_MINs isn't worth a new connection.
        let mut t2 = SegTable::new(&[Segment {
            start: 0,
            end: 3 * SPLIT_MIN,
            pos: 2 * SPLIT_MIN,
            phase: 0,
        }]);
        let only = t2.claim().unwrap();
        assert!(!only.split);
        assert!(
            t2.claim().is_none(),
            "a tail under two SPLIT_MINs stays whole"
        );
        t2.release_all();
        assert!(t2.claim().is_some(), "no live connection owns anything");
    }

    /// Splitting a tail costs a new connection's setup: on a fast local link
    /// anything above two SPLIT_MINs is worth it, on a slow far one only a
    /// tail that outlasts the setup.
    #[test]
    fn split_floor_follows_link_cost() {
        assert_eq!(split_floor(0.0, Duration::ZERO), 2 * SPLIT_MIN);
        assert_eq!(split_floor(50e6, Duration::from_millis(1)), 2 * SPLIT_MIN);
        // 1 MB/s per connection, 1 s to first byte: 2 MB.
        assert_eq!(split_floor(1e6, Duration::from_secs(1)), 2_000_000);
        let mut t = SegTable::new(&plan_segments(16 << 20, 1));
        let _only = t.claim().unwrap();
        t.min_split = 32 << 20;
        assert!(
            t.claim().is_none(),
            "16 MiB left isn't worth a 32 MiB floor"
        );
        t.min_split = split_floor(1e6, Duration::from_secs(1));
        assert!(t.claim().unwrap().split);
    }

    /// A configurable HTTP/1.1 range server for the speed tests.
    /// `limit` > 0: GETs beyond that many in flight get 429 at once, while
    /// accepted ones answer after `accept_delay` (the refusals beat the
    /// data, as on Hetzner's servers) and send at `rate` bytes/s.
    /// `head_closes`: a HEAD gets the connection closed without an answer.
    /// Logs every request line and Range header.
    struct SpeedServer {
        url: String,
        log: Arc<Mutex<Vec<(String, Option<String>, u16)>>>,
        peak: Arc<AtomicUsize>,
        truncate_bodies: Arc<AtomicBool>,
    }

    fn speed_server(
        body: Vec<u8>,
        limit: usize,
        accept_delay: Duration,
        rate: u64,
        head_closes: bool,
        refuse_first: usize,
        stall_at: Option<u64>,
    ) -> SpeedServer {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/f/data.bin",
            l.local_addr().unwrap().port()
        );
        let body = Arc::new(body);
        let log: Arc<Mutex<Vec<(String, Option<String>, u16)>>> = Arc::new(Mutex::new(Vec::new()));
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let (log2, peak2) = (log.clone(), peak.clone());
        let seen = Arc::new(AtomicUsize::new(0));
        let stalled = Arc::new(AtomicBool::new(false));
        let truncate_bodies = Arc::new(AtomicBool::new(false));
        let truncate = truncate_bodies.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (body, log, active, peak) =
                    (body.clone(), log2.clone(), active.clone(), peak2.clone());
                let seen = seen.clone();
                let stalled = stalled.clone();
                let truncate = truncate.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    let mut range = None;
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: ") {
                            range = Some(v.trim().to_string());
                        }
                    }
                    let n = body.len() as u64;
                    let mut w = s;
                    let method = first.split_whitespace().next().unwrap_or("").to_string();
                    if seen.fetch_add(1, Ordering::SeqCst) < refuse_first {
                        log.lock().unwrap().push((method, range, 503));
                        let _ = write!(
                            w,
                            "HTTP/1.1 503 Service Unavailable
Retry-After: 1
Content-Length: 4
Connection: close

busy"
                        );
                        return;
                    }
                    if method == "HEAD" {
                        log.lock().unwrap().push((method, None, 0));
                        if !head_closes {
                            let _ = write!(w, "HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n");
                        }
                        return;
                    }
                    let (a, b) = match range.as_deref().and_then(|v| v.strip_prefix("bytes=")) {
                        Some(v) => {
                            let (a, b) = v.split_once('-').unwrap_or((v, ""));
                            let a: u64 = a.parse().unwrap_or(0);
                            let b: u64 = b.parse().unwrap_or(n.saturating_sub(1));
                            (a, b.min(n.saturating_sub(1)))
                        }
                        None => (0, n.saturating_sub(1)),
                    };
                    if range.is_some() && a >= n {
                        log.lock().unwrap().push((method, range, 416));
                        let _ = write!(w, "HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{n}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    if limit > 0 && now > limit {
                        active.fetch_sub(1, Ordering::SeqCst);
                        log.lock().unwrap().push((method, range, 429));
                        let _ = write!(w, "HTTP/1.1 429 Too Many Requests\r\nContent-Length: 4\r\nConnection: close\r\n\r\nbusy");
                        return;
                    }
                    peak.fetch_max(now, Ordering::SeqCst);
                    log.lock().unwrap().push((
                        method,
                        range.clone(),
                        if range.is_some() { 206 } else { 200 },
                    ));
                    thread::sleep(accept_delay);
                    let head = if range.is_some() {
                        format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {a}-{b}/{n}\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n", b + 1 - a)
                    } else {
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {n}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n")
                    };
                    if w.write_all(head.as_bytes()).is_ok() {
                        let t0 = Instant::now();
                        let mut sent = 0u64;
                        for ch in body[a as usize..=b as usize].chunks(16 * 1024) {
                            // One stall per server: this body stops dead at
                            // `stall_at` and holds the connection open.
                            if let Some(at) = stall_at {
                                if a + sent >= at
                                    && a + sent < at + 16 * 1024
                                    && !stalled.swap(true, Ordering::SeqCst)
                                {
                                    thread::sleep(Duration::from_secs(40));
                                    break;
                                }
                            }
                            if sent >= 16 * 1024 && truncate.load(Ordering::Relaxed) {
                                break;
                            }
                            if w.write_all(ch).is_err() {
                                break;
                            }
                            sent += ch.len() as u64;
                            if rate > 0 {
                                let ahead = Duration::from_secs_f64(sent as f64 / rate as f64);
                                if let Some(d) = ahead.checked_sub(t0.elapsed()) {
                                    thread::sleep(d);
                                }
                            }
                        }
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        SpeedServer {
            url,
            log,
            peak,
            truncate_bodies,
        }
    }

    #[test]
    fn startup_workers_use_the_waker_installed_after_launch() {
        let (tx, rx) = mpsc::channel();
        let mut engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let startup_worker = engine.clone();
        let (send, woke) = mpsc::channel();
        engine.set_event_waker(Arc::new(move || send.send(()).unwrap()));
        startup_worker.ev(EngineEvent::State {
            id: 1,
            state: DLState::Stopped,
            status: "Stopped".into(),
        });
        assert!(woke.try_recv().is_ok() && rx.try_recv().is_ok());
    }

    #[test]
    fn a_canceled_attempt_cannot_report_a_stale_failure_or_prompt() {
        let (tx, rx) = mpsc::channel();
        let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let task = Arc::new(TaskCtl {
            cancel: AtomicBool::new(false),
            pause: AtomicBool::new(false),
            downloaded: AtomicU64::new(0),
            item_lim: Limiter::new(0, false),
        });
        engine.tasks.lock().unwrap().insert(1, task.clone());
        engine.stop(1);

        engine.finish_auth(
            1,
            &task,
            AuthReq {
                host: "127.0.0.1".into(),
                realm: "Old request".into(),
                proxy: false,
            },
        );
        engine.finish_restart(1, &task, true);
        engine.finish_err(1, &task, "Old failure".into());

        assert!(!engine.active(1));
        assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
    }

    #[test]
    fn stop_cancels_a_registered_restart_before_any_network_request() {
        for stop_all in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let (base, requests) = static_server_log(vec![(
                "/file.bin",
                "application/octet-stream",
                b"test file".to_vec(),
            )]);
            let item = DownloadItem::new(
                1,
                format!("{base}/file.bin"),
                dir.path().into(),
                "General".into(),
            );
            let (tx, rx) = mpsc::channel();
            let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
            let outgoing = Engine::register_task(
                &mut engine.tasks.lock().unwrap(),
                item.clone(),
                opts_with(false),
            );
            engine.stop(1);
            engine.start(item, opts_with(false));
            let replacement = engine
                .replace_finished_registration(1, &outgoing.ctl)
                .unwrap()
                .expect("the resume request is registered");
            assert!(engine.replace_finished_registration(1, &outgoing.ctl).is_err());

            if stop_all {
                engine.stop_all();
            } else {
                engine.stop(1);
            }
            assert!(replacement.ctl.cancel.load(Ordering::Relaxed));
            engine.spawn_task(replacement).join().unwrap();

            assert!(requests.lock().unwrap().is_empty());
            assert!(matches!(rx.try_recv(), Err(mpsc::TryRecvError::Empty)));
            assert!(!engine.active(1));
        }
    }

    #[test]
    fn truncated_ranges_checkpoint_then_resume_only_missing_bytes() {
        let body: Vec<_> = (0..1048576u32).map(|i| (i ^ (i >> 13)) as u8).collect();
        let srv = speed_server(body.clone(), 0, Duration::ZERO, 0, false, 0, None);
        srv.truncate_bodies.store(true, Ordering::Relaxed);
        let dir = tempfile::tempdir().unwrap();
        let scratch = tempfile::tempdir().unwrap();
        let mut item = DownloadItem::new(1, srv.url.clone(), dir.path().into(), "General".into());
        item.part_dir = Some(scratch.path().into());
        let mut opts = opts_with(false);
        opts.max_conn = 1;
        opts.retries = 0;

        let first_run = run_until_parked_with(item.clone(), opts.clone());
        assert!(first_run.iter().any(|ev| matches!(
            ev,
            EngineEvent::State {
                state: DLState::Error,
                ..
            }
        )));
        let saved = saved_http_segments(&item, &item.url, body.len() as u64).unwrap();
        let prefix = saved[0].pos;
        assert!(prefix > 0 && prefix < body.len() as u64);
        let shown = first_run.iter().rev().find_map(|ev| match ev {
            EngineEvent::Progress { downloaded, .. } => Some(*downloaded),
            _ => None,
        });
        assert_eq!(shown, Some(prefix));
        assert!(!item.save_path().exists());

        item.total = Some(body.len() as u64);
        item.downloaded = prefix;
        item.resumable = true;
        srv.log.lock().unwrap().clear();
        srv.truncate_bodies.store(false, Ordering::Relaxed);
        let second_run = run_until_parked_with(item.clone(), opts);
        assert!(second_run
            .iter()
            .any(|ev| matches!(ev, EngineEvent::Complete { .. })));
        assert_eq!(std::fs::read(item.save_path()).unwrap(), body);
        assert!(!item.part_path().exists() && !item.sidecar_path().exists());
        let log = srv.log.lock().unwrap();
        assert_eq!(log[0].1, Some(format!("bytes={prefix}-{prefix}")));
        assert!(
            log.iter().all(|(_, r, _)| r.as_deref().is_some_and(|r| r
                .strip_prefix("bytes=")
                .and_then(|v| v.split_once('-'))
                .and_then(|(a, _)| a.parse::<u64>().ok())
                .is_some_and(|a| a >= prefix))),
            "{log:?}"
        );
    }

    #[test]
    fn resized_checkpoint_prompts_before_replacing_partial_file() {
        let body = vec![42; 128 * 1024];
        let srv = speed_server(body.clone(), 0, Duration::ZERO, 0, false, 0, None);
        let dir = tempfile::tempdir().unwrap();
        let mut item = DownloadItem::new(1, srv.url, dir.path().into(), "General".into());
        let old_size = body.len() as u64 * 2;
        item.resumable = true;
        item.total = Some(old_size);
        item.downloaded = 8192;
        let partial = vec![7; old_size as usize];
        std::fs::write(item.part_path(), &partial).unwrap();
        save_sidecar_segments(
            &item,
            &[Segment {
                start: 0,
                end: old_size - 1,
                pos: item.downloaded,
                phase: seg_phase::IDLE,
            }],
        );
        let events = run_until_parked(item.clone());
        assert!(events
            .iter()
            .any(|e| matches!(e, EngineEvent::RestartNeeded { changed: true, .. })));
        assert_eq!(std::fs::read(item.part_path()).unwrap(), partial);
        assert!(item.sidecar_path().exists());
        assert!(!item.save_path().exists());
    }

    /// The first GET probes from byte 0 and its body is the first
    /// connection's data, with no HEAD (some servers never answer one) and
    /// nobody asking for byte 0 twice.
    #[test]
    fn probe_get_streams_the_first_connection() {
        let body: Vec<u8> = (0..(3u32 << 20)).map(|i| (i ^ (i >> 7)) as u8).collect();
        let srv = speed_server(body.clone(), 0, Duration::ZERO, 0, true, 0, None);
        let (got, _) = download_via_engine(srv.url.clone(), 4, "getprobe");
        assert_eq!(got, body);
        let log = srv.log.lock().unwrap().clone();
        assert!(log.iter().all(|(m, _, _)| m == "GET"), "no HEAD: {log:?}");
        let from0 = log
            .iter()
            .filter(|(_, r, _)| r.as_deref().is_some_and(|r| r.starts_with("bytes=0-")))
            .count();
        assert_eq!(from0, 1, "byte 0 asked once: {log:?}");
        // A fast loopback server can finish one range before accepting the
        // next; the requests show whether other segments ran.
        assert!(
            log.iter()
                .filter(|(_, range, status)| *status == 206 && range.is_some())
                .count()
                > 1,
            "expected a second ranged GET: {log:?}"
        );
    }

    /// An empty file satisfies no range: the probe's 416 falls back to HEAD
    /// and the download completes as an empty file.
    #[test]
    fn empty_file_probe_falls_back_to_head() {
        let srv = speed_server(Vec::new(), 0, Duration::ZERO, 0, false, 0, None);
        let (got, _) = download_via_engine(srv.url.clone(), 4, "empty");
        assert!(got.is_empty());
        let log = srv.log.lock().unwrap().clone();
        assert!(log.iter().any(|(m, _, _)| m == "HEAD"), "{log:?}");
    }

    /// A busy server (503 to the first requests) is asked again, not
    /// reported as "Cannot connect".
    #[test]
    fn busy_server_probe_is_retried() {
        let body: Vec<u8> = (0..(1u32 << 20)).map(|i| (i ^ (i >> 3)) as u8).collect();
        let srv = speed_server(body.clone(), 0, Duration::ZERO, 0, false, 3, None);
        let (got, _) = download_via_engine(srv.url.clone(), 4, "busy503");
        assert_eq!(got, body);
        let refused = srv
            .log
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, _, c)| *c == 503)
            .count();
        assert_eq!(refused, 3);
    }

    /// A connection that stalls mid-range (a dead flow: open, silent) is
    /// taken over once nothing else is left, so the download doesn't wait
    /// out the 30 s read timeout.
    #[test]
    fn stalled_connection_is_taken_over() {
        let body: Vec<u8> = (0..(4u32 << 20))
            .map(|i| (i.wrapping_mul(11) ^ (i >> 6)) as u8)
            .collect();
        // 2 MiB/s per connection; the stall hits inside the second piece.
        let srv = speed_server(
            body.clone(),
            0,
            Duration::ZERO,
            2 << 20,
            false,
            0,
            Some(1_600_000),
        );
        let (got, took) = download_via_engine(srv.url.clone(), 4, "stall");
        assert_eq!(got, body);
        assert!(
            took < Duration::from_secs(15),
            "waited for the stall: {took:?}"
        );
    }

    /// Stop while one connection sits in a silent read answers in moments
    /// (it used to join that worker until its 30 s read timeout).
    #[test]
    fn stop_does_not_wait_for_a_stalled_read() {
        let body: Vec<u8> = (0..(4u32 << 20))
            .map(|i| (i.wrapping_mul(13) ^ (i >> 7)) as u8)
            .collect();
        let srv = speed_server(body, 0, Duration::ZERO, 2 << 20, false, 0, Some(1_600_000));
        let dir = std::env::temp_dir().join(format!("wdm_stopstall_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(57, srv.url.clone(), dir.clone(), "General".into());
        item.filename = "stall.bin".into();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Progress { downloaded, .. } if downloaded > 3_000_000 => break,
                EngineEvent::Complete { .. } => panic!("finished before the stall"),
                _ => {}
            }
        }
        let asked = Instant::now();
        eng.stop(57);
        // The engine reports nothing on Stop: the task simply ends.
        while eng.active(57) && asked.elapsed() < Duration::from_secs(40) {
            thread::sleep(Duration::from_millis(50));
        }
        assert!(
            !rx.try_iter()
                .any(|e| matches!(e, EngineEvent::Complete { .. })),
            "completed instead of stopping"
        );
        assert!(
            asked.elapsed() < Duration::from_secs(8),
            "Stop took {:?}",
            asked.elapsed()
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A server that serves two connections per client and refuses the rest
    /// with 429, refusals arriving before the accepted connections' dataers). Both connections
    /// must stay busy to the end: the old engine capped itself at the
    /// connections already receiving when the first 429 landed (none
    /// or one) and crawled on a single connection.
    #[test]
    fn server_limit_learned_from_served_connections() {
        let body: Vec<u8> = (0..(8u32 << 20))
            .map(|i| (i.wrapping_mul(5) ^ (i >> 9)) as u8)
            .collect();
        // 2 MiB/s per connection: one connection needs 4 s of data plus
        // a 250 ms answer delay per range; two finish in about 3 s.
        let srv = speed_server(
            body.clone(),
            2,
            Duration::from_millis(250),
            2 << 20,
            false,
            0,
            None,
        );
        let (got, took) = download_via_engine(srv.url.clone(), 8, "lim429");
        assert_eq!(got, body);
        assert_eq!(srv.peak.load(Ordering::SeqCst), 2);
        assert!(
            took < Duration::from_millis(3900),
            "two connections should share the file, took {took:?}"
        );
    }

    #[test]
    fn ramp_target_waves() {
        assert_eq!(ramp_target(Duration::ZERO, 16), 4);
        assert_eq!(ramp_target(Duration::from_millis(1999), 16), 4);
        assert_eq!(ramp_target(Duration::from_secs(2), 16), 8);
        assert_eq!(ramp_target(Duration::from_secs(4), 16), 16);
        assert_eq!(ramp_target(Duration::from_secs(600), 16), 16);
        assert_eq!(ramp_target(Duration::ZERO, 2), 2);
        assert_eq!(ramp_target(Duration::from_secs(60), 1), 1);
        assert_eq!(ramp_target(Duration::from_secs(60), 32), 32);
    }

    /// Minimal HTTP/1.1 file server with byte ranges (Connection: close
    /// per request). Returns its URL and the peak number of GET bodies
    /// served at once.
    fn range_server(body: Vec<u8>, cookie_gate: bool) -> (String, Arc<AtomicUsize>) {
        let server = range_server_limited(body, cookie_gate, 0, false);
        (server.url, server.peak)
    }

    struct RangeServer {
        url: String,
        peak: Arc<AtomicUsize>,
        refused: Arc<AtomicUsize>,
        cookie_ranges: Arc<AtomicUsize>,
    }

    /// `conn_limit` > 0: GETs beyond that many in flight get 503 (the
    /// returned counter tallies them), like a host capping connections
    /// per client.
    fn range_server_limited(
        body: Vec<u8>,
        cookie_gate: bool,
        conn_limit: usize,
        digest_gate: bool,
    ) -> RangeServer {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/files/data.bin",
            l.local_addr().unwrap().port()
        );
        let body = Arc::new(body);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let peak2 = peak.clone();
        let refused = Arc::new(AtomicUsize::new(0));
        let refused2 = refused.clone();
        let cookie_ranges = Arc::new(AtomicUsize::new(0));
        let cookie_ranges2 = cookie_ranges.clone();
        // Cookie gate: the first response sets a session cookie and every
        // later request without it is refused (403), like a site that
        // ties the file to the session that asked for it.
        let issued = Arc::new(AtomicBool::new(false));
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (body, active, peak) = (body.clone(), active.clone(), peak2.clone());
                let issued = issued.clone();
                let refused = refused2.clone();
                let cookie_ranges = cookie_ranges2.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    let mut range = None;
                    let mut has_cookie = false;
                    let mut authz = String::new();
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                        let lower = h.to_ascii_lowercase();
                        if lower.starts_with("authorization:") {
                            authz = h["authorization:".len()..].trim().to_string();
                        }
                        if lower.starts_with("cookie:") && lower.contains("sid=s3ss10n") {
                            has_cookie = true;
                        }
                        if let Some(v) = lower.strip_prefix("range: bytes=") {
                            let v = v.trim();
                            let (a, b) = v.split_once('-').unwrap_or((v, ""));
                            let a: u64 = a.parse().unwrap_or(0);
                            let b: u64 = b.parse().unwrap_or(body.len() as u64 - 1);
                            range = Some((a, b.min(body.len() as u64 - 1)));
                        }
                    }
                    let head = first.starts_with("HEAD");
                    let n = body.len() as u64;
                    if digest_gate && !digest_ok(&first, &authz) {
                        let mut w = s;
                        let _ = w.write_all(
                            b"HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: Basic realm=\"x\", Digest realm=\"dl\", qop=\"auth\", nonce=\"srv-n0nce\", opaque=\"op\", algorithm=MD5\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        return;
                    }
                    let mut set_cookie = "";
                    if cookie_gate {
                        if !issued.swap(true, Ordering::SeqCst) {
                            set_cookie = "Set-Cookie: sid=s3ss10n; Path=/; HttpOnly\r\n";
                        } else if !has_cookie {
                            let mut w = s;
                            let _ = w.write_all(
                                b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                            return;
                        }
                    }
                    let (code, a, b) = match range {
                        Some((a, b)) => ("206 Partial Content", a, b),
                        None => ("200 OK", 0, n - 1),
                    };
                    let mut w = s;
                    let mut hdr = format!(
                        "HTTP/1.1 {}\r\nContent-Type: application/octet-stream\r\nAccept-Ranges: bytes\r\nETag: \"t1\"\r\nContent-Length: {}\r\nConnection: close\r\n",
                        code,
                        b - a + 1
                    );
                    if range.is_some() {
                        hdr.push_str(&format!("Content-Range: bytes {}-{}/{}\r\n", a, b, n));
                    }
                    hdr.push_str(set_cookie);
                    hdr.push_str("\r\n");
                    // Take the slot first, then check — a separate load
                    // and increment let two simultaneous GETs both in.
                    let now = if head {
                        0
                    } else {
                        active.fetch_add(1, Ordering::SeqCst) + 1
                    };
                    if !head && conn_limit > 0 && now > conn_limit {
                        active.fetch_sub(1, Ordering::SeqCst);
                        refused.fetch_add(1, Ordering::SeqCst);
                        let _ = w.write_all(
                            b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        return;
                    }
                    let _ = w.write_all(hdr.as_bytes());
                    if !head {
                        if has_cookie && range.is_some_and(|(a, b)| a > 0 && b + 1 < n) {
                            cookie_ranges.fetch_add(1, Ordering::SeqCst);
                        }
                        peak.fetch_max(now, Ordering::SeqCst);
                        let _ = w.write_all(&body[a as usize..=b as usize]);
                        // Hold the slot a beat so overlapping GETs are visible.
                        thread::sleep(Duration::from_millis(30));
                        active.fetch_sub(1, Ordering::SeqCst);
                    }
                });
            }
        });
        RangeServer {
            url,
            peak,
            refused,
            cookie_ranges,
        }
    }

    /// Minimal static HTTP server: path → (content-type, body).
    pub(super) fn static_server(files: Vec<(&'static str, &'static str, Vec<u8>)>) -> String {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let files = Arc::new(files);
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let files = files.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                    }
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let head = first.starts_with("HEAD");
                    let mut w = s;
                    match files.iter().find(|(p, _, _)| *p == path) {
                        Some((_, ct, body)) => {
                            let _ = w.write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                )
                                .as_bytes(),
                            );
                            if !head {
                                let _ = w.write_all(body);
                            }
                        }
                        None => {
                            let _ = w.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                });
            }
        });
        base
    }

    /// fMP4 HLS: the `#EXT-X-MAP` init section is fetched first, so the
    /// joined file starts with its `ftyp` instead of a bare `moof`.
    #[test]
    fn hls_fmp4_download_starts_with_init_section() {
        let init: Vec<u8> = [&[0, 0, 0, 16][..], b"ftypisom", &[0, 0, 2, 0]].concat();
        let s1 = b"\x00\x00\x00\x10moof-segment-one".to_vec();
        let s2 = b"\x00\x00\x00\x10moof-segment-two".to_vec();
        let pl = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2,\ns1.m4s\n#EXTINF:2,\ns2.m4s\n#EXT-X-ENDLIST\n";
        let base = static_server(vec![
            (
                "/h/pl.m3u8",
                "application/vnd.apple.mpegurl",
                pl.as_bytes().to_vec(),
            ),
            ("/h/init.mp4", "video/mp4", init.clone()),
            ("/h/s1.m4s", "video/iso.segment", s1.clone()),
            ("/h/s2.m4s", "video/iso.segment", s2.clone()),
        ]);
        let (got, _) = download_via_engine(format!("{base}/h/pl.m3u8"), 4, "hlsmap");
        // isom can't repack these stub fragments, so the joined stream
        // is kept as downloaded: init, then the segments in order.
        assert_eq!(got, [init, s1, s2].concat());
    }

    /// MED-5: an HLS download added with the page's title keeps it — the
    /// playlist's basename ("master") is no server file name, so the
    /// Info event must not offer "master.mp4" (rename / name prompt).
    #[test]
    fn hls_info_keeps_the_items_own_name() {
        let pl = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2,\ns1.ts\n#EXT-X-ENDLIST\n";
        let base = static_server(vec![
            (
                "/h/master.m3u8",
                "application/vnd.apple.mpegurl",
                pl.as_bytes().to_vec(),
            ),
            ("/h/s1.ts", "video/mp2t", vec![0x47; 188]),
        ]);
        let dir = std::env::temp_dir().join(format!("wdm_hlsname_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            43,
            format!("{base}/h/master.m3u8"),
            dir.clone(),
            "General".into(),
        );
        item.filename = "My Clip.mp4".into();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let name = loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Info { filename, .. } => break filename,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed before Info: {status}"),
                _ => {}
            }
        };
        assert_eq!(name, "My Clip.mp4");
        eng.stop(43);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn windowed_media_retries_interrupted_range_without_duplication() {
        use std::io::{BufRead, BufReader, Write};

        for ignore_range in [false, true] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/video", listener.local_addr().unwrap());
            let server = thread::spawn(move || {
                for (offset, body) in [(0, "abcd"), (4, "efghijk")] {
                    let (mut stream, _) = listener.accept().unwrap();
                    let mut request = BufReader::new(stream.try_clone().unwrap());
                    let mut headers = String::new();
                    loop {
                        let mut line = String::new();
                        if request.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                            break;
                        }
                        headers.push_str(&line);
                    }
                    assert!(headers
                        .to_ascii_lowercase()
                        .contains(&format!("range: bytes={offset}-")));
                    if ignore_range {
                        let body = if offset == 0 { body } else { "abcdefghijk" };
                        write!(stream, "HTTP/1.1 200 OK\r\nContent-Length: 11\r\nConnection: close\r\n\r\n{body}").unwrap();
                    } else {
                        write!(stream, "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {offset}-10/11\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", 11 - offset).unwrap();
                    }
                }
            });

            let temp = tempfile::tempdir().unwrap();
            let item = DownloadItem::new(78, url, temp.path().into(), "General".into());
            let path = temp.path().join("video.wdmpv");
            let (tx, _rx) = mpsc::channel();
            let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
            let ctl = Arc::new(TaskCtl {
                cancel: AtomicBool::new(false),
                pause: AtomicBool::new(false),
                downloaded: AtomicU64::new(0),
                item_lim: Limiter::new(0, false),
            });
            let mut opts = opts_with(false);
            opts.retries = 1;
            match engine.fetch_windowed(&item.url, &item, &path, &ctl, &opts) {
                Ok(()) => {}
                Err(RunErr::Msg(error)) => panic!("media fixture failed: {error}"),
                Err(_) => panic!("media fixture stopped unexpectedly"),
            }
            server.join().unwrap();
            assert_eq!(std::fs::read(&path).unwrap(), b"abcdefghijk");
            assert_eq!(ctl.downloaded.load(Ordering::Relaxed), 11);
        }
    }

    /// Range-capable two-file server for the A/V pair tests; records
    /// every request's path and Range header.
    fn pair_server(v: Vec<u8>, a: Vec<u8>) -> (String, Arc<Mutex<Vec<String>>>) {
        pair_server_shape(v, a, false)
    }

    fn pair_server_shape(
        v: Vec<u8>,
        a: Vec<u8>,
        closed_only: bool,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let log = Arc::new(Mutex::new(Vec::new()));
        let log2 = log.clone();
        let (v, a) = (Arc::new(v), Arc::new(a));
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (v, a, log) = (v.clone(), a.clone(), log2.clone());
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    let mut range = String::new();
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                        if let Some(v) = h.to_ascii_lowercase().strip_prefix("range: bytes=") {
                            range = v.trim().to_string();
                        }
                    }
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                    log.lock().unwrap().push(format!(
                        "{} {}",
                        path.split('?').next().unwrap(),
                        range
                    ));
                    let body = if path.starts_with("/v") { v } else { a };
                    let n = body.len() as u64;
                    let mut w = s;
                    let closed_range = range
                        .split_once('-')
                        .is_some_and(|(_, end)| !end.trim().is_empty());
                    if closed_only && !closed_range {
                        let _ = w.write_all(
                            b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                        );
                        return;
                    }
                    let (a0, b0) = match range.split_once('-') {
                        Some((x, y)) => (
                            x.parse::<u64>().unwrap_or(0),
                            y.parse::<u64>()
                                .unwrap_or(n.saturating_sub(1))
                                .min(n.saturating_sub(1)),
                        ),
                        None => (0, n - 1),
                    };
                    if !range.is_empty() && a0 >= n {
                        let _ = w.write_all(
                            format!("HTTP/1.1 416 Range Not Satisfiable\r\nContent-Range: bytes */{n}\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").as_bytes(),
                        );
                        return;
                    }
                    let code = if range.is_empty() {
                        "200 OK"
                    } else {
                        "206 Partial Content"
                    };
                    let mut hdr = format!(
                        "HTTP/1.1 {code}\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n",
                        b0 - a0 + 1
                    );
                    if !range.is_empty() {
                        hdr.push_str(&format!("Content-Range: bytes {a0}-{b0}/{n}\r\n"));
                    }
                    hdr.push_str("\r\n");
                    let _ = w.write_all(hdr.as_bytes());
                    let _ = w.write_all(&body[a0 as usize..=b0 as usize]);
                });
            }
        });
        (base, log)
    }

    /// A paused or stopped video+audio download keeps both lanes; the
    /// next run continues each from its own end (a finished lane is
    /// asked past its end and left alone), reports the combined `clen`
    /// total, and the item is resumable.
    #[test]
    fn av_pair_resumes_each_lane_from_its_scratch_file() {
        let v: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
        let a: Vec<u8> = (0..90_000u32).map(|i| (i % 241) as u8).collect();
        let (base, log) = pair_server(v.clone(), a.clone());
        let dir = std::env::temp_dir().join(format!("wdm_avpair_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            41,
            format!("{base}/v.mp4?clen={}", v.len()),
            dir.clone(),
            "General".into(),
        );
        item.filename = "clip.mp4".into();
        item.audio_url = Some(format!("{base}/a.m4a?clen={}", a.len()));
        // An earlier run got half the video and all of the audio.
        let pv = item.part_path().with_extension("wdmpv");
        let pa = item.part_path().with_extension("wdmpa");
        std::fs::write(&pv, &v[..150_000]).unwrap();
        std::fs::write(&pa, &a).unwrap();

        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let mut info = None;
        loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Info {
                    total, resumable, ..
                } => info = Some((total, resumable)),
                // The stub bytes aren't real MP4, so the merge fails and
                // the lanes stay on disk for inspection.
                EngineEvent::State {
                    state: DLState::Error,
                    ..
                } => break,
                EngineEvent::Complete { .. } => panic!("stub media can't merge"),
                _ => {}
            }
        }
        assert_eq!(info, Some((Some((v.len() + a.len()) as u64), true)));
        assert_eq!(
            std::fs::read(&pv).unwrap(),
            v,
            "video lane resumed, not restarted"
        );
        assert_eq!(
            std::fs::read(&pa).unwrap(),
            a,
            "finished audio lane untouched"
        );
        let log = log.lock().unwrap().clone();
        assert!(log.contains(&"/v.mp4 150000-".to_string()), "{log:?}");
        assert!(log.contains(&format!("/a.m4a {}-", a.len())), "{log:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn av_pair_retries_plain_get_refusals_as_closed_ranges() {
        let (video, audio) = crate::mpegts::tests::transport_pair();
        let sizes = (video.len(), audio.len());
        let (base, log) = pair_server_shape(video, audio, true);
        let dir = tempfile::tempdir().unwrap();
        let mut item = DownloadItem::new(
            43,
            format!("{base}/video"),
            dir.path().to_path_buf(),
            "Video".into(),
        );
        item.filename = "capture.mp4".into();
        item.audio_url = Some(format!("{base}/audio"));
        let final_path = dir.path().join("capture.ts");
        let (tx, rx) = mpsc::channel();
        let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        engine.start(item, opts_with(false));
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                EngineEvent::Complete { path, .. } => {
                    assert_eq!(path, final_path);
                    break;
                }
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("{status}"),
                _ => {}
            }
        }
        assert!(final_path.metadata().unwrap().len() as usize > sizes.0 + sizes.1);
        let log = log.lock().unwrap();
        assert!(log.contains(&"/video ".to_string()), "plain video probe missing: {log:?}");
        assert!(log.contains(&"/audio ".to_string()), "plain audio probe missing: {log:?}");
        assert!(log.iter().any(|x| x.starts_with("/video 0-") && !x.ends_with('-')), "{log:?}");
        assert!(log.iter().any(|x| x.starts_with("/audio 0-") && !x.ends_with('-')), "{log:?}");
    }

    #[test]
    fn transport_pair_uses_media_bytes_and_keeps_each_source_until_delivery() {
        let (video, audio) = crate::mpegts::tests::transport_pair();
        let sizes = (video.len(), audio.len());
        let (base, log) = pair_server(video, audio);
        let dir = tempfile::tempdir().unwrap();
        let mut item = DownloadItem::new(
            42,
            format!("{base}/video"),
            dir.path().to_path_buf(),
            "Video".into(),
        );
        item.filename = "capture.mp4".into();
        item.audio_url = Some(format!("{base}/audio"));
        item.checksum = Some("md5:00000000000000000000000000000000".into());
        let pv = item.part_path().with_extension("wdmpv");
        let pa = item.part_path().with_extension("wdmpa");
        let final_path = dir.path().join("capture.ts");
        let (tx, rx) = mpsc::channel();
        let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());

        engine.start(item.clone(), opts_with(false));
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => {
                    assert!(status.contains("checksum mismatch"), "{status}");
                    break;
                }
                EngineEvent::Complete { .. } => panic!("invalid checksum accepted"),
                _ => {}
            }
        }
        assert!(!final_path.exists());
        assert_eq!(pv.metadata().unwrap().len(), sizes.0 as u64);
        assert_eq!(pa.metadata().unwrap().len(), sizes.1 as u64);

        item.checksum = None;
        engine.start(item, opts_with(false));
        loop {
            match rx.recv_timeout(Duration::from_secs(10)).unwrap() {
                EngineEvent::Complete { path, .. } => {
                    assert_eq!(path, final_path);
                    break;
                }
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("{status}"),
                _ => {}
            }
        }
        let inspected = dir.path().join("inspection.mp4");
        crate::mpegts::remux(&final_path, None, &inspected).unwrap();
        let tracks = crate::isom::parse(&inspected, 0).unwrap();
        let sample_counts: Vec<_> = tracks.iter().map(|track| track.samples.len()).collect();
        assert_eq!(sample_counts, [3, 6]);
        assert!(!pv.exists() && !pa.exists());
        let log = log.lock().unwrap();
        assert!(log.contains(&format!("/video {}-", sizes.0)), "{log:?}");
        assert!(log.contains(&format!("/audio {}-", sizes.1)), "{log:?}");
    }

    /// `static_server` that also records each requested path.
    fn static_server_log(
        files: Vec<(&'static str, &'static str, Vec<u8>)>,
    ) -> (String, Arc<Mutex<Vec<String>>>) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let files = Arc::new(files);
        let log = Arc::new(Mutex::new(Vec::new()));
        let log2 = log.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (files, log) = (files.clone(), log2.clone());
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                    }
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                    log.lock().unwrap().push(path.clone());
                    let mut w = s;
                    match files.iter().find(|(p, _, _)| *p == path) {
                        Some((_, ct, body)) => {
                            let _ = w.write_all(
                                format!(
                                    "HTTP/1.1 200 OK\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                    body.len()
                                )
                                .as_bytes(),
                            );
                            if !first.starts_with("HEAD") {
                                let _ = w.write_all(body);
                            }
                        }
                        None => {
                            let _ = w.write_all(
                                b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                            );
                        }
                    }
                });
            }
        });
        (base, log)
    }

    /// Run one item through the engine to Complete (Err = the status of an
    /// Error state).
    /// A server that ignores `Range` and always sends the whole body (200)
    /// with `etag`, like hosts that can't resume.
    fn no_range_server(body: Vec<u8>, etag: &'static str) -> String {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/f/data.bin",
            l.local_addr().unwrap().port()
        );
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let body = body.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut line = String::new();
                    while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                        line.clear();
                    }
                    let mut w = s;
                    let _ = w.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nETag: {etag}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .as_bytes(),
                    );
                    let _ = w.write_all(&body);
                });
            }
        });
        url
    }

    #[test]
    fn deflate_download_uses_decoded_bytes_and_validates_eof() {
        let plain = b"WDM compressed fixture\n".repeat(1200);
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(&plain).unwrap();
        let wire = z.finish().unwrap();
        let mut truncated = Vec::new();
        assert!(DeflateBody::new(&wire[..wire.len() - 2])
            .read_to_end(&mut truncated)
            .is_err());
        let url = no_range_server(
            wire,
            "\"v1\"\r\nAccept-Ranges: bytes\r\nContent-Encoding: deflate",
        );
        assert_eq!(download_via_engine(url, 8, "http_deflate").0, plain);
    }

    #[test]
    fn brotli_download_writes_decoded_bytes() {
        // Encoded independently with the reference Brotli implementation.
        let plain = [
            b"WDM compressed fixture".as_slice(),
            &(0..16).collect::<Vec<_>>(),
        ]
        .concat();
        let wire = [&[0x8b, 0x12, 0x80], plain.as_slice(), &[3]].concat();
        let url = no_range_server(
            wire,
            "\"v1\"\r\nAccept-Ranges: bytes\r\nContent-Encoding: br",
        );
        assert_eq!(download_via_engine(url, 8, "http_brotli").0, plain);
    }

    #[test]
    fn multipart_probe_and_download_save_only_representation_bytes() {
        use std::io::BufRead;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/file.bin", listener.local_addr().unwrap());
        let serving = thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            let mut input = std::io::BufReader::new(socket.try_clone().unwrap());
            let mut line = String::new();
            while input.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                line.clear();
            }
            let body = "--b\r\nContent-Range: bytes 0-2/6\r\n\r\nabc\r\n--b\r\nContent-Range: bytes 3-5/6\r\n\r\ndef\r\n--b--\r\n";
            write!(socket,"HTTP/1.1 206 Partial Content\r\nContent-Type: multipart/byteranges; boundary=b\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",body.len()).unwrap();
        });
        assert_eq!(download_via_engine(url, 8, "http_multipart").0, b"abcdef");
        serving.join().unwrap();
    }

    #[test]
    fn range_refusals_keep_the_probe_single_connection() {
        let url = no_range_server(vec![7; 1024], "\"v1\"\r\nAccept-Ranges: none");
        let item = item_with(&url, None, None);
        let info = probe(&item, &opts_with(false)).unwrap_or_else(|_| panic!("probe failed"));
        assert!(!info.resumable);
        assert!(info.pre.is_some());
        let url = no_range_server(
            vec![7; 1024],
            "\"v1\"\r\nAccept-Ranges: bytes\r\nServer: BestHop 2.4.4",
        );
        assert!(
            !probe(&item_with(&url, None, None), &opts_with(false))
                .ok()
                .unwrap()
                .resumable
        );
    }

    /// A forward proxy that serves `body` for any absolute-form GET and
    /// counts requests (origin-form requests are refused, so a request that
    /// skipped the proxy can't pass for one through it).
    fn serving_proxy(body: Vec<u8>) -> (u16, Arc<AtomicUsize>) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let hits = Arc::new(AtomicUsize::new(0));
        let hits2 = hits.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (body, hits) = (body.clone(), hits2.clone());
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    let mut line = String::new();
                    while r.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                        line.clear();
                    }
                    let mut w = s;
                    if !first.starts_with("GET http://") {
                        let _ = w.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    hits.fetch_add(1, Ordering::SeqCst);
                    let _ = w.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .as_bytes(),
                    );
                    let _ = w.write_all(&body);
                });
            }
        });
        (port, hits)
    }

    /// "Use automatic configuration script": the script picks the proxy and
    /// the download goes through it. The origin host doesn't even exist, so
    /// a direct attempt couldn't succeed.
    #[test]
    fn download_goes_through_the_proxy_a_script_picks() {
        let body: Vec<u8> = (0..6000u32).map(|i| (i % 233) as u8).collect();
        let (port, hits) = serving_proxy(body.clone());
        let dir = std::env::temp_dir().join(format!("wdm_pacdl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let pac = dir.join("proxy.pac");
        std::fs::write(
            &pac,
            format!(
                "function FindProxyForURL(url, host) {{ return dnsDomainIs(host, '.invalid') ? 'PROXY 127.0.0.1:{port}' : 'DIRECT'; }}"
            ),
        )
        .unwrap();
        let cfg = crate::model::ProxyCfg {
            mode: crate::model::ProxyMode::Script,
            pac_url: format!(
                "file:///{}",
                pac.to_string_lossy()
                    .replace('\\', "/")
                    .trim_start_matches('/')
            ),
            ..Default::default()
        };
        let mut opts = opts_with(false);
        opts.proxy = net::shared_proxy(&cfg);
        let mut item = DownloadItem::new(
            41,
            "http://files.wdm-pac-test.invalid/pkg/data.bin".into(),
            dir.clone(),
            "General".into(),
        );
        item.filename = "data.bin".into();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts);
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert!(hits.load(Ordering::SeqCst) >= 1, "went through the proxy");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// "Use proxy/socks from a browser's request if there are download
    /// errors...": the app's own route fails, the browser's proxy works;
    /// with the option off the error stands.
    #[test]
    fn browser_proxy_is_the_fallback_after_an_error() {
        let body: Vec<u8> = (0..4000u32).map(|i| (i % 211) as u8).collect();
        let (port, hits) = serving_proxy(body.clone());
        for allowed in [true, false] {
            let dir =
                std::env::temp_dir().join(format!("wdm_brproxy_{}_{allowed}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let cfg = crate::model::ProxyCfg {
                mode: crate::model::ProxyMode::None,
                browser_proxy: allowed,
                ..Default::default()
            };
            let mut opts = opts_with(false);
            opts.proxy = net::shared_proxy(&cfg);
            opts.retries = 0;
            let mut item = DownloadItem::new(
                42,
                "http://vpn-only.wdm-test.invalid/data.bin".into(),
                dir.clone(),
                "General".into(),
            );
            item.filename = "data.bin".into();
            item.browser_proxy = Some(format!("http://127.0.0.1:{port}"));
            let before = hits.load(Ordering::SeqCst);
            let (tx, rx) = mpsc::channel();
            let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
            eng.start(item, opts);
            let done = loop {
                match rx
                    .recv_timeout(Duration::from_secs(30))
                    .expect("engine stalled")
                {
                    EngineEvent::Complete { path, .. } => break Ok(path),
                    EngineEvent::State {
                        state: DLState::Error,
                        status,
                        ..
                    } => break Err(status),
                    _ => {}
                }
            };
            if allowed {
                assert_eq!(std::fs::read(done.expect("fell back")).unwrap(), body);
                assert!(hits.load(Ordering::SeqCst) > before);
            } else {
                assert!(done.is_err(), "no fallback when the option is off");
                assert_eq!(hits.load(Ordering::SeqCst), before);
            }
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A Windows-style server that only speaks NTLM: it challenges on a
    /// keep-alive connection, checks the NTLMv2 proof against `pass`, and
    /// only an answer on the challenged connection counts. Returns (url,
    /// accepted handshakes).
    fn ntlm_server(body: Vec<u8>, pass: &'static str) -> (String, Arc<AtomicUsize>) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/share/data.bin",
            l.local_addr().unwrap().port()
        );
        let ok = Arc::new(AtomicUsize::new(0));
        let ok2 = ok.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (body, ok) = (body.clone(), ok2.clone());
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut w = s;
                    let mut challenge: Option<[u8; 8]> = None;
                    loop {
                        let mut first = String::new();
                        if r.read_line(&mut first).unwrap_or(0) == 0 {
                            return;
                        }
                        let (mut authz, mut range) = (String::new(), None);
                        loop {
                            let mut h = String::new();
                            if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                                break;
                            }
                            let lower = h.to_ascii_lowercase();
                            if lower.starts_with("authorization:") {
                                authz = h["authorization:".len()..].trim().to_string();
                            }
                            if let Some(v) = lower.strip_prefix("range: bytes=") {
                                let (a, b) = v.trim().split_once('-').unwrap_or((v.trim(), ""));
                                let a: u64 = a.parse().unwrap_or(0);
                                let b: u64 = b.parse().unwrap_or(body.len() as u64 - 1);
                                range = Some((a, b.min(body.len() as u64 - 1)));
                            }
                        }
                        let tok = crate::ntlm::token(&[authz.as_str()], "NTLM");
                        let msg_type = tok.as_ref().filter(|t| t.len() >= 12).map(|t| t[8]);
                        let deny = |w: &mut std::net::TcpStream, extra: &str| {
                            let _ = w.write_all(
                                format!("HTTP/1.1 401 Unauthorized\r\nWWW-Authenticate: {extra}\r\nContent-Length: 0\r\n\r\n")
                                    .as_bytes(),
                            );
                        };
                        match msg_type {
                            Some(1) => {
                                let server = [0x5a, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77];
                                challenge = Some(server);
                                let mut t2 = b"NTLMSSP\0".to_vec();
                                t2.extend_from_slice(&2u32.to_le_bytes());
                                t2.extend_from_slice(&[0, 0, 0, 0, 48, 0, 0, 0]);
                                t2.extend_from_slice(&0x0088_0201u32.to_le_bytes());
                                t2.extend_from_slice(&server);
                                t2.extend_from_slice(&[0; 8]);
                                t2.extend_from_slice(&[4, 0, 4, 0, 48, 0, 0, 0]);
                                t2.extend_from_slice(&[0, 0, 0, 0]);
                                deny(&mut w, &format!("NTLM {}", base64_encode(&t2)));
                                continue;
                            }
                            Some(3) => {
                                let t3 = tok.unwrap();
                                let field = |i: usize| {
                                    let o = 12 + i * 8;
                                    let len = u16::from_le_bytes([t3[o], t3[o + 1]]) as usize;
                                    let off =
                                        u32::from_le_bytes(t3[o + 4..o + 8].try_into().unwrap())
                                            as usize;
                                    t3[off..off + len].to_vec()
                                };
                                let text = |b: Vec<u8>| {
                                    String::from_utf16_lossy(
                                        &b.chunks(2)
                                            .map(|c| u16::from_le_bytes([c[0], c[1]]))
                                            .collect::<Vec<_>>(),
                                    )
                                };
                                let (nt, domain, user) = (field(1), text(field(2)), text(field(3)));
                                let good = match challenge.take() {
                                    Some(server) if nt.len() > 16 => {
                                        let key = crate::ntlm::ntowf_v2(pass, &user, &domain);
                                        crate::ntlm::hmac_md5(&key, &[&server, &nt[16..]])[..]
                                            == nt[..16]
                                    }
                                    _ => false,
                                };
                                if !good || user != "bob" || domain != "CORP" {
                                    deny(&mut w, "NTLM");
                                    continue;
                                }
                                ok.fetch_add(1, Ordering::SeqCst);
                            }
                            _ => {
                                deny(&mut w, "NTLM");
                                continue;
                            }
                        }
                        let n = body.len() as u64;
                        let (code, a, b) = match range {
                            Some((a, b)) => ("206 Partial Content", a, b),
                            None => ("200 OK", 0, n - 1),
                        };
                        let mut hdr = format!(
                            "HTTP/1.1 {code}\r\nAccept-Ranges: bytes\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n",
                            b - a + 1
                        );
                        if range.is_some() {
                            hdr.push_str(&format!("Content-Range: bytes {a}-{b}/{n}\r\n"));
                        }
                        hdr.push_str("\r\n");
                        let _ = w.write_all(hdr.as_bytes());
                        if !first.starts_with("HEAD") {
                            let _ = w.write_all(&body[a as usize..=b as usize]);
                        }
                    }
                });
            }
        });
        (url, ok)
    }

    /// A Windows server that only offers NTLM: with the login on the item
    /// the segmented download authenticates every connection; without one
    /// the item parks for the credentials prompt instead of failing.
    #[test]
    fn ntlm_site_downloads_with_a_login_and_asks_without() {
        let body: Vec<u8> = (0..300_000u32).map(|i| (i % 199) as u8).collect();
        let (url, ok) = ntlm_server(body.clone(), "s3cret");
        let dir = std::env::temp_dir().join(format!("wdm_ntlm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(51, url.clone(), dir.clone(), "General".into());
        item.filename = "data.bin".into();
        item.login = Some(("CORP\\bob".into(), "s3cret".into()));
        let path = run_item(item).expect("downloads over NTLM");
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert!(
            ok.load(Ordering::SeqCst) >= 2,
            "several connections authenticated"
        );

        let mut nologin = DownloadItem::new(52, url, dir.clone(), "General".into());
        nologin.filename = "other.bin".into();
        let evs = run_until_parked(nologin);
        assert!(
            evs.iter().any(|e| matches!(
                e,
                EngineEvent::AuthNeeded {
                    id: 52,
                    proxy: false,
                    ..
                }
            )),
            "asks for a login"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Proxies that want NTLM or Digest: the first 407 teaches WDM the
    /// scheme and the download goes through the authenticating relay with
    /// the proxy login from Options, not a "not supported" error.
    #[test]
    fn downloads_through_ntlm_and_digest_proxies() {
        let body: Vec<u8> = (0..7000u32).map(|i| (i % 229) as u8).collect();
        for (scheme, user) in [("NTLM", "CORP\\bob"), ("Digest", "bob")] {
            let (port, ok) = crate::authrelay::tests::auth_proxy(scheme, body.clone());
            let dir =
                std::env::temp_dir().join(format!("wdm_relaydl_{}_{scheme}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let cfg = crate::model::ProxyCfg {
                mode: crate::model::ProxyMode::Manual,
                main: crate::model::Endpoint {
                    host: "127.0.0.1".into(),
                    port,
                    user: user.into(),
                    pass: "pw".into(),
                },
                ..Default::default()
            };
            let mut opts = opts_with(false);
            opts.proxy = net::shared_proxy(&cfg);
            let mut item = DownloadItem::new(
                61,
                "http://files.wdm-relay-test.invalid/data.bin".into(),
                dir.clone(),
                "General".into(),
            );
            item.filename = "data.bin".into();
            let (tx, rx) = mpsc::channel();
            let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
            eng.start(item, opts);
            let path = loop {
                match rx
                    .recv_timeout(Duration::from_secs(20))
                    .expect("engine stalled")
                {
                    EngineEvent::Complete { path, .. } => break path,
                    EngineEvent::State {
                        state: DLState::Error | DLState::Stopped,
                        status,
                        ..
                    } => panic!("{scheme}: {status}"),
                    _ => {}
                }
            };
            assert_eq!(std::fs::read(&path).unwrap(), body, "{scheme}");
            assert!(ok.load(Ordering::SeqCst) >= 1, "{scheme} login accepted");
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Records every raw request (head + body) and answers with `body`.
    fn recording_server(body: Vec<u8>) -> (String, Arc<Mutex<Vec<Vec<u8>>>>) {
        use std::io::{BufRead, BufReader, Read as _, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let log = Arc::new(Mutex::new(vec![]));
        let log2 = log.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (body, log) = (body.clone(), log2.clone());
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut raw = vec![];
                    let mut len = 0usize;
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                            len = v.trim().parse().unwrap_or(0);
                        }
                        raw.extend_from_slice(line.as_bytes());
                        if line == "\r\n" {
                            break;
                        }
                    }
                    let mut b = vec![0u8; len];
                    let _ = r.read_exact(&mut b);
                    raw.extend_from_slice(&b);
                    log.lock().unwrap().push(raw);
                    let mut w = s;
                    let _ = w.write_all(
                        format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .as_bytes(),
                    );
                    let _ = w.write_all(&body);
                });
            }
        });
        (base, log)
    }

    /// Replayed browser headers go to the host the
    /// download came from (never across to another host), and a captured
    /// multipart or binary form body is sent as the browser sent it.
    #[test]
    fn browser_request_context_is_replayed() {
        let (base, log) = recording_server(b"payload".to_vec());
        let mut it = DownloadItem::new(
            91,
            format!("{base}/get"),
            std::env::temp_dir(),
            "General".into(),
        );
        it.req_headers =
            Some("Accept-Language: de-DE\nX-Token: t0k\nCookie: no\nHost: evil".into());
        let h = browser_headers(&it, &format!("{base}/other"));
        assert_eq!(
            h,
            vec![
                ("Accept-Language".into(), "de-DE".into()),
                ("X-Token".into(), "t0k".into())
            ]
        );
        assert!(browser_headers(&it, "https://cdn.elsewhere.example/f").is_empty());
        // multipart with the browser's boundary
        it.post_body =
            Some("--B\r\nContent-Disposition: form-data; name=\"id\"\r\n\r\n7\r\n--B--\r\n".into());
        it.post_type = Some("multipart/form-data; boundary=B".into());
        let r = call_follow(&it.url, item_post(&it), |u, p| {
            let a = ureq::agent();
            item_headers(
                if p { a.post(u) } else { a.get(u) },
                &it,
                u,
                &opts_with(false),
            )
        });
        assert!(r.is_ok());
        // binary body, base64 in transit
        it.post_body = Some(base64_encode(&[0u8, 1, 2, 255, 0]));
        it.post_type = Some("b64:application/x-protobuf".into());
        let r = call_follow(&it.url, item_post(&it), |u, p| {
            let a = ureq::agent();
            item_headers(
                if p { a.post(u) } else { a.get(u) },
                &it,
                u,
                &opts_with(false),
            )
        });
        assert!(r.is_ok());
        let log = log.lock().unwrap();
        let first = String::from_utf8_lossy(&log[0]).to_string();
        assert!(
            first.contains("Content-Type: multipart/form-data; boundary=B"),
            "{first}"
        );
        assert!(first.contains("Accept-Language: de-DE") && first.contains("X-Token: t0k"));
        assert!(!first.contains("Host: evil") && !first.contains("Cookie: no"));
        assert!(first
            .ends_with("--B\r\nContent-Disposition: form-data; name=\"id\"\r\n\r\n7\r\n--B--\r\n"));
        let second = &log[1];
        assert!(String::from_utf8_lossy(second).contains("Content-Type: application/x-protobuf"));
        assert!(second.ends_with(&[0u8, 1, 2, 255, 0]));
    }

    /// Start `item` and collect events until it stops or finishes.
    fn run_until_parked(item: DownloadItem) -> Vec<EngineEvent> {
        run_until_parked_with(item, opts_with(false))
    }

    fn run_until_parked_with(item: DownloadItem, opts: EngOpts) -> Vec<EngineEvent> {
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts);
        let mut evs = vec![];
        loop {
            let e = rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled");
            let end = matches!(
                e,
                EngineEvent::Complete { .. }
                    | EngineEvent::State {
                        state: DLState::Error | DLState::Stopped,
                        ..
                    }
            );
            evs.push(e);
            if end {
                // RestartNeeded follows the Stopped state.
                while let Ok(e) = rx.recv_timeout(Duration::from_millis(300)) {
                    evs.push(e);
                }
                return evs;
            }
        }
    }

    #[test]
    fn forbidden_resume_reports_offset_and_retains_partial_file() {
        use std::io::{BufRead, BufReader, Write};
        let dir = tempfile::tempdir().unwrap();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/data.bin", listener.local_addr().unwrap());
        let (range_tx, range_rx) = mpsc::channel();
        thread::spawn(move || {
            for response in [
                &b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-7/8\r\nContent-Type: application/octet-stream\r\nContent-Length: 8\r\nConnection: close\r\n\r\nkeep"[..],
                &b"HTTP/1.1 403 Forbidden\r\nContent-Length: 6\r\nConnection: close\r\n\r\ndenied"[..],
            ] {
                let (mut stream, _) = listener.accept().unwrap();
                stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
                let mut reader = BufReader::new(&mut stream);
                let mut range = String::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap() == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some((name, value)) = line.split_once(':') {
                        if name.eq_ignore_ascii_case("range") {
                            range = value.trim().to_owned();
                        }
                    }
                }
                range_tx.send(range).unwrap();
                stream.write_all(response).unwrap();
            }
        });
        let mut item = DownloadItem::new(31, url, dir.path().to_path_buf(), "General".into());
        item.filename = "data.bin".into();
        let mut opts = opts_with(false);
        opts.max_conn = 1;
        opts.retries = 1;
        let events = run_until_parked_with(item.clone(), opts);
        assert!(events.iter().any(|e| matches!(e,
            EngineEvent::State { state: DLState::Error, status, .. }
                if status.contains("HTTP 403") && status.ends_with("at byte 4"))));
        let last = events.iter().rev().find_map(|e| match e {
            EngineEvent::Progress { segs, .. } => segs.first(),
            _ => None,
        }).unwrap();
        assert_eq!((last.phase, last.pos), (seg_phase::CLOSED_ERR, 4));
        assert_eq!(std::fs::read(item.part_path()).unwrap(), b"keep");
        assert!(!events.iter().any(|e| matches!(e, EngineEvent::Complete { .. })));
        assert_eq!(range_rx.try_iter().collect::<Vec<_>>(), ["bytes=0-", "bytes=4-"]);
    }

    /// Resuming data on disk from a server that can't continue parks the
    /// item and asks: the partial file is untouched; a changed ETag
    /// says "changed on the server" instead.
    #[test]
    fn resume_refused_asks_before_restarting() {
        let body: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        for (srv_etag, changed) in [("\"t1\"", false), ("\"t2\"", true)] {
            let url = no_range_server(body.clone(), srv_etag);
            let dir = std::env::temp_dir().join(format!(
                "wdm_restart_{}_{}",
                std::process::id(),
                changed
            ));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let mut item = DownloadItem::new(31, url, dir.clone(), "General".into());
            item.filename = "data.bin".into();
            item.downloaded = 1000;
            item.etag = Some("\"t1\"".into());
            std::fs::write(item.part_path(), &body[..1000]).unwrap();
            let evs = run_until_parked(item.clone());
            assert!(
                evs.iter().any(|e| matches!(e, EngineEvent::RestartNeeded { id: 31, changed: c } if *c == changed)),
                "asked (changed={changed})"
            );
            let want = if changed {
                CHANGED_STATUS
            } else {
                RESTART_STATUS
            };
            assert!(evs.iter().any(|e| matches!(e,
                EngineEvent::State { state: DLState::Stopped, status, .. } if status == want)));
            assert!(!evs
                .iter()
                .any(|e| matches!(e, EngineEvent::Complete { .. })));
            assert_eq!(
                std::fs::read(item.part_path()).unwrap(),
                &body[..1000],
                "data kept"
            );
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// A server that ignores the probe's tiny/whole-file range checks
    /// (200 to `bytes=0-` and `bytes=0-0`) but honours real ranges gets
    /// misclassified as non-resumable. The resume attempt still asks with
    /// a Range: the bytes on disk continue instead of restarting at zero.
    #[test]
    fn resume_asks_with_range_even_when_probe_classified_non_resumable() {
        use std::io::{BufRead, BufReader, Write};
        let body: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!(
            "http://127.0.0.1:{}/f/data.bin",
            l.local_addr().unwrap().port()
        );
        let ranges = Arc::new(Mutex::new(Vec::new()));
        let ranges2 = ranges.clone();
        let body2 = body.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let body = body2.clone();
                let ranges = ranges2.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut range = String::new();
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                            break;
                        }
                        if let Some(v) = line.to_ascii_lowercase().strip_prefix("range:") {
                            range = v.trim().to_string();
                        }
                    }
                    ranges.lock().unwrap().push(range.clone());
                    let mut w = s;
                    let start = range
                        .strip_prefix("bytes=")
                        .and_then(|v| v.split('-').next()?.parse::<u64>().ok())
                        .unwrap_or(0);
                    // The probe's whole-file and first-byte checks are
                    // "ignored"; real resume positions are honoured.
                    if range == "bytes=0-" || range == "bytes=0-0" || start == 0 {
                        let head = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nETag: \"t1\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        );
                        let _ = w.write_all(head.as_bytes());
                        let _ = w.write_all(&body);
                    } else {
                        let part = &body[start as usize..];
                        let head = format!(
                            "HTTP/1.1 206 Partial Content\r\nContent-Type: application/octet-stream\r\nETag: \"t1\"\r\nContent-Range: bytes {}-{}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            start,
                            body.len() - 1,
                            body.len(),
                            part.len()
                        );
                        let _ = w.write_all(head.as_bytes());
                        let _ = w.write_all(part);
                    }
                    let _ = w.flush();
                });
            }
        });
        let dir = std::env::temp_dir().join(format!("wdm_optresume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(33, url, dir.clone(), "General".into());
        item.filename = "data.bin".into();
        item.downloaded = 1000;
        item.etag = Some("\"t1\"".into());
        std::fs::write(item.part_path(), &body[..1000]).unwrap();
        let path = run_item(item).expect("resumes");
        assert_eq!(std::fs::read(&path).unwrap(), body);
        let log = ranges.lock().unwrap();
        assert!(
            log.iter().any(|r| r == "bytes=1000-"),
            "resume asked with a range: {log:?}"
        );
        assert!(
            !log.iter().any(|r| r.is_empty()),
            "no plain re-download after the first response: {log:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A fresh download from the same server just downloads; the question
    /// is only for data from an earlier run.
    #[test]
    fn fresh_download_from_no_range_server_completes() {
        let body: Vec<u8> = (0..50_000u32).map(|i| (i % 241) as u8).collect();
        let url = no_range_server(body.clone(), "\"t1\"");
        let dir = std::env::temp_dir().join(format!("wdm_norange_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(32, url, dir.clone(), "General".into());
        item.filename = "data.bin".into();
        let path = run_item(item).expect("downloads");
        assert_eq!(std::fs::read(&path).unwrap(), body);
        let _ = std::fs::remove_dir_all(&dir);
    }

    pub(super) fn run_item(item: DownloadItem) -> Result<std::path::PathBuf, String> {
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => return Ok(path),
                EngineEvent::State {
                    state: DLState::Error | DLState::Stopped,
                    status,
                    ..
                } => return Err(status),
                _ => {}
            }
        }
    }

    const DASH_MPD: &str = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT4S">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <SegmentTemplate timescale="1" duration="2" initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/seg-$Number$.m4s"/>
      <Representation id="v1080" bandwidth="5000000" width="1920" height="1080" codecs="avc1.640028"/>
      <Representation id="v480" bandwidth="900000" width="854" height="480" codecs="avc1.4d401e"/>
    </AdaptationSet>
  </Period>
</MPD>"#;

    fn dash_files() -> Vec<(&'static str, &'static str, Vec<u8>)> {
        let init = |tag: &str| [&[0, 0, 0, 16][..], b"ftypisom", tag.as_bytes()].concat();
        vec![
            (
                "/d/m.mpd",
                "application/dash+xml",
                DASH_MPD.as_bytes().to_vec(),
            ),
            ("/d/v1080/init.mp4", "video/mp4", init("H1080")),
            (
                "/d/v1080/seg-1.m4s",
                "video/iso.segment",
                b"\x00\x00\x00\x0cmoofHD-1".to_vec(),
            ),
            (
                "/d/v1080/seg-2.m4s",
                "video/iso.segment",
                b"\x00\x00\x00\x0cmoofHD-2".to_vec(),
            ),
            ("/d/v480/init.mp4", "video/mp4", init("S0480")),
            (
                "/d/v480/seg-1.m4s",
                "video/iso.segment",
                b"\x00\x00\x00\x0cmoofSD-1".to_vec(),
            ),
            (
                "/d/v480/seg-2.m4s",
                "video/iso.segment",
                b"\x00\x00\x00\x0cmoofSD-2".to_vec(),
            ),
        ]
    }

    /// Native DASH: the picked representation's init section and segments
    /// are joined in order, without ffmpeg.
    #[test]
    fn dash_native_downloads_the_picked_representation() {
        let mut files = dash_files();
        files[0].0 = "/d/play";
        files[0].1 = "application/octet-stream";
        let want: Vec<u8> = [files[4].2.clone(), files[5].2.clone(), files[6].2.clone()].concat();
        let (base, log) = static_server_log(files);
        let dir = std::env::temp_dir().join(format!("wdm_dash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item =
            DownloadItem::new(51, format!("{base}/d/play"), dir.clone(), "General".into());
        item.filename = "clip.mp4".into();
        item.variant = Some("v480".into());
        let path = run_item(item).expect("dash download");
        // isom can't repack the stub fragments, so the joined
        // representation is kept as downloaded.
        assert_eq!(std::fs::read(&path).unwrap(), want);
        let log = log.lock().unwrap().clone();
        assert_eq!(log.iter().filter(|p| *p == "/d/play").count(), 1);
        assert!(!log.iter().any(|p| p.contains("v1080/seg")), "{log:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dash_segment_base_downloads_embedded_and_external_sidx_ranges() {
        let init = b"\x00\x00\x00\x0cftypinit";
        let first = b"\x00\x00\x00\x0cmooffrag";
        let second = b"\x00\x00\x00\x0cmdatdata";
        let want = [init.as_slice(), first, second].concat();
        let skip = b"\x00\x00\x00\x0cfreeskip";
        let make_index = |first_offset: usize, entries: &[u32]| {
            let mut index = vec![0, 0, 0, 1, 0, 0, 0, 1];
            crate::isom::w32(&mut index, 0);
            crate::isom::w32(&mut index, first_offset as u32);
            crate::isom::w16(&mut index, 0);
            crate::isom::w16(&mut index, entries.len() as u16);
            for &entry in entries {
                crate::isom::w32(&mut index, entry);
                crate::isom::w32(&mut index, 1);
                crate::isom::w32(&mut index, 0);
            }
            crate::isom::full_box(b"sidx", 0, 0, &index)
        };
        for (external, nested) in [(false, false), (true, false), (false, true), (true, true)] {
            let first_offset = skip.len() + if external { init.len() } else { 0 };
            let leaf = make_index(first_offset, &[first.len() as u32, second.len() as u32]);
            let root = if nested {
                let size = leaf.len()
                    + if external {
                        0
                    } else {
                        skip.len() + first.len() + second.len()
                    };
                make_index(0, &[(1 << 31) | size as u32])
            } else {
                leaf.clone()
            };
            let indexes = if nested {
                [root.as_slice(), leaf.as_slice()].concat()
            } else {
                root.clone()
            };
            let media_index = if external {
                &[][..]
            } else {
                indexes.as_slice()
            };
            let media_index_len = media_index.len();
            let srv = speed_server(
                [init.as_slice(), media_index, skip, first, second].concat(),
                0,
                Duration::ZERO,
                0,
                false,
                0,
                None,
            );
            let descriptor = if external {
                let index_server =
                    static_server(vec![("/index.bin", "application/octet-stream", indexes)]);
                format!(r#"<RepresentationIndex sourceURL="{index_server}/index.bin"/>"#)
            } else {
                format!(
                    r#"<RepresentationIndex range="{}-{}"/>"#,
                    init.len(),
                    init.len() + root.len() - 1
                )
            };
            let (base, log) = static_server_log(vec![(
                "/test.mpd",
                "application/dash+xml",
                format!(
                    r#"<MPD><Period><AdaptationSet mimeType="video/mp4">
                        <Representation id="sample"><BaseURL>{}</BaseURL><SegmentBase>
                        <Initialization range="0-{}"/>{descriptor}</SegmentBase>
                        </Representation></AdaptationSet></Period></MPD>"#,
                    srv.url,
                    init.len() - 1,
                )
                .into_bytes(),
            )]);
            let dir = tempfile::tempdir().unwrap();
            let mut item = DownloadItem::new(
                52,
                format!("{base}/test.mpd"),
                dir.path().into(),
                "General".into(),
            );
            item.filename = "clip.mp4".into();
            item.variant = Some("sample".into());
            // An older implementation saved each whole file under n=0; its
            // bytes and checkpoint can't be reused as indexed fragments.
            let old = b"previous incomplete representation";
            std::fs::write(item.part_path(), old).unwrap();
            save_sidecar_hls(
                &item,
                &["#n=0".to_owned(), format!("#pos={}", old.len())].into(),
            );
            let path = run_item(item).expect("indexed dash download");
            assert_eq!(std::fs::read(path).unwrap(), want);
            assert_eq!(&*log.lock().unwrap(), &["/test.mpd"]);
            let payload = init.len() + media_index_len + skip.len();
            let mut expected = vec![
                format!("bytes=0-{}", init.len() - 1),
                format!("bytes={payload}-{}", payload + first.len() - 1),
                format!(
                    "bytes={}-{}",
                    payload + first.len(),
                    payload + first.len() + second.len() - 1
                ),
            ];
            if !external {
                expected.push(format!(
                    "bytes={}-{}",
                    init.len(),
                    init.len() + root.len() - 1
                ));
                if nested {
                    let child = init.len() + root.len();
                    expected.push(format!("bytes={child}-{}", child + 15));
                    expected.push(format!("bytes={child}-{}", child + leaf.len() - 1));
                }
            } else {
                expected.push(format!("bytes={payload}-{payload}"));
            }
            let mut asked: Vec<_> = srv
                .log
                .lock()
                .unwrap()
                .iter()
                .map(|(_, range, status)| {
                    assert_eq!(*status, 206);
                    range.clone().unwrap()
                })
                .collect();
            asked.sort();
            expected.sort();
            assert_eq!(asked, expected);
        }
    }

    #[test]
    fn dash_webm_keeps_the_listed_name_until_the_output_container_is_known() {
        let webm = crate::mkv::tests::synth_webm("V_VP9", true, &[(0, true), (80, false)]);
        let manifest = br#"<MPD><Period><AdaptationSet mimeType="video/webm" codecs="vp9">
        <Representation id="av"><BaseURL>stream.webm</BaseURL></Representation>
        </AdaptationSet></Period></MPD>"#;
        let base = static_server(vec![
            ("/clip.mpd", "application/dash+xml", manifest.to_vec()),
            ("/stream.webm", "video/webm", webm.clone()),
        ]);
        let dir = tempfile::tempdir().unwrap();
        let mut item = DownloadItem::new(
            62,
            format!("{base}/clip.mpd"),
            dir.path().into(),
            "Video".into(),
        );
        item.filename = "clip.mpd".into();
        let events = run_until_parked(item);
        assert!(events.iter().any(
            |event| matches!(event, EngineEvent::Info { filename, .. } if filename == "clip.mpd")
        ));
        assert_eq!(std::fs::read(dir.path().join("clip.mkv")).unwrap(), webm);
        assert!(!dir.path().join("clip.mp4.wdm").exists());
    }

    #[test]
    fn live_dash_resolves_new_index_entries_without_repeating_old_fragments() {
        use std::io::{BufRead, BufReader, Write};
        let init = b"\x00\x00\x00\x0cftypinit";
        let a = b"\x00\x00\x00\x0dmooffirst";
        let b = b"\x00\x00\x00\x0cmdatnext";
        let media = [init.as_slice(), a, b].concat();
        let server = speed_server(media.clone(), 0, Duration::ZERO, 0, false, 0, None);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let manifest_url = format!("http://{addr}/live.mpd");
        let media_url = server.url.clone();
        thread::spawn(move || {
            let mut phase = 0;
            for stream in listener.incoming().take(4) {
                let mut stream = stream.unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(&stream);
                reader.read_line(&mut request).unwrap();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                }
                let (mime, data) = if request.contains("/live.mpd") {
                    phase += 1;
                    let kind = if phase == 1 { "dynamic" } else { "static" };
                    ("application/dash+xml", format!(
                        r#"<MPD type="{kind}" minimumUpdatePeriod="PT1S"><Period><AdaptationSet mimeType="video/mp4">
                        <Representation id="video"><BaseURL>{media_url}</BaseURL>
                        <SegmentBase><Initialization range="0-{}"/><RepresentationIndex sourceURL="http://{addr}/seek.idx"/></SegmentBase>
                        </Representation></AdaptationSet></Period></MPD>"#,
                        init.len() - 1,
                    ).into_bytes())
                } else {
                    let mut index = vec![0, 0, 0, 1, 0, 0, 0, 1];
                    crate::isom::w32(&mut index, 0);
                    crate::isom::w32(&mut index, init.len() as u32);
                    crate::isom::w16(&mut index, 0);
                    crate::isom::w16(&mut index, phase as u16);
                    for size in [a.len(), b.len()].into_iter().take(phase) {
                        crate::isom::w32(&mut index, size as u32);
                        crate::isom::w32(&mut index, 1);
                        crate::isom::w32(&mut index, 0);
                    }
                    (
                        "application/octet-stream",
                        crate::isom::full_box(b"sidx", 0, 0, &index),
                    )
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len()).unwrap();
                stream.write_all(&data).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(63, manifest_url, dir.path().into(), "Video".into());
        let path = run_item(item).expect("indexed live DASH download");
        assert_eq!(std::fs::read(path).unwrap(), media);
        let a_range = format!("bytes={}-{}", init.len(), init.len() + a.len() - 1);
        let log = server.log.lock().unwrap();
        assert_eq!(
            log.iter()
                .filter(|(_, entry, _)| entry.as_ref() == Some(&a_range))
                .count(),
            1
        );
    }

    #[test]
    fn live_webm_dash_records_from_the_live_edge_and_rebuilds_cues() {
        use std::io::{BufRead, BufReader, Write};
        let fixture = crate::mkv::tests::LiveWebm::new();
        let init_len = fixture.init_len;
        let first = fixture.cues(5);
        let final_index = fixture.cues(7);
        let server = speed_server(fixture.media, 0, Duration::ZERO, 0, false, 0, None);
        let media_url = server.url.clone();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        thread::spawn(move || {
            let mut phase = 0;
            for stream in listener.incoming().take(4) {
                let mut stream = stream.unwrap();
                let mut request = String::new();
                let mut reader = BufReader::new(&stream);
                reader.read_line(&mut request).unwrap();
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).unwrap() == 0 || header == "\r\n" {
                        break;
                    }
                }
                let (mime, data) = if request.contains("/live.mpd") {
                    phase += 1;
                    let kind = if phase == 1 { "dynamic" } else { "static" };
                    ("application/dash+xml", format!(
                        r#"<MPD type="{kind}" minimumUpdatePeriod="PT1S"><Period><AdaptationSet mimeType="video/webm">
                        <Representation id="video" codecs="vp9"><BaseURL>{media_url}?token={phase}</BaseURL>
                        <SegmentBase><Initialization range="0-{}"/><RepresentationIndex sourceURL="http://{addr}/cues"/></SegmentBase>
                        </Representation></AdaptationSet></Period></MPD>"#,
                        init_len - 1,
                    ).into_bytes())
                } else {
                    let index = if phase == 1 { &first } else { &final_index };
                    ("application/octet-stream", index.clone())
                };
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", data.len()).unwrap();
                stream.write_all(&data).unwrap();
            }
        });
        let dir = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(
            64,
            format!("http://{addr}/live.mpd"),
            dir.path().into(),
            "Video".into(),
        );
        let path = run_item(item).expect("indexed live WebM recording");
        assert_eq!(path.extension().unwrap(), "mkv");
        assert_eq!(
            crate::mkv::tests::LiveWebm::recorded_timestamps(&path),
            [0, 1000, 2000, 3000, 4000, 5000]
        );
        let log = server.log.lock().unwrap();
        for (i, pair) in fixture.cluster_starts.windows(2).enumerate() {
            let range = format!("bytes={}-{}", pair[0], pair[1] - 1);
            assert_eq!(
                log.iter()
                    .filter(|(_, r, _)| r.as_ref() == Some(&range))
                    .count(),
                usize::from(i != 0),
                "expired and already committed ranges are skipped"
            );
        }
    }

    #[test]
    fn live_webm_dash_records_rotating_lanes_after_refresh_or_restart() {
        use crate::mkv::tests::LiveWebm;

        for (restart, staggered_update) in [(false, false), (true, false), (false, true)] {
            let video = LiveWebm::new();
            let audio = LiveWebm::lane(false);
            let serve_media = |media: &LiveWebm| {
                speed_server(media.media.clone(), 0, Duration::ZERO, 0, false, 0, None)
            };
            let (v1, a1) = (serve_media(&video), serve_media(&audio));
            let (v2, a2) = (serve_media(&video), serve_media(&audio));
            let (index, index_log) = static_server_log(vec![
                ("/v1", "application/octet-stream", video.cues(4)),
                ("/a1", "application/octet-stream", audio.cues(4)),
                ("/v2", "application/octet-stream", video.cues(7)),
                ("/a2", "application/octet-stream", audio.cues(7)),
            ]);
            let mpd = |kind, v: &str, a: &str, generation| {
                let rep = |lane: &str, mime, codec, media, init_len: usize| {
                    format!(
                        r#"<AdaptationSet mimeType="{mime}" codecs="{codec}"><Representation id="{lane}">
                    <BaseURL>{media}</BaseURL><SegmentBase><Initialization range="0-{}"/>
                    <RepresentationIndex sourceURL="{index}/{lane}{generation}"/>
                    </SegmentBase></Representation></AdaptationSet>"#,
                        init_len - 1
                    )
                };
                let v = rep("v", "video/webm", "vp9", v, video.init_len);
                let a = rep("a", "audio/webm", "opus", a, audio.init_len);
                format!(
                    r#"<MPD type="{kind}" minimumUpdatePeriod="PT1S"><Period>{v}{a}</Period></MPD>"#
                )
            };
            let initial = mpd("dynamic", &v1.url, &a1.url, 1);
            let mut intermediate = mpd("dynamic", &v2.url, &a1.url, 2);
            // Its advertised index cannot be used before the matching audio
            // appears.
            intermediate = intermediate.replace("/v2\"", "/unavailable\"");
            let ended = mpd("static", &v2.url, &a2.url, 2);
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let manifest_url = format!("http://{}/live.mpd", listener.local_addr().unwrap());
            let prior = crate::dash::parse_mpd(&initial, &manifest_url).unwrap();
            thread::spawn(move || {
                let replies = [
                    (!restart).then_some(initial),
                    staggered_update.then_some(intermediate),
                    Some(ended),
                ];
                for (mpd, stream) in replies.into_iter().flatten().zip(listener.incoming()) {
                    use std::io::{BufRead, BufReader};
                    let mut stream = stream.unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap() > 0 && line != "\r\n" {
                        line.clear();
                    }
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mpd}", mpd.len()).unwrap();
                }
            });
            let dir = tempfile::tempdir().unwrap();
            let item = DownloadItem::new(65, manifest_url, dir.path().into(), "Video".into());
            if restart {
                let mut recording = item.clone();
                recording.filename = hls_out_name(&recording.filename, true);
                let (v, a) = crate::dash::pick(&prior, None).unwrap();
                let key = LiveWebmSource::from_reps(v, a).unwrap().key();
                let mut seen = std::collections::HashSet::new();
                mark_webm_source(&mut seen, None, &key);
                let part = recording.part_path();
                std::fs::create_dir_all(part.parent().unwrap()).unwrap();
                for (lane, path, fixture) in [
                    ("", part.clone(), &video),
                    ("a:", part.with_extension("wdmha"), &audio),
                ] {
                    let pos = fixture.cluster_starts[3];
                    // One more cluster reached the file but not the checkpoint.
                    std::fs::write(path, &fixture.media[..fixture.cluster_starts[4]]).unwrap();
                    seen.insert(format!("{lane}#pos={pos}"));
                    seen.insert(format!("{lane}#live-dash-index"));
                    for start in std::iter::once(&0).chain(&fixture.cluster_starts[..3]) {
                        seen.insert(format!("{lane}#webm-start={start}"));
                    }
                }
                save_sidecar_hls(&recording, &seen);
            }
            let path = run_item(item).expect("rotating indexed WebM recording");
            assert!(!index_log
                .lock()
                .unwrap()
                .iter()
                .any(|path| path == "/unavailable"));
            let tracks = LiveWebm::recorded_tracks(&path);
            assert_eq!(tracks.len(), 2);
            let expected: Vec<_> = (0..10).map(|n| n * 1000).collect();
            for codec in ["V_VP9", "A_OPUS"] {
                let (_, times) = tracks.iter().find(|(c, _)| c == codec).unwrap();
                assert_eq!(
                    times, &expected,
                    "{codec}, restart={restart}, staggered={staggered_update}"
                );
            }
            for (server, fixture) in [(&v2, &video), (&a2, &audio)] {
                // Offsets overlap the first resource, but each range belongs
                // to its own source.
                let first_range = format!(
                    "bytes={}-{}",
                    fixture.cluster_starts[0],
                    fixture.cluster_starts[1] - 1
                );
                assert_eq!(
                    server
                        .log
                        .lock()
                        .unwrap()
                        .iter()
                        .filter(|(_, range, _)| range.as_ref() == Some(&first_range))
                        .count(),
                    1
                );
            }
        }
    }

    #[test]
    fn live_webm_dash_switches_each_lane_at_its_own_period_boundary() {
        check_independent_live_webm_transitions(false);
    }

    #[test]
    fn live_webm_dash_resumes_after_an_independent_lane_switch() {
        check_independent_live_webm_transitions(true);
    }

    #[test]
    fn live_dash_part_boundaries_partition_audio_from_one_indexed_resource() {
        use crate::mkv::tests::LiveWebm;
        use std::io::{BufRead, BufReader};

        let video = LiveWebm::new();
        let audio = LiveWebm::lane(false);
        let v1 = speed_server(
            video.media[..video.cluster_starts[4]].to_vec(),
            0,
            Duration::ZERO,
            0,
            false,
            0,
            None,
        );
        let mut av1 = video.media[..video.cluster_starts[3]].to_vec();
        let codec = av1.windows(5).position(|w| w == b"V_VP9").unwrap();
        av1[codec..codec + 5].copy_from_slice(b"V_AV1");
        let v2 = speed_server(av1, 0, Duration::ZERO, 0, false, 0, None);
        let sound = speed_server(audio.media.clone(), 0, Duration::ZERO, 0, false, 0, None);
        let (index, _) = static_server_log(vec![
            ("/v1", "application/octet-stream", video.cues(4)),
            ("/v2", "application/octet-stream", video.cues(3)),
            ("/growing", "application/octet-stream", audio.cues(4)),
            ("/complete", "application/octet-stream", audio.cues(7)),
        ]);
        let period = |start, video_url: &str, codec, v_index, a_index| {
            format!(
                r#"<Period start="PT{start}S"><AdaptationSet mimeType="video/webm" codecs="{codec}">
                <Representation id="v"><BaseURL>{video_url}</BaseURL><SegmentBase>
                <Initialization range="0-{}"/><RepresentationIndex sourceURL="{index}/{v_index}"/>
                </SegmentBase></Representation></AdaptationSet>
                <AdaptationSet mimeType="audio/webm" codecs="opus"><Representation id="a">
                <BaseURL>{}</BaseURL><SegmentBase timescale="1000" presentationTimeOffset="{}">
                <Initialization range="0-{}"/><RepresentationIndex sourceURL="{index}/{a_index}"/>
                </SegmentBase></Representation></AdaptationSet></Period>"#,
                video.init_len - 1,
                sound.url,
                start * 1000,
                audio.init_len - 1,
            )
        };
        let initial = format!(
            r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S">{}</MPD>"#,
            period(0, &v1.url, "vp9", "v1", "growing"),
        );
        let ended = format!(
            r#"<MPD type="static">{}{}</MPD>"#,
            period(0, &v1.url, "vp9", "v1", "complete"),
            period(4, &v2.url, "av01", "v2", "complete"),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/capture.mpd", listener.local_addr().unwrap());
        thread::spawn(move || {
            for (mpd, stream) in [initial, ended].into_iter().zip(listener.incoming()) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mpd}", mpd.len()).unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(69, url, temp.path().into(), "Video".into());
        let last = run_item(item).expect("continuous live DASH audio");
        assert_eq!(last, temp.path().join("capture (part 2).mkv"));
        for (file, codec, count) in [
            (temp.path().join("capture (part 1).mkv"), "V_VP9", 4),
            (last, "V_AV1", 3),
        ] {
            let mut tracks = LiveWebm::recorded_tracks(&file);
            tracks.sort_by(|a, b| a.0.cmp(&b.0));
            let times: Vec<i64> = (0..count).map(|n| n * 1000).collect();
            assert_eq!(
                tracks,
                [("A_OPUS".into(), times.clone()), (codec.into(), times)]
            );
        }
        let requests = sound.log.lock().unwrap();
        for pair in audio.cluster_starts.windows(2) {
            let range = format!("bytes={}-{}", pair[0], pair[1] - 1);
            assert_eq!(
                requests
                    .iter()
                    .filter(|(_, r, _)| r.as_ref() == Some(&range))
                    .count(),
                1,
                "{range}"
            );
        }
    }

    #[test]
    fn live_dash_part_boundaries_partition_a_shared_audio_segment_when_urls_change() {
        use crate::mkv::tests::LiveWebm;
        use std::io::{BufRead, BufReader};

        let video = LiveWebm::new();
        let audio = LiveWebm::lane(false);
        let vp9 = speed_server(
            video.media[..video.cluster_starts[4]].to_vec(),
            0,
            Duration::ZERO,
            0,
            false,
            0,
            None,
        );
        let mut av1 = video.media[..video.cluster_starts[3]].to_vec();
        let codec = av1.windows(5).position(|w| w == b"V_VP9").unwrap();
        av1[codec..codec + 5].copy_from_slice(b"V_AV1");
        let av1 = speed_server(av1, 0, Duration::ZERO, 0, false, 0, None);
        // Audio segment 1 has samples on both sides of the 4-second cut.
        let paths = [
            ["/first?n=0", "/first?n=1", "/first?n=2"],
            ["/next?n=0", "/next?n=1", "/next?n=2"],
            ["/last?n=0", "/last?n=1", "/last?n=2"],
        ];
        let init_paths = ["/audio-init-first", "/audio-init-next", "/audio-init-last"];
        let bounds = [
            audio.init_len,
            audio.cluster_starts[3],
            audio.cluster_starts[6],
            audio.media.len(),
        ];
        #[derive(Clone, Copy)]
        enum Timing {
            Timeline,
            Duration,
            Unspecified,
            TimelineRemoved,
        }
        for (use_template, timing) in [
            (true, Timing::Timeline),
            (false, Timing::Timeline),
            (true, Timing::Duration),
            (false, Timing::Duration),
            (false, Timing::Unspecified),
            (false, Timing::TimelineRemoved),
        ] {
            let mut files = vec![
                ("/vp9", "application/octet-stream", video.cues(4)),
                ("/av1", "application/octet-stream", video.cues(3)),
            ];
            for (init, revision) in init_paths.into_iter().zip(paths) {
                files.push((init, "audio/webm", audio.media[..audio.init_len].to_vec()));
                for (path, pair) in revision.iter().zip(bounds.windows(2)) {
                    files.push((*path, "audio/webm", audio.media[pair[0]..pair[1]].to_vec()));
                }
            }
            let (media, requests) = static_server_log(files);
            let period = |start,
                          video_url: &str,
                          codec,
                          first: usize,
                          end: usize,
                          revision: usize| {
                let offset = start * 1000;
                let init = init_paths[revision];
                let first_time = first as i64 * 3000;
                let explicit = || {
                    (
                        String::new(),
                        format!(
                            r#"<SegmentTimeline><S t="{first_time}" d="3000" r="{}"/></SegmentTimeline>"#,
                            end - first - 1
                        ),
                    )
                };
                let (timing_attrs, timeline) = match timing {
                    Timing::Timeline => explicit(),
                    Timing::TimelineRemoved if revision == 0 => explicit(),
                    Timing::Duration => {
                        let delta = first_time - offset as i64;
                        (
                            format!(
                                r#"duration="3000" eptDelta="{delta}" endNumber="{}""#,
                                end - 1
                            ),
                            String::new(),
                        )
                    }
                    Timing::Unspecified | Timing::TimelineRemoved => (String::new(), String::new()),
                };
                let audio = if use_template {
                    let path = paths[revision][0].split_once('?').unwrap().0;
                    format!(
                        r#"<SegmentTemplate initialization="{media}{init}" media="{media}{path}?n=$Number$"
                            timescale="1000" presentationTimeOffset="{offset}" startNumber="{first}" {timing_attrs}>
                            {timeline}</SegmentTemplate><Representation id="a"/>"#
                    )
                } else {
                    let mut segments = String::new();
                    for path in &paths[revision][first..end] {
                        segments.push_str(&format!(r#"<SegmentURL media="{media}{path}"/>"#));
                    }
                    format!(
                        r#"<SegmentList timescale="1000" presentationTimeOffset="{offset}" startNumber="{first}" {timing_attrs}>
                        <Initialization sourceURL="{media}{init}"/>{timeline}</SegmentList>
                        <Representation id="a"><SegmentList>{segments}</SegmentList></Representation>"#
                    )
                };
                format!(
                    r#"<Period start="PT{start}S"><AdaptationSet mimeType="video/webm" codecs="{codec}">
                    <Representation id="v"><BaseURL>{video_url}</BaseURL><SegmentBase>
                    <Initialization range="0-{}"/><RepresentationIndex sourceURL="{media}/{codec}"/>
                    </SegmentBase></Representation></AdaptationSet>
                    <AdaptationSet mimeType="audio/webm" codecs="opus" lang="en">{audio}</AdaptationSet></Period>"#,
                    video.init_len - 1,
                )
            };
            let initial = format!(
                r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S">{}</MPD>"#,
                period(0, &vp9.url, "vp9", 0, 1, 0),
            );
            let refreshed = format!(
                r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S">{}</MPD>"#,
                period(0, &vp9.url, "vp9", 0, 2, 1),
            );
            let ended = format!(
                r#"<MPD type="static">{}{}</MPD>"#,
                period(0, &vp9.url, "vp9", 0, 2, 2),
                period(4, &av1.url, "av1", 1, 3, 2),
            );
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/capture.mpd", listener.local_addr().unwrap());
            let server = thread::spawn(move || {
                for (mpd, stream) in [initial, refreshed, ended]
                    .into_iter()
                    .zip(listener.incoming())
                {
                    let mut stream = stream.unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                        line.clear();
                    }
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mpd}", mpd.len()).unwrap();
                }
            });
            let temp = tempfile::tempdir().unwrap();
            let item = DownloadItem::new(70, url, temp.path().into(), "Video".into());
            let last = run_item(item).expect("continue the shared audio into the next clip");
            server.join().unwrap();
            assert_eq!(last, temp.path().join("capture (part 2).mkv"));
            for (file, codec, count) in [
                (temp.path().join("capture (part 1).mkv"), "V_VP9", 4),
                (last, "V_AV1", 3),
            ] {
                let mut tracks = LiveWebm::recorded_tracks(&file);
                tracks.sort_by(|a, b| a.0.cmp(&b.0));
                let times: Vec<i64> = (0..count).map(|n| n * 1000).collect();
                assert_eq!(
                    tracks,
                    [("A_OPUS".into(), times.clone()), (codec.into(), times)]
                );
            }
            let requests = requests.lock().unwrap();
            for init in init_paths {
                assert_eq!(
                    requests.iter().filter(|uri| uri.as_str() == init).count(),
                    1
                );
            }
            for n in 0..3 {
                let suffix = format!("?n={n}");
                let expected = if matches!(timing, Timing::Unspecified | Timing::TimelineRemoved) {
                    3 - n
                } else {
                    1
                };
                assert_eq!(
                    requests.iter().filter(|uri| uri.ends_with(&suffix)).count(),
                    expected,
                    "{requests:?}"
                );
            }
        }
    }

    #[test]
    fn live_dash_follows_manifest_locations_until_the_event_finishes() {
        use crate::mkv::tests::LiveWebm;

        let source = LiveWebm::new();
        let manifest = |kind, location, segments: &[&str]| {
            let segments: String = segments
                .iter()
                .map(|url| format!(r#"<SegmentURL media="{url}"/>"#))
                .collect();
            format!(
                r#"<MPD type="{kind}" minimumUpdatePeriod="PT1S">
                <BaseURL>media/</BaseURL>{location}
                <Period start="PT0S"><AdaptationSet mimeType="video/webm" codecs="vp9">
                <Representation id="v"><SegmentList>
                <Initialization sourceURL="/entry/media/init.webm"/>{segments}
                </SegmentList></Representation></AdaptationSet></Period></MPD>"#
            )
            .into_bytes()
        };
        let first = "/entry/media/first.webm";
        let second = "/event/media/second.webm";
        let third = "/event/media/third.webm";
        let cluster = |i: usize| {
            source.media[source.cluster_starts[i]..source.cluster_starts[i + 1]].to_vec()
        };
        let (server, requests) = static_server_log(vec![
            (
                "/entry/watch.mpd",
                "application/dash+xml",
                manifest(
                    "dynamic",
                    "<Location> </Location><Location>file:///tmp/watch.mpd</Location>\
                     <Location>../event/live.mpd?event=42</Location>",
                    &["bootstrap.webm"],
                ),
            ),
            (
                "/event/live.mpd?event=42",
                "application/dash+xml",
                manifest(
                    "dynamic",
                    "<Location>end.mpd</Location>",
                    &[first, "second.webm"],
                ),
            ),
            (
                "/event/end.mpd",
                "application/dash+xml",
                manifest("static", "", &[first, second, "third.webm"]),
            ),
            (
                "/entry/media/init.webm",
                "video/webm",
                source.media[..source.init_len].to_vec(),
            ),
            (first, "video/webm", cluster(0)),
            (second, "video/webm", cluster(1)),
            (third, "video/webm", cluster(2)),
        ]);
        let temp = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(
            81,
            format!("{server}/entry/watch.mpd"),
            temp.path().into(),
            "Video".into(),
        );
        let path = run_item(item).expect("record until the advertised endpoint goes static");
        assert_eq!(
            std::fs::read(path).unwrap(),
            source.media[..source.cluster_starts[3]]
        );
        let requests = requests.lock().unwrap();
        let refreshes: Vec<_> = requests
            .iter()
            .filter(|url| url.starts_with("/event/") && url.contains(".mpd"))
            .map(String::as_str)
            .collect();
        assert_eq!(refreshes, ["/event/live.mpd?event=42", "/event/end.mpd"]);
        assert!(!requests.iter().any(|url| url.ends_with("/bootstrap.webm")));
        for path in [first, second, third] {
            assert_eq!(
                requests.iter().filter(|url| url.as_str() == path).count(),
                1
            );
        }
    }

    #[test]
    fn live_dash_splits_the_recording_when_audio_channels_change() {
        use std::io::{BufRead, BufReader};

        let frames = [(0, true), (1000, true)];
        let video = crate::mkv::tests::synth_webm("V_VP9", true, &frames);
        let stereo = crate::mkv::tests::synth_webm("A_OPUS", false, &frames);
        let mut mono = stereo.clone();
        let channels = mono
            .windows(3)
            .position(|bytes| bytes == [0x9f, 0x81, 2])
            .unwrap();
        mono[channels + 2] = 1;
        let mut files = Vec::new();
        for (init, media, bytes) in [
            ("/video-init", "/video", &video),
            ("/mono-init", "/mono", &mono),
            ("/stereo-init", "/stereo", &stereo),
        ] {
            let cluster = bytes
                .windows(4)
                .position(|w| w == [0x1f, 0x43, 0xb6, 0x75])
                .unwrap();
            files.push((init, "application/octet-stream", bytes[..cluster].to_vec()));
            files.push((media, "application/octet-stream", bytes[cluster..].to_vec()));
        }
        let (media, requests) = static_server_log(files);
        let period = |start, audio| {
            format!(
                r#"<Period start="PT{start}S">
                <AdaptationSet mimeType="video/webm" codecs="vp9"><Representation id="v">
                <SegmentList><Initialization sourceURL="{media}/video-init"/>
                <SegmentURL media="{media}/video"/></SegmentList></Representation></AdaptationSet>
                <AdaptationSet mimeType="audio/webm" codecs="opus"><Representation id="a">
                <SegmentList><Initialization sourceURL="{media}/{audio}-init"/>
                <SegmentURL media="{media}/{audio}"/></SegmentList></Representation></AdaptationSet>
                </Period>"#
            )
        };
        let prior = period(0, "mono");
        let manifests = [
            format!(r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S">{prior}</MPD>"#),
            format!(r#"<MPD type="static">{prior}{}</MPD>"#, period(2, "stereo")),
        ];
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/capture.mpd", listener.local_addr().unwrap());
        let server = thread::spawn(move || {
            for (manifest, stream) in manifests.into_iter().zip(listener.incoming()) {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{manifest}", manifest.len()).unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(71, url, temp.path().into(), "Video".into());
        let last = run_item(item).expect("record both audio configurations");
        server.join().unwrap();
        assert_eq!(last, temp.path().join("capture (part 2).mkv"));
        for (path, channels) in [(temp.path().join("capture (part 1).mkv"), 1), (last, 2)] {
            let bytes = std::fs::read(path).unwrap();
            assert!(bytes
                .windows(3)
                .any(|value| value == [0x9f, 0x81, channels]));
        }
        let requests = requests.lock().unwrap();
        for path in ["/mono-init", "/stereo-init"] {
            assert_eq!(
                requests.iter().filter(|url| url.as_str() == path).count(),
                1
            );
        }
    }

    #[test]
    fn live_webm_dash_continues_in_numbered_files_when_the_codec_changes() {
        use crate::mkv::tests::LiveWebm;
        use std::io::{BufRead, BufReader};

        let media = LiveWebm::new();
        let vp9 = speed_server(media.media.clone(), 0, Duration::ZERO, 0, false, 0, None);
        let mut av1_media = media.media.clone();
        let offset = av1_media.windows(5).position(|w| w == b"V_VP9").unwrap();
        av1_media[offset..offset + 5].copy_from_slice(b"V_AV1");
        let av1 = speed_server(av1_media, 0, Duration::ZERO, 0, false, 0, None);
        let (index, _) = static_server_log(vec![
            ("/short", "application/octet-stream", media.cues(4)),
            ("/full", "application/octet-stream", media.cues(7)),
        ]);
        let period = |start, url: &str, codec, cues| {
            format!(
                r#"<Period start="PT{start}S"><AdaptationSet mimeType="video/webm" codecs="{codec}">
                <Representation id="v"><BaseURL>{url}</BaseURL><SegmentBase>
                <Initialization range="0-{}"/><RepresentationIndex sourceURL="{index}/{cues}"/>
                </SegmentBase></Representation></AdaptationSet></Period>"#,
                media.init_len - 1
            )
        };
        let initial = format!(
            r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S">{}</MPD>"#,
            period(0, &vp9.url, "vp9", "short"),
        );
        let rollover = format!(
            r#"<MPD type="dynamic" minimumUpdatePeriod="PT1S">{}{}</MPD>"#,
            period(0, &vp9.url, "vp9", "short"),
            period(7, &av1.url, "av01", "short"),
        );
        let final_manifest = format!(
            r#"<MPD type="static">{}{}</MPD>"#,
            period(0, &vp9.url, "vp9", "full"),
            period(7, &av1.url, "av01", "full"),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/capture.mpd", listener.local_addr().unwrap());
        thread::spawn(move || {
            for (mpd, stream) in [initial, rollover, final_manifest]
                .into_iter()
                .zip(listener.incoming())
            {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mpd}", mpd.len()).unwrap();
            }
        });
        let temp = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(68, url, temp.path().into(), "Video".into());
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error | DLState::Stopped,
                    status,
                    ..
                } => {
                    panic!("{status}");
                }
                _ => {}
            }
        };
        let recorded = eng.take_recorded_parts();
        assert_eq!(recorded.len(), 2);
        assert_eq!(recorded[0].id, 68);
        assert_eq!(recorded[0].path, temp.path().join("capture (part 1).mkv"));
        assert_eq!(recorded[0].path, recorded[1].path);
        assert!(recorded[0].bytes < recorded[1].bytes);
        assert_eq!(
            recorded[1].bytes,
            recorded[1].path.metadata().unwrap().len()
        );
        assert!(temp.path().read_dir().unwrap().all(|entry| {
            !entry
                .unwrap()
                .file_name()
                .to_string_lossy()
                .starts_with(".wdm-retired-")
        }));
        assert_eq!(path, temp.path().join("capture (part 2).mkv"));
        let timestamps: Vec<i64> = (0..7).map(|n| n * 1000).collect();
        assert_eq!(
            LiveWebm::recorded_tracks(&recorded[0].path),
            [("V_VP9".into(), timestamps.clone())]
        );
        assert_eq!(
            LiveWebm::recorded_tracks(&path),
            [("V_AV1".into(), timestamps)]
        );
    }

    #[test]
    fn live_webm_dash_recovers_periods_that_publish_clusters_after_rollover() {
        use crate::mkv::tests::LiveWebm;
        use std::io::{BufRead, BufReader};

        for restart in [false, true] {
            let media = LiveWebm::new();
            let serve_media =
                || speed_server(media.media.clone(), 0, Duration::ZERO, 0, false, 0, None);
            let (v1, v2) = (serve_media(), serve_media());
            let (index, index_log) = static_server_log(vec![
                ("/v1-growing", "application/octet-stream", media.cues(4)),
                ("/v2-growing", "application/octet-stream", media.cues(4)),
                ("/v1-final", "application/octet-stream", media.cues(7)),
                ("/v2-final", "application/octet-stream", media.cues(7)),
            ]);
            let period = |start, url: &str, cues| {
                format!(
                    r#"<Period start="PT{start}S"><AdaptationSet mimeType="video/webm" codecs="vp9">
                    <Representation id="v"><BaseURL>{url}</BaseURL><SegmentBase>
                    <Initialization range="0-{}"/><RepresentationIndex sourceURL="{index}/{cues}"/>
                    </SegmentBase></Representation></AdaptationSet></Period>"#,
                    media.init_len - 1,
                )
            };
            let manifest = |kind, periods| {
                format!(r#"<MPD type="{kind}" minimumUpdatePeriod="PT1S">{periods}</MPD>"#)
            };
            let first = period(0, &v1.url, "v1-growing");
            let second = period(7, &v2.url, "v2-growing");
            let initial = manifest("dynamic", first.clone());
            let new_period = manifest("dynamic", first + &second);
            let ended = manifest(
                "static",
                period(0, &v1.url, "v1-final") + &period(7, &v2.url, "v2-final"),
            );
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/capture.mpd", listener.local_addr().unwrap());
            let dir = tempfile::tempdir().unwrap();
            let item = DownloadItem::new(67, url.clone(), dir.path().into(), "Video".into());
            if restart {
                let mut recording = item.clone();
                recording.filename = hls_out_name(&recording.filename, true);
                let mpd = crate::dash::parse_mpd(&new_period, &url).unwrap();
                let cut = media.cluster_starts[3];
                let mut seen = std::collections::HashSet::from(["#live-dash-index".into()]);
                let mut previous: Option<String> = None;
                for (sequence, reps) in mpd.period_reps.iter().enumerate() {
                    let rep = &reps[0];
                    let source = LiveWebmSource::from_reps(rep, None).unwrap();
                    let key = source.key();
                    let position = (sequence * cut) as u64;
                    activate_webm_source(
                        &mut seen,
                        previous.as_deref(),
                        &key,
                        [true, false],
                        (rep, position),
                        None,
                        Some(7000 * sequence as i64),
                    );
                    let ns = webm_resource_namespace(&seen, Some(&key), false).map(str::to_owned);
                    for &start in std::iter::once(&0).chain(&media.cluster_starts[..3]) {
                        seen.insert(format!("#{}", webm_range_id(ns.as_deref(), start as u64)));
                    }
                    seen.insert(format!("{LIVE_WEBM_WRITTEN}{position}/{}", source.video));
                    previous = Some(key);
                }
                let mut bytes = media.media[..cut].repeat(2);
                // A partial write past the checkpoint must disappear on resume.
                bytes.extend_from_slice(&media.media[cut..cut + 12]);
                let part = recording.part_path();
                std::fs::create_dir_all(part.parent().unwrap()).unwrap();
                std::fs::write(part, bytes).unwrap();
                seen.insert(format!("#pos={}", cut * 2));
                save_sidecar_hls(&recording, &seen);
            }
            thread::spawn(move || {
                for (mpd, stream) in [
                    (!restart).then_some(initial),
                    (!restart).then_some(new_period),
                    Some(ended),
                ]
                .into_iter()
                .flatten()
                .zip(listener.incoming())
                {
                    let mut stream = stream.unwrap();
                    let mut reader = BufReader::new(&stream);
                    let mut line = String::new();
                    while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                        line.clear();
                    }
                    write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{mpd}", mpd.len()).unwrap();
                }
            });

            let path = run_item(item).expect("live DASH with a late-published prior period");
            let expected: Vec<_> = (0..14).map(|n| n * 1000).collect();
            assert_eq!(LiveWebm::recorded_timestamps(&path), expected);
            let log = index_log.lock().unwrap();
            let final_old = log.iter().position(|p| p == "/v1-final").unwrap();
            if !restart {
                let first_new = log.iter().position(|p| p == "/v2-growing").unwrap();
                assert!(final_old > first_new);
            }
            for server in [&v1, &v2] {
                let requests = server.log.lock().unwrap();
                for (i, pair) in media.cluster_starts.windows(2).enumerate() {
                    let range = format!("bytes={}-{}", pair[0], pair[1] - 1);
                    assert_eq!(
                        requests
                            .iter()
                            .filter(|(_, r, _)| r.as_ref() == Some(&range))
                            .count(),
                        usize::from(!restart || i >= 3),
                        "{range}, restart={restart}"
                    );
                }
            }
        }
    }

    fn check_independent_live_webm_transitions(restart: bool) {
        use crate::mkv::tests::LiveWebm;
        use std::io::{BufRead, BufReader};

        let video = LiveWebm::lane(true);
        let audio = LiveWebm::lane(false);
        let next_video = LiveWebm::lane_at(true, 1000);
        let next_audio = LiveWebm::lane_at(false, 2000);
        let serve_media = |media: &LiveWebm| {
            speed_server(media.media.clone(), 0, Duration::ZERO, 0, false, 0, None)
        };
        let (v1, a1) = (serve_media(&video), serve_media(&audio));
        let (v2, a2) = (serve_media(&next_video), serve_media(&next_audio));
        let (index, _) = static_server_log(vec![
            ("/v1", "application/octet-stream", video.cues(4)),
            ("/a1", "application/octet-stream", audio.cues(4)),
            (
                "/v2-growing",
                "application/octet-stream",
                next_video.cues(4),
            ),
            ("/a1-growing", "application/octet-stream", audio.cues(6)),
            ("/v2-final", "application/octet-stream", next_video.cues(7)),
            ("/a2", "application/octet-stream", next_audio.cues(7)),
        ]);
        let rep = |lane, codec, mime, media: &str, init_len: usize, index_path, offset| {
            format!(
                r#"<AdaptationSet mimeType="{mime}" codecs="{codec}">
                <SegmentBase timescale="1000"/>
                <Representation id="{lane}"><BaseURL>{media}</BaseURL>
                <SegmentBase presentationTimeOffset="{offset}"><Initialization range="0-{}"/>
                <RepresentationIndex sourceURL="{index}{index_path}"/></SegmentBase>
                </Representation></AdaptationSet>"#,
                init_len - 1,
            )
        };
        let video_rep = |url: &str, file: &LiveWebm, idx, offset| {
            rep("v", "vp9", "video/webm", url, file.init_len, idx, offset)
        };
        let audio_rep = |url: &str, file: &LiveWebm, idx, offset| {
            rep("a", "opus", "audio/webm", url, file.init_len, idx, offset)
        };
        let mpd = |kind, start, video, audio| {
            format!(
                r#"<MPD type="{kind}" minimumUpdatePeriod="PT1S"><Period start="PT{start}S">{video}{audio}</Period></MPD>"#
            )
        };
        let initial = mpd(
            "dynamic",
            0,
            video_rep(&v1.url, &video, "/v1", 0),
            audio_rep(&a1.url, &audio, "/a1", 0),
        );
        let new_video = mpd(
            "dynamic",
            4,
            video_rep(&v2.url, &next_video, "/v2-growing", 1000),
            audio_rep(&a1.url, &audio, "/a1-growing", 4000),
        );
        let new_audio = mpd(
            "static",
            5,
            video_rep(&v2.url, &next_video, "/v2-final", 2000),
            audio_rep(&a2.url, &next_audio, "/a2", 2000),
        );
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let manifest_url = format!("http://{}/live.mpd", listener.local_addr().unwrap());
        let temp = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(66, manifest_url.clone(), temp.path().into(), "Video".into());
        if restart {
            let mut recording = item.clone();
            recording.filename = hls_out_name(&recording.filename, true);
            let first = crate::dash::parse_mpd(&initial, &manifest_url).unwrap();
            let switched = crate::dash::parse_mpd(&new_video, &manifest_url).unwrap();
            let (old_v, old_a) = crate::dash::pick(&first, None).unwrap();
            let (new_v, new_a) = crate::dash::pick(&switched, None).unwrap();
            let old_key = LiveWebmSource::from_reps(old_v, old_a).unwrap().key();
            let new_key = LiveWebmSource::from_reps(new_v, new_a).unwrap().key();
            let mut seen = std::collections::HashSet::new();
            activate_webm_source(
                &mut seen,
                None,
                &old_key,
                [true, true],
                (old_v, 0),
                old_a.map(|rep| (rep, 0)),
                Some(0),
            );
            let video_cut = video.cluster_starts[3];
            let audio_cut = audio.cluster_starts[5];
            activate_webm_source(
                &mut seen,
                Some(&old_key),
                &new_key,
                [true, false],
                (new_v, video_cut as u64),
                new_a.map(|rep| (rep, audio_cut as u64)),
                Some(4000),
            );
            let next_video_cut = next_video.cluster_starts[3];
            let mut video_bytes = video.media[..video_cut].to_vec();
            // The following cluster was written before its checkpoint.
            video_bytes.extend_from_slice(&next_video.media[..next_video.cluster_starts[4]]);
            let part = recording.part_path();
            std::fs::create_dir_all(part.parent().unwrap()).unwrap();
            std::fs::write(&part, video_bytes).unwrap();
            std::fs::write(part.with_extension("wdmha"), &audio.media[..audio_cut]).unwrap();
            for (lane, source, media, count) in [
                ("", &old_key, &video, 3),
                ("", &new_key, &next_video, 3),
                ("a:", &old_key, &audio, 5),
            ] {
                let ns =
                    webm_resource_namespace(&seen, Some(source), lane == "a:").map(str::to_owned);
                for &start in std::iter::once(&0).chain(&media.cluster_starts[..count]) {
                    seen.insert(format!(
                        "{lane}#{}",
                        webm_range_id(ns.as_deref(), start as u64)
                    ));
                }
                seen.insert(format!("{lane}#live-dash-index"));
            }
            seen.insert(format!("#pos={}", video_cut + next_video_cut));
            seen.insert(format!("a:#pos={audio_cut}"));
            save_sidecar_hls(&recording, &seen);
        }
        thread::spawn(move || {
            for (manifest, stream) in [
                (!restart).then_some(initial),
                (!restart).then_some(new_video),
                Some(new_audio),
            ]
            .into_iter()
            .flatten()
            .zip(listener.incoming())
            {
                let mut stream = stream.unwrap();
                let mut reader = BufReader::new(&stream);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 && line != "\r\n" {
                    line.clear();
                }
                write!(stream, "HTTP/1.1 200 OK\r\nContent-Type: application/dash+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{manifest}", manifest.len()).unwrap();
            }
        });

        let out = run_item(item).expect("DASH recording across independent lane transitions");
        let mut tracks = LiveWebm::recorded_tracks(&out);
        tracks.sort_by(|a, b| a.0.cmp(&b.0));
        let video_times: Vec<_> = (0..=10).filter(|&n| n != 3).map(|n| n * 1000).collect();
        let audio_times: Vec<_> = (0..=11).map(|n| n * 1000).collect();
        assert_eq!(
            tracks,
            [
                ("A_OPUS".into(), audio_times),
                ("V_VP9".into(), video_times)
            ]
        );
        // Index parsing can read the initialization again; committed media
        // ranges must never be fetched twice when the other lane gets a new
        // URL.
        for (server, media) in [(&v2, &next_video), (&a1, &audio)] {
            let first_range = format!(
                "bytes={}-{}",
                media.cluster_starts[0],
                media.cluster_starts[1] - 1
            );
            let requests = server.log.lock().unwrap();
            assert_eq!(
                requests
                    .iter()
                    .filter(|(_, range, _)| range.as_ref() == Some(&first_range))
                    .count(),
                usize::from(!restart)
            );
        }
    }

    /// YouTube OTF streams: segment 0 says how many follow (a header or
    /// inside the init segment), then sq=1..=N append in order.
    #[test]
    fn otf_streams_fetch_their_segment_run() {
        assert!(is_otf(
            "https://rr1.googlevideo.com/videoplayback?itag=136&source=yt_otf&expire=1"
        ));
        assert!(!is_otf(
            "https://rr1.googlevideo.com/videoplayback?itag=136&source=yt_otf&sq=3"
        ));
        assert!(!is_otf(
            "https://rr1.googlevideo.com/videoplayback?itag=136&source=youtube"
        ));
        assert!(!is_otf("https://example.com/v?source=yt_otf"));
        assert_eq!(
            otf_segment_count(b"\x00\x00ftyp...Segment-Count: 42\r\nSegment-Durations-Ms: 5000"),
            Some(42)
        );
        for in_body in [false, true] {
            let mut files: Vec<(&'static str, &'static str, Vec<u8>)> = vec![];
            let init: Vec<u8> = if in_body {
                b"INIT|Segment-Count: 3\r\n|".to_vec()
            } else {
                b"INIT|".to_vec()
            };
            files.push(("/otf?source=yt_otf&sq=0", "video/mp4", init.clone()));
            files.push(("/otf?source=yt_otf&sq=1", "video/mp4", b"one|".to_vec()));
            files.push(("/otf?source=yt_otf&sq=2", "video/mp4", b"two|".to_vec()));
            files.push(("/otf?source=yt_otf&sq=3", "video/mp4", b"three".to_vec()));
            files.push((
                "/otf?source=yt_otf&sq=4",
                "video/mp4",
                b"NOT PART OF IT".to_vec(),
            ));
            let (base, log) = static_server_log(files);
            let (base, count_hdr) = if in_body {
                (base, None)
            } else {
                // the count as an HTTP header: a tiny server for sq=0
                let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
                let port = l.local_addr().unwrap().port();
                let up = base.clone();
                thread::spawn(move || {
                    use std::io::{BufRead, BufReader, Write};
                    for s in l.incoming().flatten() {
                        let mut r = BufReader::new(s.try_clone().unwrap());
                        let mut first = String::new();
                        let _ = r.read_line(&mut first);
                        let mut h = String::new();
                        while r.read_line(&mut h).unwrap_or(0) > 2 {
                            h.clear();
                        }
                        let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                        let body = ureq::get(&format!("{up}{path}"))
                            .call()
                            .unwrap()
                            .into_string()
                            .unwrap();
                        let extra = if path.ends_with("sq=0") {
                            "Segment-Count: 3\r\n"
                        } else {
                            ""
                        };
                        let mut w = s;
                        let _ = w.write_all(
                            format!("HTTP/1.1 200 OK\r\n{extra}Content-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len())
                                .as_bytes(),
                        );
                    }
                });
                (format!("http://127.0.0.1:{port}"), Some(()))
            };
            let _ = count_hdr;
            let dir =
                std::env::temp_dir().join(format!("wdm_otf_{}_{in_body}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir).unwrap();
            let item = DownloadItem::new(
                81,
                format!("{base}/otf?source=yt_otf"),
                dir.clone(),
                "General".into(),
            );
            let (tx, _rx) = mpsc::channel();
            let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
            let ctl = Arc::new(TaskCtl {
                cancel: AtomicBool::new(false),
                pause: AtomicBool::new(false),
                downloaded: AtomicU64::new(0),
                item_lim: Limiter::new(0, false),
            });
            let out = dir.join("lane.wdmpv");
            assert!(eng
                .fetch_otf(&item.url, &item, &out, &ctl, &opts_with(false))
                .is_ok());
            let mut want = init.clone();
            want.extend_from_slice(b"one|two|three");
            assert_eq!(std::fs::read(&out).unwrap(), want, "in_body={in_body}");
            assert!(!log.lock().unwrap().iter().any(|p| p.contains("sq=4")));
            assert!(!std::path::Path::new(&format!("{}.sq", out.display())).exists());
            let _ = std::fs::remove_dir_all(&dir);
        }
    }

    /// Subtitles: an HLS SUBTITLES rendition picked from the quality list
    /// (and a subtitle playlist opened directly) becomes one .vtt; so does a
    /// DASH WebVTT track. The rows say "VTT <LANG>".
    #[test]
    fn subtitle_tracks_download_as_one_vtt() {
        let seg = |t: &str, text: &str| {
            format!("WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n\n{t}\n{text}\n")
                .into_bytes()
        };
        let master = concat!(
            "#EXTM3U\n",
            "#EXT-X-MEDIA:TYPE=SUBTITLES,GROUP-ID=\"subs\",NAME=\"Deutsch\",LANGUAGE=\"de\",URI=\"subs/de.m3u8\"\n",
            "#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=640x360,SUBTITLES=\"subs\"\nv/360.m3u8\n",
        );
        let subpl = "#EXTM3U\n#EXT-X-TARGETDURATION:6\n#EXTINF:6,\n0.vtt\n#EXTINF:6,\n1.vtt\n#EXT-X-ENDLIST\n";
        let mpd = r#"<MPD type="static" mediaPresentationDuration="PT12S"><Period>
            <AdaptationSet mimeType="video/mp4"><Representation id="v" bandwidth="1" height="360"><BaseURL>v.mp4</BaseURL></Representation></AdaptationSet>
            <AdaptationSet contentType="text" mimeType="text/vtt" lang="fr"><Representation id="fr" bandwidth="100"><BaseURL>fr.vtt</BaseURL></Representation></AdaptationSet>
            </Period></MPD>"#;
        let files = vec![
            (
                "/h/master.m3u8",
                "application/vnd.apple.mpegurl",
                master.as_bytes().to_vec(),
            ),
            (
                "/h/subs/de.m3u8",
                "application/vnd.apple.mpegurl",
                subpl.as_bytes().to_vec(),
            ),
            (
                "/h/subs/0.vtt",
                "text/vtt",
                seg("00:00:01.000 --> 00:00:02.000", "Hallo"),
            ),
            (
                "/h/subs/1.vtt",
                "text/vtt",
                seg("00:00:07.000 --> 00:00:08.000", "Welt"),
            ),
            ("/d/m.mpd", "application/dash+xml", mpd.as_bytes().to_vec()),
            (
                "/d/fr.vtt",
                "text/vtt",
                b"WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nBonjour\n".to_vec(),
            ),
        ];
        let (base, _log) = static_server_log(files);
        let rows = hls_ladder(master, &format!("{base}/h/master.m3u8"));
        let sub = rows.iter().find(|r| r.subtitle).expect("subtitle row");
        assert_eq!(sub.label, "VTT DE · Deutsch");
        assert_eq!(sub.lang.as_deref(), Some("de"));
        let dir = std::env::temp_dir().join(format!("wdm_subs_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let want = "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nHallo\n\n00:00:07.000 --> 00:00:08.000\nWelt\n";
        // picked from the master's quality list
        let mut item = DownloadItem::new(
            71,
            format!("{base}/h/master.m3u8"),
            dir.clone(),
            "General".into(),
        );
        item.filename = "Film.de.vtt".into();
        item.variant = Some(sub.id.clone());
        let path = run_item(item).expect("subtitle download");
        assert!(path.to_string_lossy().ends_with("Film.de.vtt"), "{path:?}");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
        // the subtitle playlist opened directly
        let mut item = DownloadItem::new(
            72,
            format!("{base}/h/subs/de.m3u8"),
            dir.clone(),
            "General".into(),
        );
        item.filename = "direct.vtt".into();
        let path = run_item(item).expect("direct subtitle playlist");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), want);
        // a DASH text track
        let m = crate::dash::parse_mpd(mpd, &format!("{base}/d/m.mpd")).unwrap();
        let rows = crate::dash::dash_ladder(&m);
        let fr = rows.iter().find(|r| r.subtitle).expect("dash subtitle row");
        assert_eq!((fr.label.as_str(), fr.id.as_str()), ("VTT FR", "fr"));
        let mut item =
            DownloadItem::new(73, format!("{base}/d/m.mpd"), dir.clone(), "General".into());
        item.filename = "Film.fr.vtt".into();
        item.variant = Some("fr".into());
        let path = run_item(item).expect("dash subtitle");
        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "WEBVTT\n\n00:00:01.000 --> 00:00:02.000\nBonjour\n"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A paused DASH download resumes at its last finished segment: the
    /// interrupted segment's partial bytes are dropped and finished segments
    /// aren't fetched again.
    #[test]
    fn dash_native_resumes_at_segment_boundary() {
        let files = dash_files();
        let (init, s1, s2) = (files[1].2.clone(), files[2].2.clone(), files[3].2.clone());
        let (base, log) = static_server_log(files);
        let dir = std::env::temp_dir().join(format!("wdm_dashres_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item =
            DownloadItem::new(52, format!("{base}/d/m.mpd"), dir.clone(), "General".into());
        item.filename = "clip.mp4".into();
        // An earlier run finished init + segment 1, then stopped part-way
        // through segment 2.
        let done_len = (init.len() + s1.len()) as u64;
        std::fs::write(
            item.part_path(),
            [&init[..], &s1[..], b"\x00\x00\x00\x0cmo"].concat(),
        )
        .unwrap();
        let seen: std::collections::HashSet<String> = [
            format!("{base}/d/v1080/init.mp4"),
            format!("{base}/d/v1080/seg-1.m4s"),
            format!("#pos={done_len}"),
        ]
        .into_iter()
        .collect();
        save_sidecar_hls(&item, &seen);
        let path = run_item(item).expect("dash resume");
        assert_eq!(std::fs::read(&path).unwrap(), [init, s1, s2].concat());
        let log = log.lock().unwrap().clone();
        assert_eq!(
            log.iter()
                .filter(|p| p.contains("/v1080/"))
                .cloned()
                .collect::<Vec<_>>(),
            vec!["/d/v1080/seg-2.m4s".to_string()],
            "only the unfinished segment is fetched"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A paused HLS download resumes at its last finished segment too (it
    /// used to restart from zero: the done-list was only saved at the end).
    #[test]
    fn hls_resumes_at_segment_boundary() {
        let init: Vec<u8> = [&[0, 0, 0, 16][..], b"ftypisom", &[0, 0, 2, 0]].concat();
        let s1 = b"\x00\x00\x00\x10moof-segment-one".to_vec();
        let s2 = b"\x00\x00\x00\x10moof-segment-two".to_vec();
        let pl = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MAP:URI=\"init.mp4\"\n#EXTINF:2,\ns1.m4s\n#EXTINF:2,\ns2.m4s\n#EXT-X-ENDLIST\n";
        let (base, log) = static_server_log(vec![
            (
                "/r/pl.m3u8",
                "application/vnd.apple.mpegurl",
                pl.as_bytes().to_vec(),
            ),
            ("/r/init.mp4", "video/mp4", init.clone()),
            ("/r/s1.m4s", "video/iso.segment", s1.clone()),
            ("/r/s2.m4s", "video/iso.segment", s2.clone()),
        ]);
        let dir = std::env::temp_dir().join(format!("wdm_hlsres_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            53,
            format!("{base}/r/pl.m3u8"),
            dir.clone(),
            "General".into(),
        );
        // The name run() gives an HLS item.
        item.filename = hls_filename("pl.m3u8");
        let done_len = (init.len() + s1.len()) as u64;
        std::fs::write(
            item.part_path(),
            [&init[..], &s1[..], b"\x00\x00\x00\x10mo"].concat(),
        )
        .unwrap();
        let seen: std::collections::HashSet<String> = [
            format!("{base}/r/init.mp4"),
            format!("{base}/r/s1.m4s"),
            format!("#pos={done_len}"),
        ]
        .into_iter()
        .collect();
        save_sidecar_hls(&item, &seen);
        let path = run_item(item).expect("hls resume");
        assert_eq!(std::fs::read(&path).unwrap(), [init, s1, s2].concat());
        let log = log.lock().unwrap().clone();
        assert!(
            !log.iter().any(|p| p == "/r/s1.m4s" || p == "/r/init.mp4"),
            "{log:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Resuming a pre-sized part file asks the work volume only for what is
    /// still missing; a destination on another volume needs the whole file.
    #[test]
    fn space_check_counts_what_the_part_already_holds() {
        let dir = std::env::temp_dir().join(format!("wdm_space_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item =
            DownloadItem::new(60, "http://h/f.bin".into(), dir.clone(), "General".into());
        item.filename = "f.bin".into();
        assert_eq!(space_needs(&item, 1000), vec![(dir.clone(), 1000)]);
        std::fs::write(item.part_path(), vec![0u8; 600]).unwrap();
        assert_eq!(space_needs(&item, 1000), vec![(dir.clone(), 400)]);
        // A bigger stale part never underflows.
        assert_eq!(space_needs(&item, 500), vec![(dir.clone(), 0)]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A server ignoring If-Range answers 206 although the file changed
    /// (ETag t0 -> t1). Ask, instead of stitching new bytes onto
    /// old ones; the part file stays untouched.
    #[test]
    fn changed_file_is_asked_about_even_on_206() {
        let body: Vec<u8> = (0..50_000u32).map(|i| (i % 251) as u8).collect();
        let (url, _) = range_server(body.clone(), false);
        let dir = std::env::temp_dir().join(format!("wdm_changed206_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(32, url, dir.clone(), "General".into());
        item.filename = "data.bin".into();
        item.downloaded = 1000;
        item.total = Some(body.len() as u64);
        item.resumable = true;
        item.etag = Some("\"t0\"".into());
        std::fs::write(item.part_path(), &body[..1000]).unwrap();
        let evs = run_until_parked(item.clone());
        assert!(
            evs.iter().any(|e| matches!(
                e,
                EngineEvent::RestartNeeded {
                    id: 32,
                    changed: true
                }
            )),
            "asked about the changed file"
        );
        assert!(!evs
            .iter()
            .any(|e| matches!(e, EngineEvent::Complete { .. })));
        assert_eq!(std::fs::read(item.part_path()).unwrap(), &body[..1000]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A finished file that can't be moved into place is an error, never
    /// "Complete" judged by whatever already sits at the destination (on a
    /// Redownload, the old file).
    #[test]
    fn unmovable_finish_is_an_error_not_complete() {
        let body = vec![5u8; 10_000];
        let base = static_server(vec![("/f/data.bin", "application/octet-stream", body)]);
        let dir = std::env::temp_dir().join(format!("wdm_nomove_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            33,
            format!("{base}/f/data.bin"),
            dir.clone(),
            "General".into(),
        );
        item.filename = "data.bin".into();
        item.overwrite = true;
        // The destination is a non-empty folder: no rename can replace it.
        std::fs::create_dir_all(item.save_path().join("blocker")).unwrap();
        let evs = run_until_parked(item);
        assert!(
            evs.iter().any(|e| matches!(e,
                EngineEvent::State { state: DLState::Error, status, .. } if status.contains("couldn't be moved"))),
            "move failure reported"
        );
        assert!(!evs
            .iter()
            .any(|e| matches!(e, EngineEvent::Complete { .. })));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// An audio-only WebM a server sends whole is saved byte for byte. The
    /// in-place normalising remux (which drops chapters/tags/attachments and
    /// reads the whole file into memory) is only for results stitched from
    /// stream pieces.
    #[test]
    fn served_audio_webm_is_kept_byte_for_byte() {
        let frames: Vec<(i64, bool)> = (0..20).map(|i| (i * 20, true)).collect();
        let webm = crate::mkv::tests::synth_webm("A_OPUS", false, &frames);
        let base = static_server(vec![("/m/song.webm", "audio/webm", webm.clone())]);
        let (got, _) = download_via_engine(format!("{base}/m/song.webm"), 1, "weba");
        assert_eq!(got, webm);
    }

    /// A DASH video+audio pair the muxer refuses still completes: the video
    /// is the download and the audio is saved beside it as
    /// `<name>.audio.m4a`, not an Error with both lanes hidden in the parts
    /// folder.
    #[test]
    fn dash_refused_mux_keeps_video_and_saves_audio_beside() {
        let mpd = r#"<?xml version="1.0"?>
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT4S">
  <Period>
    <AdaptationSet mimeType="video/mp4" contentType="video">
      <SegmentTemplate timescale="1" duration="2" initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/seg-$Number$.m4s"/>
      <Representation id="v480" bandwidth="900000" width="854" height="480" codecs="avc1.4d401e"/>
    </AdaptationSet>
    <AdaptationSet mimeType="audio/mp4" contentType="audio">
      <SegmentTemplate timescale="1" duration="2" initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/seg-$Number$.m4s"/>
      <Representation id="a128" bandwidth="128000" codecs="mp4a.40.2"/>
    </AdaptationSet>
  </Period>
</MPD>"#;
        let init = |tag: &str| [&[0, 0, 0, 16][..], b"ftypisom", tag.as_bytes()].concat();
        let (vi, v1, v2) = (
            init("S0480"),
            b"\x00\x00\x00\x0cmoofSD-1".to_vec(),
            b"\x00\x00\x00\x0cmoofSD-2".to_vec(),
        );
        let (ai, a1, a2) = (
            init("AU128"),
            b"\x00\x00\x00\x0cmoofAU-1".to_vec(),
            b"\x00\x00\x00\x0cmoofAU-2".to_vec(),
        );
        let base = static_server(vec![
            ("/e/m.mpd", "application/dash+xml", mpd.as_bytes().to_vec()),
            ("/e/v480/init.mp4", "video/mp4", vi.clone()),
            ("/e/v480/seg-1.m4s", "video/iso.segment", v1.clone()),
            ("/e/v480/seg-2.m4s", "video/iso.segment", v2.clone()),
            ("/e/a128/init.mp4", "audio/mp4", ai.clone()),
            ("/e/a128/seg-1.m4s", "audio/iso.segment", a1.clone()),
            ("/e/a128/seg-2.m4s", "audio/iso.segment", a2.clone()),
        ]);
        let dir = std::env::temp_dir().join(format!("wdm_dashkeep_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item =
            DownloadItem::new(55, format!("{base}/e/m.mpd"), dir.clone(), "General".into());
        item.filename = "clip.mp4".into();
        let path = run_item(item).expect("the video still completes");
        assert_eq!(std::fs::read(&path).unwrap(), [vi, v1, v2].concat());
        assert_eq!(
            std::fs::read(dir.join("clip.audio.m4a")).expect("audio saved beside"),
            [ai, a1, a2].concat()
        );
        assert!(
            !std::fs::read_dir(&dir)
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".wdmha")),
            "no hidden audio lane left"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A live recording whose playlist disappears without an ENDLIST (the
    /// broadcast ended, the network dropped) keeps what was recorded and
    /// completes; it used to end in Error.
    #[test]
    fn live_hls_keeps_the_recording_when_the_playlist_goes_away() {
        use std::io::{BufRead, BufReader, Write};
        let seg = |k: u8| -> Vec<u8> {
            let mut p = vec![0u8; 188 * 2];
            p[0] = 0x47;
            p[188] = 0x47;
            p[5] = k;
            p
        };
        let (s0, s1) = (seg(1), seg(2));
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let served = Arc::new(AtomicUsize::new(0));
        let (b0, b1, served2) = (s0.clone(), s1.clone(), served.clone());
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (b0, b1, served) = (b0.clone(), b1.clone(), served2.clone());
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                    }
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let (code, ct, body): (&str, &str, Vec<u8>) = match path.as_str() {
                        // Live (no ENDLIST) until both segments went out,
                        // then gone.
                        "/lv/pl.m3u8" if served.load(Ordering::SeqCst) == 0 => (
                            "200 OK",
                            "application/vnd.apple.mpegurl",
                            b"#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXT-X-MEDIA-SEQUENCE:0\n#EXTINF:1,\ns0.ts\n#EXTINF:1,\ns1.ts\n".to_vec(),
                        ),
                        "/lv/s0.ts" => ("200 OK", "video/mp2t", b0),
                        "/lv/s1.ts" => {
                            served.store(1, Ordering::SeqCst);
                            ("200 OK", "video/mp2t", b1)
                        }
                        _ => ("404 Not Found", "text/plain", vec![]),
                    };
                    let mut w = s;
                    let _ = w.write_all(
                        format!(
                            "HTTP/1.1 {code}\r\nContent-Type: {ct}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            body.len()
                        )
                        .as_bytes(),
                    );
                    let _ = w.write_all(&body);
                });
            }
        });
        let dir = std::env::temp_dir().join(format!("wdm_livegone_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            56,
            format!("{base}/lv/pl.m3u8"),
            dir.clone(),
            "General".into(),
        );
        item.filename = "live.ts".into();
        let mut o = opts_with(false);
        o.retries = 1;
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, o);
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(30))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error | DLState::Stopped,
                    status,
                    ..
                } => panic!("recording lost: {status}"),
                _ => {}
            }
        };
        assert_eq!(std::fs::read(&path).unwrap(), [s0, s1].concat());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A signed CDN re-mints every segment URL on each playlist fetch.
    /// Finished segments are remembered by media sequence number (and the
    /// init section by its address without the query), so a resume against
    /// freshly signed URLs continues instead of appending the whole stream
    /// again.
    #[test]
    fn hls_resume_survives_resigned_segment_urls() {
        let init: Vec<u8> = [&[0, 0, 0, 16][..], b"ftypisom", &[0, 0, 2, 0]].concat();
        let s1 = b"\x00\x00\x00\x10moof-segment-one".to_vec();
        let s2 = b"\x00\x00\x00\x10moof-segment-two".to_vec();
        // Today's playlist: same media, new signatures.
        let pl = "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXT-X-MEDIA-SEQUENCE:7\n#EXT-X-MAP:URI=\"init.mp4?sig=B\"\n#EXTINF:2,\ns1.m4s?sig=B\n#EXTINF:2,\ns2.m4s?sig=B\n#EXT-X-ENDLIST\n";
        let (base, log) = static_server_log(vec![
            (
                "/q/pl.m3u8",
                "application/vnd.apple.mpegurl",
                pl.as_bytes().to_vec(),
            ),
            ("/q/init.mp4?sig=B", "video/mp4", init.clone()),
            ("/q/s1.m4s?sig=B", "video/iso.segment", s1.clone()),
            ("/q/s2.m4s?sig=B", "video/iso.segment", s2.clone()),
        ]);
        let p = hls_parse(pl, &format!("{base}/q/pl.m3u8"));
        assert_eq!(
            p.ids,
            vec![
                format!("map={base}/q/init.mp4"),
                "sq=7".into(),
                "sq=8".into()
            ]
        );
        let dir = std::env::temp_dir().join(format!("wdm_hlsresign_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            54,
            format!("{base}/q/pl.m3u8"),
            dir.clone(),
            "General".into(),
        );
        item.filename = hls_filename("pl.m3u8");
        // Yesterday's run (signature A) finished the init + segment 7.
        let done_len = (init.len() + s1.len()) as u64;
        std::fs::write(
            item.part_path(),
            [&init[..], &s1[..], b"\x00\x00\x00\x10mo"].concat(),
        )
        .unwrap();
        let seen: std::collections::HashSet<String> = [
            format!("#map={base}/q/init.mp4"),
            "#sq=7".to_string(),
            format!("#pos={done_len}"),
        ]
        .into_iter()
        .collect();
        save_sidecar_hls(&item, &seen);
        let path = run_item(item).expect("hls resume");
        assert_eq!(std::fs::read(&path).unwrap(), [init, s1, s2].concat());
        let log = log.lock().unwrap().clone();
        assert!(
            !log.iter()
                .any(|p| p.starts_with("/q/s1.m4s") || p.starts_with("/q/init.mp4")),
            "{log:?}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opt-in check against a real stream (not run by default):
    /// `WDM_LIVE_URL=<m3u8|mpd> [WDM_LIVE_VARIANT=<id>] cargo test -p wdm
    /// --lib live_stream_download -- --ignored --nocapture`. Prints the
    /// quality list, then downloads and reports the file it produced.
    #[test]
    #[ignore]
    fn live_stream_download() {
        let Ok(url) = std::env::var("WDM_LIVE_URL") else {
            return;
        };
        let ladder = media_ladder(&serde_json::json!({"url": url}));
        println!("ladder: {}", serde_json::to_string_pretty(&ladder).unwrap());
        let dir = std::env::temp_dir().join(format!("wdm_live_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(77, url, dir.clone(), "General".into());
        item.filename = "live-check.mp4".into();
        item.variant = std::env::var("WDM_LIVE_VARIANT").ok();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(300))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let len = std::fs::metadata(&path).unwrap().len();
        println!(
            "saved {} ({} bytes, {})",
            path.display(),
            len,
            Engine::sniff_container(&path)
        );
        assert!(len > 0);
    }

    /// HLS test server: `/p/pl.m3u8` lists `n` segments `/p/s{i}.ts`.
    /// Segment `i` answers after `delay(i)` ms; above `conn_limit`
    /// simultaneous segment requests it refuses with 503; segments in
    /// `flaky` serve an HTML error page the first time. Returns the base
    /// URL, the peak concurrency, the refusal count and the request log.
    #[allow(clippy::type_complexity)]
    fn hls_server(
        segs: Vec<Vec<u8>>,
        delay: fn(usize) -> u64,
        conn_limit: usize,
        flaky: Vec<usize>,
    ) -> (
        String,
        Arc<AtomicUsize>,
        Arc<AtomicUsize>,
        Arc<Mutex<Vec<String>>>,
    ) {
        use std::io::{BufRead, BufReader, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://127.0.0.1:{}", l.local_addr().unwrap().port());
        let mut pl = String::from("#EXTM3U\n#EXT-X-TARGETDURATION:2\n");
        for i in 0..segs.len() {
            pl.push_str(&format!("#EXTINF:2,\ns{i}.ts\n"));
        }
        pl.push_str("#EXT-X-ENDLIST\n");
        let segs = Arc::new(segs);
        let active = Arc::new(AtomicUsize::new(0));
        let peak = Arc::new(AtomicUsize::new(0));
        let refused = Arc::new(AtomicUsize::new(0));
        let log = Arc::new(Mutex::new(Vec::new()));
        let failed_once = Arc::new(Mutex::new(std::collections::HashSet::new()));
        let flaky = Arc::new(flaky);
        let pl = Arc::new(pl);
        let (peak2, refused2, log2) = (peak.clone(), refused.clone(), log.clone());
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (segs, active, peak, refused, log) = (
                    segs.clone(),
                    active.clone(),
                    peak2.clone(),
                    refused2.clone(),
                    log2.clone(),
                );
                let (failed_once, flaky, pl) = (failed_once.clone(), flaky.clone(), pl.clone());
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut first = String::new();
                    if r.read_line(&mut first).is_err() {
                        return;
                    }
                    loop {
                        let mut h = String::new();
                        if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                            break;
                        }
                    }
                    let path = first.split_whitespace().nth(1).unwrap_or("/").to_string();
                    let mut w = s;
                    if path == "/p/pl.m3u8" {
                        let _ = w.write_all(
                            format!(
                                "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                pl.len(),
                                pl
                            )
                            .as_bytes(),
                        );
                        return;
                    }
                    let Some(i) = path
                        .strip_prefix("/p/s")
                        .and_then(|p| p.strip_suffix(".ts"))
                        .and_then(|p| p.parse::<usize>().ok())
                    else {
                        let _ = w.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    };
                    let now = active.fetch_add(1, Ordering::SeqCst) + 1;
                    if conn_limit > 0 && now > conn_limit {
                        active.fetch_sub(1, Ordering::SeqCst);
                        refused.fetch_add(1, Ordering::SeqCst);
                        let _ = w.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                        return;
                    }
                    peak.fetch_max(now, Ordering::SeqCst);
                    log.lock().unwrap().push(path.clone());
                    thread::sleep(Duration::from_millis(delay(i)));
                    if flaky.contains(&i) && failed_once.lock().unwrap().insert(i) {
                        let page = b"<html>busy</html>";
                        let _ = w.write_all(
                            format!("HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", page.len()).as_bytes(),
                        );
                        let _ = w.write_all(page);
                    } else {
                        let body = &segs[i];
                        let _ = w.write_all(
                            format!("HTTP/1.1 200 OK\r\nContent-Type: video/mp2t\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).as_bytes(),
                        );
                        let _ = w.write_all(body);
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        (base, peak, refused, log)
    }

    /// MPEG-TS-looking segments of different sizes (sync byte first).
    fn ts_segments(n: usize) -> Vec<Vec<u8>> {
        (0..n)
            .map(|i| {
                let len = 20_000 + i * 3_001;
                (0..len)
                    .map(|k| {
                        if k % 188 == 0 {
                            0x47
                        } else {
                            (k * 7 + i * 13) as u8
                        }
                    })
                    .collect()
            })
            .collect()
    }

    /// Segments download several at a time but land in playlist order,
    /// even when later ones finish first — and the whole stream takes a
    /// fraction of the one-at-a-time time.
    #[test]
    fn hls_parallel_keeps_order_and_is_faster() {
        let segs = ts_segments(12);
        let want: Vec<u8> = segs.concat();
        // Later segments answer sooner: completion order is reversed.
        let (base, peak, _, _) = hls_server(segs, |i| 60 + (12 - i as u64) * 25, 0, vec![]);
        let (got, took) = download_via_engine(format!("{base}/p/pl.m3u8"), 8, "hlspar");
        assert!(got == want, "joined stream out of order");
        let p = peak.load(Ordering::SeqCst);
        assert!(p >= 4, "peak {p} — segments should overlap");
        // One at a time this is ~2.7 s of server delay alone.
        assert!(took < Duration::from_millis(1600), "took {took:?}");
    }

    /// A server that serves two connections at once: refusals shrink the
    /// pool instead of failing the download.
    #[test]
    fn hls_parallel_backs_off_to_server_limit() {
        let segs = ts_segments(10);
        let want: Vec<u8> = segs.concat();
        let (base, peak, refused, _) = hls_server(segs, |_| 40, 2, vec![]);
        let (got, _) = download_via_engine(format!("{base}/p/pl.m3u8"), 8, "hlslim");
        assert!(got == want, "joined stream differs");
        assert!(peak.load(Ordering::SeqCst) <= 2);
        let r = refused.load(Ordering::SeqCst);
        assert!(
            r < 20,
            "{r} refusals — the pool should shrink after the first ones"
        );
    }

    /// An HTML error page in the middle of the run is retried, never
    /// spliced into the media.
    #[test]
    fn hls_parallel_retries_an_error_page() {
        let segs = ts_segments(8);
        let want: Vec<u8> = segs.concat();
        let (base, _, _, log) = hls_server(segs, |_| 10, 0, vec![5]);
        let (got, _) = download_via_engine(format!("{base}/p/pl.m3u8"), 4, "hlsflaky");
        assert!(got == want, "error page leaked into the stream");
        let n5 = log
            .lock()
            .unwrap()
            .iter()
            .filter(|p| *p == "/p/s5.ts")
            .count();
        assert_eq!(n5, 2, "segment 5 fetched again after its error page");
    }

    /// Resume with several segments left: finished segments aren't
    /// fetched again and the interrupted tail is dropped.
    #[test]
    fn hls_parallel_resumes_after_finished_segments() {
        let segs = ts_segments(10);
        let want: Vec<u8> = segs.concat();
        let (base, _, _, log) = hls_server(segs.clone(), |_| 5, 0, vec![]);
        let dir = std::env::temp_dir().join(format!("wdm_hlspres_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            61,
            format!("{base}/p/pl.m3u8"),
            dir.clone(),
            "General".into(),
        );
        item.filename = hls_filename("pl.m3u8");
        let done: Vec<u8> = segs[..4].concat();
        std::fs::write(item.part_path(), [&done[..], &segs[4][..1000]].concat()).unwrap();
        let mut seen: std::collections::HashSet<String> =
            (0..4).map(|i| format!("{base}/p/s{i}.ts")).collect();
        seen.insert(format!("#pos={}", done.len()));
        save_sidecar_hls(&item, &seen);
        let path = run_item(item).expect("hls resume");
        assert!(
            std::fs::read(&path).unwrap() == want,
            "resumed stream differs"
        );
        let log = log.lock().unwrap().clone();
        for i in 0..4 {
            assert!(
                !log.contains(&format!("/p/s{i}.ts")),
                "s{i} refetched: {log:?}"
            );
        }
        assert_eq!(log.len(), 6, "{log:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opt-in: a YouTube video+audio pair resolved entirely by WDM
    /// (`crate::youtube`, no helper tools) downloads and merges through
    /// the engine. `WDM_LIVE_YT=<video id> cargo test -p wdm --lib
    /// live_youtube_pair -- --ignored --nocapture` (set WDM_DATA_DIR to a
    /// temp dir to keep the player cache out of the real data folder).
    #[test]
    #[ignore]
    fn live_youtube_pair() {
        let Ok(id) = std::env::var("WDM_LIVE_YT") else {
            return;
        };
        let d =
            crate::youtube::player_data(&crate::youtube::agent(), &id, None, 0).expect("formats");
        let ad = d["streamingData"]["adaptiveFormats"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let len = |f: &serde_json::Value| {
            f["contentLength"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(u64::MAX)
        };
        let pick = |kind: &str, env_name: &str| {
            let wanted = std::env::var(env_name)
                .ok()
                .and_then(|v| v.parse::<u64>().ok());
            ad.iter()
                .filter(|f| f["url"].is_string())
                .filter(|f| f["mimeType"].as_str().unwrap_or("").starts_with(kind))
                .filter(|f| wanted.is_none_or(|itag| f["itag"].as_u64() == Some(itag)))
                .min_by_key(|f| len(f))
                .cloned()
                .expect("format")
        };
        // WDM_LIVE_YT_KIND=webm picks a VP9/Opus pair (Matroska output);
        // WDM_LIVE_YT_VITAG/WDM_LIVE_YT_AITAG select exact lanes.
        let kind = std::env::var("WDM_LIVE_YT_KIND").unwrap_or_else(|_| "mp4".into());
        let (v, a) = (
            pick(&format!("video/{kind}"), "WDM_LIVE_YT_VITAG"),
            pick(&format!("audio/{kind}"), "WDM_LIVE_YT_AITAG"),
        );
        println!(
            "video itag {} ({} B), audio itag {} ({} B)",
            v["itag"],
            len(&v),
            a["itag"],
            len(&a)
        );
        let dir = std::env::temp_dir().join(format!("wdm_ytpair_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            78,
            v["url"].as_str().unwrap().to_string(),
            dir.clone(),
            "General".into(),
        );
        item.filename = "yt-pair.mp4".into();
        item.audio_url = Some(a["url"].as_str().unwrap().to_string());
        item.yt_vid = Some(id);
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(120))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let bytes = std::fs::metadata(&path).unwrap().len();
        println!(
            "saved {} ({} bytes, {})",
            path.display(),
            bytes,
            Engine::sniff_container(&path)
        );
        assert!(bytes > 0);
    }

    /// Opt-in arbitrary video+audio pair (`WDM_LIVE_AV_VIDEO`,
    /// `WDM_LIVE_AV_AUDIO`, optional `WDM_LIVE_AV_REFERER`): exercises the
    /// same paired lanes used by site-extracted DASH media without coupling
    /// the test to one site's API.
    #[test]
    #[ignore]
    fn live_av_pair() {
        let (Ok(video), Ok(audio)) = (
            std::env::var("WDM_LIVE_AV_VIDEO"),
            std::env::var("WDM_LIVE_AV_AUDIO"),
        ) else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("wdm_avpair_live_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(79, video, dir.clone(), "General".into());
        item.filename = std::env::var("WDM_LIVE_AV_NAME").unwrap_or_else(|_| "av-pair.mp4".into());
        item.audio_url = Some(audio);
        item.referer = std::env::var("WDM_LIVE_AV_REFERER").ok();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let mut opts = opts_with(false);
        opts.ua = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/143.0.0.0 Safari/537.36".into();
        eng.start(item, opts);
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(180))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let bytes = std::fs::metadata(&path).unwrap().len();
        println!(
            "saved {} ({} bytes, {})",
            path.display(),
            bytes,
            Engine::sniff_container(&path)
        );
        assert!(bytes > 0);
    }

    /// Opt-in progressive YouTube download. Unlike the pair test this goes
    /// through probing and the parallel Range-segment engine.
    #[test]
    #[ignore]
    fn live_youtube_progressive() {
        let Ok(id) = std::env::var("WDM_LIVE_YT") else {
            return;
        };
        let d =
            crate::youtube::player_data(&crate::youtube::agent(), &id, None, 0).expect("formats");
        let len = |f: &serde_json::Value| {
            f["contentLength"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(u64::MAX)
        };
        let mut candidates = d["streamingData"]["formats"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if candidates.is_empty() {
            let kind = std::env::var("WDM_LIVE_YT_KIND").unwrap_or_else(|_| "video/".into());
            candidates = d["streamingData"]["adaptiveFormats"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|f| f["mimeType"].as_str().unwrap_or("").starts_with(&kind))
                .collect();
        }
        let mut format = candidates
            .into_iter()
            .filter(|f| f["url"].is_string())
            .filter(|f| {
                std::env::var("WDM_LIVE_YT_VITAG")
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .is_none_or(|itag| f["itag"].as_u64() == Some(itag))
            })
            .min_by_key(|f| len(f))
            .expect("video format");
        // Diagnostics can force a legacy/windowed client without changing
        // production client selection: WDM_LIVE_YT_CLIENT=ANDROID.
        if let Ok(client) = std::env::var("WDM_LIVE_YT_CLIENT") {
            format["url"] = serde_json::json!(crate::youtube::stream_url_with_client(
                &crate::youtube::agent(),
                &id,
                format["itag"].as_u64().unwrap(),
                None,
                0,
                Some(&client),
            )
            .expect("forced client stream"));
        }
        println!("single video itag {} ({} B)", format["itag"], len(&format));
        let dir = std::env::temp_dir().join(format!("wdm_ytsingle_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            79,
            format["url"].as_str().unwrap().to_string(),
            dir.clone(),
            "General".into(),
        );
        item.filename = "yt-progressive.mp4".into();
        item.yt_vid = Some(id);
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(120))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let bytes = std::fs::metadata(&path).unwrap().len();
        println!("saved {} ({} bytes)", path.display(), bytes);
        assert_eq!(bytes, len(&format));
    }

    /// Opt-in live googlevideo resume check. Seed one checkpointed partial
    /// prefix, invalidate the signed URL, then require the probe to re-mint
    /// at the checkpointed byte position rather than restarting or losing
    /// the sidecar.
    #[test]
    #[ignore]
    fn live_youtube_resume_after_link_expires() {
        let Ok(id) = std::env::var("WDM_LIVE_YT") else {
            return;
        };
        let d =
            crate::youtube::player_data(&crate::youtube::agent(), &id, None, 0).expect("formats");
        let len = |f: &serde_json::Value| {
            f["contentLength"]
                .as_str()
                .and_then(|s| s.parse::<u64>().ok())
                .unwrap_or(u64::MAX)
        };
        let format = d["streamingData"]["adaptiveFormats"]
            .as_array()
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter(|f| f["url"].is_string())
            .filter(|f| f["mimeType"].as_str().unwrap_or("").starts_with("video/mp4"))
            .filter(|f| {
                std::env::var("WDM_LIVE_YT_VITAG")
                    .ok()
                    .and_then(|v| v.parse::<u64>().ok())
                    .is_none_or(|itag| f["itag"].as_u64() == Some(itag))
            })
            .min_by_key(|f| len(f))
            .expect("video format");
        let signed = format["url"].as_str().unwrap().to_string();
        let total = len(&format);
        let dir = std::env::temp_dir().join(format!("wdm_ytresume_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // Seed a real prefix from this object, then a sidecar that claims
        // exactly those bytes. The rest of the pre-sized part is unwritten.
        let have = 256 * 1024u64;
        let range = format!("bytes=0-{}", have - 1);
        let resp = crate::youtube::agent()
            .get(&signed)
            .set("Range", &range)
            .call()
            .expect("seed range");
        assert_eq!(resp.status(), 206);
        let mut prefix = Vec::new();
        resp.into_reader()
            .take(have)
            .read_to_end(&mut prefix)
            .expect("seed body");
        assert_eq!(prefix.len() as u64, have);

        let mut broken_url = url::Url::parse(&signed).unwrap();
        let kept: Vec<(String, String)> = broken_url
            .query_pairs()
            .filter(|(name, _)| name != "sig")
            .map(|(name, value)| (name.into_owned(), value.into_owned()))
            .collect();
        broken_url
            .query_pairs_mut()
            .clear()
            .extend_pairs(kept.iter().map(|(name, value)| (name.as_str(), value.as_str())));

        let mut item = DownloadItem::new(
            76,
            broken_url.into(),
            dir.clone(),
            "General".into(),
        );
        item.filename = "yt-resume.mp4".into();
        item.yt_vid = Some(id);
        item.total = Some(total);
        item.resumable = true;
        item.downloaded = have;
        item.resume_address = Some(signed.clone());
        {
            let mut file = OpenOptions::new()
                .create(true)
                .write(true)
                .truncate(true)
                .open(item.part_path())
                .unwrap();
            file.write_all(&prefix).unwrap();
            file.set_len(total).unwrap();
        }
        let mut segs = plan_segments(total, 4);
        for seg in &mut segs {
            seg.pos = seg.start;
        }
        segs[0].pos = have;
        save_sidecar_segments(&item, &segs);

        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item.clone(), opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(120))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let bytes = std::fs::read(&path).unwrap();
        assert_eq!(bytes.len() as u64, total);
        assert_eq!(&bytes[..have as usize], prefix.as_slice());
        println!(
            "resumed {} ({} bytes) after discarding the signed URL",
            path.display(),
            bytes.len()
        );
    }

    /// Opt-in live SABR check. `WDM_LIVE_YT_SABR` points at a local JSON
    /// capture with the browser playback endpoint, ustreamer config, format
    /// metadata, video id and user agent. The capture is machine-local and
    /// deliberately not a fixture: it contains a signed playback address.
    #[test]
    #[ignore]
    fn live_youtube_sabr() {
        let Ok(capture) = std::env::var("WDM_LIVE_YT_SABR") else {
            return;
        };
        let data: serde_json::Value =
            serde_json::from_slice(&std::fs::read(capture).expect("capture")).expect("json");
        let pick = |kind: &str, env_name: &str, default_itag: u64| {
            let wanted = std::env::var(env_name)
                .ok()
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(default_itag);
            data["formats"]
                .as_array()
                .expect("formats")
                .iter()
                .find(|f| {
                    f["itag"].as_u64() == Some(wanted)
                        && f["mimeType"]
                            .as_str()
                            .unwrap_or("")
                            .starts_with(kind)
                })
                .cloned()
                .expect("format")
        };
        let (v, a) = (pick("video/", "WDM_LIVE_YT_VITAG", 160), pick("audio/", "WDM_LIVE_YT_AITAG", 140));
        let format = |f: &serde_json::Value| crate::engine::sabr::Format {
            itag: f["itag"].as_u64().unwrap() as u32,
            modified: f["lastModified"]
                .as_str()
                .unwrap()
                .parse()
                .expect("lastModified"),
            tags: f["xtags"].as_str().unwrap_or("").into(),
            mime: f["mimeType"]
                .as_str()
                .unwrap()
                .split(';')
                .next()
                .unwrap()
                .into(),
            height: f["height"].as_u64().unwrap_or(0) as u32,
        };
        let spec = crate::engine::SabrRequest {
            config: data["config"].as_str().expect("config").into(),
            video: Some(format(&v)),
            audio: format(&a),
        };
        let dir = std::env::temp_dir().join(format!("wdm_ytsabr_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(
            80,
            data["url"].as_str().expect("url").into(),
            dir.clone(),
            "General".into(),
        );
        item.filename = format!("yt-sabr.{}", spec.extension());
        item.user_agent = data["userAgent"].as_str().map(str::to_string);
        item.cookies = data["cookies"].as_str().map(str::to_string);
        item.cookie_host = data["cookie_url"]
            .as_str()
            .map(crate::util::host_of)
            .filter(|h| !h.is_empty());
        item.yt_vid = data["videoId"].as_str().map(str::to_string);
        item.sabr = Some(spec);
        println!(
            "sabr video itag {} ({} B), audio itag {} ({} B)",
            v["itag"],
            v["contentLength"].as_str().unwrap_or("?"),
            a["itag"],
            a["contentLength"].as_str().unwrap_or("?")
        );
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(180))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let bytes = std::fs::metadata(&path).unwrap().len();
        println!("saved {} ({} bytes)", path.display(), bytes);
        assert!(bytes > 1024 * 1024);
    }

    /// Opt-in: record a live DASH stream for `WDM_LIVE_SECS` (default 20)
    /// seconds, press Stop, and expect a finished file (stop-and-save).
    /// `WDM_LIVE_DASH=<live .mpd> cargo test -p wdm --lib
    /// live_dash_record -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn live_dash_record() {
        let Ok(url) = std::env::var("WDM_LIVE_DASH") else {
            return;
        };
        let secs: u64 = std::env::var("WDM_LIVE_SECS")
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(20);
        let dir = std::env::temp_dir().join(format!("wdm_livedash_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut item = DownloadItem::new(79, url, dir.clone(), "General".into());
        item.filename = "live.mp4".into();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        eng.start(item, opts_with(false));
        let until = Instant::now() + Duration::from_secs(secs);
        let mut stopped = false;
        let path = loop {
            match rx.recv_timeout(Duration::from_secs(1)) {
                Ok(EngineEvent::Complete { path, .. }) => break path,
                Ok(EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                }) => panic!("failed: {status}"),
                _ => {}
            }
            if !stopped && Instant::now() > until {
                eng.stop(79);
                stopped = true;
            }
            assert!(
                Instant::now() < until + Duration::from_secs(120),
                "no file after stop"
            );
        };
        let bytes = std::fs::metadata(&path).unwrap().len();
        println!(
            "saved {} ({} bytes, {})",
            path.display(),
            bytes,
            Engine::sniff_container(&path)
        );
        assert!(bytes > 0);
    }

    /// Regression: eight readers blocked on one gate must not bank grants
    /// and release them all at once. The 50 ms slack is shared by all readers.
    #[test]
    fn limiter_paces_synchronized_socket_reads() {
        use std::sync::Barrier;

        struct ReadyTogether<'a>(&'a Barrier, mpsc::Sender<()>);
        impl Read for ReadyTogether<'_> {
            fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
                self.1.send(()).unwrap();
                self.0.wait();
                let n = buf.len().min(8192);
                buf[..n].fill(1);
                Ok(n)
            }
        }

        let global = Limiter::new(0, false);
        let ctl = pacing_task(Some(500));
        let gate = Barrier::new(9);
        let (ready, entered) = mpsc::channel();
        let (finished, completed) = mpsc::channel();
        thread::scope(|scope| {
            for _ in 0..8 {
                let mut reader = ReadyTogether(&gate, ready.clone());
                let finished = finished.clone();
                let (global, ctl) = (&global, &ctl);
                scope.spawn(move || {
                    let mut buf = [0; CHUNK];
                    let n = global.read_paced(&mut reader, &mut buf, ctl).unwrap();
                    finished.send((Instant::now(), n)).unwrap();
                });
            }
            for _ in 0..8 {
                entered.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            let at = Instant::now();
            gate.wait();
            let mut last = at;
            for _ in 0..8 {
                let (done, n) = completed.recv_timeout(Duration::from_secs(5)).unwrap();
                assert_eq!(n, 8192);
                last = last.max(done);
            }
            // At most 25 KiB was banked, so releasing 64 KiB takes at least 78 ms.
            assert!(last.duration_since(at) >= Duration::from_millis(70));
        });
    }

    /// DIAGNOSTIC: sample the metered speed of a real internet download
    /// capped at 500 KB/s — run with WDM_LIVE_URL set.
    #[test]
    fn capped_live_series_diag() {
        let Ok(url) = std::env::var("WDM_LIVE_URL") else {
            return;
        };
        let dir = std::env::temp_dir().join(format!("wdm_livediag_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let mut opts = opts_with(false);
        opts.max_conn = 8;
        let mut item = DownloadItem::new(9, url, dir.clone(), "General".into());
        item.speed_limit_kbs = Some(500);
        eng.start(item, opts);
        let t0 = Instant::now();
        let mut series: Vec<(u128, u64)> = Vec::new();
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        loop {
            match rx.recv_timeout(Duration::from_secs(20)) {
                Ok(EngineEvent::Complete { .. }) => break,
                Ok(EngineEvent::Progress { downloaded, speed, .. }) => {
                    series.push((t0.elapsed().as_millis(), speed));
                    let _ = downloaded;
                }
                Ok(EngineEvent::State { state: DLState::Error, status, .. }) => panic!("failed: {status}"),
                Err(_) => break,
                _ => {}
            }
            if std::time::Instant::now() > deadline {
                break;
            }
        }
        let vals: Vec<f64> = series.iter().filter(|(ms, _)| *ms > 8000).map(|(_, sp)| *sp as f64 / 1024.0).collect();
        println!("LIVE n={} min={:.1} max={:.1} mean={:.1}", vals.len(),
            vals.iter().cloned().fold(f64::INFINITY, f64::min),
            vals.iter().cloned().fold(0.0f64, f64::max),
            vals.iter().sum::<f64>() / vals.len().max(1) as f64);
        println!("LIVE series: {:?}", vals.iter().map(|v| (v * 10.0).round() / 10.0).collect::<Vec<_>>());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A capped download from a server with bandwidth to spare must sit AT
    /// the cap — neither below it (short socket reads must not incinerate
    /// budget) nor above it in bursts (blocked workers must not bank grants
    /// and release them together). Charging after each read and a trailing
    /// meter window keep the measured rate inside a tight band.
    #[test]
    fn capped_download_sits_at_the_cap() {
        let body: Vec<u8> = (0..(8u32 << 20))
            .map(|i| (i.wrapping_mul(5) ^ (i >> 9)) as u8)
            .collect();
        // unlimited send rate, no connection cap
        let srv = speed_server(body.clone(), 100, Duration::ZERO, u64::MAX / 4, false, 0, None);
        let dir = tempfile::tempdir().unwrap();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let mut opts = opts_with(false);
        opts.max_conn = 8;
        let mut item = DownloadItem::new(9, srv.url.clone(), dir.path().to_owned(), "General".into());
        item.speed_limit_kbs = Some(500);
        eng.start(item, opts);
        let t0 = Instant::now();
        let mut series: Vec<(u128, u64, u64)> = Vec::new();
        let path = loop {
            match rx.recv_timeout(Duration::from_secs(30)).expect("engine stalled") {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::Progress { downloaded, speed, .. } => {
                    series.push((t0.elapsed().as_millis(), downloaded, speed));
                }
                EngineEvent::State { state: DLState::Error, status, .. } => panic!("failed: {status}"),
                _ => {}
            }
        };
        // After the 3 s ramp, check both sides of the cap on the rolling meter.
        if std::env::var("DIAG_SERIES").is_ok() {
            for (ms, dl, sp) in &series {
                println!("SERIES {ms} {dl} {:.1}", *sp as f64 / 1024.0);
            }
        }
        let total_dl = series.last().unwrap().1;
        let steady: Vec<f64> = series
            .iter()
            .filter(|(ms, dl, _)| *ms > 3000 && *dl < total_dl - 512 * 1024)
            .map(|(_, _, sp)| *sp as f64 / 1024.0)
            .collect();
        assert!(!steady.is_empty(), "no steady-state samples in {series:?}");
        let worst = steady.iter().cloned().fold(f64::INFINITY, f64::min);
        assert!(
            worst >= 480.0,
            "capped at 500 KB/s but windows dipped to {worst:.1} KB/s (series: {steady:?})"
        );
        assert!(
            steady.iter().all(|&rate| rate <= 530.0),
            "capped transfer burst: {steady:?}"
        );
        // And the long-run average is the cap, not a lossy fraction of it:
        // total bytes moved per total time across the steady stretch.
        let (m0, d0, _) = series.iter().find(|(ms, _, _)| *ms > 3000).unwrap();
        let (m1, d1, _) = series.last().unwrap();
        let avg = (*d1 - d0) as f64 / (*m1 - m0) as f64 * 1000.0 / 1024.0;
        assert!(
            (490.0..=512.0).contains(&avg),
            "long-run rate {avg:.1} KB/s against a 500 KB/s cap"
        );
        assert_eq!(
            std::fs::read(&path).unwrap(),
            body,
            "completed file bytes differ from the served body"
        );
    }

    pub(super) fn download_via_engine(url: String, max_conn: u8, tag: &str) -> (Vec<u8>, Duration) {
        let dir = std::env::temp_dir().join(format!("wdm_{}_{}", tag, std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let mut opts = opts_with(false);
        opts.max_conn = max_conn;
        let t0 = Instant::now();
        eng.start(
            DownloadItem::new(9, url, dir.clone(), "General".into()),
            opts,
        );
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let took = t0.elapsed();
        let got = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        (got, took)
    }

    /// A server that supports ranges but never says how big the file is:
    /// the probe's `206` carries `Content-Range: bytes 0-0/*` and a
    /// one-byte Content-Length. The size stays unknown (it used to come
    /// out as 1 byte), the download runs as one open-ended stream, and
    /// an interrupted stream resumes with `Range: bytes=N-`.
    #[test]
    fn unknown_size_206_streams_and_resumes_open_ended() {
        use std::io::{BufRead, BufReader, Write as _};
        let body: Vec<u8> = (0..300_000u32).map(|i| (i ^ (i >> 9)) as u8).collect();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/stream.bin", l.local_addr().unwrap());
        let ranges = Arc::new(Mutex::new(Vec::<String>::new()));
        let rg = ranges.clone();
        let b2 = body.clone();
        std::thread::spawn(move || {
            // The probe's GET is the first full request, and its body
            // is the download stream — that one dies halfway.
            // One thread per connection: the engine holds the probe's
            // body unread while it opens a second connection for the
            // resumability check, so serving inline in the accept loop
            // deadlocks once the unread stream outgrows the socket
            // buffers (FreeBSD's are small enough for that, the Windows
            // and Linux loopbacks are not).
            let full_gets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let rg = rg.clone();
                let b2 = b2.clone();
                let full_gets = full_gets.clone();
                std::thread::spawn(move || {
                    let mut range = String::new();
                    loop {
                        let mut h = String::new();
                        if rd.read_line(&mut h).is_err() || h.trim().is_empty() {
                            break;
                        }
                        if h.to_ascii_lowercase().starts_with("range:") {
                            range = h[6..].trim().to_string();
                        }
                    }
                    rg.lock().unwrap().push(range.clone());
                    if range == "bytes=0-0" {
                        let _ = s.write_all(b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 0-0/*\r\nContent-Length: 1\r\nConnection: close\r\n\r\n");
                        let _ = s.write_all(&b2[..1]);
                        return;
                    }
                    let from: usize = range
                        .strip_prefix("bytes=")
                        .and_then(|r| r.trim_end_matches('-').parse().ok())
                        .unwrap_or(0);
                    // Chunked, no length: a stream that stops before the
                    // last chunk is a broken download, not the file's end.
                    let head = if from > 0 {
                        format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-*/*\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n")
                    } else {
                        "HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
                            .to_string()
                    };
                    let _ = s.write_all(head.as_bytes());
                    let gets = if from == 0 {
                        full_gets.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1
                    } else {
                        0
                    };
                    let end = if from == 0 && gets == 1 {
                        b2.len() / 2
                    } else {
                        b2.len()
                    };
                    for ch in b2[from..end].chunks(16 * 1024) {
                        let _ = s.write_all(format!("{:x}\r\n", ch.len()).as_bytes());
                        let _ = s.write_all(ch);
                        let _ = s.write_all(b"\r\n");
                    }
                    if end == b2.len() {
                        let _ = s.write_all(b"0\r\n\r\n");
                    }
                });
            }
        });
        let (got, _) = download_via_engine(url, 8, "nosize");
        assert_eq!(got.len(), body.len(), "the whole file, not 1 byte");
        assert_eq!(got, body);
        let rs = ranges.lock().unwrap().clone();
        assert!(
            rs.iter()
                .any(|r| r.starts_with("bytes=") && r.ends_with('-') && r != "bytes=0-"),
            "resumed open-ended: {rs:?}"
        );
    }

    /// A signed address that expired (403) is refreshed through the
    /// address the browser started from: it redirects to a fresh one and
    /// the download completes from there.
    #[test]
    fn expired_signed_url_refreshes_through_orig_url() {
        use std::io::{BufRead, BufReader, Write as _};
        let body: Vec<u8> = (0..200_000u32).map(|i| (i ^ (i >> 5)) as u8).collect();
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let base = format!("http://{}", l.local_addr().unwrap());
        let b2 = body.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { continue };
                let mut rd = BufReader::new(s.try_clone().unwrap());
                let mut first = String::new();
                let _ = rd.read_line(&mut first);
                let mut range = String::new();
                loop {
                    let mut h = String::new();
                    if rd.read_line(&mut h).is_err() || h.trim().is_empty() {
                        break;
                    }
                    if h.to_ascii_lowercase().starts_with("range:") {
                        range = h[6..].trim().to_string();
                    }
                }
                let head_only = first.starts_with("HEAD ");
                let path = first.split_whitespace().nth(1).unwrap_or("").to_string();
                if path.starts_with("/start") {
                    let _ = s.write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: /file?sig=new\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                if !path.contains("sig=new") {
                    let _ = s.write_all(
                        b"HTTP/1.1 403 Forbidden\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                    );
                    continue;
                }
                let (from, to) = range
                    .strip_prefix("bytes=")
                    .and_then(|r| r.split_once('-'))
                    .map(|(a, b)| {
                        let a: usize = a.parse().unwrap_or(0);
                        let b: usize = b.parse().unwrap_or(b2.len() - 1).min(b2.len() - 1);
                        (a, b)
                    })
                    .unwrap_or((0, b2.len() - 1));
                let head = if range.is_empty() {
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nAccept-Ranges: bytes\r\nConnection: close\r\n\r\n",
                        b2.len()
                    )
                } else {
                    format!(
                        "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{to}/{}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        b2.len(),
                        to + 1 - from
                    )
                };
                let _ = s.write_all(head.as_bytes());
                if !head_only {
                    let _ = s.write_all(if range.is_empty() {
                        &b2[..]
                    } else {
                        &b2[from..=to]
                    });
                }
            }
        });
        let dir = std::env::temp_dir().join(format!("wdm_origurl_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let mut it = DownloadItem::new(
            9,
            format!("{base}/file?sig=old"),
            dir.clone(),
            "General".into(),
        );
        it.filename = "file.bin".into();
        it.orig_url = Some(format!("{base}/start"));
        eng.start(it, opts_with(false));
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let got = std::fs::read(&path).unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(got, body);
    }

    /// A session cookie set on the first response must ride on every
    /// later connection — otherwise the server refuses the extra
    /// segments and the whole download fails.
    #[test]
    fn segmented_download_replays_server_cookie() {
        let body: Vec<u8> = (0..(3u32 << 20)).map(|i| (i ^ (i >> 7)) as u8).collect();
        let server = range_server_limited(body.clone(), true, 0, false);
        let (got, _) = download_via_engine(server.url, 8, "cookie");
        assert_eq!(got, body);
        assert!(
            server.cookie_ranges.load(Ordering::SeqCst) >= 2,
            "the cookie must reach the segment requests"
        );
    }

    /// A host that serves only 2 connections at once: the engine backs
    /// off to what the server accepts instead of hammering it with 503s,
    /// and a refused piece isn't a failed download.
    #[test]
    fn segmented_backs_off_to_server_connection_limit() {
        let body: Vec<u8> = (0..(4u32 << 20))
            .map(|i| (i.wrapping_mul(7) ^ (i >> 11)) as u8)
            .collect();
        let server = range_server_limited(body.clone(), false, 2, false);
        let (got, _) = download_via_engine(server.url, 16, "limit");
        assert_eq!(got, body);
        assert!(server.peak.load(Ordering::SeqCst) <= 2);
        let r = server.refused.load(Ordering::SeqCst);
        assert!(
            r <= 12,
            "{r} refusals — the ramp should stop growing once refused"
        );
    }

    /// The server listens on IPv4 only and the URL says `localhost`:
    /// IPv6-first connects made every connection wait for Windows to
    /// refuse `::1` (~2 s each — a 4-hop redirect chain took 16 s).
    #[test]
    fn localhost_url_skips_the_ipv6_stall() {
        let body: Vec<u8> = (0..(1u32 << 20)).map(|i| (i ^ (i >> 5)) as u8).collect();
        let (url, _) = range_server(body.clone(), false);
        let url = url.replace("127.0.0.1", "localhost");
        let (got, took) = download_via_engine(url, 4, "lh");
        assert_eq!(got, body);
        assert!(
            took < Duration::from_millis(1800),
            "localhost download took {took:?}"
        );
    }

    /// Server-side Digest check, written straight from RFC 2617 so the
    /// client code isn't graded by itself: tester / s3cret, realm "dl".
    fn digest_ok(request_line: &str, authz: &str) -> bool {
        let Some(rest) = authz.strip_prefix("Digest ") else {
            return false;
        };
        let mut f = std::collections::HashMap::new();
        for part in rest.split(", ") {
            if let Some((k, v)) = part.split_once('=') {
                f.insert(k.trim().to_string(), v.trim().trim_matches('"').to_string());
            }
        }
        let g = |k: &str| f.get(k).cloned().unwrap_or_default();
        let mut it = request_line.split_whitespace();
        let (method, path) = (it.next().unwrap_or(""), it.next().unwrap_or(""));
        let md = |s: String| format!("{:x}", md5::compute(s.as_bytes()));
        let ha1 = md("tester:dl:s3cret".to_string());
        let ha2 = md(format!("{}:{}", method, path));
        let want = md(format!(
            "{}:{}:{}:{}:{}:{}",
            ha1,
            g("nonce"),
            g("nc"),
            g("cnonce"),
            g("qop"),
            ha2
        ));
        g("username") == "tester"
            && g("uri") == path
            && g("nonce") == "srv-n0nce"
            && g("response") == want
    }

    /// Every connection to a Digest-protected file answers the challenge.
    #[test]
    fn digest_protected_download_succeeds() {
        let body: Vec<u8> = (0..(2u32 << 20))
            .map(|i| (i.wrapping_mul(13) ^ (i >> 3)) as u8)
            .collect();
        let server = range_server_limited(body.clone(), false, 0, true);
        let url = server.url.replace("http://", "http://tester:s3cret@");
        let (got, _) = download_via_engine(url, 4, "digest");
        assert_eq!(got, body);
        assert!(
            server.peak.load(Ordering::SeqCst) >= 2,
            "still segmented under Digest"
        );
    }

    #[test]
    fn merge_set_cookies_keeps_pairs_only() {
        let resp: ureq::Response = "HTTP/1.1 200 OK\r\nSet-Cookie: a=2; Path=/\r\nSet-Cookie: b=3; HttpOnly; Secure\r\nSet-Cookie: junk\r\nSet-Cookie: =x\r\n\r\n"
            .parse()
            .unwrap();
        let mut jar = vec!["a=1".to_string()];
        merge_set_cookies(&mut jar, &resp);
        // Attributes dropped, a re-set name replaces the old value, and
        // nameless or valueless junk never reaches a Cookie header.
        assert_eq!(jar, vec!["a=2".to_string(), "b=3".to_string()]);
    }

    /// A small file over a fast link must not crawl behind the ramp:
    /// pieces start as soon as a slot is free (old engine: one new
    /// connection per 400 ms → ~6 s for 2 MiB on loopback).
    #[test]
    fn segmented_small_file_is_fast_and_exact() {
        let body: Vec<u8> = (0..(2u32 << 20))
            .map(|i| (i.wrapping_mul(31) ^ (i >> 9)) as u8)
            .collect();
        let (url, peak) = range_server(body.clone(), false);
        let dir = std::env::temp_dir().join(format!("wdm_seg_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (tx, rx) = mpsc::channel();
        let eng = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let item = DownloadItem::new(7, url, dir.clone(), "General".into());
        let mut opts = opts_with(false);
        opts.max_conn = 16;
        let t0 = Instant::now();
        eng.start(item, opts);
        let path = loop {
            match rx
                .recv_timeout(Duration::from_secs(20))
                .expect("engine stalled")
            {
                EngineEvent::Complete { path, .. } => break path,
                EngineEvent::State {
                    state: DLState::Error,
                    status,
                    ..
                } => panic!("failed: {status}"),
                _ => {}
            }
        };
        let took = t0.elapsed();
        assert_eq!(std::fs::read(&path).unwrap(), body);
        assert!(
            took < Duration::from_secs(3),
            "2 MiB on loopback took {took:?}"
        );
        let p = peak.load(Ordering::SeqCst);
        assert!(p >= 2, "pieces should overlap (peak {p})");
        assert!(p <= 16, "never more than max_conn (peak {p})");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
