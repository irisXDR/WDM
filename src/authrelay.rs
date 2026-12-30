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

//! An authenticating relay for HTTP proxies that want NTLM, Negotiate or
//! Digest.
//!
//! ureq writes the `CONNECT` for https downloads itself and only knows
//! Basic proxy credentials, and NTLM authenticates a *connection*, not a
//! request. So once a proxy's 407 is known to want one of those schemes,
//! WDM points ureq at a local relay. Each connection gets its own
//! connection to the real proxy; the relay completes the handshake and
//! gets out of the way: a CONNECT becomes a byte pipe, a plain request's
//! response is passed back. ureq authenticates to the relay with a random
//! per-relay token, so no other program can borrow the proxy login.

use crate::model::Endpoint;
use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

const IO_TIMEOUT: Duration = Duration::from_secs(600);
const MAX_HEAD: usize = 64 * 1024;
const MAX_BODY: u64 = 16 * 1024 * 1024;

fn key(host: &str, port: u16) -> String {
    format!("{}:{}", host.trim().to_ascii_lowercase(), port)
}

/// Proxies known to want a scheme only the relay speaks.
fn schemes() -> &'static Mutex<HashMap<String, &'static str>> {
    static S: OnceLock<Mutex<HashMap<String, &'static str>>> = OnceLock::new();
    S.get_or_init(Default::default)
}

/// Running relays: (upstream, scheme, login) → its local endpoint.
fn relays() -> &'static Mutex<HashMap<String, Endpoint>> {
    static R: OnceLock<Mutex<HashMap<String, Endpoint>>> = OnceLock::new();
    R.get_or_init(Default::default)
}

/// The scheme names in challenge headers (`Basic realm="x", NTLM`).
fn scheme_names(values: &[&str]) -> Vec<String> {
    values
        .iter()
        .flat_map(|v| v.split(','))
        .filter_map(|p| p.split_whitespace().next())
        .filter(|t| !t.contains('='))
        .map(|t| t.to_ascii_lowercase())
        .collect()
}

/// Record what a proxy's 407 offered. When it offers no Basic (which ureq
/// answers itself) but NTLM, Negotiate or Digest, later requests go via
/// the relay; returns that scheme.
pub fn note_offers(host: &str, port: u16, offers: &[&str]) -> Option<&'static str> {
    if scheme_names(offers).iter().any(|s| s == "basic") {
        return None;
    }
    let scheme = match crate::ntlm::offered(offers) {
        Some(s) => s,
        None if crate::digest::parse_challenge(offers.iter().copied()).is_some() => "Digest",
        None => return None,
    };
    schemes().lock().unwrap().insert(key(host, port), scheme);
    Some(scheme)
}

/// The relay scheme a proxy is known to want, if any.
pub fn scheme_for(host: &str, port: u16) -> Option<&'static str> {
    schemes().lock().unwrap().get(&key(host, port)).copied()
}

/// Forget what was learned about a proxy (tests, settings changes).
pub fn forget(host: &str, port: u16) {
    schemes().lock().unwrap().remove(&key(host, port));
}

/// Ask a proxy what it wants: an unauthenticated CONNECT to `target`
/// (`host:port`) and the 407's `Proxy-Authenticate` values, used when ureq
/// reports an https 407 without its headers.
pub fn fetch_offers(proxy: &Endpoint, target: &str) -> Vec<String> {
    let run = || -> io::Result<Vec<String>> {
        let (mut w, mut r) = connect(&proxy.host, proxy.port)?;
        w.write_all(
            format!("CONNECT {target} HTTP/1.1\r\nHost: {target}\r\nProxy-Connection: Keep-Alive\r\n\r\n")
                .as_bytes(),
        )?;
        let head = read_head(&mut r)?;
        Ok(header_values(&head, "proxy-authenticate")
            .into_iter()
            .map(String::from)
            .collect())
    };
    run().unwrap_or_default()
}

/// A random token for the ureq → relay leg.
fn token() -> String {
    use std::hash::{BuildHasher, Hasher};
    let mut out = String::new();
    for i in 0..2u64 {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_u64(i);
        h.write_u128(
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0),
        );
        out.push_str(&format!("{:016x}", h.finish()));
    }
    out
}

struct Upstream {
    host: String,
    port: u16,
    user: String,
    pass: String,
    scheme: &'static str,
    /// `Basic base64("wdm:<token>")` — what ureq must present.
    gate: String,
}

/// The local endpoint relaying to `up` with `scheme`, started on first use
/// and shared afterwards. Its user/password is the relay token, which ureq
/// sends like any proxy login.
pub fn relay_endpoint(up: &Endpoint, scheme: &'static str) -> Option<Endpoint> {
    let pass_id = format!("{:x}", md5::compute(up.pass.as_bytes()));
    let id = format!(
        "{}|{}|{}|{}",
        key(&up.host, up.port),
        scheme,
        up.user,
        pass_id
    );
    let mut map = relays().lock().unwrap();
    if let Some(ep) = map.get(&id) {
        return Some(ep.clone());
    }
    let l = std::net::TcpListener::bind("127.0.0.1:0").ok()?;
    let port = l.local_addr().ok()?.port();
    let tok = token();
    let upstream = Arc::new(Upstream {
        host: up.host.clone(),
        port: up.port,
        user: up.user.clone(),
        pass: up.pass.clone(),
        scheme,
        gate: format!(
            "Basic {}",
            crate::engine::base64_encode(format!("wdm:{tok}").as_bytes())
        ),
    });
    std::thread::spawn(move || {
        for c in l.incoming().flatten() {
            let u = upstream.clone();
            std::thread::spawn(move || {
                let _ = handle(c, &u);
            });
        }
    });
    let ep = Endpoint {
        host: "127.0.0.1".into(),
        port,
        user: "wdm".into(),
        pass: tok,
    };
    map.insert(id, ep.clone());
    Some(ep)
}

// --------------------------------------------------------------- wire

fn connect(host: &str, port: u16) -> io::Result<(TcpStream, BufReader<TcpStream>)> {
    let addrs = crate::net::resolve_v4_first(&format!("{host}:{port}"))?;
    let mut last = io::Error::new(io::ErrorKind::NotFound, "proxy has no address");
    for a in addrs {
        match TcpStream::connect_timeout(&a, Duration::from_secs(30)) {
            Ok(s) => {
                s.set_read_timeout(Some(IO_TIMEOUT))?;
                s.set_write_timeout(Some(IO_TIMEOUT))?;
                let _ = s.set_nodelay(true);
                return Ok((s.try_clone()?, BufReader::new(s)));
            }
            Err(e) => last = e,
        }
    }
    Err(last)
}

/// One message head (start line + headers), without the blank line.
fn read_head<R: BufRead>(r: &mut R) -> io::Result<String> {
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if r.read_line(&mut line)? == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "connection closed",
            ));
        }
        if line == "\r\n" || line == "\n" {
            if head.is_empty() {
                continue; // stray CRLF between messages
            }
            return Ok(head);
        }
        head.push_str(&line);
        if head.len() > MAX_HEAD {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "header too large",
            ));
        }
    }
}

fn header_values<'a>(head: &'a str, name: &str) -> Vec<&'a str> {
    head.lines()
        .skip(1)
        .filter_map(|l| l.split_once(':'))
        .filter(|(k, _)| k.trim().eq_ignore_ascii_case(name))
        .map(|(_, v)| v.trim())
        .collect()
}

fn status(head: &str) -> u16 {
    head.split_whitespace()
        .nth(1)
        .and_then(|s| s.parse().ok())
        .unwrap_or(0)
}

fn content_length(head: &str) -> Option<u64> {
    header_values(head, "content-length")
        .first()
        .and_then(|v| v.parse().ok())
}

fn chunked(head: &str) -> bool {
    header_values(head, "transfer-encoding")
        .iter()
        .any(|v| v.to_ascii_lowercase().contains("chunked"))
}

fn closes(head: &str) -> bool {
    ["connection", "proxy-connection"].iter().any(|n| {
        header_values(head, n)
            .iter()
            .any(|v| v.eq_ignore_ascii_case("close"))
    }) || head.starts_with("HTTP/1.0")
}

/// Copy (or with `out` = None, skip) a response body framed by `head`.
/// Returns whether the connection is still usable afterwards.
fn body<R: BufRead>(
    r: &mut R,
    head: &str,
    mut out: Option<&mut dyn Write>,
    no_body: bool,
) -> io::Result<bool> {
    let code = status(head);
    if no_body || (100..200).contains(&code) || code == 204 || code == 304 {
        return Ok(!closes(head));
    }
    let copy = |r: &mut R, n: u64, out: &mut Option<&mut dyn Write>| -> io::Result<()> {
        let mut take = r.by_ref().take(n);
        match out {
            Some(w) => {
                io::copy(&mut take, w)?;
            }
            None => {
                io::copy(&mut take, &mut io::sink())?;
            }
        }
        Ok(())
    };
    if chunked(head) {
        loop {
            let mut size_line = String::new();
            if r.read_line(&mut size_line)? == 0 {
                return Ok(false);
            }
            if let Some(w) = out.as_mut() {
                w.write_all(size_line.as_bytes())?;
            }
            let n =
                u64::from_str_radix(size_line.trim().split(';').next().unwrap_or("0").trim(), 16)
                    .unwrap_or(0);
            if n == 0 {
                // trailers up to the blank line
                loop {
                    let mut t = String::new();
                    if r.read_line(&mut t)? == 0 {
                        return Ok(false);
                    }
                    if let Some(w) = out.as_mut() {
                        w.write_all(t.as_bytes())?;
                    }
                    if t == "\r\n" || t == "\n" {
                        return Ok(!closes(head));
                    }
                }
            }
            copy(r, n + 2, &mut out)?; // data + CRLF
        }
    }
    match content_length(head) {
        Some(n) => {
            copy(r, n, &mut out)?;
            Ok(!closes(head))
        }
        None => {
            copy(r, u64::MAX, &mut out)?;
            Ok(false)
        }
    }
}

/// `head` for the client: hop-by-hop connection headers replaced by
/// `Connection: close` (every relayed response ends its connection).
fn client_head(head: &str) -> String {
    let mut out = String::new();
    for (i, l) in head.lines().enumerate() {
        let name = l
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if i > 0
            && matches!(
                name.as_str(),
                "connection" | "proxy-connection" | "keep-alive"
            )
        {
            continue;
        }
        out.push_str(l);
        out.push_str("\r\n");
    }
    out.push_str("Connection: close\r\n\r\n");
    out
}

/// Run `request` (start line + headers, without auth or connection
/// headers) through the proxy's handshake. Returns the upstream
/// connection and the final response head (its body still unread).
fn handshake(
    up: &Upstream,
    request: &str,
    headers: &[String],
    body: &[u8],
) -> io::Result<(TcpStream, BufReader<TcpStream>, String)> {
    let send = |w: &mut TcpStream, auth: Option<&str>| -> io::Result<()> {
        let mut m = format!("{request}\r\n");
        for h in headers {
            m.push_str(h);
            m.push_str("\r\n");
        }
        if let Some(a) = auth {
            m.push_str(&format!("Proxy-Authorization: {a}\r\n"));
        }
        m.push_str("Proxy-Connection: Keep-Alive\r\nConnection: Keep-Alive\r\n\r\n");
        w.write_all(m.as_bytes())?;
        w.write_all(body)?;
        w.flush()
    };
    let (mut w, mut r) = connect(&up.host, up.port)?;
    if up.scheme == "Digest" {
        send(&mut w, None)?;
        let head = read_head(&mut r)?;
        if status(&head) != 407 {
            return Ok((w, r, head));
        }
        let offers = header_values(&head, "proxy-authenticate");
        let Some(chal) = crate::digest::parse_challenge(offers.iter().copied()) else {
            return Ok((w, r, head));
        };
        let reusable = body_skip(&mut r, &head)?;
        let mut parts = request.split_whitespace();
        let method = parts.next().unwrap_or("GET");
        let uri = parts.next().unwrap_or("/");
        let d =
            crate::digest::DigestAuth::new(up.host.clone(), up.user.clone(), up.pass.clone(), chal);
        let a = d.header(method, uri);
        if !reusable {
            (w, r) = connect(&up.host, up.port)?;
        }
        send(&mut w, Some(&a))?;
        let head = read_head(&mut r)?;
        return Ok((w, r, head));
    }
    // NTLM / Negotiate: both legs on this one connection.
    let auth = crate::ntlm::NtlmAuth::new(up.host.clone(), up.scheme, &up.user, &up.pass);
    send(&mut w, Some(&auth.opening()))?;
    let head = read_head(&mut r)?;
    if status(&head) != 407 {
        return Ok((w, r, head));
    }
    let answer = auth.answer(&header_values(&head, "proxy-authenticate"));
    let reusable = body_skip(&mut r, &head)?;
    match answer {
        Some(a) if reusable => {
            send(&mut w, Some(&a))?;
            let head = read_head(&mut r)?;
            Ok((w, r, head))
        }
        _ => Ok((w, r, head)),
    }
}

fn body_skip(r: &mut BufReader<TcpStream>, head: &str) -> io::Result<bool> {
    body(r, head, None, false)
}

/// One client (ureq) connection.
fn handle(client: TcpStream, up: &Upstream) -> io::Result<()> {
    client.set_read_timeout(Some(IO_TIMEOUT))?;
    let mut cr = BufReader::new(client.try_clone()?);
    let mut cw = client;
    let head = read_head(&mut cr)?;
    let mut lines = head.lines();
    let request = lines.next().unwrap_or("").to_string();
    let mut headers = vec![];
    let mut gated = false;
    let mut len = 0u64;
    for l in lines {
        let name = l
            .split(':')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        let value = l.split_once(':').map(|(_, v)| v.trim()).unwrap_or("");
        match name.as_str() {
            "proxy-authorization" => gated |= value == up.gate,
            "proxy-connection" | "connection" | "keep-alive" => {}
            _ => {
                if name == "content-length" {
                    len = value.parse().unwrap_or(0);
                }
                headers.push(l.to_string());
            }
        }
    }
    if !gated {
        cw.write_all(
            b"HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: Basic realm=\"WDM\"\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
        )?;
        return Ok(());
    }
    let method = request
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_uppercase();
    let is_connect = method == "CONNECT";
    let mut payload = vec![];
    if !is_connect && len > 0 {
        cr.by_ref()
            .take(len.min(MAX_BODY))
            .read_to_end(&mut payload)?;
    }
    let (uw, mut ur, resp) = handshake(up, &request, &headers, &payload)?;
    if is_connect && status(&resp) == 200 {
        // Tunnel: drop the proxy's own headers and pipe both ways.
        body(&mut ur, &resp, None, true)?;
        cw.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")?;
        let mut cw2 = cw.try_clone()?;
        let mut uw2 = uw.try_clone()?;
        let down = std::thread::spawn(move || {
            let _ = io::copy(&mut ur, &mut cw2);
            let _ = cw2.shutdown(std::net::Shutdown::Write);
        });
        let _ = io::copy(&mut cr, &mut uw2);
        let _ = uw.shutdown(std::net::Shutdown::Write);
        let _ = down.join();
        return Ok(());
    }
    if status(&resp) == 407 {
        // Refused with these credentials: tell ureq plainly (it reports
        // a proxy 407 and WDM asks for a new login).
        let offers: Vec<String> = header_values(&resp, "proxy-authenticate")
            .iter()
            .map(|v| format!("Proxy-Authenticate: {v}\r\n"))
            .collect();
        cw.write_all(
            format!(
                "HTTP/1.1 407 Proxy Authentication Required\r\n{}Content-Length: 0\r\nConnection: close\r\n\r\n",
                offers.concat()
            )
            .as_bytes(),
        )?;
        return Ok(());
    }
    cw.write_all(client_head(&resp).as_bytes())?;
    body(&mut ur, &resp, Some(&mut cw), method == "HEAD")?;
    cw.flush()?;
    drop(uw);
    Ok(())
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A proxy that wants `scheme` ("NTLM" or "Digest") from bob/pw:
    /// after the handshake it serves `body` for plain requests and
    /// tunnels CONNECT to the named host:port. Counts accepted logins.
    pub(crate) fn auth_proxy(scheme: &'static str, body: Vec<u8>) -> (u16, Arc<AtomicUsize>) {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let ok = Arc::new(AtomicUsize::new(0));
        let ok2 = ok.clone();
        std::thread::spawn(move || {
            for s in l.incoming().flatten() {
                let (body, ok) = (body.clone(), ok2.clone());
                std::thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut w = s;
                    let mut challenge: Option<[u8; 8]> = None;
                    loop {
                        let Ok(head) = read_head(&mut r) else { return };
                        let req = head.lines().next().unwrap_or("").to_string();
                        let pa = header_values(&head, "proxy-authorization")
                            .first()
                            .map(|s| s.to_string())
                            .unwrap_or_default();
                        let deny = |w: &mut TcpStream, offer: &str| {
                            let page = "<html>denied</html>";
                            let _ = w.write_all(
                                format!("HTTP/1.1 407 Proxy Authentication Required\r\nProxy-Authenticate: {offer}\r\nContent-Length: {}\r\n\r\n{page}", page.len())
                                    .as_bytes(),
                            );
                        };
                        let accepted = if scheme == "NTLM" {
                            let tok = crate::ntlm::token(&[pa.as_str()], "NTLM");
                            match tok.as_ref().filter(|t| t.len() > 12).map(|t| t[8]) {
                                Some(1) => {
                                    let server = [7u8, 6, 5, 4, 3, 2, 1, 0];
                                    challenge = Some(server);
                                    let mut t2 = b"NTLMSSP\0".to_vec();
                                    t2.extend_from_slice(&2u32.to_le_bytes());
                                    t2.extend_from_slice(&[0, 0, 0, 0, 48, 0, 0, 0]);
                                    t2.extend_from_slice(&0x0088_0201u32.to_le_bytes());
                                    t2.extend_from_slice(&server);
                                    t2.extend_from_slice(&[0; 8]);
                                    t2.extend_from_slice(&[4, 0, 4, 0, 48, 0, 0, 0]);
                                    t2.extend_from_slice(&[0, 0, 0, 0]);
                                    deny(
                                        &mut w,
                                        &format!("NTLM {}", crate::engine::base64_encode(&t2)),
                                    );
                                    continue;
                                }
                                Some(3) => {
                                    let t3 = tok.unwrap();
                                    let f = |i: usize| {
                                        let o = 12 + i * 8;
                                        let n = u16::from_le_bytes([t3[o], t3[o + 1]]) as usize;
                                        let off = u32::from_le_bytes(
                                            t3[o + 4..o + 8].try_into().unwrap(),
                                        )
                                            as usize;
                                        t3[off..off + n].to_vec()
                                    };
                                    let txt = |b: Vec<u8>| {
                                        String::from_utf16_lossy(
                                            &b.chunks(2)
                                                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                                                .collect::<Vec<_>>(),
                                        )
                                    };
                                    let (nt, user) = (f(1), txt(f(3)));
                                    match challenge.take() {
                                        Some(sv) if nt.len() > 16 && user == "bob" => {
                                            let key =
                                                crate::ntlm::ntowf_v2("pw", &user, &txt(f(2)));
                                            crate::ntlm::hmac_md5(&key, &[&sv, &nt[16..]])[..]
                                                == nt[..16]
                                        }
                                        _ => false,
                                    }
                                }
                                _ => false,
                            }
                        } else {
                            // Digest: recompute the expected response.
                            match crate::digest::parse_challenge(["Digest realm=\"px\", nonce=\"n0\", qop=\"auth\"".to_string()
                            .as_str()])
                            {
                                Some(_) if pa.starts_with("Digest ") => {
                                    let p = |k: &str| {
                                        pa.split(&format!("{k}="))
                                            .nth(1)
                                            .map(|v| {
                                                v.trim_start_matches('"')
                                                    .split(['"', ','])
                                                    .next()
                                                    .unwrap_or("")
                                                    .to_string()
                                            })
                                            .unwrap_or_default()
                                    };
                                    let ha1 = format!(
                                        "{:x}",
                                        md5::compute(format!("{}:px:pw", p("username")))
                                    );
                                    let ha2 = format!(
                                        "{:x}",
                                        md5::compute(format!(
                                            "{}:{}",
                                            req.split(' ').next().unwrap_or(""),
                                            p("uri")
                                        ))
                                    );
                                    let want = format!(
                                        "{:x}",
                                        md5::compute(format!(
                                            "{ha1}:n0:{}:{}:auth:{ha2}",
                                            p("nc"),
                                            p("cnonce")
                                        ))
                                    );
                                    p("username") == "bob" && p("response") == want
                                }
                                _ => false,
                            }
                        };
                        if !accepted {
                            let offer = if scheme == "NTLM" {
                                "NTLM".to_string()
                            } else {
                                "Digest realm=\"px\", nonce=\"n0\", qop=\"auth\"".to_string()
                            };
                            deny(&mut w, &offer);
                            continue;
                        }
                        ok.fetch_add(1, Ordering::SeqCst);
                        if req.starts_with("CONNECT ") {
                            let target = req.split_whitespace().nth(1).unwrap().to_string();
                            let up = TcpStream::connect(target).unwrap();
                            let _ = w.write_all(b"HTTP/1.1 200 Connection established\r\n\r\n");
                            let (mut a, mut b) = (up.try_clone().unwrap(), w.try_clone().unwrap());
                            std::thread::spawn(move || {
                                let _ = io::copy(&mut a, &mut b);
                            });
                            let mut up2 = up;
                            let _ = io::copy(&mut r, &mut up2);
                            return;
                        }
                        let _ = w.write_all(
                            format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", body.len())
                                .as_bytes(),
                        );
                        let _ = w.write_all(&body);
                    }
                });
            }
        });
        (port, ok)
    }

    fn get_via(relay: &Endpoint, url: &str) -> (u16, Vec<u8>) {
        let (mut w, mut r) = connect(&relay.host, relay.port).unwrap();
        let gate =
            crate::engine::base64_encode(format!("{}:{}", relay.user, relay.pass).as_bytes());
        w.write_all(
            format!("GET {url} HTTP/1.1\r\nHost: x\r\nProxy-Authorization: Basic {gate}\r\n\r\n")
                .as_bytes(),
        )
        .unwrap();
        let head = read_head(&mut r).unwrap();
        let mut body = vec![];
        r.read_to_end(&mut body).unwrap();
        (status(&head), body)
    }

    #[test]
    fn plain_requests_through_ntlm_and_digest_proxies() {
        for scheme in ["NTLM", "Digest"] {
            let (port, ok) = auth_proxy(scheme, b"through the proxy".to_vec());
            let up = Endpoint {
                host: "127.0.0.1".into(),
                port,
                user: if scheme == "NTLM" {
                    "CORP\\bob".into()
                } else {
                    "bob".into()
                },
                pass: "pw".into(),
            };
            let relay = relay_endpoint(&up, scheme).unwrap();
            let (code, body) = get_via(&relay, "http://files.example/x.bin");
            assert_eq!(
                (code, body.as_slice()),
                (200, &b"through the proxy"[..]),
                "{scheme}"
            );
            assert_eq!(ok.load(Ordering::SeqCst), 1);
            // a wrong password comes back as a plain 407
            let bad = Endpoint {
                pass: "nope".into(),
                ..up.clone()
            };
            let relay = relay_endpoint(&bad, scheme).unwrap();
            assert_eq!(
                get_via(&relay, "http://files.example/x.bin").0,
                407,
                "{scheme}"
            );
        }
    }

    #[test]
    fn connect_tunnels_after_the_handshake() {
        // echo server as the tunnel's far end
        let echo = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let eport = echo.local_addr().unwrap().port();
        std::thread::spawn(move || {
            for s in echo.incoming().flatten() {
                let mut a = s.try_clone().unwrap();
                let mut b = s;
                std::thread::spawn(move || {
                    let _ = io::copy(&mut a, &mut b);
                });
            }
        });
        let (port, _) = auth_proxy("NTLM", vec![]);
        let up = Endpoint {
            host: "127.0.0.1".into(),
            port,
            user: "bob".into(),
            pass: "pw".into(),
        };
        let relay = relay_endpoint(&up, "NTLM").unwrap();
        let (mut w, mut r) = connect(&relay.host, relay.port).unwrap();
        let gate =
            crate::engine::base64_encode(format!("{}:{}", relay.user, relay.pass).as_bytes());
        w.write_all(format!("CONNECT 127.0.0.1:{eport} HTTP/1.1\r\nHost: 127.0.0.1:{eport}\r\nProxy-Authorization: Basic {gate}\r\n\r\n").as_bytes()).unwrap();
        let head = read_head(&mut r).unwrap();
        assert_eq!(status(&head), 200);
        w.write_all(b"ping through the tunnel").unwrap();
        let mut got = [0u8; 23];
        r.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"ping through the tunnel");
    }

    #[test]
    fn strangers_without_the_token_are_refused() {
        let (port, ok) = auth_proxy("NTLM", b"x".to_vec());
        let up = Endpoint {
            host: "127.0.0.1".into(),
            port,
            user: "bob".into(),
            pass: "pw".into(),
        };
        let relay = relay_endpoint(&up, "NTLM").unwrap();
        let stranger = Endpoint {
            pass: "guess".into(),
            ..relay
        };
        assert_eq!(get_via(&stranger, "http://files.example/").0, 407);
        assert_eq!(ok.load(Ordering::SeqCst), 0, "never reached the proxy");
    }

    #[test]
    fn learning_what_a_proxy_wants() {
        assert_eq!(
            note_offers("px.test", 3128, &["NTLM", "Negotiate"]),
            Some("NTLM")
        );
        assert_eq!(scheme_for("PX.test", 3128), Some("NTLM"));
        assert_eq!(
            note_offers("px2.test", 8080, &["Negotiate"]),
            Some("Negotiate")
        );
        assert_eq!(
            note_offers("px3.test", 8080, &["Digest realm=\"r\", nonce=\"n\""]),
            Some("Digest")
        );
        assert_eq!(
            note_offers("px4.test", 8080, &["Basic realm=\"r\", NTLM"]),
            None,
            "Basic stays with ureq"
        );
        assert_eq!(scheme_for("px4.test", 8080), None);
        forget("px.test", 3128);
        assert_eq!(scheme_for("px.test", 3128), None);
        let (port, _) = auth_proxy("NTLM", vec![]);
        let offers = fetch_offers(
            &Endpoint {
                host: "127.0.0.1".into(),
                port,
                ..Default::default()
            },
            "example.com:443",
        );
        assert_eq!(offers, vec!["NTLM".to_string()]);
    }
}
