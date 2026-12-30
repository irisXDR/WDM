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

//! Metadata-only "Check file details" probe for the Download All Links
//! list: HEAD (or a one-byte ranged GET fallback) with manual redirect
//! following. No cookies, no captured-request replay, no body reading: a
//! fresh agent per hop means no shared cookie writes, and nothing persists
//! beyond the answer.

use crate::{net, util};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[derive(Clone, Debug)]
pub struct LinkDetails {
    pub size: Option<u64>,
    pub content_type: Option<String>,
}

pub(crate) fn http_address(address: &str) -> Option<url::Url> {
    util::download_url(address).filter(|u| {
        matches!(u.scheme(), "http" | "https") && u.username().is_empty() && u.password().is_none()
    })
}

pub(crate) fn probe_link_details(
    proxy: &net::SharedProxy,
    address: &str,
    cancelled: &AtomicBool,
) -> Option<LinkDetails> {
    let mut url = http_address(address)?;
    let mut ranged = false;
    for _ in 0..=5 {
        if cancelled.load(Ordering::Relaxed) {
            return None;
        }
        let u = url.as_str();
        let agent = net::agent(
            proxy,
            u,
            ureq::AgentBuilder::new()
                .redirects(0)
                .timeout(Duration::from_secs(4))
                .user_agent("WDM"),
        );
        let mut request = if ranged {
            agent.get(u).set("Range", "bytes=0-0")
        } else {
            agent.head(u)
        };
        request = request.set("Accept-Encoding", "identity");
        if let Some(auth) = net::proxy_auth_header(proxy, u) {
            request = request.set("Proxy-Authorization", &auth);
        }
        let response = match request.call() {
            Ok(response) => response,
            Err(ureq::Error::Status(405 | 501, _)) if !ranged => {
                ranged = true;
                continue;
            }
            Err(_) => return None,
        };
        match response.status() {
            301 | 302 | 303 | 307 | 308 => {
                let next = url.join(response.header("Location")?).ok()?;
                let next = http_address(next.as_str())?;
                if url.scheme() == "https" && next.scheme() == "http" {
                    return None;
                }
                url = next;
            }
            200 | 206 => {
                let raw_size = match response.status() {
                    200 => response
                        .header("Content-Length")
                        .and_then(|n| n.trim().parse().ok()),
                    206 if ranged => match response
                        .header("Content-Range")
                        .and_then(super::http_body::content_range)
                    {
                        Some((0, 0, size)) => size,
                        _ => return None,
                    },
                    _ => return None,
                };
                let size = raw_size.filter(|_| {
                    response
                        .header("Content-Encoding")
                        .is_none_or(|v| v.trim().eq_ignore_ascii_case("identity"))
                });
                let content_type = response
                    .header("Content-Type")
                    .and_then(|s| s.split(';').next())
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_ascii_lowercase);
                return Some(LinkDetails { size, content_type });
            }
            _ => return None,
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{ProxyCfg, ProxyMode};
    use std::io::{BufRead, BufReader, Write};
    use std::net::TcpListener;
    use std::sync::atomic::AtomicBool;
    use std::sync::{Arc, RwLock};

    type Reply = (u16, Vec<(String, String)>, &'static [u8]);
    type Route = (&'static str, Box<dyn Fn(&str) -> Reply + Send>);

    fn direct_proxy() -> net::SharedProxy {
        Arc::new(RwLock::new(net::ProxySnapshot {
            cfg: ProxyCfg {
                mode: ProxyMode::None,
                ..ProxyCfg::default()
            },
            sys: net::SystemProxy::default(),
            pac: None,
        }))
    }

    /// Loopback fixture: serve until `expected` requests arrive (0 =
    /// observe-only, runs to the deadline) or the deadline passes.
    /// Replies carry `Connection: close` and declare large payloads
    /// without sending bodies, so no caller ever reads one.
    fn serve(
        routes: Vec<Route>,
        expected: usize,
        deadline_secs: u64,
    ) -> (String, std::thread::JoinHandle<Vec<()>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let port = listener.local_addr().unwrap().port();
        let handle = std::thread::spawn(move || {
            let deadline = std::time::Instant::now() + Duration::from_secs(deadline_secs);
            let mut captured = Vec::new();
            while std::time::Instant::now() < deadline
                && (expected == 0 || captured.len() < expected)
            {
                match listener.accept() {
                    Ok((stream, _)) => {
                        stream.set_nonblocking(false).unwrap();
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let mut reader = BufReader::new(stream.try_clone().unwrap());
                        let mut raw = String::new();
                        loop {
                            let mut line = String::new();
                            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                                break;
                            }
                            raw.push_str(&line);
                            if line == "\r\n" {
                                break;
                            }
                        }
                        let path = raw
                            .split_whitespace()
                            .nth(1)
                            .unwrap_or("/")
                            .split('?')
                            .next()
                            .unwrap_or("/")
                            .to_string();
                        let route = routes.iter().find(|(p, _)| *p == path);
                        let (status, headers, body) = match route {
                            Some((_, f)) => f(&raw),
                            None => (404, vec![], b"" as &'static [u8]),
                        };
                        let mut out = format!("HTTP/1.1 {status} X\r\nConnection: close\r\n");
                        for (k, v) in &headers {
                            out.push_str(&format!("{k}: {v}\r\n"));
                        }
                        out.push_str("\r\n");
                        let mut s = stream;
                        s.write_all(out.as_bytes()).unwrap();
                        if !body.is_empty() {
                            s.write_all(body).unwrap();
                        }
                        s.flush().unwrap();
                        captured.push(());
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(2));
                    }
                    Err(_) => break,
                }
            }
            captured
        });
        (format!("http://127.0.0.1:{port}"), handle)
    }

    fn no_leak_headers(raw: &str) {
        let low = raw.to_ascii_lowercase();
        assert!(!low.contains("\r\ncookie:"));
        assert!(!low.contains("\r\nauthorization:"));
        assert!(!low.contains("\r\nreferer:"));
    }

    #[test]
    fn link_details_reads_head_and_one_byte_fallback() {
        let (base, server) = serve(
            vec![
                (
                    "/head",
                    Box::new(|raw: &str| {
                        assert!(raw.starts_with("HEAD /head"));
                        assert!(!raw.to_ascii_lowercase().contains("\r\nrange:"));
                        no_leak_headers(raw);
                        (
                            200u16,
                            vec![
                                ("Content-Length".into(), "723".into()),
                                ("Content-Type".into(), "Application/PDF; charset=x".into()),
                            ],
                            b"" as &'static [u8],
                        )
                    }),
                ),
                (
                    "/fallback",
                    Box::new(|raw: &str| {
                        if raw.starts_with("HEAD") {
                            (405u16, vec![], b"" as &'static [u8])
                        } else {
                            assert!(raw.starts_with("GET /fallback"));
                            assert!(raw.to_ascii_lowercase().contains("\r\nrange: bytes=0-0"));
                            (
                                206u16,
                                vec![
                                    ("Content-Range".into(), "bytes 0-0/512".into()),
                                    ("Content-Length".into(), "1".into()),
                                    ("Content-Type".into(), "application/octet-stream".into()),
                                ],
                                b"x" as &'static [u8],
                            )
                        }
                    }),
                ),
            ],
            3,
            5,
        );
        let cancel = AtomicBool::new(false);
        let got = probe_link_details(&direct_proxy(), &format!("{base}/head"), &cancel).unwrap();
        assert_eq!(got.size, Some(723));
        assert_eq!(got.content_type.as_deref(), Some("application/pdf"));
        let got =
            probe_link_details(&direct_proxy(), &format!("{base}/fallback"), &cancel).unwrap();
        assert_eq!(got.size, Some(512));
        assert_eq!(
            got.content_type.as_deref(),
            Some("application/octet-stream")
        );
        let captured = server.join().unwrap();
        assert_eq!(captured.len(), 3, "head + 405 + ranged get");
    }

    #[test]
    fn link_details_ignores_partial_length_and_encoded_size() {
        let (base, server) = serve(
            vec![
                (
                    "/bad-range",
                    Box::new(|raw: &str| {
                        if raw.starts_with("HEAD") {
                            (501u16, vec![], b"" as &'static [u8])
                        } else {
                            (
                                206u16,
                                vec![
                                    ("Content-Range".into(), "bytes 1-1/512".into()),
                                    ("Content-Length".into(), "1".into()),
                                ],
                                b"x" as &'static [u8],
                            )
                        }
                    }),
                ),
                (
                    "/no-range",
                    Box::new(|raw: &str| {
                        if raw.starts_with("HEAD") {
                            (501u16, vec![], b"" as &'static [u8])
                        } else {
                            (
                                206u16,
                                vec![("Content-Length".into(), "1".into())],
                                b"x" as &'static [u8],
                            )
                        }
                    }),
                ),
                (
                    "/encoded",
                    Box::new(|_: &str| {
                        (
                            200u16,
                            vec![
                                ("Content-Length".into(), "20".into()),
                                ("Content-Encoding".into(), "br".into()),
                                ("Content-Type".into(), "image/png".into()),
                            ],
                            b"" as &'static [u8],
                        )
                    }),
                ),
            ],
            5,
            5,
        );
        let cancel = AtomicBool::new(false);
        assert!(
            probe_link_details(&direct_proxy(), &format!("{base}/bad-range"), &cancel).is_none()
        );
        assert!(
            probe_link_details(&direct_proxy(), &format!("{base}/no-range"), &cancel).is_none()
        );
        let got = probe_link_details(&direct_proxy(), &format!("{base}/encoded"), &cancel).unwrap();
        assert_eq!(got.size, None);
        assert_eq!(got.content_type.as_deref(), Some("image/png"));
        assert_eq!(server.join().unwrap().len(), 5);
    }

    #[test]
    fn link_details_rejects_userinfo_and_does_not_carry_cookies_across_redirect() {
        let (base, server) = serve(
            vec![
                (
                    "/hop",
                    Box::new(|_: &str| {
                        (
                            302u16,
                            vec![
                                ("Location".into(), "/head".into()),
                                ("Set-Cookie".into(), "session=secret".into()),
                            ],
                            b"" as &'static [u8],
                        )
                    }),
                ),
                (
                    "/head",
                    Box::new(|raw: &str| {
                        assert!(raw.starts_with("HEAD /head"));
                        assert!(
                            !raw.to_ascii_lowercase().contains("\r\ncookie:"),
                            "cookies must not follow the redirect"
                        );
                        (
                            200u16,
                            vec![("Content-Length".into(), "5".into())],
                            b"" as &'static [u8],
                        )
                    }),
                ),
            ],
            2,
            5,
        );
        let cancel = AtomicBool::new(false);
        assert!(
            probe_link_details(
                &direct_proxy(),
                &format!("http://user:pw@{}", &base["http://".len()..]),
                &cancel
            )
            .is_none()
        );
        let got = probe_link_details(&direct_proxy(), &format!("{base}/hop"), &cancel).unwrap();
        assert_eq!(got.size, Some(5));
        let captured = server.join().unwrap();
        assert_eq!(
            captured.len(),
            2,
            "hop + head, and the userinfo probe never connected"
        );

        // Pre-cancelled: no contact at all, even for a valid http URL.
        let (base2, server2) = serve(vec![], 0, 1);
        let cancel2 = AtomicBool::new(true);
        assert!(probe_link_details(&direct_proxy(), &format!("{base2}/x"), &cancel2).is_none());
        assert!(server2.join().unwrap().is_empty());
    }
}
