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

//! `intercept` — the unix half of kernel-level download interception.
//!
//! Why this exists in userland: there is no stream-injection primitive
//! in either unix kernel. Linux netfilter and macOS pf both intercept
//! *in the kernel* and hand the plaintext connection to us (REDIRECT /
//! rdr). This proxy handles the response in user space, with the same
//! plaintext-only scope and appcore `add` contract (`intercepted: true`)
//! as the Windows interception path.
//!
//! One connection flow:
//!
//! ```text
//! client ──► (kernel redirect) ──► us ──► original destination lookup
//!   read request head, relay upstream
//!   read response head:
//!     download-worthy?  write forged 204 to client, drop upstream,
//!                       emit `add` (same surface as the extension)
//!     otherwise         splice both directions until close
//! ```
//!
//! Everything is blocking threads (the engine's style); the decision
//! logic is pure and unit-tested, and the destination lookup is a
//! parameter so the whole flow is testable on any OS without root.

use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::time::Duration;

use serde_json::{json, Value};

use crate::model::Settings;

/// Mirror of the Windows driver's forged reply — browsers treat both
/// the same way, and a shared shape keeps expectations testable.
pub const FORGED: &[u8] = b"HTTP/1.0 204 Intercepted by the WDM Advanced Integration\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";

const HDR_CAP: usize = 16 * 1024;
const IO_TIMEOUT: Duration = Duration::from_secs(30);

// ------------------------------------------------------------ parsing ----

pub fn header_value<'a>(hdrs: &'a str, name: &str) -> Option<&'a str> {
    for line in hdrs.lines() {
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if k.trim().eq_ignore_ascii_case(name) {
            return Some(v.trim());
        }
    }
    None
}

pub fn disposition_filename(hdrs: &str) -> Option<String> {
    let v = header_value(hdrs, "Content-Disposition")?;
    for part in v.split(';') {
        let Some((name, value)) = part.split_once('=') else {
            continue;
        };
        let name = name.trim();
        if !name.eq_ignore_ascii_case("filename") && !name.eq_ignore_ascii_case("filename*") {
            continue;
        }
        let f = value.trim().trim_matches('"');
        let f = f.strip_prefix("UTF-8''").unwrap_or(f);
        let f = f.rsplit(['/', '\\']).next().unwrap_or(f);
        if !f.is_empty() {
            return Some(f.to_string());
        }
    }
    None
}

/// Rebuild the URL from a captured request head: request-target + Host.
pub fn request_url(request: &str, peer: &SocketAddr) -> Option<String> {
    let line = request.lines().next()?;
    let mut it = line.split_whitespace();
    let _method = it.next()?;
    let target = it.next()?;
    if target.starts_with("http://") {
        return Some(target.to_string());
    }
    let host = header_value(request, "Host").unwrap_or("");
    let host = if host.is_empty() {
        peer.ip().to_string()
    } else {
        host.to_string()
    };
    if host.is_empty() {
        return None;
    }
    Some(format!(
        "http://{}{}",
        host,
        if target.starts_with('/') {
            target.to_string()
        } else {
            format!("/{target}")
        }
    ))
}

/// Absolute-form proxy requests carry their own destination. Those
/// connections are deliberate HTTP-proxy use (the engine's loop-escape),
/// never redirected browser traffic, so they are relay-only.
pub fn absolute_target(request: &str) -> Option<SocketAddr> {
    let line = request.lines().next()?;
    let mut it = line.split_whitespace();
    let _method = it.next()?;
    let target = it.next()?;
    if !target.starts_with("http://") {
        return None;
    }
    let u = url::Url::parse(target).ok()?;
    if u.scheme() != "http" {
        return None;
    }
    let host = u.host_str()?;
    let port = u.port_or_known_default()?;
    (host, port).to_socket_addrs().ok()?.next()
}

/// Convert an absolute-form proxy request line to the origin-form a
/// normal HTTP server expects. Headers and body bytes are preserved.
pub fn origin_form_request(request: &str) -> Option<String> {
    let nl = request.find('\n')?;
    let line = request[..nl].trim_end_matches('\r');
    let mut it = line.split_whitespace();
    let method = it.next()?;
    let target = it.next()?;
    let version = it.next().unwrap_or("HTTP/1.1");
    let u = url::Url::parse(target).ok()?;
    if u.scheme() != "http" {
        return None;
    }
    let mut path = if u.path().is_empty() { "/".to_string() } else { u.path().to_string() };
    if let Some(q) = u.query() {
        path.push('?');
        path.push_str(q);
    }
    Some(format!("{method} {path} {version}\r\n{}", &request[nl + 1..]))
}

pub fn direct_proxy_dst() -> SocketAddr {
    SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), 0)
}

pub fn is_direct_proxy_dst(dst: &SocketAddr) -> bool {
    dst.ip().is_unspecified() && dst.port() == 0
}

/// Test-only machine-locality pin for the macOS hijack suppression.
/// Process-global because connection handling runs on spawned threads;
/// default false so the loopback fixtures exercise the hijack path.
/// Tests that pin true must reset before returning.
#[cfg(all(test, target_os = "macos"))]
static ML_PIN: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn test_machine_local() -> bool {
    ML_PIN.load(std::sync::atomic::Ordering::Relaxed)
}

#[cfg(all(test, target_os = "macos"))]
pub(crate) fn pin_machine_local(v: bool) {
    ML_PIN.store(v, std::sync::atomic::Ordering::Relaxed);
}

fn ext_of(path: &str) -> String {
    let tail = path.rsplit('/').next().unwrap_or(path);
    let tail = tail.split(['?', '#']).next().unwrap_or(tail);
    tail.rsplit_once('.')
        .map(|(_, e)| e.chars().take(15).collect::<String>().to_lowercase())
        .unwrap_or_default()
}

/// The takeover decision, mirroring the kernel rules: an attachment
/// disposition or a watched extension, subject to the min-size gate
/// when the length is known.
/// Modern browsers annotate every request with `Sec-Fetch-Dest`, and it
/// is exactly the discriminator interception needs: `document` means the
/// request is a navigation — a clicked link, a redirect follow, a typed
/// URL — the only shape a user-intended download ever takes. Anything
/// else (`image`, `script`, `style`, `video`, `font`, `empty`, ...) is a
/// page resource or a background fetch: hijacking those breaks the very
/// page being rendered and spams a dialog per asset. Without this gate
/// every plaintext browser session is destroyed within seconds.
///
/// When the header is absent the client is not a modern browser — curl,
/// wget, or a background service such as a browser component updater
/// (which fetches plaintext `.cab` payloads that extension-match!). Those
/// pass unless the request is navigation-shaped by its Accept header.
/// Machine-wide capture of non-browser clients is deliberately out of
/// scope: browser background traffic is indistinguishable at this layer.
pub fn user_initiated(request: &str) -> bool {
    if let Some(dest) = header_value(request, "Sec-Fetch-Dest") {
        // `document` is a top-level navigation; `iframe` is a frame
        // navigation — a classic trigger shape for real downloads
        // (hidden-iframes are how many sites start file downloads).
        // Note Chromium omits fetch metadata entirely on plaintext
        // transport, so in practice the Accept-shape fallback below
        // carries most real traffic.
        let d = dest.trim();
        return d.eq_ignore_ascii_case("document") || d.eq_ignore_ascii_case("iframe");
    }
    header_value(request, "Accept")
        .map(|a| a.to_lowercase().contains("text/html"))
        .unwrap_or(false)
}

pub fn download_worthy(request: &str, response: &str, st: &Settings) -> bool {
    if !response.starts_with("HTTP/1") && !response.starts_with("HTTP/2") {
        return false;
    }
    if !user_initiated(request) {
        return false;
    }
    let attached = header_value(response, "Content-Disposition")
        .map(|v| v.to_lowercase().starts_with("attachment"))
        .unwrap_or(false);
    let url = request_url(request, &"0.0.0.0:0".parse().unwrap()).unwrap_or_default();
    let ext = ext_of(&url);
    let ext_hit = !ext.is_empty()
        && st.file_types.iter().any(|x| x.eq_ignore_ascii_case(&ext));
    if !attached && !ext_hit {
        return false;
    }
    if st.min_capture_kb > 0 {
        if let Some(len) =
            header_value(response, "Content-Length").and_then(|v| v.parse::<u64>().ok())
        {
            if len < st.min_capture_kb * 1024 {
                return false;
            }
        }
    }
    true
}

// ------------------------------------------------------------ add msg ----

/// Build the `add` message for an intercepted HTTP response.
pub fn response_to_add(request: &str, response: &str, server: &SocketAddr) -> Option<Value> {
    let server_ip = server.ip().to_string();
    let url = request_url(request, server)?;
    let mime = header_value(response, "Content-Type").map(|s| s.split(';').next().unwrap_or(s).trim());
    let size = header_value(response, "Content-Length").and_then(|s| s.parse::<u64>().ok());
    let referer = header_value(request, "Referer").map(str::to_string);
    let filename = disposition_filename(response).or_else(|| {
        url.rsplit('/')
            .next()
            .filter(|t| !t.is_empty())
            .map(|t| t.split('?').next().unwrap_or(t).to_string())
    });
    let headers: String = request
        .lines()
        .skip(1)
        .filter(|l| !l.trim().is_empty())
        .collect::<Vec<_>>()
        .join("\r\n");

    let mut msg = json!({
        "cmd": "add",
        "url": url,
        "intercepted": true,
    });
    if let Some(m) = mime {
        msg["mime"] = json!(m);
    }
    if let Some(s) = size {
        msg["size"] = json!(s);
    }
    if let Some(r) = referer {
        msg["referer"] = json!(r);
    }
    if let Some(f) = filename {
        msg["filename"] = json!(f);
    }
    msg["server_ip"] = json!(server_ip);
    if !headers.is_empty() {
        msg["headers"] = json!(headers);
    }
    Some(msg)
}

// ----------------------------------------------------------- io core ----

/// Read one HTTP head (through the blank line), returning head bytes,
/// any over-read body bytes, and whether the head completed.
fn read_head(s: &mut TcpStream, carry: &mut Vec<u8>) -> std::io::Result<(String, bool)> {
    let mut buf = [0u8; 4096];
    let mut head = Vec::new();
    loop {
        if let Some(pos) = find_double_crlf(&head) {
            let over = head.split_off(pos + 4);
            carry.extend_from_slice(&over);
            let text = String::from_utf8_lossy(&head[..pos + 4]).into_owned();
            return Ok((text, true));
        }
        if head.len() >= HDR_CAP {
            let text = String::from_utf8_lossy(&head).into_owned();
            return Ok((text, false));
        }
        let n = s.read(&mut buf)?;
        if n == 0 {
            let text = String::from_utf8_lossy(&head).into_owned();
            return Ok((text, false));
        }
        head.extend_from_slice(&buf[..n]);
    }
}

fn find_double_crlf(b: &[u8]) -> Option<usize> {
    b.windows(4).position(|w| w == b"\r\n\r\n")
}

/// Copy `src` to `dst` until eof, then propagate the half-close — a
/// relay that mishandles shutdown corrupts close-delimited responses.
fn splice(mut src: TcpStream, mut dst: TcpStream, first: Vec<u8>) {
    let mut buf = [0u8; 16 * 1024];
    if !first.is_empty() && dst.write_all(&first).is_err() {
        return;
    }
    loop {
        match src.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if dst.write_all(&buf[..n]).is_err() {
                    return;
                }
            }
        }
    }
    let _ = dst.shutdown(Shutdown::Write);
    // drain briefly so a final response isn't cut by our close
    let mut sink = [0u8; 4096];
    let _ = src.set_read_timeout(Some(Duration::from_secs(5)));
    while src.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
}

/// Connect upstream for a relay. On macOS a machine-local destination
/// must be reached from a loopback-bound source: local traffic hits the
/// pf rdr intrinsically (the group exclusion can't apply — there is no
/// route-to in that path), so the rdr rule excludes loopback sources
/// and the relay binds one. Verified empirically on macOS 26: a
/// 127.0.0.1-sourced connection escapes the redirect and reaches local
/// listeners; an unbound one loops back into this proxy.
#[cfg(windows)]
static NEXT_UPSTREAM_PORT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[cfg(windows)]
fn marked_upstream_socket(dst: &SocketAddr) -> std::io::Result<socket2::Socket> {
    use std::sync::atomic::Ordering;
    let start = crate::platform::divert::UPSTREAM_PORT_START as usize;
    let end = crate::platform::divert::UPSTREAM_PORT_END as usize;
    let span = end - start + 1;
    // Round-robin allocation matters on Windows: binding the same port
    // number immediately after a closed connection can be accepted even
    // though the same four-tuple is still unusable, producing a connect
    // that silently times out. Never scan upward from the floor each time.
    static PORT_SEED: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let seed = *PORT_SEED.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.subsec_nanos() as usize)
            .unwrap_or(0);
        nanos ^ (std::process::id() as usize) << 8
    });
    let base = (seed + NEXT_UPSTREAM_PORT.fetch_add(1, Ordering::Relaxed)) % span;
    let mut last_bind = None;
    let mut timeouts = 0;
    for i in 0..span {
        let port = (start + (base + i) % span) as u16;
        let sock = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None)?;
        // Windows is documented to ignore or refuse IP_TOS on TCP on some
        // versions. Attempt it exactly as the design requires, but do not
        // make loop prevention depend on a silent no-op: the reserved
        // source-port range below is the witness H1 can always observe.
        let _ = sock.set_tos_v4(crate::platform::divert::TOS_MAGIC as u32);
        let local = SocketAddr::new(std::net::IpAddr::V4(std::net::Ipv4Addr::UNSPECIFIED), port);
        if let Err(e) = sock.bind(&socket2::SockAddr::from(local)) {
            last_bind = Some(e);
            continue;
        }
        match sock.connect_timeout(&socket2::SockAddr::from(*dst), Duration::from_secs(3)) {
            Ok(()) => return Ok(sock),
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => {
                last_bind = Some(e);
                continue;
            }
            Err(e) if e.kind() == std::io::ErrorKind::TimedOut && timeouts < 2 => {
                // One bad reserved port (typically a recently closed
                // four-tuple) must not condemn the relay. A genuinely
                // unreachable server still fails faster than the old
                // fifteen-second unbound connect timeout.
                timeouts += 1;
                last_bind = Some(e);
                continue;
            }
            Err(e) => return Err(e),
        }
    }
    Err(last_bind.unwrap_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AddrNotAvailable, "no upstream bind port available")
    }))
}

fn upstream_connect(dst: &SocketAddr) -> std::io::Result<TcpStream> {
    #[cfg(target_os = "macos")]
    {
        if crate::platform::redir::machine_local(dst) {
            return crate::platform::redir::loopback_connect(dst);
        }
    }
    #[cfg(windows)]
    {
        if dst.is_ipv4() {
            return Ok(marked_upstream_socket(dst)?.into());
        }
    }
    TcpStream::connect_timeout(dst, Duration::from_secs(15))
}

/// One redirected connection. `dst` is the original server the client
/// meant to reach; `emit` receives the appcore `add` for a takeover.
/// Returns when the connection is fully handled.
pub fn handle_conn(
    mut client: TcpStream,
    dst: SocketAddr,
    st: &Settings,
    emit: &dyn Fn(&Value),
) -> std::io::Result<()> {
    client.set_read_timeout(Some(IO_TIMEOUT))?;
    client.set_write_timeout(Some(IO_TIMEOUT))?;
    let peer = client.peer_addr().ok();

    // Read the request head before choosing the upstream socket: an
    // absolute-form target is the destination for deliberate HTTP-proxy
    // connections. Such connections are WDM's own loop-escape and must
    // relay end-to-end; they must never see the forged interception reply.
    let mut carry = Vec::new();
    let (req_head, _) = read_head(&mut client, &mut carry)?;
    if req_head.is_empty() {
        return Ok(());
    }
    let abs_dst = absolute_target(&req_head);
    if is_direct_proxy_dst(&dst) && abs_dst.is_none() {
        return Ok(());
    }
    let upstream_dst = abs_dst.unwrap_or(dst);
    let proxied = abs_dst.is_some();
    diag_log(&json!({"event":"request_head","peer":peer.map(|p| p.to_string()),"dst":upstream_dst.to_string(),"proxied":proxied}));

    let mut upstream = upstream_connect(&upstream_dst)?;
    diag_log(&json!({"event":"upstream_connected","peer":peer.map(|p| p.to_string()),"dst":upstream_dst.to_string(),"local":upstream.local_addr().ok().map(|a| a.to_string())}));
    upstream.set_read_timeout(Some(IO_TIMEOUT))?;
    upstream.set_write_timeout(Some(IO_TIMEOUT))?;

    // Request head client -> upstream. Redirected browser traffic is
    // already origin-form and goes verbatim; deliberate proxy traffic is
    // absolute-form and must be normalized for ordinary origin servers.
    // Keep forwarding after the head: POST/form bodies and late-arriving
    // request bytes must not wait for the server response head or both
    // sides can deadlock.
    let send_head = if proxied {
        origin_form_request(&req_head).unwrap_or_else(|| req_head.clone())
    } else {
        req_head.clone()
    };
    upstream.write_all(send_head.as_bytes())?;
    if !carry.is_empty() {
        upstream.write_all(&carry)?;
    }
    diag_log(&json!({"event":"request_sent","peer":peer.map(|p| p.to_string()),"dst":upstream_dst.to_string()}));
    let req_client = client.try_clone()?;
    let req_upstream = upstream.try_clone()?;
    let req_thread = std::thread::spawn(move || splice(req_client, req_upstream, Vec::new()));

    // response head upstream -> inspect
    let mut rcarry = Vec::new();
    let (res_head, complete) = match read_head(&mut upstream, &mut rcarry) {
        Ok(v) => v,
        Err(e) => {
            let _ = client.shutdown(Shutdown::Both);
            let _ = upstream.shutdown(Shutdown::Both);
            let _ = req_thread.join();
            return Err(e);
        }
    };
    diag_log(&json!({"event":"response_head","peer":peer.map(|p| p.to_string()),"dst":upstream_dst.to_string(),"len":res_head.len(),"complete":complete}));

    // macOS: never hijack a machine-local destination. The engine's
    // own plaintext fetches to a same-machine server hit the rdr
    // intrinsically (no route-to in that path, so no group exclusion
    // can apply) and there is no way to mark them out — hijacking them
    // would feed the engine our forged 204, turning a takeover into a
    // silent zero-byte "success". Relaying is safe: the loopback-bound
    // upstream escapes cleanly, so the browser still gets its bytes,
    // it just doesn't get taken over.
    #[cfg(target_os = "macos")]
    let hijackable = !proxied && !crate::platform::redir::machine_local(&dst);
    #[cfg(not(target_os = "macos"))]
    let hijackable = !proxied;
    if complete && hijackable && download_worthy(&req_head, &res_head, st) {
        // the hijack: client gets the forged reply and nothing else
        if let Err(e) = client.write_all(FORGED) {
            let _ = client.shutdown(Shutdown::Both);
            let _ = upstream.shutdown(Shutdown::Both);
            let _ = req_thread.join();
            return Err(e);
        }
        let _ = client.shutdown(Shutdown::Both);
        let _ = upstream.shutdown(Shutdown::Both);
        let _ = req_thread.join();
        if let Some(msg) = response_to_add(&req_head, &res_head, &dst) {
            emit(&msg);
        }
        return Ok(());
    }

    // pass-through: flush what we already read, then splice the response
    // side too. The request splice above is already moving client bytes.
    let res_thread = (|| -> std::io::Result<std::thread::JoinHandle<()>> {
        client.write_all(res_head.as_bytes())?;
        if !rcarry.is_empty() {
            client.write_all(&rcarry)?;
        }
        let res_client = client.try_clone()?;
        let res_upstream = upstream.try_clone()?;
        Ok(std::thread::spawn(move || {
            splice(res_upstream, res_client, Vec::new())
        }))
    })();
    let res_thread = match res_thread {
        Ok(t) => t,
        Err(e) => {
            let _ = client.shutdown(Shutdown::Both);
            let _ = upstream.shutdown(Shutdown::Both);
            let _ = req_thread.join();
            return Err(e);
        }
    };
    let _ = req_thread.join();
    let _ = res_thread.join();
    Ok(())
}

/// Accept loop. `lookup` maps the accepted socket to its original
/// destination; failures close the connection (a redirect we cannot
/// resolve must never blackhole silently — better a fast close than a
/// hang the user can't diagnose).
pub type SharedSettings = std::sync::Arc<std::sync::RwLock<Settings>>;

pub(crate) fn diag_log(msg: &Value) {
    static PATH: std::sync::OnceLock<Option<std::path::PathBuf>> = std::sync::OnceLock::new();
    let Some(path) = PATH.get_or_init(|| std::env::var_os("WDM_INTERCEPT_LOG").map(std::path::PathBuf::from)).as_ref() else {
        return;
    };
    let line = serde_json::to_string(msg).unwrap_or_default();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        use std::io::Write as _;
        let _ = writeln!(f, "{line}");
    }
}

pub fn serve(
    listener: TcpListener,
    st: SharedSettings,
    lookup: impl Fn(&TcpStream) -> Option<SocketAddr> + Send + Sync + 'static,
    emit: impl Fn(&Value) + Send + Sync + 'static,
) {
    let lookup = std::sync::Arc::new(lookup);
    let emit = std::sync::Arc::new(emit);
    for conn in listener.incoming() {
        let Ok(client) = conn else { continue };
        let st = st.clone();
        let lookup = lookup.clone();
        let emit = emit.clone();
        std::thread::spawn(move || {
            let peer = client.peer_addr().ok();
            let Some(dst) = lookup(&client) else {
                diag_log(&json!({"event":"lookup_miss","peer":peer.map(|p| p.to_string())}));
                return;
            };
            // per-connection snapshot: options edits reach new flows at
            // once, a connection in flight keeps one consistent policy
            let snap = st.read().map(|g| g.clone()).unwrap_or_default();
            let result = handle_conn(client, dst, &snap, emit.as_ref());
            match result {
                Ok(()) => diag_log(&json!({"event":"conn_ok","peer":peer.map(|p| p.to_string()),"dst":dst.to_string()})),
                Err(e) => diag_log(&json!({"event":"conn_error","peer":peer.map(|p| p.to_string()),"dst":dst.to_string(),"error":e.to_string()})),
            }
        });
    }
}

// -------------------------------------------------------------- tests ----

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn decision_matrix() {
        let mut st = Settings::default();
        st.file_types = vec!["zip".into(), "bin".into()];
        st.min_capture_kb = 0;
        let req = "GET /f/x.zip HTTP/1.1\r\nHost: h\r\nSec-Fetch-Dest: document\r\n\r\n";
        let res_bin = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 999\r\n\r\n";
        assert!(download_worthy(req, res_bin, &st));

        // html page with a zip extension nowhere — no
        let req_html = "GET /index.html HTTP/1.1\r\nHost: h\r\n\r\n";
        assert!(!download_worthy(req_html, res_bin, &st));

        // attachment disposition wins even without a watched ext
        let res_att = "HTTP/1.1 200 OK\r\nContent-Disposition: attachment; filename=\"a.dat\"\r\n\r\n";
        let req_dat = "GET /a.dat HTTP/1.1\r\nHost: h\r\nSec-Fetch-Dest: document\r\n\r\n";
        assert!(download_worthy(req_dat, res_att, &st));

        // min-size gate rejects small files when length is known
        st.min_capture_kb = 100;
        assert!(!download_worthy(req, res_bin, &st));
        let big = "HTTP/1.1 200 OK\r\nContent-Length: 999999\r\n\r\n";
        assert!(download_worthy(req, big, &st));

        // non-http noise is never a download
        assert!(!download_worthy(req, "garbage\r\n\r\n", &st));
    }

    #[test]
    fn fetch_metadata_is_the_hijack_gate() {
        let mut st = Settings::default();
        st.file_types = vec!["zip".into(), "cab".into(), "mp4".into()];
        st.min_capture_kb = 0;
        let res = "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: 99999\r\n\r\n";
        let nav = |extra: &str| format!("GET /f/x.zip HTTP/1.1\r\nHost: h\r\n{extra}\r\n");

        // a clicked link / typed url is a document navigation — hijackable
        assert!(download_worthy(&nav("Sec-Fetch-Dest: document\r\n"), res, &st));
        // page resources are never hijacked, extension match or not
        assert!(download_worthy(&nav("Sec-Fetch-Dest: iframe
"), res, &st));
        for dest in ["image", "script", "style", "video", "audio", "font", "empty"] {
            let req = nav(&format!("Sec-Fetch-Dest: {dest}\r\n"));
            assert!(!download_worthy(&req, res, &st), "Sec-Fetch-Dest: {dest} must relay");
        }
        // legacy navigation shape without fetch metadata: browser accept
        assert!(download_worthy(
            &nav("Accept: text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8\r\n"),
            res,
            &st
        ));
        // curl/background-service shape: never hijacked — a component
        // updater fetching a plaintext .cab is indistinguishable from
        // curl at this layer, and both must pass through
        assert!(!download_worthy(&nav("Accept: */*\r\n"), res, &st));
        assert!(!download_worthy(&nav(""), res, &st));
    }
    #[test]
    fn url_and_filename_rebuild() {
        let req = "GET /dir/file.zip?x=1 HTTP/1.1\r\nHost: ex.com:80\r\nUser-Agent: t\r\n\r\n";
        assert_eq!(
            request_url(req, &"1.2.3.4:80".parse().unwrap()).unwrap(),
            "http://ex.com:80/dir/file.zip?x=1"
        );
        // absolute-form already complete
        let abs = "GET http://x.y/z.bin HTTP/1.1\r\n\r\n";
        assert_eq!(
            request_url(abs, &"1.2.3.4:80".parse().unwrap()).unwrap(),
            "http://x.y/z.bin"
        );
        let res = "HTTP/1.1 200\r\nContent-Disposition: attachment; filename*=UTF-8''re%20p.bin\r\n\r\n";
        assert_eq!(disposition_filename(res).unwrap(), "re%20p.bin");
    }

    #[test]
    fn disposition_filename_reads_only_recognized_parameters() {
        let hdrs = "Content-Disposition: attachment; filename-extra=ignored.zip; FILENAME = \"dir\\caf\u{e9}.zip\"\r\n";
        assert_eq!(disposition_filename(hdrs).as_deref(), Some("caf\u{e9}.zip"));

        let hdrs = "Content-Disposition: attachment; cat\u{e9}gorie=images; filename-alt=file.png\r\n";
        assert_eq!(disposition_filename(hdrs), None);
    }

    #[test]
    fn add_message_matches_extension_contract() {
        let req = "GET /f.iso HTTP/1.1\r\nHost: cdn.x\r\nReferer: http://cdn.x/p\r\nCookie: a=b\r\n\r\n";
        let res = "HTTP/1.1 200 OK\r\nContent-Type: application/x-iso; charset=x\r\nContent-Length: 42\r\nContent-Disposition: attachment; filename=\"f.iso\"\r\n\r\n";
        let m = response_to_add(req, res, &"9.9.9.9:80".parse().unwrap()).unwrap();
        assert_eq!(m["cmd"], "add");
        assert_eq!(m["intercepted"], true);
        assert_eq!(m["url"], "http://cdn.x/f.iso");
        assert_eq!(m["size"], 42);
        assert_eq!(m["mime"], "application/x-iso");
        assert_eq!(m["server_ip"], "9.9.9.9");
        assert_eq!(m["filename"], "f.iso");
        assert!(m["headers"].as_str().unwrap().contains("Cookie: a=b"));
    }

    /// Full loopback pass-through: a fake client speaking through
    /// handle_conn as if redirected must receive the upstream bytes
    /// untouched when the type is not download-worthy.
    #[test]
    fn relay_passes_bytes_through() {
        relay_case("index.html", "text/html", false);
    }

    #[test]
    fn relay_hijacks_download_worthy() {
        relay_case("file.bin", "application/octet-stream", true);
    }

    /// macOS: traffic to a machine-local destination can't be looped
    /// back out through pf, so hijacking it would truncate the
    /// download (the relay connects through the loopback escape but a
    /// forged 204 leaves the browser with zero bytes). The proxy must
    /// relay such streams untouched instead.
    #[cfg(target_os = "macos")]
    #[test]
    fn machine_local_destination_is_never_hijacked() {
        pin_machine_local(true);
        relay_case("file.bin", "application/octet-stream", false);
        pin_machine_local(false);
    }

    #[cfg(windows)]
    #[test]
    fn windows_upstream_socket_uses_marked_reserved_source() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        // Keep the peer open until after Windows polls for connect completion.
        let s = marked_upstream_socket(&a).unwrap();
        let (_peer, _) = l.accept().unwrap();
        let port = s.local_addr().unwrap().as_socket().unwrap().port();
        assert!(crate::platform::divert::is_upstream_port(port));
        // Several Windows versions report success for IP_TOS yet still
        // return/emit zero on TCP. When the OS does expose a mark it must
        // be exactly the loop-prevention magic; connectivity must not depend
        // on that mark existing.
        if let Ok(tos) = s.tos_v4() {
            assert!(tos == 0 || tos == crate::platform::divert::TOS_MAGIC as u32);
        }
        drop(s);
    }

    #[cfg(windows)]
    #[test]
    fn windows_upstream_ports_rotate() {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let a = l.local_addr().unwrap();
        let s1 = marked_upstream_socket(&a).unwrap();
        let (_peer1, _) = l.accept().unwrap();
        let s2 = marked_upstream_socket(&a).unwrap();
        let (_peer2, _) = l.accept().unwrap();
        assert_ne!(
            s1.local_addr().unwrap().as_socket().unwrap().port(),
            s2.local_addr().unwrap().as_socket().unwrap().port()
        );
        drop((s1, s2));
    }

    #[test]
    fn absolute_form_destination_parsing() {
        let req = "GET http://127.0.0.1:18080/dir/x.bin?q=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n";
        assert_eq!(absolute_target(req).unwrap(), "127.0.0.1:18080".parse().unwrap());
        let default_port = "GET http://127.0.0.1/x.bin HTTP/1.1\r\n\r\n";
        assert_eq!(absolute_target(default_port).unwrap(), "127.0.0.1:80".parse().unwrap());
        assert!(absolute_target("GET /x.bin HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").is_none());
        assert!(absolute_target("GET https://127.0.0.1/x.bin HTTP/1.1\r\n\r\n").is_none());
        assert_eq!(
            origin_form_request(req).unwrap(),
            "GET /dir/x.bin?q=1 HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n"
        );
    }

    /// Deliberate HTTP-proxy use is relay-only even when the response is
    /// exactly what a redirected browser download would hijack. This is
    /// the engine loop-escape: feeding it the forged 204 would be silent
    /// zero-byte corruption.
    #[test]
    fn absolute_form_relays_without_hijack() {
        let _serial = relay_lock().lock().unwrap();
        let up = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = up.local_addr().unwrap();
        let body = b"engine-payload-must-survive".to_vec();
        let body_up = body.clone();
        let server = std::thread::spawn(move || {
            let (mut s, _) = up.accept().unwrap();
            let mut req = Vec::new();
            let mut b = [0u8; 2048];
            loop {
                let n = s.read(&mut b).unwrap();
                req.extend_from_slice(&b[..n]);
                if req.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            assert!(String::from_utf8_lossy(&req).starts_with("GET /file.bin HTTP/1.1\r\n"));
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/octet-stream\r\nContent-Length: {}\r\n\r\n",
                body_up.len()
            );
            s.write_all(head.as_bytes()).unwrap();
            s.write_all(&body_up).unwrap();
            s.shutdown(Shutdown::Write).unwrap();
            let mut sink = [0u8; 512];
            while s.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
        });

        let redir = TcpListener::bind("127.0.0.1:0").unwrap();
        let redir_addr = redir.local_addr().unwrap();
        let mut st = Settings::default();
        st.file_types = vec!["bin".into()];
        st.min_capture_kb = 0;
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let ev2 = events.clone();
        let proxy = std::thread::spawn(move || {
            let (client, _) = redir.accept().unwrap();
            let emit = move |v: &Value| {
                ev2.lock().unwrap().push(v.clone());
            };
            handle_conn(client, direct_proxy_dst(), &st, &emit)
        });

        let mut c = TcpStream::connect(redir_addr).unwrap();
        let get = format!("GET http://{up_addr}/file.bin HTTP/1.1\r\nHost: {up_addr}\r\n\r\n");
        c.write_all(get.as_bytes()).unwrap();
        let mut out = Vec::new();
        c.read_to_end(&mut out).unwrap();
        drop(c);
        proxy.join().unwrap().unwrap();
        server.join().unwrap();
        assert!(out.windows(body.len()).any(|w| w == body.as_slice()));
        assert!(!String::from_utf8_lossy(&out).starts_with("HTTP/1.0 204 Intercepted"));
        assert!(events.lock().unwrap().is_empty());
    }

    /// A body sent after the request head must flow upstream while the
    /// proxy waits to inspect the response; otherwise POST deadlocks.
    #[test]
    fn post_body_flows_before_response() {
        let body = vec![0x5a; 64 * 1024];
        let body_up = body.clone();
        let up = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = up.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (mut s, _) = up.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
            let mut req = Vec::new();
            let mut b = [0u8; 8192];
            let mut head_end = None;
            while head_end.is_none() {
                let n = s.read(&mut b).unwrap();
                assert!(n > 0);
                req.extend_from_slice(&b[..n]);
                head_end = req.windows(4).position(|w| w == b"\r\n\r\n").map(|p| p + 4);
            }
            let head_end = head_end.unwrap();
            let want: usize = String::from_utf8_lossy(&req[..head_end])
                .lines()
                .filter_map(|l| l.split_once(':'))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("Content-Length"))
                .and_then(|(_, v)| v.trim().parse().ok())
                .unwrap();
            while req.len() - head_end < want {
                let n = s.read(&mut b).unwrap();
                assert!(n > 0);
                req.extend_from_slice(&b[..n]);
            }
            assert_eq!(&req[head_end..head_end + want], body_up.as_slice());
            s.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            s.shutdown(Shutdown::Write).unwrap();
        });

        let redir = TcpListener::bind("127.0.0.1:0").unwrap();
        let redir_addr = redir.local_addr().unwrap();
        let st = Settings::default();
        let proxy = std::thread::spawn(move || {
            let (client, _) = redir.accept().unwrap();
            handle_conn(client, up_addr, &st, &|_| {})
        });

        let mut c = TcpStream::connect(redir_addr).unwrap();
        c.write_all(
            format!(
                "POST /upload.html HTTP/1.1\r\nHost: test.local\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        )
        .unwrap();
        std::thread::sleep(Duration::from_millis(150));
        c.write_all(&body).unwrap();
        let mut out = Vec::new();
        c.read_to_end(&mut out).unwrap();
        drop(c);
        proxy.join().unwrap().unwrap();
        server.join().unwrap();
        let text = String::from_utf8_lossy(&out);
        assert!(text.starts_with("HTTP/1.1 200 OK\r\n"));
        assert!(text.ends_with("\r\n\r\nok"));
    }

    fn relay_lock() -> &'static std::sync::Mutex<()> {
        static L: std::sync::Mutex<()> = std::sync::Mutex::new(());
        &L
    }

    fn relay_case(path: &str, mime: &str, expect_hijack: bool) {
        // Machine-locality is pinned process-wide (the pin must reach
        // spawned connection threads), so every relay case serializes
        // to keep the pin from leaking across parallel tests.
        let _serial = relay_lock().lock().unwrap();
        // upstream server: answers one request with a small payload
        let up = TcpListener::bind("127.0.0.1:0").unwrap();
        let up_addr = up.local_addr().unwrap();
        let body = b"payload-bytes-0123456789".to_vec();
        let body_up = body.clone();
        let mime = mime.to_string();
        let server = std::thread::spawn(move || {
            let body = body_up;
            let (mut s, _) = up.accept().unwrap();
            let mut req = Vec::new();
            let mut b = [0u8; 1024];
            // read the head
            loop {
                let n = s.read(&mut b).unwrap();
                req.extend_from_slice(&b[..n]);
                if req.windows(4).any(|w| w == b"\r\n\r\n") {
                    break;
                }
            }
            let head = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\n\r\n",
                body.len()
            );
            s.write_all(head.as_bytes()).unwrap();
            s.write_all(&body).unwrap();
            s.shutdown(Shutdown::Write).unwrap();
            // keep reading so client close doesn't RST us
            let mut sink = [0u8; 512];
            while s.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
        });

        // "client" side of the redirect: the socket pair trick — accept
        // one connection on a listener and treat it as the client half.
        let redir = TcpListener::bind("127.0.0.1:0").unwrap();
        let redir_addr = redir.local_addr().unwrap();
        let mut st = Settings::default();
        st.file_types = vec!["bin".into()];
        let events = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let ev2 = events.clone();
        let proxy = std::thread::spawn(move || {
            let (client, _) = redir.accept().unwrap();
            let emit = move |v: &Value| {
                ev2.lock().unwrap().push(v.clone());
            };
            handle_conn(client, up_addr, &st, &emit)
        });

        let mut c = TcpStream::connect(redir_addr).unwrap();
        let get = format!(
            "GET /{path} HTTP/1.1\r\nHost: test.local\r\nSec-Fetch-Dest: document\r\n\r\n"
        );
        c.write_all(get.as_bytes()).unwrap();
        let mut out = Vec::new();
        let mut b = [0u8; 1024];
        c.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
        loop {
            match c.read(&mut b) {
                Ok(0) => break,
                Ok(n) => out.extend_from_slice(&b[..n]),
                Err(_) => break,
            }
        }
        drop(c); // the client half must close before the splices can end
        let _ = proxy.join().unwrap();
        server.join().unwrap();

        let text = String::from_utf8_lossy(&out);
        if expect_hijack {
            assert!(text.starts_with("HTTP/1.0 204 Intercepted"), "{text}");
            assert!(!out.windows(body.len()).any(|w| w == body.as_slice()));
            let ev = events.lock().unwrap();
            assert_eq!(ev.len(), 1);
            assert_eq!(ev[0]["intercepted"], true);
        } else {
            assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
            assert!(out.windows(body.len()).any(|w| w == body.as_slice()));
            assert!(events.lock().unwrap().is_empty());
        }
    }
}
