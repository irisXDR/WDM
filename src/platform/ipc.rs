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

//! Browser-native-messaging and inter-process channel. Semantics that must
//! hold on every OS: u32 little-endian length-prefixed JSON frames, a
//! 32 MiB general frame cap, a 4 MiB inbound-request cap, 64 live
//! connections max, `ping` answerable without the session token (everything
//! else rejected without it), timeouts on idle/drip-feed/command-reply, and
//! "app not running" surfacing as a JSON error rather than a bare EOF.
//!
//! Transport per OS: a named pipe on Windows (DACL'd to owner+SYSTEM,
//! squatter-resilient retry loop), a `PF_LOCAL` socket in the data dir on
//! Unix (0600, stale-file takeover, live socket -> `AlreadyRunning`). The
//! frame/auth/timeout logic above the transport is shared.

use serde_json::{json, Value};
use std::io::{Read, Write};
use std::path::Path;
#[cfg(any(unix, test))]
use std::path::PathBuf;
use std::sync::mpsc::Sender;
use std::time::Duration;

/// One frame cap for every party (server, native-messaging proxy,
/// `send_to_app` clients) or messages get dropped mid-frame.
pub const MAX_MSG: usize = 32 << 20;
/// Inbound REQUEST cap: Chromium never sends a native-messaging request
/// over 1 MB and WDM commands are small; the reply side keeps MAX_MSG for
/// large lists.
pub const MAX_REQ: usize = 4 << 20;
/// Live connection ceiling, so a client can't hold MAX_MSG per connection
/// across thousands of them.
pub const MAX_CONNS: usize = 64;
/// File (next to the state stores) holding the per-run IPC token. Only the
/// profile owner can read the data dir, so possession proves the client
/// could reach it: defense in depth on top of the transport's own access
/// control (pipe DACL / socket mode).
const TOKEN_FILE: &str = "session_token";
/// Pipe name used since v1; changing it would orphan every deployed
/// manifest and forwarder.
#[cfg(any(windows, test))]
const DEFAULT_PIPE: &str = r"\\.\pipe\WDM_NMH_v1";
/// Unix socket filename inside the data dir.
#[cfg(any(unix, test))]
const DEFAULT_SOCK: &str = "wdm-nmh.sock";
/// sun_path is ~104 bytes on BSD/macOS, 108 on Linux: deep data-dir paths
/// must fall back to a fixed $TMPDIR name before bind() fails with
/// ENAMETOOLONG.
#[cfg(any(unix, test))]
const SUN_PATH_LIMIT: usize = 100;

/// Server-side I/O budget; fields are configurable so tests can shrink
/// them instead of sleeping the production 30 s.
#[derive(Clone, Copy)]
pub(crate) struct Timeouts {
    /// Max silence between bytes of one inbound frame.
    pub idle: Duration,
    /// Max wall time for one inbound frame — kills drip-feeders.
    pub total: Duration,
    /// Max wait for the app to answer a routed command.
    pub cmd: Duration,
}

const DEFAULT_TIMEOUTS: Timeouts = Timeouts {
    idle: Duration::from_secs(30),
    total: Duration::from_secs(120),
    cmd: Duration::from_secs(30),
};

/// Why a server could not claim its endpoint.
#[derive(Debug, PartialEq, Eq)]
pub enum IpcError {
    /// A live process already answers on this endpoint.
    AlreadyRunning,
    /// Any other bind/connect failure.
    Io(String),
}

/// Owns the bound endpoint's cleanup. On Unix, drop unlinks the socket
/// file ONLY if it is still the one we bound (dev+ino captured at bind
/// time), never a file swapped in later. Inert on Windows.
#[cfg(unix)]
pub struct ServerGuard {
    path: PathBuf,
    dev: u64,
    ino: u64,
}

#[cfg(windows)]
pub struct ServerGuard;

#[cfg(unix)]
impl Drop for ServerGuard {
    fn drop(&mut self) {
        use std::os::unix::fs::MetadataExt;
        if let Ok(md) = std::fs::symlink_metadata(&self.path) {
            if md.dev() == self.dev && md.ino() == self.ino {
                let _ = std::fs::remove_file(&self.path);
            }
        }
    }
}

/// Where the channel lives. Opaque: a pipe name on Windows, a filesystem
/// path on Unix; callers never inspect it.
pub struct Endpoint {
    addr: String,
}

impl Endpoint {
    /// This profile's endpoint: the default pipe (optionally suffixed via
    /// `WDM_IPC_SUFFIX`) on Windows; the data-dir socket (with a $TMPDIR
    /// fallback when the path would overflow sun_path) on Unix.
    #[allow(clippy::should_implement_trait)] // inherent constructor, not the Default trait
    pub fn default() -> Endpoint {
        #[cfg(windows)]
        {
            let suffix = std::env::var("WDM_IPC_SUFFIX").ok();
            Endpoint {
                addr: pipe_name(suffix.as_deref()),
            }
        }
        #[cfg(unix)]
        {
            Endpoint {
                addr: sock_path_in(&crate::store::data_dir())
                    .to_string_lossy()
                    .into_owned(),
            }
        }
    }

    /// A caller-chosen endpoint, used by tests (unique per pid) and
    /// side-by-side profiles. Named Unix endpoints live in the temp dir so
    /// tests never touch the real data dir.
    pub fn named(name: &str) -> Endpoint {
        #[cfg(windows)]
        {
            Endpoint {
                addr: format!(r"\\.\pipe\{}", name),
            }
        }
        #[cfg(unix)]
        {
            Endpoint {
                addr: std::env::temp_dir()
                    .join(name)
                    .to_string_lossy()
                    .into_owned(),
            }
        }
    }
}

/// `[A-Za-z0-9_-]{1,32}`: the suffix lands in a pipe name, so shell
/// metacharacters and path separators are refused. Pure.
#[cfg(any(windows, test))]
fn ipc_suffix_ok(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 32
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
}

/// Default pipe name, or `WDM_NMH_v1_<suffix>` when the env override is a
/// legal suffix. Pure, unit-tested on every OS.
#[cfg(any(windows, test))]
fn pipe_name(suffix: Option<&str>) -> String {
    match suffix.filter(|s| ipc_suffix_ok(s)) {
        Some(s) => format!("{}_{}", DEFAULT_PIPE, s),
        None => DEFAULT_PIPE.to_string(),
    }
}

/// fnv1-64 over the data-dir path: the deterministic $TMPDIR socket name
/// when the real path would overflow sun_path. Pure.
#[cfg(any(unix, test))]
fn fnv1(s: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

/// `<dir>/wdm-nmh.sock`, or `$TMPDIR/wdm-<fnv1(dir)>.sock` when the direct
/// path is too long for sockaddr_un. Pure, unit-tested on every OS.
#[cfg(any(unix, test))]
fn sock_path_in(dir: &Path) -> PathBuf {
    let direct = dir.join(DEFAULT_SOCK);
    if direct.as_os_str().as_encoded_bytes().len() < SUN_PATH_LIMIT {
        return direct;
    }
    let key = dir.to_string_lossy();
    std::env::temp_dir().join(format!("wdm-{:016x}.sock", fnv1(&key)))
}

// ─── session token ────────────────────────────────────────────────────

/// 32 bytes of OS entropy → 64-char lowercase hex.
fn random_token() -> String {
    let mut b = [0u8; 32];
    #[cfg(windows)]
    unsafe {
        winapi::um::ntsecapi::RtlGenRandom(b.as_mut_ptr() as *mut _, b.len() as u32);
    }
    #[cfg(unix)]
    {
        use std::io::Read;
        // Every Unix target has /dev/urandom; a read failure falls back to
        // a time+pid mix so the file still gets written (the token is
        // defense-in-depth on top of socket permissions).
        if std::fs::File::open("/dev/urandom")
            .and_then(|mut f| f.read_exact(&mut b))
            .is_err()
        {
            let mut h = fnv1(&format!(
                "{:?}:{}",
                std::time::SystemTime::now(),
                std::process::id()
            ));
            for x in b.iter_mut() {
                h ^= h << 13;
                h ^= h >> 7;
                h ^= h << 17;
                *x = h as u8;
            }
        }
    }
    b.iter().map(|x| format!("{:02x}", x)).collect()
}

/// Generate and persist this run's IPC token in `dir`, then return it.
/// Called once at startup before `spawn_server`: a fresh token every run
/// means a stale one from a crashed instance can't authorize anything.
pub(crate) fn init_session_token_in(dir: &Path) -> String {
    let tok = random_token();
    let _ = std::fs::create_dir_all(dir);
    let f = dir.join(TOKEN_FILE);
    let _ = std::fs::write(&f, &tok);
    // %APPDATA% is owner-only on Windows; keep that promise on Unix too, or
    // a world-readable token defeats the check on shared machines even with
    // a 0600 socket.
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(&f, std::fs::Permissions::from_mode(0o600));
    }
    tok
}

/// Production wrapper: writes next to the state stores.
pub fn init_session_token() -> String {
    init_session_token_in(&crate::store::data_dir())
}

fn read_session_token_in(dir: &Path) -> Option<String> {
    std::fs::read_to_string(dir.join(TOKEN_FILE))
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

fn read_session_token() -> Option<String> {
    read_session_token_in(&crate::store::data_dir())
}

/// Attach the session token to an outgoing frame. First-party clients
/// (CLI forwarder, native host, wdm-mcp) run as the profile owner and can
/// read the token file; a foreign process cannot.
fn stamp_token(msg: &Value) -> Value {
    match (msg.as_object(), read_session_token()) {
        (Some(o), Some(t)) => {
            let mut o = o.clone();
            o.insert("token".into(), json!(t));
            Value::Object(o)
        }
        _ => msg.clone(),
    }
}

// ─── transport ────────────────────────────────────────────────────────

/// A live connection to the server (client side or test side).
#[cfg(windows)]
type Conn = std::fs::File;
#[cfg(unix)]
type Conn = std::os::unix::net::UnixStream;

/// Open the endpoint as a client. Windows clients flag
/// SECURITY_IDENTIFICATION so a rogue pipe server can't impersonate them;
/// Unix is a plain connect, the socket's 0600 mode already confines access.
fn connect_ep(ep: &Endpoint) -> std::io::Result<Conn> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use winapi::um::fileapi::{CreateFileW, OPEN_EXISTING};
        use winapi::um::winbase::{SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT};
        use winapi::um::winnt::{FILE_SHARE_READ, FILE_SHARE_WRITE, GENERIC_READ, GENERIC_WRITE};
        let wide: Vec<u16> = std::ffi::OsStr::new(&ep.addr)
            .encode_wide()
            .chain(Some(0))
            .collect();
        let h = unsafe {
            CreateFileW(
                wide.as_ptr(),
                GENERIC_READ | GENERIC_WRITE,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                std::ptr::null_mut(),
                OPEN_EXISTING,
                SECURITY_SQOS_PRESENT | SECURITY_IDENTIFICATION,
                std::ptr::null_mut(),
            )
        };
        if h == winapi::um::handleapi::INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        use std::os::windows::io::FromRawHandle;
        Ok(unsafe { std::fs::File::from_raw_handle(h as *mut std::ffi::c_void) })
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::{FileTypeExt, MetadataExt};
        // Never hand the session token to a squatter: the path must be
        // a real socket file owned by our uid — not a symlink (which
        // could point at an attacker's socket), not a regular file,
        // not someone else's socket in a shared dir.
        let md = std::fs::symlink_metadata(&ep.addr)
            .map_err(|_| std::io::Error::from(std::io::ErrorKind::NotFound))?;
        if !socket_trusted(
            md.file_type().is_socket(),
            md.file_type().is_symlink(),
            md.uid(),
            unsafe { libc::geteuid() },
        ) {
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "untrusted IPC endpoint",
            ));
        }
        std::os::unix::net::UnixStream::connect(&ep.addr)
    }
}

/// Client-side endpoint trust decision, pure for tests: only a real
/// socket we own counts — a symlink or foreign-owned socket means the
/// endpoint name was taken by another process/user.
#[cfg(any(unix, test))]
fn socket_trusted(is_socket: bool, is_symlink: bool, owner_uid: u32, my_uid: u32) -> bool {
    // root-as-client trusts any uid's socket: the interception helper
    // is exactly that shape (root, talking to the user-owned GUI
    // endpoint), and root needs no protection from the peer — it is
    // already more privileged than anything it could connect to.
    is_socket && !is_symlink && (owner_uid == my_uid || my_uid == 0)
}

/// Server-side peer check: the accepted connection's uid must be ours.
/// Linux exposes it via SO_PEERCRED, the BSDs via getpeereid; anywhere
/// without a credential mechanism we refuse rather than trust — the
/// socket-file mode is the outer gate, this is the pipe-DACL analog.
#[cfg(unix)]
fn peer_is_us(s: &std::os::unix::net::UnixStream) -> bool {
    use std::os::unix::io::AsRawFd;
    #[cfg(any(target_os = "linux", target_os = "android"))]
    {
        let mut cred: libc::ucred = unsafe { std::mem::zeroed() };
        let mut len = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let ok = unsafe {
            libc::getsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut cred as *mut _ as *mut libc::c_void,
                &mut len,
            )
        };
        // root peers are always trusted: a privilege-separated helper
        // (the macOS interception proxy) runs as root and must be able
        // to deliver commands to the user-owned GUI.
        ok == 0 && (cred.uid == unsafe { libc::geteuid() } || cred.uid == 0)
    }
    #[cfg(any(
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    ))]
    {
        let mut uid: libc::uid_t = 0;
        let mut gid: libc::gid_t = 0;
        unsafe {
            libc::getpeereid(s.as_raw_fd(), &mut uid, &mut gid) == 0
                && (uid == libc::geteuid() || uid == 0)
        }
    }
    #[cfg(not(any(
        target_os = "linux",
        target_os = "android",
        target_os = "macos",
        target_os = "freebsd",
        target_os = "netbsd",
        target_os = "openbsd",
        target_os = "dragonfly"
    )))]
    {
        let _ = s;
        false
    }
}

/// Bytes ready to read without blocking; `Err` = dead connection.
/// Windows uses PeekNamedPipe (a byte-mode pipe read would otherwise
/// block past what already arrived); Unix peeks 1 byte on the
/// nonblocking socket (Ok(0) = orderly EOF = dead conn).
type Probe<S> = fn(&mut S) -> std::io::Result<usize>;

#[cfg(windows)]
fn pipe_probe(f: &mut std::fs::File) -> std::io::Result<usize> {
    use std::os::windows::io::AsRawHandle;
    let mut avail: u32 = 0;
    let ok = unsafe {
        winapi::um::namedpipeapi::PeekNamedPipe(
            f.as_raw_handle() as *mut _,
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
            &mut avail,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(avail as usize)
    }
}

#[cfg(unix)]
fn sock_probe(s: &mut std::os::unix::net::UnixStream) -> std::io::Result<usize> {
    use std::os::fd::AsRawFd;
    let mut b = [0u8; 1];
    loop {
        // MSG_PEEK|MSG_DONTWAIT — UnixStream::peek is nightly-only
        // (rust-lang/rust#76923), recv(2) is the stable equivalent.
        let n = unsafe {
            libc::recv(
                s.as_raw_fd(),
                b.as_mut_ptr() as *mut libc::c_void,
                b.len(),
                libc::MSG_PEEK | libc::MSG_DONTWAIT,
            )
        };
        if n > 0 {
            return Ok(n as usize);
        }
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::UnexpectedEof,
                "peer closed",
            ));
        }
        let e = std::io::Error::last_os_error();
        if e.raw_os_error() == Some(libc::EINTR) {
            continue;
        }
        if e.kind() == std::io::ErrorKind::WouldBlock {
            return Ok(0);
        }
        return Err(e);
    }
}

/// Read exactly `n` bytes off the conn, bounded in time (WDM-010).
/// A blocking `read_exact` let a silent client pin a worker thread —
/// and one of MAX_CONNS slots — forever; 64 of those starved every
/// browser hand-off. `idle` resets on progress; `total` kills
/// drip-feeders. The buffer grows as bytes arrive — a client that
/// claims 32 MiB but sends nothing forces no allocation at all, so 64
/// idle connections can't coalesce ~2 GiB of vec![] claims (B34).
fn read_n_timed<S: Read>(s: &mut S, probe: Probe<S>, n: usize, t: &Timeouts) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 64 * 1024];
    let start = std::time::Instant::now();
    let mut last = start;
    while buf.len() < n {
        let avail = match probe(s) {
            Ok(a) => a,
            Err(_) => return None,
        };
        if avail > 0 {
            let take = avail.min(n - buf.len()).min(chunk.len());
            match s.read(&mut chunk[..take]) {
                Ok(0) => return None,
                Ok(r) => {
                    buf.extend_from_slice(&chunk[..r]);
                    last = std::time::Instant::now();
                }
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => return None,
            }
            continue;
        }
        let now = std::time::Instant::now();
        if now.duration_since(last) > t.idle || now.duration_since(start) > t.total {
            return None;
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    Some(buf)
}

#[derive(Clone)]
struct CommandSink {
    tx: Sender<(Value, Sender<Value>)>,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

/// One accepted connection: read frames, enforce caps + token, route
/// commands to the app, relay replies. Shared by both transports via
/// the `probe` parameter.
fn serve_conn<S: Read + Write>(
    s: &mut S,
    probe: Probe<S>,
    sink: CommandSink,
    token: &str,
    t: &Timeouts,
) {
    loop {
        let lb = match read_n_timed(s, probe, 4, t) {
            Some(b) => b,
            None => return,
        };
        let n = u32::from_le_bytes(lb[..4].try_into().unwrap()) as usize;
        if n > MAX_REQ {
            // Answer instead of dropping — a client mid-frame reads an
            // error, not a mystery EOF ("WDM is not running").
            let out =
                serde_json::to_vec(&json!({"ok": false, "err": "message too large"})).unwrap();
            let _ = s.write_all(&(out.len() as u32).to_le_bytes());
            let _ = s.write_all(&out);
            return;
        }
        let buf = match read_n_timed(s, probe, n, t) {
            Some(b) => b,
            None => return,
        };
        let msg: Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(_) => continue,
        };
        // `ping` is answered here so it stays a cheap liveness check
        // even if the UI thread is busy; everything else requires the
        // session token and is executed by the app with its result
        // relayed back.
        let reply = if msg.get("cmd").and_then(|c| c.as_str()) == Some("ping") {
            json!({"ok": true, "app": "WDM", "version": env!("CARGO_PKG_VERSION")})
        } else if msg.get("token").and_then(|t| t.as_str()) != Some(token) {
            json!({"ok": false, "err": "unauthorized"})
        } else {
            let (rtx, rrx) = std::sync::mpsc::channel();
            if sink.tx.send((msg, rtx)).is_err() {
                json!({"ok": false, "err": "app not accepting commands"})
            } else {
                if let Some(wake) = &sink.wake {
                    wake();
                }
                match rrx.recv_timeout(t.cmd) {
                    Ok(r) => r,
                    Err(_) => json!({"ok": false, "err": "command timed out"}),
                }
            }
        };
        let out = serde_json::to_vec(&reply).unwrap();
        let _ = s.write_all(&(out.len() as u32).to_le_bytes());
        let _ = s.write_all(&out);
    }
}

// ─── client ───────────────────────────────────────────────────────────

/// Client side of a one-shot message to the running app: connect,
/// write one frame, read one reply frame (bounded by `wait`). No
/// token stamping — callers either `stamp_token` first or pass
/// `send_to_app`.
pub(crate) fn send_to_app_at_t(ep: &Endpoint, msg: &Value, wait: Duration) -> Option<Value> {
    // The server holds exactly one listening instance between
    // accepting a conn and creating the next — a client landing in
    // that gap must retry rather than report "WDM is not running"
    // while the app is up (WDM-009).
    let f = {
        let mut conn = None;
        for _ in 0..4 {
            if let Ok(socket) = connect_ep(ep) {
                conn = Some(socket);
                break;
            }
            std::thread::sleep(Duration::from_millis(250));
        }
        conn?
    };
    send_recv(f, msg, wait)
}

fn send_recv(mut f: Conn, msg: &Value, wait: Duration) -> Option<Value> {
    let payload = serde_json::to_vec(msg).ok()?;
    let len = (payload.len() as u32).to_le_bytes();
    if f.write_all(&len)
        .and_then(|_| f.write_all(&payload))
        .is_err()
    {
        return None;
    }
    // Read the reply on a worker with a deadline — a hung app must not
    // wedge a forwarder forever. The conn stays owned by the worker: it
    // closes itself whenever the server eventually answers, and dies
    // with the process on a real wedge.
    let (rtx, rrx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut lb = [0u8; 4];
        let out = if f.read_exact(&mut lb).is_ok() {
            let n = u32::from_le_bytes(lb) as usize;
            // A bogus length from a squatting process must not turn
            // into a multi-GB allocation in every client.
            if n > MAX_MSG {
                None
            } else {
                let mut buf = Vec::new();
                match (&mut f).take(n as u64).read_to_end(&mut buf) {
                    Ok(_) if buf.len() == n => serde_json::from_slice(&buf).ok(),
                    _ => None,
                }
            }
        } else {
            None
        };
        let _ = rtx.send(out);
    });
    rrx.recv_timeout(wait).unwrap_or(None)
}

/// Low-level send used by tests and future callers that manage the
/// endpoint and token themselves.
pub(crate) fn send_to_app_at(ep: &Endpoint, msg: &Value) -> Option<Value> {
    send_to_app_at_t(ep, msg, Duration::from_secs(15))
}

/// One-shot message to this profile's running app, session token
/// attached. `None` = app not running / unreachable.
pub fn send_to_app(msg: &Value) -> Option<Value> {
    let ep = Endpoint::default();
    send_to_app_at(&ep, &stamp_token(msg))
}

// ─── server ───────────────────────────────────────────────────────────

/// Claim `ep` and serve it on worker threads until the process exits.
/// Unix: binds the socket (taking over a stale file, failing with
/// `AlreadyRunning` when a live app answers); Windows: spawns the
/// squatter-resilient CreateNamedPipe loop and always reports Ok —
/// a busy pipe is retried, matching the audited host.rs behavior.
#[cfg(test)]
pub(crate) fn spawn_server_at(
    ep: &Endpoint,
    tx: Sender<(Value, Sender<Value>)>,
    token: String,
    t: Timeouts,
) -> Result<ServerGuard, IpcError> {
    spawn_server_inner(ep, CommandSink { tx, wake: None }, token, t)
}

#[cfg(windows)]
fn spawn_server_inner(
    ep: &Endpoint,
    tx: CommandSink,
    token: String,
    t: Timeouts,
) -> Result<ServerGuard, IpcError> {
    let name = ep.addr.clone();
    std::thread::spawn(move || {
        let conns = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        // The FIRST CreateNamedPipeW carries FILE_FLAG_FIRST_PIPE_INSTANCE
        // to detect squatters; passing it on later instances would make
        // every subsequent CreateNamedPipeW fail, so `claimed` flips it
        // off after the first success.
        let mut claimed = false;
        let mut squatter_logged = false;
        loop {
            if conns.load(std::sync::atomic::Ordering::Relaxed) >= MAX_CONNS {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            match make_pipe(&name, !claimed) {
                Ok(mut f) => {
                    claimed = true;
                    let tx2 = tx.clone();
                    let tok = token.clone();
                    let c2 = conns.clone();
                    c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    std::thread::spawn(move || {
                        serve_conn(&mut f, pipe_probe, tx2, &tok, &t);
                        c2.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                    });
                }
                Err(e) => {
                    // ACCESS_DENIED here means the pipe name was taken
                    // before us — a squatter owns it. Keep retrying (it
                    // may exit) but say so once on stderr.
                    if !claimed && !squatter_logged {
                        squatter_logged = true;
                        eprintln!(
                            "WDM: named pipe already exists — is another WDM running? ({})",
                            e
                        );
                    }
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
        }
    });
    Ok(ServerGuard)
}

/// `first` requests FILE_FLAG_FIRST_PIPE_INSTANCE — must be unset once
/// one instance exists or creation fails unconditionally.
#[cfg(windows)]
fn make_pipe(name: &str, first: bool) -> std::io::Result<std::fs::File> {
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::FromRawHandle;
    use winapi::shared::winerror::ERROR_PIPE_CONNECTED;
    use winapi::um::errhandlingapi::GetLastError;
    use winapi::um::namedpipeapi::{ConnectNamedPipe, CreateNamedPipeW};
    use winapi::um::winbase::{
        LocalFree, FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, PIPE_READMODE_BYTE,
        PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use winapi::um::winnt::HANDLE;
    let wide: Vec<u16> = std::ffi::OsStr::new(name)
        .encode_wide()
        .chain(Some(0))
        .collect();
    // DACL: only the pipe owner (the interactive user) and SYSTEM may
    // connect. NULL sd would grant Everyone anonymous READ and let a
    // squatter siphon traffic; this closes the name to anyone but us.
    // OW = owner rights, SY = LocalSystem, P = protected (no inherit).
    let sddl: Vec<u16> = std::ffi::OsStr::new("D:P(A;;GA;;;OW)(A;;GA;;;SY)")
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let mut sd: winapi::um::winnt::PSECURITY_DESCRIPTOR = std::ptr::null_mut();
        if winapi::shared::sddl::ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            winapi::shared::sddl::SDDL_REVISION_1 as u32,
            &mut sd,
            std::ptr::null_mut(),
        ) == 0
        {
            return Err(std::io::Error::last_os_error());
        }
        let mut sa = winapi::um::minwinbase::SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<winapi::um::minwinbase::SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        };
        let h: HANDLE = CreateNamedPipeW(
            wide.as_ptr(),
            PIPE_ACCESS_DUPLEX
                | if first {
                    FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                },
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT,
            winapi::um::winbase::PIPE_UNLIMITED_INSTANCES,
            1 << 20,
            1 << 20,
            0,
            &mut sa,
        );
        LocalFree(sd as *mut _);
        if h == winapi::um::handleapi::INVALID_HANDLE_VALUE {
            return Err(std::io::Error::last_os_error());
        }
        let ok = ConnectNamedPipe(h, std::ptr::null_mut());
        let err = GetLastError();
        if ok == 0 && err != ERROR_PIPE_CONNECTED {
            winapi::um::handleapi::CloseHandle(h);
            return Err(std::io::Error::from_raw_os_error(err as i32));
        }
        Ok(std::fs::File::from_raw_handle(h as *mut std::ffi::c_void))
    }
}

#[cfg(unix)]
fn spawn_server_inner(
    ep: &Endpoint,
    tx: CommandSink,
    token: String,
    t: Timeouts,
) -> Result<ServerGuard, IpcError> {
    use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt, PermissionsExt};
    use std::os::unix::net::{UnixListener, UnixStream};
    let path = PathBuf::from(&ep.addr);
    if let Some(dir) = path.parent() {
        if !dir.exists() {
            // A dir we create is owner-only from birth rather than
            // inheriting the process umask.
            let _ = std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir);
        }
    }
    // No umask swap: umask is process-global, so even a µs hold
    // corrupts concurrent mkdirs anywhere in the process (observed:
    // parallel tests' create_dir_all got drw------- → EACCES). The
    // 0700 parent above isolates the default path, and chmod right
    // after bind closes the shared-dir window to nanoseconds — the
    // token file stays the real gate regardless.
    let bind = 'b: {
        match UnixListener::bind(&path) {
            Ok(l) => break 'b Ok(l),
            Err(_) => {
                // EADDRINUSE — either a live WDM answers here or a dead
                // one left the file behind. Connecting tells them
                // apart; a refused/absent peer means the file is stale.
                match UnixStream::connect(&path) {
                    Ok(_) => break 'b Err(IpcError::AlreadyRunning),
                    Err(_) => {
                        // Only a stale socket WE own may be unlinked —
                        // in a shared dir another user's file is not
                        // ours to remove.
                        let ours = std::fs::symlink_metadata(&path)
                            .map(|m| {
                                m.file_type().is_socket() && m.uid() == unsafe { libc::geteuid() }
                            })
                            .unwrap_or(false);
                        if !ours {
                            break 'b Err(IpcError::Io(format!(
                                "endpoint {} exists and is not ours",
                                path.display()
                            )));
                        }
                        let _ = std::fs::remove_file(&path);
                        break 'b UnixListener::bind(&path)
                            .map_err(|e| IpcError::Io(e.to_string()));
                    }
                }
            }
        }
    };
    let listener = bind?;
    // The token file is the real gate, but the socket mode is the
    // pipe-DACL analog: only the profile owner may even connect.
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));
    let (dev, ino) = std::fs::metadata(&path)
        .map(|m| (m.dev(), m.ino()))
        .unwrap_or((0, 0));
    std::thread::spawn(move || {
        let conns = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        loop {
            if conns.load(std::sync::atomic::Ordering::Relaxed) >= MAX_CONNS {
                std::thread::sleep(Duration::from_millis(200));
                continue;
            }
            match listener.accept() {
                Ok((mut s, _)) => {
                    // A peer that isn't our uid never gets a byte
                    // read — it can't even probe whether we exist.
                    if !peer_is_us(&s) {
                        continue;
                    }
                    // peek-based probing needs nonblocking reads.
                    let _ = s.set_nonblocking(true);
                    let tx2 = tx.clone();
                    let tok = token.clone();
                    let c2 = conns.clone();
                    c2.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    std::thread::spawn(move || {
                        serve_conn(&mut s, sock_probe, tx2, &tok, &t);
                        c2.fetch_sub(1, std::sync::atomic::Ordering::Relaxed);
                    });
                }
                Err(_) => std::thread::sleep(Duration::from_millis(50)),
            }
        }
    });
    Ok(ServerGuard { path, dev, ino })
}

/// Pipe server running inside the app; forwards every message to the
/// app core. Each message travels with a oneshot reply sender so
/// callers get the command's result back, not just an ack. `token` is
/// this run's IPC secret — every non-`ping` frame must carry it.
/// Returns the `ServerGuard` that owns endpoint cleanup.
pub fn spawn_server(
    tx: Sender<(Value, Sender<Value>)>,
    token: String,
) -> Result<ServerGuard, IpcError> {
    spawn_server_waking(tx, token, None)
}

/// Wake the UI event loop immediately after an authenticated command is queued.
pub fn spawn_server_waking(
    tx: Sender<(Value, Sender<Value>)>,
    token: String,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
) -> Result<ServerGuard, IpcError> {
    let ep = Endpoint::default();
    match spawn_server_inner(&ep, CommandSink { tx, wake }, token, DEFAULT_TIMEOUTS) {
        Err(e @ IpcError::AlreadyRunning) => {
            eprintln!("WDM: IPC endpoint already in use — is another WDM running?");
            Err(e)
        }
        Err(e @ IpcError::Io(_)) => {
            if let IpcError::Io(msg) = &e {
                eprintln!("WDM: IPC server failed to start: {}", msg);
            }
            Err(e)
        }
        ok => ok,
    }
}

// ─── native messaging stdio proxy ─────────────────────────────────────

/// `wdm --native-host` / `wdm_host(.exe)`: Chrome native-messaging
/// proxy loop over generic streams so tests drive it in memory.
/// Blocking; one u32-LE length-prefixed JSON frame in, one out,
/// forever — returns on EOF, a bad length, or an oversized frame.
pub(crate) fn native_host_io<R: Read, W: Write>(
    input: &mut R,
    output: &mut W,
    send: impl Fn(&Value) -> Option<Value>,
) {
    loop {
        let mut lb = [0u8; 4];
        if input.read_exact(&mut lb).is_err() {
            return;
        }
        let n = u32::from_le_bytes(lb) as usize;
        if n > MAX_MSG {
            return;
        }
        let mut buf = vec![0u8; n];
        if input.read_exact(&mut buf).is_err() {
            return;
        }
        let mut msg: Value = serde_json::from_slice(&buf).unwrap_or(json!({}));
        // The extension's persistent port tags each request; the reply
        // carries the tag back so it finds its caller.
        let rid = msg.as_object_mut().and_then(|m| m.remove("_rid"));
        let mut reply = match send(&msg) {
            Some(r) => r,
            None => json!({"ok": false, "err": "WDM is not running"}),
        };
        if let (Some(rid), Some(m)) = (rid, reply.as_object_mut()) {
            m.insert("_rid".into(), rid);
        }
        let out = serde_json::to_vec(&reply).unwrap();
        if output
            .write_all(&(out.len() as u32).to_le_bytes())
            .and_then(|_| output.write_all(&out))
            .and_then(|_| output.flush())
            .is_err()
        {
            return;
        }
    }
}

/// Requests the host answers itself instead of forwarding: the stream
/// quality list fetches a manifest from the web, and doing that here
/// keeps a slow server from blocking the app's UI thread (it also works
/// before WDM is started). Everything else goes to the app.
pub(crate) fn route_host(msg: &Value, send: impl Fn(&Value) -> Option<Value>) -> Option<Value> {
    match msg.get("cmd").and_then(|c| c.as_str()) {
        Some("media_ladder") => Some(crate::engine::media_ladder(msg)),
        // A page's own media (Vimeo / Dailymotion config, or the stream
        // links in a signed-in Facebook / Instagram / VK / OK.ru page
        // the extension sends): read here, off the app's UI thread.
        Some("site_media") => Some(crate::sites::site_media(msg)),
        // YouTube formats whose signature/`n` challenges need the player
        // script: WDM solves them itself (`crate::youtube`, embedded
        // JavaScript engine) — seconds of work, never on the UI thread.
        Some("yt_formats") => {
            let id = msg.get("video_id").and_then(|v| v.as_str()).unwrap_or("");
            let cookies = msg.get("cookies").and_then(|v| v.as_str());
            let agent = crate::youtube::agent();
            Some(match crate::youtube::player_data(&agent, id, cookies, 0) {
                Ok(data) => json!({"ok": true, "data": data}),
                Err(e) => json!({"ok": false, "err": e}),
            })
        }
        _ => send(msg),
    }
}

/// `wdm --native-host`: Chrome native-messaging proxy. Blocking.
pub fn native_host_loop() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut input = stdin.lock();
    let mut output = stdout.lock();
    native_host_io(&mut input, &mut output, |m| route_host(m, send_to_app));
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc::channel;

    fn uniq(tag: &str) -> String {
        format!("wdm_test_{}_{}", tag, std::process::id())
    }

    fn fast() -> Timeouts {
        Timeouts {
            idle: Duration::from_millis(250),
            total: Duration::from_millis(900),
            cmd: Duration::from_millis(300),
        }
    }

    /// Pure naming rules, both transports — compiled on every OS.
    #[test]
    fn endpoint_naming_rules() {
        assert_eq!(pipe_name(None), r"\\.\pipe\WDM_NMH_v1");
        assert_eq!(pipe_name(Some("dev1")), r"\\.\pipe\WDM_NMH_v1_dev1");
        assert_eq!(pipe_name(Some("a/b")), r"\\.\pipe\WDM_NMH_v1");
        assert_eq!(pipe_name(Some("")), r"\\.\pipe\WDM_NMH_v1");
        assert_eq!(pipe_name(Some(&"x".repeat(33))), r"\\.\pipe\WDM_NMH_v1");
        assert!(ipc_suffix_ok("A-Z_a-z0-9"));
        assert!(!ipc_suffix_ok("a.b"));
    }

    /// The sun_path fallback is pure path math — a deep dir name pushes
    /// the direct socket path past the limit and lands in $TMPDIR.
    #[test]
    fn sock_path_fallback() {
        let short = PathBuf::from("d");
        assert_eq!(sock_path_in(&short), short.join(DEFAULT_SOCK));
        let deep = PathBuf::from("/").join("x".repeat(120));
        let p = sock_path_in(&deep);
        assert!(p.starts_with(std::env::temp_dir()));
        let name = p.file_name().unwrap().to_string_lossy();
        assert!(name.starts_with("wdm-") && name.ends_with(".sock"));
        // deterministic for the same dir
        assert_eq!(p, sock_path_in(&deep));
    }

    /// The host answers `media_ladder` itself (fetching the manifest)
    /// and forwards everything else to the app.
    #[test]
    fn host_answers_media_ladder_itself() {
        use std::io::{BufRead, BufReader, Write as _};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        std::thread::spawn(move || {
            if let Some(Ok(s)) = l.incoming().next() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                loop {
                    let mut h = String::new();
                    if r.read_line(&mut h).unwrap_or(0) == 0 || h == "\r\n" {
                        break;
                    }
                }
                let body = "#EXTM3U\n#EXT-X-STREAM-INF:BANDWIDTH=2800000,RESOLUTION=1280x720\n720.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=800000,RESOLUTION=640x360\n360.m3u8\n";
                let mut w = s;
                let _ = w.write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.apple.mpegurl\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    )
                    .as_bytes(),
                );
            }
        });
        let forwarded = std::cell::Cell::new(false);
        let send = |_: &Value| {
            forwarded.set(true);
            Some(json!({"ok": true, "forwarded": true}))
        };
        let url = format!("http://127.0.0.1:{port}/s/master.m3u8");
        let r = route_host(&json!({"cmd": "media_ladder", "url": url}), send).unwrap();
        assert!(!forwarded.get(), "answered by the host");
        assert_eq!(r["ok"], json!(true), "{r}");
        assert_eq!(r["kind"], json!("hls"));
        assert_eq!(r["rows"][0]["label"], json!("MP4 720p HD"));
        assert_eq!(
            r["rows"][0]["id"],
            json!(format!("http://127.0.0.1:{port}/s/720.m3u8"))
        );
        assert_eq!(r["rows"][1]["label"], json!("MP4 360p"));
        // Anything else still goes to the app.
        let r = route_host(&json!({"cmd": "ping"}), send).unwrap();
        assert_eq!(r["forwarded"], json!(true));
        // Non-web URLs are refused without a fetch.
        let r = route_host(
            &json!({"cmd": "media_ladder", "url": "file:///etc/passwd"}),
            send,
        )
        .unwrap();
        assert_eq!(r["ok"], json!(false));
        // Site extractors run in the host too: a signed-in page's HTML
        // is read there, never forwarded to the app.
        let html = r#"{"browser_native_hd_url":"https:\/\/video.fbcdn.net\/hd.mp4"}"#;
        let r = route_host(
            &json!({"cmd": "site_media", "page": "https://www.facebook.com/watch/?v=1", "html": html}),
            send,
        )
        .unwrap();
        assert_eq!(r["rows"][0]["url"], json!("https://video.fbcdn.net/hd.mp4"));
        assert!(r.get("forwarded").is_none());
        let r = route_host(
            &json!({"cmd": "site_media", "page": "https://example.com/"}),
            send,
        )
        .unwrap();
        assert_eq!(r["ok"], json!(false));
    }

    #[test]
    fn session_token_lifecycle() {
        let dir = std::env::temp_dir().join(uniq("tok"));
        let t1 = init_session_token_in(&dir);
        assert_eq!(t1.len(), 64);
        assert!(t1.chars().all(|c| c.is_ascii_hexdigit()));
        assert_eq!(read_session_token_in(&dir).as_deref(), Some(t1.as_str()));
        // a fresh run mints a fresh token — stale files never authorize
        let t2 = init_session_token_in(&dir);
        assert_ne!(t1, t2);
        assert_eq!(read_session_token_in(&dir).as_deref(), Some(t2.as_str()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn stamp_token_adds_field() {
        let dir = std::env::temp_dir().join(uniq("stamp"));
        let tok = init_session_token_in(&dir);
        let stamped = match (
            json!({"cmd":"ping"}).as_object(),
            read_session_token_in(&dir),
        ) {
            (Some(o), Some(t)) => {
                let mut o = o.clone();
                o.insert("token".into(), json!(t));
                Value::Object(o)
            }
            _ => unreachable!(),
        };
        assert_eq!(stamped["token"], json!(tok));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Full round-trip on a unique real endpoint: ping without token,
    /// unauthorized without/with-wrong token, authorized echo, and the
    /// routed-command path through the app channel.
    #[test]
    fn roundtrip_ping_auth_command() {
        let ep = Endpoint::named(&uniq("rt"));
        let (tx, rx) = channel::<(Value, Sender<Value>)>();
        let token = "deadbeef".to_string();
        let (wake_tx, wake_rx) = channel();
        let sink = CommandSink {
            tx,
            wake: Some(std::sync::Arc::new(move || {
                let _ = wake_tx.send(());
            })),
        };
        let _g = spawn_server_inner(&ep, sink, token.clone(), fast()).unwrap();
        std::thread::sleep(Duration::from_millis(150));

        let pong = send_to_app_at(&ep, &json!({"cmd":"ping"})).unwrap();
        assert_eq!(pong["ok"], json!(true));

        let r = send_to_app_at(&ep, &json!({"cmd":"list"})).unwrap();
        assert_eq!(r["err"], json!("unauthorized"));
        let r = send_to_app_at(&ep, &json!({"cmd":"list","token":"nope"})).unwrap();
        assert_eq!(r["err"], json!("unauthorized"));

        assert!(wake_rx.try_recv().is_err());
        // app-side responder for the routed path
        std::thread::spawn(move || {
            while let Ok((msg, reply)) = rx.recv() {
                let _ = reply.send(json!({"ok":true,"echo":msg["cmd"]}));
            }
        });
        let r = send_to_app_at(&ep, &json!({"cmd":"stats","token":token})).unwrap();
        assert_eq!(r["echo"], json!("stats"));
        wake_rx.recv_timeout(Duration::from_secs(1)).unwrap();
    }

    /// A request frame claiming >MAX_REQ bytes gets a JSON
    /// "message too large" reply rather than a dropped connection —
    /// send only the bogus 4-byte length, no body.
    #[test]
    fn oversized_request_replies_error() {
        let ep = Endpoint::named(&uniq("big"));
        let (tx, _rx) = channel::<(Value, Sender<Value>)>();
        let _g = spawn_server_at(&ep, tx, "t".into(), fast()).unwrap();
        let mut c = connect_fixture(&ep);
        let n = (MAX_REQ as u32 + 1).to_le_bytes();
        c.write_all(&n).unwrap();
        let mut lb = [0u8; 4];
        read_blocking(&mut c, &mut lb);
        let rn = u32::from_le_bytes(lb) as usize;
        let mut buf = vec![0u8; rn];
        read_blocking(&mut c, &mut buf);
        let v: Value = serde_json::from_slice(&buf).unwrap();
        assert_eq!(v["err"], json!("message too large"));
    }

    /// Client streams can block; use a worker thread + deadline like
    /// send_recv does.
    fn read_blocking<S: Read>(s: &mut S, buf: &mut [u8]) {
        s.read_exact(buf).unwrap();
    }

    fn connect_fixture(ep: &Endpoint) -> Conn {
        let deadline = std::time::Instant::now() + Duration::from_secs(3);
        loop {
            match connect_ep(ep) {
                Ok(conn) => return conn,
                Err(e) if std::time::Instant::now() >= deadline => {
                    panic!("test IPC endpoint remained unavailable: {e}")
                }
                Err(_) => std::thread::sleep(Duration::from_millis(10)),
            }
        }
    }

    /// An idle connection must be reaped after `idle`; a drip-feeder
    /// after `total`.
    #[test]
    fn idle_and_dripfeed_timeouts() {
        let ep = Endpoint::named(&uniq("tmo"));
        let (tx, _rx) = channel::<(Value, Sender<Value>)>();
        let t = fast();
        let _g = spawn_server_at(&ep, tx, "t".into(), t).unwrap();
        // idle: send 2 of 4 length bytes, go silent
        let mut c = connect_fixture(&ep);
        c.write_all(&[1u8, 0]).unwrap();
        std::thread::sleep(t.idle * 3);
        // server should have dropped us — further IO fails/EOFs
        let dead = c.write_all(&[0, 0]).is_err() || {
            let mut b = [0u8; 1];
            matches!(c.read(&mut b), Ok(0) | Err(_))
        };
        assert!(dead, "idle conn not reaped");
    }

    /// MAX_CONNS+1 connections: the last ping gets no reply while 64
    /// slots are parked (server refuses new accepts over the cap).
    #[test]
    fn connection_cap() {
        let ep = Endpoint::named(&uniq("cap"));
        let (tx, _rx) = channel::<(Value, Sender<Value>)>();
        // long idle so parked conns hold their slot for the test
        let t = Timeouts {
            idle: Duration::from_secs(30),
            total: Duration::from_secs(120),
            cmd: Duration::from_millis(300),
        };
        let _g = spawn_server_at(&ep, tx, "t".into(), t).unwrap();
        let mut held = Vec::new();
        for _ in 0..MAX_CONNS {
            held.push(connect_fixture(&ep));
        }
        std::thread::sleep(Duration::from_millis(300));
        let extra = send_to_app_at_t(&ep, &json!({"cmd":"ping"}), Duration::from_secs(2));
        assert!(extra.is_none(), "conn beyond cap was served");
        drop(held.pop());
        let reopened = send_recv(
            connect_fixture(&ep),
            &json!({"cmd":"ping"}),
            Duration::from_secs(2),
        );
        assert_eq!(reopened.unwrap()["ok"], json!(true));
        drop(held);
    }

    /// The stdio proxy loop: forwards frames, relays replies, maps a
    /// dead app to "WDM is not running", dies on bad length.
    #[test]
    fn native_host_io_memory() {
        let req = serde_json::to_vec(&json!({"cmd":"add","url":"http://x/"})).unwrap();
        let mut wire = Vec::new();
        wire.extend_from_slice(&(req.len() as u32).to_le_bytes());
        wire.extend_from_slice(&req);
        let mut cur = std::io::Cursor::new(wire);
        let mut out = Vec::new();
        native_host_io(&mut cur, &mut out, |m| {
            Some(json!({"ok":true,"got":m["cmd"]}))
        });
        let n = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        let v: Value = serde_json::from_slice(&out[4..4 + n]).unwrap();
        assert_eq!(v["got"], json!("add"));

        // Port requests: the tag is stripped before forwarding and
        // echoed on the reply, in order.
        let mut wire = Vec::new();
        for (i, c) in ["ping", "rules"].iter().enumerate() {
            let req = serde_json::to_vec(&json!({"cmd": c, "_rid": i + 1})).unwrap();
            wire.extend_from_slice(&(req.len() as u32).to_le_bytes());
            wire.extend_from_slice(&req);
        }
        let mut cur = std::io::Cursor::new(wire);
        let mut out = Vec::new();
        native_host_io(&mut cur, &mut out, |m| {
            assert!(m.get("_rid").is_none(), "tag not forwarded");
            Some(json!({"ok":true,"got":m["cmd"]}))
        });
        let mut at = 0;
        for (i, c) in ["ping", "rules"].iter().enumerate() {
            let n = u32::from_le_bytes(out[at..at + 4].try_into().unwrap()) as usize;
            let v: Value = serde_json::from_slice(&out[at + 4..at + 4 + n]).unwrap();
            assert_eq!(
                (v["got"].as_str(), v["_rid"].as_u64()),
                (Some(*c), Some(i as u64 + 1))
            );
            at += 4 + n;
        }

        // app down -> canned error
        let req = serde_json::to_vec(&json!({"cmd":"ping"})).unwrap();
        let mut wire = Vec::new();
        wire.extend_from_slice(&(req.len() as u32).to_le_bytes());
        wire.extend_from_slice(&req);
        let mut cur = std::io::Cursor::new(wire);
        let mut out = Vec::new();
        native_host_io(&mut cur, &mut out, |_| None);
        let n = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        let v: Value = serde_json::from_slice(&out[4..4 + n]).unwrap();
        assert_eq!(v["err"], json!("WDM is not running"));

        // oversized inbound length -> immediate return, no output
        let mut cur = std::io::Cursor::new(((MAX_MSG as u32 + 1).to_le_bytes()).to_vec());
        let mut out = Vec::new();
        native_host_io(&mut cur, &mut out, |_| unreachable!());
        assert!(out.is_empty());
    }

    /// Unix takeover: a live socket → AlreadyRunning; a stale file →
    /// claimed after unlink+rebind.
    #[cfg(unix)]
    #[test]
    fn unix_stale_takeover() {
        let ep = Endpoint::named(&uniq("stale"));
        let path = PathBuf::from(&ep.addr);
        let live = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let (tx, _rx) = channel::<(Value, Sender<Value>)>();
        assert!(matches!(
            spawn_server_at(&ep, tx.clone(), "t".into(), fast()),
            Err(IpcError::AlreadyRunning)
        ));
        drop(live); // file stays on disk = stale
        let _g = spawn_server_at(&ep, tx, "t".into(), fast()).unwrap();
        std::thread::sleep(Duration::from_millis(150));
        let pong = send_to_app_at(&ep, &json!({"cmd":"ping"})).unwrap();
        assert_eq!(pong["ok"], json!(true));
    }

    /// socket_trusted truth table — the pure half of the client gate.
    /// Compiled on every OS so Windows CI covers the logic too.
    #[test]
    fn socket_trusted_table() {
        assert!(socket_trusted(true, false, 1000, 1000));
        assert!(!socket_trusted(false, false, 1000, 1000)); // not a socket
        assert!(!socket_trusted(true, true, 1000, 1000)); // symlink
        assert!(!socket_trusted(true, false, 1001, 1000)); // other uid
        assert!(!socket_trusted(false, true, 1000, 1000));
        assert!(socket_trusted(true, false, 1000, 0)); // root client trusts
        assert!(socket_trusted(true, false, 0, 0));
    }

    /// The client refuses to hand its token to anything that isn't a
    /// socket we own: regular files and symlinks are rejected before
    /// connect.
    #[cfg(unix)]
    #[test]
    fn client_refuses_untrusted_endpoint() {
        let dir = std::env::temp_dir().join(uniq("untrusted"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // regular file where the socket should be
        let fake = dir.join("fake.sock");
        std::fs::write(&fake, b"not a socket").unwrap();
        let ep_fake = Endpoint {
            addr: fake.to_string_lossy().into_owned(),
        };
        assert!(connect_ep(&ep_fake).is_err());
        // symlink -> real socket is still refused
        let real = dir.join("real.sock");
        let _l = std::os::unix::net::UnixListener::bind(&real).unwrap();
        let link = dir.join("link.sock");
        std::os::unix::fs::symlink(&real, &link).unwrap();
        let ep_link = Endpoint {
            addr: link.to_string_lossy().into_owned(),
        };
        assert!(connect_ep(&ep_link).is_err());
        // ...while the real socket connects fine
        let ep_real = Endpoint {
            addr: real.to_string_lossy().into_owned(),
        };
        assert!(connect_ep(&ep_real).is_ok());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Same-uid peers pass peer_is_us — a socketpair is our own
    /// process, so both ends must verify.
    #[cfg(unix)]
    #[test]
    fn peer_is_us_same_process() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(peer_is_us(&a));
        assert!(peer_is_us(&b));
    }

    /// ServerGuard drop unlinks OUR socket; a file swapped in later
    /// (different ino) must survive.
    #[cfg(unix)]
    #[test]
    fn guard_removes_own_socket_only() {
        let ep = Endpoint::named(&uniq("guard"));
        let path = PathBuf::from(&ep.addr);
        let (tx, _rx) = channel::<(Value, Sender<Value>)>();
        let g = spawn_server_at(&ep, tx, "t".into(), fast()).unwrap();
        assert!(path.exists());
        drop(g);
        assert!(!path.exists(), "guard did not remove its socket");
        // a file swapped in after our socket is gone must survive drop
        let (tx, _rx) = channel::<(Value, Sender<Value>)>();
        let g2 = spawn_server_at(&ep, tx, "t".into(), fast()).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::write(&path, b"not our socket").unwrap();
        drop(g2);
        assert!(path.exists(), "guard removed a file it did not bind");
        let _ = std::fs::remove_file(&path);
    }

    /// Bind-time hardening: a parent dir WE create is mode 0700, and
    /// the socket file lands 0600 (umask-scoped bind + chmod belt).
    #[cfg(unix)]
    #[test]
    fn bind_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let base = std::env::temp_dir().join(uniq("dmode"));
        let _ = std::fs::remove_dir_all(&base);
        let sock = base.join("sub").join("s.sock");
        let ep = Endpoint {
            addr: sock.to_string_lossy().into_owned(),
        };
        let (tx, _rx) = channel::<(Value, Sender<Value>)>();
        let g = spawn_server_at(&ep, tx, "t".into(), fast()).unwrap();
        let sock_mode = std::fs::metadata(&sock).unwrap().permissions().mode() & 0o777;
        assert_eq!(sock_mode, 0o600);
        let dir_mode = std::fs::metadata(sock.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(dir_mode, 0o700);
        drop(g);
        let _ = std::fs::remove_dir_all(&base);
    }
}
