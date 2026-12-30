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

//! Minimal RFC 959/3659 FTP client: control channel line protocol,
//! passive (EPSV, then PASV) or active (PORT/EPRT) data connections,
//! `REST` byte resume, and the routes the proxy options offer: an FTP
//! proxy (`USER user@host` after logging in), SOCKS, or an HTTP proxy's
//! FTP gateway (`GET ftp://...`).
//!
//! `REST` before `RETR` is the FTP equivalent of an HTTP Range header, so
//! WDM can segment and resume FTP downloads exactly like HTTP ones: each
//! connection seeks to its offset, then streams.
//!
//! Pure std plus `url`; builds on every desktop OS.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::time::{Duration, Instant};

use crate::engine::{AuthReq, ProbeInfo, RunErr};
use crate::model::{DownloadItem, Endpoint, SocksCfg};

/// How an FTP server is reached (Options -> Proxy / Socks).
#[derive(Clone, Debug, Default, PartialEq)]
pub enum FtpRoute {
    #[default]
    Direct,
    /// D369 "Use FTP Proxy": log in to the proxy with its own login when
    /// set, then `USER user@host`.
    Proxy(Endpoint),
    /// SOCKS 4/5 for the control and (passive) data connections.
    Socks(SocksCfg),
    /// An HTTP proxy's FTP gateway (the D140 "ftp" protocol checkbox):
    /// the download is a `GET ftp://…` to that proxy.
    Gateway(Endpoint),
}

/// D140's FTP choices for one download.
#[derive(Clone, Debug, PartialEq)]
pub struct FtpOpts {
    /// "Use FTP in PASV mode" — off = active mode (the server connects
    /// back to WDM).
    pub passive: bool,
    pub socks4_proxy_dns: bool,
    pub route: FtpRoute,
}

impl Default for FtpOpts {
    fn default() -> Self {
        FtpOpts {
            socks4_proxy_dns: true,
            passive: true,
            route: FtpRoute::Direct,
        }
    }
}

const CONNECT_TIMEOUT: Duration = Duration::from_secs(30);
const REPLY_TIMEOUT: Duration = Duration::from_secs(60);
/// Data sockets get the same stall patience as HTTP reads.
pub const DATA_TIMEOUT: Duration = Duration::from_secs(300);

/// A parsed `ftp://[user[:pass]@]host[:port]/path` target.
#[derive(Clone, Debug)]
pub struct FtpTarget {
    pub host: String,
    pub port: u16,
    /// Credentials embedded in the URL — `None` when absent (item
    /// login / anonymous take over in `creds`).
    pub url_user: Option<String>,
    pub url_pass: Option<String>,
    /// Percent-decoded absolute path (kept verbatim for RETR/CWD).
    pub path: String,
    /// Last path segment — the default local filename.
    pub filename: String,
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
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

pub fn parse(raw: &str) -> Result<FtpTarget, String> {
    let u = url::Url::parse(raw).map_err(|e| format!("bad ftp url: {}", e))?;
    if u.scheme() != "ftp" {
        return Err("not an ftp url".into());
    }
    let host = u.host_str().ok_or("ftp url has no host")?.to_string();
    let port = u.port().unwrap_or(21);
    let path = pct_decode(u.path());
    let filename = path
        .rsplit('/')
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or("index.html")
        .to_string();
    Ok(FtpTarget {
        host,
        port,
        url_user: (!u.username().is_empty()).then(|| pct_decode(u.username())),
        url_pass: u.password().map(pct_decode),
        path,
        filename,
    })
}

/// Credential precedence: the item's saved site login (D279) wins —
/// a failed URL password is exactly what it is there to fix — then
/// URL-embedded credentials, then anonymous.
fn creds<'a>(item: &'a DownloadItem, t: &'a FtpTarget) -> (String, String) {
    if let Some((u, p)) = &item.login {
        return (u.clone(), p.clone());
    }
    (
        t.url_user.clone().unwrap_or_else(|| "anonymous".into()),
        t.url_pass.clone().unwrap_or_else(|| "wdm@".into()),
    )
}

/// One control connection. Replies are read line-wise; multiline
/// replies (`NNN-` … `NNN `) are consumed fully so a later command
/// never desynchronizes on a leftover banner line.
pub struct Ftp {
    r: BufReader<TcpStream>,
    w: TcpStream,
    passive: bool,
    route: FtpRoute,
    /// The FTP server itself (the far end behind a proxy or SOCKS).
    remote: (String, u16),
}

/// A data connection: open now (passive) or waiting for the server to
/// connect back (active).
enum Data {
    Ready(TcpStream),
    Listen(TcpListener),
}

fn io_run(e: std::io::Error) -> RunErr {
    RunErr::Msg(format!("ftp: {}", e))
}

impl Ftp {
    /// A session with the default choices (direct, passive).
    pub fn connect(host: &str, port: u16) -> Result<Ftp, RunErr> {
        Ftp::open(host, port, &FtpOpts::default())
    }

    /// A session with the server at `host:port` the way `o` says.
    pub fn open(host: &str, port: u16, o: &FtpOpts) -> Result<Ftp, RunErr> {
        let address;
        let host = if !o.socks4_proxy_dns && matches!(&o.route,FtpRoute::Socks(sk) if sk.version==4)
        {
            address = crate::net::socks4_ipv4(host, port).map_err(io_run)?;
            &address
        } else {
            host
        };
        let s = match &o.route {
            FtpRoute::Direct => tcp(host, port)?,
            FtpRoute::Proxy(p) => tcp(&p.host, p.port)?,
            FtpRoute::Socks(sk) => crate::net::socks_connect(sk, host, port).map_err(io_run)?,
            FtpRoute::Gateway(_) => {
                return Err(RunErr::Msg(
                    "ftp: an HTTP gateway has no FTP session".into(),
                ))
            }
        };
        let _ = s.set_read_timeout(Some(REPLY_TIMEOUT));
        let _ = s.set_nodelay(true);
        let w = s.try_clone().map_err(io_run)?;
        let mut f = Ftp {
            r: BufReader::new(s),
            w,
            passive: o.passive,
            route: o.route.clone(),
            remote: (host.to_string(), port),
        };
        let (code, text) = f.read_reply()?;
        if code != 220 {
            return Err(RunErr::Msg(format!("ftp: {}", text.trim())));
        }
        Ok(f)
    }

    /// Read one reply, consuming multiline continuations. Returns
    /// (code, full text). A timeout/EOF on the control channel is
    /// fatal to this connection.
    fn read_reply(&mut self) -> Result<(u16, String), RunErr> {
        let mut line = String::new();
        self.r.read_line(&mut line).map_err(io_run)?;
        let code: u16 = line
            .get(..3)
            .and_then(|c| c.trim().parse().ok())
            .unwrap_or(0);
        // "NNN-continued" until a line starts with "NNN ".
        if line.as_bytes().get(3) == Some(&b'-') {
            let end = format!("{:03} ", code);
            loop {
                let mut l2 = String::new();
                self.r.read_line(&mut l2).map_err(io_run)?;
                let done = l2.starts_with(&end);
                line.push_str(&l2);
                if done {
                    break;
                }
            }
        }
        Ok((code, line))
    }

    fn cmd(&mut self, c: &str) -> Result<(u16, String), RunErr> {
        self.w
            .write_all(c.as_bytes())
            .and_then(|_| self.w.write_all(b"\r\n"))
            .and_then(|_| self.w.flush())
            .map_err(io_run)?;
        self.read_reply()
    }

    /// Issue a command and require one of the given reply codes.
    fn want(&mut self, c: &str, codes: &[u16]) -> Result<String, RunErr> {
        let (code, text) = self.cmd(c)?;
        if codes.contains(&code) {
            Ok(text)
        } else {
            Err(RunErr::Msg(format!(
                "ftp: {} → {}",
                c,
                text.lines().next().unwrap_or("").trim()
            )))
        }
    }

    pub fn login(&mut self, user: &str, pass: &str, host: &str) -> Result<(), RunErr> {
        let auth = || {
            RunErr::Auth(AuthReq {
                host: host.to_string(),
                realm: "ftp".into(),
                proxy: false,
            })
        };
        // Through an FTP proxy: its own login first (when set), then the
        // server's user as user@host.
        let mut user = user.to_string();
        if let FtpRoute::Proxy(p) = self.route.clone() {
            if !p.user.is_empty() {
                let proxy_auth = || {
                    RunErr::Auth(AuthReq {
                        host: p.host.clone(),
                        realm: "ftp proxy".into(),
                        proxy: true,
                    })
                };
                let (code, _) = self.cmd(&format!("USER {}", p.user))?;
                match code {
                    230 => {}
                    331 | 332 => {
                        let (code, _) = self.cmd(&format!("PASS {}", p.pass))?;
                        if code != 230 {
                            return Err(proxy_auth());
                        }
                    }
                    _ => return Err(proxy_auth()),
                }
            }
            let (h, port) = &self.remote;
            user = if *port == 21 {
                format!("{user}@{h}")
            } else {
                format!("{user}@{h}:{port}")
            };
        }
        let (code, text) = self.cmd(&format!("USER {}", user))?;
        match code {
            230 => Ok(()),
            331 | 332 => {
                let (code, text) = self.cmd(&format!("PASS {}", pass))?;
                match code {
                    230 => Ok(()),
                    // 530/331-loop/332 ACCT all mean "credentials not
                    // accepted" — park for D279 like an HTTP 401.
                    _ => Err(if code >= 500 {
                        auth()
                    } else {
                        RunErr::Msg(format!("ftp: {}", text.trim()))
                    }),
                }
            }
            530 => Err(auth()),
            _ => Err(RunErr::Msg(format!("ftp: {}", text.trim()))),
        }
    }

    pub fn binary(&mut self) -> Result<(), RunErr> {
        self.want("TYPE I", &[200])?;
        Ok(())
    }

    /// `SIZE` — 213 carries the byte count; anything else (550 for a
    /// directory, 500 on minimal servers) means "size unknown".
    pub fn size(&mut self, path: &str) -> Result<Option<u64>, RunErr> {
        let (code, text) = self.cmd(&format!("SIZE {}", path))?;
        Ok(if code == 213 {
            text.get(4..).and_then(|s| s.trim().parse().ok())
        } else {
            None
        })
    }

    /// `MDTM` — 213 carries `YYYYMMDDHHMMSS`. Stored verbatim as the
    /// item's validator string (it is only ever compared for equality).
    pub fn mdtm(&mut self, path: &str) -> Result<Option<String>, RunErr> {
        let (code, text) = self.cmd(&format!("MDTM {}", path))?;
        Ok(if code == 213 {
            Some(text.get(4..).unwrap_or("").trim().to_string())
        } else {
            None
        })
    }

    /// `REST n` — 350 means byte-resume is accepted. Probing with
    /// `REST 1` is the real capability test (`REST 0` is a no-op some
    /// servers always accept).
    pub fn rest(&mut self, pos: u64) -> Result<bool, RunErr> {
        let (code, _) = self.cmd(&format!("REST {}", pos))?;
        Ok(code == 350)
    }

    /// Open the passive data connection the way curl does: `EPSV` first
    /// (`229 (|||port|)`, the only mode IPv6 allows — some servers,
    /// ftp.gnu.org among them, reset the whole session on `PASV` over
    /// IPv6), and `PASV` only when EPSV is refused on an IPv4 control
    /// link. Either way the data connection goes to the control
    /// connection's own peer: the address inside a 227 reply is often a
    /// private NAT address, and honouring it would let a server aim our
    /// data connection at any host (FTP bounce).
    pub fn passive(&mut self) -> Result<TcpStream, RunErr> {
        let peer = match self.route.clone() {
            // Behind SOCKS the control peer is the SOCKS server: data
            // connections go through it to the FTP server by name.
            FtpRoute::Socks(sk) => {
                let (code, text) = self.cmd("EPSV")?;
                let port = if code == 229 {
                    epsv_port(&text)?
                } else {
                    let (code, text) = self.cmd("PASV")?;
                    if code != 227 {
                        return Err(RunErr::Msg(format!(
                            "ftp: no passive data mode ({})",
                            text.lines().next().unwrap_or("").trim()
                        )));
                    }
                    pasv_port(&text)?
                };
                let s = crate::net::socks_connect(&sk, &self.remote.0, port).map_err(io_run)?;
                let _ = s.set_read_timeout(Some(DATA_TIMEOUT));
                return Ok(s);
            }
            _ => self.r.get_ref().peer_addr().map_err(io_run)?,
        };
        let (code, text) = self.cmd("EPSV")?;
        if code == 229 {
            return self.open_data(peer.ip(), epsv_port(&text)?);
        }
        if peer.is_ipv6() {
            return Err(RunErr::Msg(format!(
                "ftp: no passive data mode ({})",
                text.lines().next().unwrap_or("").trim()
            )));
        }
        let (code, text) = self.cmd("PASV")?;
        if code != 227 {
            return Err(RunErr::Msg(format!(
                "ftp: no passive data mode ({})",
                text.lines().next().unwrap_or("").trim()
            )));
        }
        self.open_data(peer.ip(), pasv_port(&text)?)
    }

    /// Active mode: listen on the control connection's local address and
    /// tell the server where (`PORT` on IPv4, `EPRT` on IPv6).
    fn active(&mut self) -> Result<TcpListener, RunErr> {
        let local = self.w.local_addr().map_err(io_run)?;
        let l = TcpListener::bind(SocketAddr::new(local.ip(), 0)).map_err(io_run)?;
        let p = l.local_addr().map_err(io_run)?.port();
        match local.ip() {
            IpAddr::V4(ip) => {
                let o = ip.octets();
                self.want(
                    &format!(
                        "PORT {},{},{},{},{},{}",
                        o[0],
                        o[1],
                        o[2],
                        o[3],
                        p >> 8,
                        p & 255
                    ),
                    &[200],
                )?;
            }
            IpAddr::V6(ip) => {
                self.want(&format!("EPRT |2|{ip}|{p}|"), &[200])?;
            }
        }
        Ok(l)
    }

    /// The data connection for the next transfer command. SOCKS can only
    /// carry passive mode (its BIND isn't offered).
    fn prepare_data(&mut self) -> Result<Data, RunErr> {
        if self.passive || matches!(self.route, FtpRoute::Socks(_)) {
            Ok(Data::Ready(self.passive()?))
        } else {
            Ok(Data::Listen(self.active()?))
        }
    }

    fn open_data(&self, ip: IpAddr, port: u16) -> Result<TcpStream, RunErr> {
        let s = TcpStream::connect_timeout(&SocketAddr::new(ip, port), CONNECT_TIMEOUT)
            .map_err(io_run)?;
        let _ = s.set_read_timeout(Some(DATA_TIMEOUT));
        Ok(s)
    }

    /// `RETR path` over a fresh passive data connection. On an absolute-
    /// path 550 (rare servers demand CWD+name) retry via CWD into the
    /// directory + RETR basename.
    pub fn retr(&mut self, t: &FtpTarget) -> Result<TcpStream, RunErr> {
        let data = self.prepare_data()?;
        let (code, text) = self.cmd(&format!("RETR {}", t.path))?;
        match code {
            150 | 125 => accept_data(data),
            550 if t.path.contains('/') => {
                drop(data);
                let (dir, name) = t.path.rsplit_once('/').unwrap();
                self.want(
                    &format!("CWD {}", if dir.is_empty() { "/" } else { dir }),
                    &[250],
                )?;
                let data = self.prepare_data()?;
                let (code, text) = self.cmd(&format!("RETR {}", name))?;
                match code {
                    150 | 125 => accept_data(data),
                    _ => Err(RunErr::Msg(format!(
                        "ftp: RETR → {}",
                        text.lines().next().unwrap_or("").trim()
                    ))),
                }
            }
            530 => Err(RunErr::Auth(AuthReq {
                host: t.host.clone(),
                realm: "ftp".into(),
                proxy: false,
            })),
            _ => Err(RunErr::Msg(format!(
                "ftp: RETR → {}",
                text.lines().next().unwrap_or("").trim()
            ))),
        }
    }

    /// Read the post-transfer reply (226/250) so the control channel
    /// is clean for the next command. 4xx after a dropped data socket
    /// is tolerated — the byte count already told us what arrived.
    pub fn finish_transfer(&mut self) -> Result<(), RunErr> {
        let (code, _) = self.read_reply()?;
        if code == 226 || code == 250 || (400..500).contains(&code) {
            Ok(())
        } else {
            Err(RunErr::Msg(format!("ftp: transfer ended with {}", code)))
        }
    }

    pub fn quit(&mut self) {
        let _ = self.cmd("QUIT");
    }
}

/// Connect straight to `host:port`, trying every resolved address — a
/// host whose first (often IPv6) address refuses or is unreachable must
/// still connect.
fn tcp(host: &str, port: u16) -> Result<TcpStream, RunErr> {
    let addrs: Vec<SocketAddr> =
        crate::net::resolve_v4_first(&format!("{}:{}", host, port)).map_err(io_run)?;
    if addrs.is_empty() {
        return Err(RunErr::Msg(format!("ftp: cannot resolve {}", host)));
    }
    let mut last = None;
    for a in &addrs {
        match TcpStream::connect_timeout(a, CONNECT_TIMEOUT) {
            Ok(c) => return Ok(c),
            Err(e) => last = Some(e),
        }
    }
    Err(io_run(last.expect("at least one address was tried")))
}

fn epsv_port(text: &str) -> Result<u16, RunErr> {
    text.split('|')
        .nth(3)
        .and_then(|s| s.trim().trim_end_matches(')').parse().ok())
        .ok_or_else(|| RunErr::Msg("ftp: bad EPSV reply".into()))
}

/// The port of a `227 (h1,h2,h3,h4,p1,p2)` reply (its address is never
/// trusted — see `passive`).
fn pasv_port(text: &str) -> Result<u16, RunErr> {
    let l = text
        .find('(')
        .ok_or_else(|| RunErr::Msg("ftp: bad PASV reply".into()))?;
    let r = text.rfind(')').unwrap_or(text.len());
    let nums: Vec<u16> = text[l + 1..r]
        .split(',')
        .filter_map(|s| s.trim().parse().ok())
        .collect();
    if nums.len() != 6 || nums.iter().any(|&n| n > 255) {
        return Err(RunErr::Msg("ftp: bad PASV address".into()));
    }
    Ok((nums[4] << 8) | nums[5])
}

/// Passive: the connection is already open. Active: wait (up to the
/// connect timeout) for the server to connect back.
fn accept_data(d: Data) -> Result<TcpStream, RunErr> {
    let l = match d {
        Data::Ready(s) => return Ok(s),
        Data::Listen(l) => l,
    };
    l.set_nonblocking(true).map_err(io_run)?;
    let until = Instant::now() + CONNECT_TIMEOUT;
    loop {
        match l.accept() {
            Ok((s, _)) => {
                s.set_nonblocking(false).map_err(io_run)?;
                let _ = s.set_read_timeout(Some(DATA_TIMEOUT));
                return Ok(s);
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() > until {
                    return Err(RunErr::Msg(
                        "ftp: the server did not open the active-mode data connection".into(),
                    ));
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => return Err(io_run(e)),
        }
    }
}

// ------------------------------------------------------- HTTP gateway

/// A response from an HTTP proxy's FTP gateway.
pub struct Gateway {
    pub status: u16,
    pub total: Option<u64>,
    /// The gateway honoured `Range` (206).
    pub ranged: bool,
    pub last_modified: Option<String>,
    pub body: BufReader<TcpStream>,
}

/// `GET ftp://…` through an HTTP proxy, from byte `from` (`to` caps
/// the range — the probe asks for one byte). The login goes in the URL,
/// the form gateways (Squid and friends) understand.
pub fn gateway_get(
    proxy: &Endpoint,
    t: &FtpTarget,
    user: &str,
    pass: &str,
    from: u64,
    to: Option<u64>,
) -> Result<Gateway, RunErr> {
    let enc = |s: &str| -> String {
        s.bytes()
            .map(|b| {
                if b.is_ascii_alphanumeric() || b"-._~".contains(&b) {
                    (b as char).to_string()
                } else {
                    format!("%{b:02X}")
                }
            })
            .collect()
    };
    let path: String = t.path.split('/').map(enc).collect::<Vec<_>>().join("/");
    let login = if user.is_empty() || user == "anonymous" {
        String::new()
    } else {
        format!("{}:{}@", enc(user), enc(pass))
    };
    let host = if t.host.contains(':') {
        format!("[{}]", t.host)
    } else {
        t.host.clone()
    };
    let url = format!("ftp://{login}{host}:{}{}", t.port, path);
    let mut req = format!("GET {url} HTTP/1.0\r\nHost: {host}\r\nUser-Agent: WDM\r\n");
    match (from, to) {
        (0, None) => {}
        (a, None) => req.push_str(&format!("Range: bytes={a}-\r\n")),
        (a, Some(b)) => req.push_str(&format!("Range: bytes={a}-{b}\r\n")),
    }
    if !proxy.user.is_empty() {
        let b64 = crate::engine::base64_encode(format!("{}:{}", proxy.user, proxy.pass).as_bytes());
        req.push_str(&format!("Proxy-Authorization: Basic {b64}\r\n"));
    }
    req.push_str("\r\n");
    let mut s = tcp(&proxy.host, proxy.port)?;
    let _ = s.set_read_timeout(Some(DATA_TIMEOUT));
    s.write_all(req.as_bytes()).map_err(io_run)?;
    let mut r = BufReader::new(s);
    let mut head = String::new();
    loop {
        let mut line = String::new();
        if r.read_line(&mut line).map_err(io_run)? == 0 {
            return Err(RunErr::Msg("ftp: the proxy closed the connection".into()));
        }
        if line == "\r\n" || line == "\n" {
            break;
        }
        head.push_str(&line);
    }
    let status: u16 = head
        .split_whitespace()
        .nth(1)
        .and_then(|c| c.parse().ok())
        .unwrap_or(0);
    let header = |name: &str| {
        head.lines()
            .skip(1)
            .filter_map(|l| l.split_once(':'))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case(name))
            .map(|(_, v)| v.trim().to_string())
    };
    match status {
        200 | 206 => {}
        407 => {
            return Err(RunErr::Auth(AuthReq {
                host: proxy.host.clone(),
                realm: String::new(),
                proxy: true,
            }))
        }
        401 => {
            return Err(RunErr::Auth(AuthReq {
                host: t.host.clone(),
                realm: "ftp".into(),
                proxy: false,
            }))
        }
        _ => {
            return Err(RunErr::Msg(format!(
                "ftp (via proxy): {}",
                head.lines().next().unwrap_or("").trim()
            )))
        }
    }
    let total = if status == 206 {
        header("Content-Range")
            .and_then(|v| v.rsplit('/').next().and_then(|n| n.trim().parse().ok()))
    } else {
        header("Content-Length").and_then(|v| v.parse().ok())
    };
    Ok(Gateway {
        status,
        total,
        ranged: status == 206,
        last_modified: header("Last-Modified"),
        body: r,
    })
}

/// A data stream from byte `pos`: an FTP session's data connection (the
/// session comes along to read the closing reply), or a gateway body.
/// A server that can't resume answers `RunErr::NoResume`.
pub fn open_stream(
    t: &FtpTarget,
    user: &str,
    pass: &str,
    pos: u64,
    o: &FtpOpts,
) -> Result<(Option<Ftp>, Box<dyn Read + Send>), RunErr> {
    if let FtpRoute::Gateway(p) = &o.route {
        let g = gateway_get(p, t, user, pass, pos, None)?;
        if pos > 0 && !g.ranged {
            return Err(RunErr::NoResume);
        }
        return Ok((None, Box::new(g.body)));
    }
    let mut f = Ftp::open(&t.host, t.port, o)?;
    let ready = (|| -> Result<(), RunErr> {
        f.login(user, pass, &t.host)?;
        f.binary()?;
        if pos > 0 && !f.rest(pos)? {
            return Err(RunErr::NoResume);
        }
        Ok(())
    })();
    if let Err(e) = ready {
        f.quit();
        return Err(e);
    }
    match f.retr(t) {
        Ok(d) => Ok((Some(f), Box::new(d))),
        Err(e) => {
            f.quit();
            Err(e)
        }
    }
}

/// Answer the engine's probe contract for an `ftp://` item: SIZE for
/// total, `REST 1` for resumability, MDTM as the validator string
/// (through a gateway: a one-byte ranged GET).
pub fn probe(item: &DownloadItem, o: &FtpOpts) -> Result<ProbeInfo, RunErr> {
    let t = parse(&item.url).map_err(RunErr::Msg)?;
    let (user, pass) = creds(item, &t);
    let (total, last_modified, resumable) = if let FtpRoute::Gateway(p) = &o.route {
        let g = gateway_get(p, &t, &user, &pass, 0, Some(0))?;
        (g.total, g.last_modified, g.ranged)
    } else {
        let mut f = Ftp::open(&t.host, t.port, o)?;
        f.login(&user, &pass, &t.host)?;
        f.binary()?;
        let total = f.size(&t.path)?;
        let last_modified = f.mdtm(&t.path)?;
        let resumable = f.rest(1).unwrap_or(false);
        f.quit();
        (total, last_modified, resumable)
    };
    Ok(ProbeInfo {
        final_url: item.url.clone(),
        filename: if item.filename.is_empty() {
            t.filename.clone()
        } else {
            item.filename.clone()
        },
        content_type: None,
        total,
        resumable: total.is_some() && resumable,
        etag: None,
        last_modified,
        hls: false,
        dash: false,
        pre: None,
        set_cookie: None,
        digest: None,
        ntlm: None,
    })
}

/// Credential tuple for a target — exposed so engine workers can log
/// in with the same precedence as the probe.
pub fn credentials(item: &DownloadItem, t: &FtpTarget) -> (String, String) {
    creds(item, t)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;
    use std::net::TcpListener;
    use std::thread;

    /// Tiny in-process RFC 959 server: one control connection running
    /// the canned sequence a real session needs — PASV spawns a data
    /// listener on an ephemeral port and streams `body` (or the
    /// REST-cut tail of it) on RETR.
    fn mock_server(body: &'static [u8], rest_ok: bool) -> (u16, thread::JoinHandle<()>) {
        mock_server_mode(body, rest_ok, Mode::PasvOnly)
    }

    #[derive(Clone, Copy, PartialEq)]
    enum Mode {
        /// Old-school server: EPSV unknown (502), PASV works.
        PasvOnly,
        /// ftp.gnu.org over IPv6: EPSV works, PASV kills the session.
        EpsvDropsPasv,
        /// NATed server: PASV advertises an address nobody can reach.
        PasvBogusIp,
    }

    fn mock_server_mode(
        body: &'static [u8],
        rest_ok: bool,
        mode: Mode,
    ) -> (u16, thread::JoinHandle<()>) {
        let ctrl = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = ctrl.local_addr().unwrap().port();
        let h = thread::spawn(move || {
            let (s, _) = ctrl.accept().unwrap();
            let mut r = BufReader::new(s.try_clone().unwrap());
            let mut w = s;
            let mut rest_at = 0usize;
            w.write_all(b"220 mock ftpd\r\n").ok().unwrap();
            loop {
                let mut line = String::new();
                if r.read_line(&mut line).unwrap() == 0 {
                    return;
                }
                let cmd = line.trim_end().to_string();
                let verb = cmd.split_whitespace().next().unwrap_or("");
                match verb {
                    "USER" => w.write_all(b"331 password please\r\n").ok().unwrap(),
                    "PASS" => w.write_all(b"230 logged in\r\n").ok().unwrap(),
                    "TYPE" => w.write_all(b"200 binary\r\n").ok().unwrap(),
                    "SIZE" => write!(w, "213 {}\r\n", body.len()).ok().unwrap(),
                    "MDTM" => w.write_all(b"213 20240102030405\r\n").ok().unwrap(),
                    "REST" => {
                        rest_at = cmd[5..].trim().parse().unwrap_or(0);
                        w.write_all(if rest_ok {
                            b"350 restart ok\r\n".as_ref()
                        } else {
                            b"502 no rest\r\n".as_ref()
                        })
                        .ok()
                        .unwrap();
                    }
                    "EPSV" if mode == Mode::EpsvDropsPasv => {
                        let dl = TcpListener::bind("127.0.0.1:0").unwrap();
                        let dp = dl.local_addr().unwrap().port();
                        write!(w, "229 Entering Extended Passive Mode (|||{}|)\r\n", dp)
                            .ok()
                            .unwrap();
                        thread::spawn(move || {
                            let (mut d, _) = dl.accept().ok().unwrap();
                            d.write_all(&body[rest_at.min(body.len())..]).unwrap();
                        });
                    }
                    "PASV" if mode == Mode::EpsvDropsPasv => return,
                    "PASV" => {
                        let dl = TcpListener::bind("127.0.0.1:0").unwrap();
                        let dp = dl.local_addr().unwrap().port();
                        let ip = if mode == Mode::PasvBogusIp {
                            "10,255,255,1"
                        } else {
                            "127,0,0,1"
                        };
                        write!(w, "227 passive ({},{},{})\r\n", ip, dp >> 8, dp & 255)
                            .ok()
                            .unwrap();
                        thread::spawn(move || {
                            let (mut d, _) = dl.accept().ok().unwrap();
                            d.write_all(&body[rest_at.min(body.len())..]).unwrap();
                        });
                    }
                    "RETR" => w.write_all(b"150 go\r\n").ok().unwrap(),
                    "QUIT" => {
                        w.write_all(b"221 bye\r\n").ok().unwrap();
                        return;
                    }
                    _ => w.write_all(b"502 huh\r\n").ok().unwrap(),
                }
            }
        });
        (port, h)
    }

    #[test]
    fn parse_forms() {
        let t = parse("ftp://files.example.com/pub/x.bin").ok().unwrap();
        assert_eq!(
            (
                t.host.as_str(),
                t.port,
                t.path.as_str(),
                t.filename.as_str()
            ),
            ("files.example.com", 21, "/pub/x.bin", "x.bin")
        );
        assert_eq!(t.url_user, None);
        let t = parse("ftp://u:p%40w@h:2121/a%20b/c.d").ok().unwrap();
        assert_eq!((t.port, t.path.as_str()), (2121, "/a b/c.d"));
        assert_eq!(t.url_user.as_deref(), Some("u"));
        assert_eq!(t.url_pass.as_deref(), Some("p@w"));
    }

    /// Full client session against the mock: login → SIZE/MDTM →
    /// REST refusal/probe → PASV+RETR streams the right bytes.
    #[test]
    fn session_probe_and_retr() {
        let body: &[u8] = b"0123456789abcdefghijklmnopqrstuvwxyz";
        let (port, srv) = mock_server(body, true);
        let mut f = Ftp::connect("127.0.0.1", port).ok().unwrap();
        f.login("u", "p", "h").ok().unwrap();
        f.binary().ok().unwrap();
        assert_eq!(f.size("/f").ok().unwrap(), Some(body.len() as u64));
        assert_eq!(
            f.mdtm("/f").ok().unwrap().as_deref(),
            Some("20240102030405")
        );
        assert!(f.rest(4).ok().unwrap());

        // After REST 4 the mock streams the tail — RETR returns it.
        let t = parse("ftp://h/f").ok().unwrap();
        let mut d = f.retr(&t).ok().unwrap();
        let mut got = Vec::new();
        d.read_to_end(&mut got).unwrap();
        assert_eq!(got, &body[4..]);
        f.quit();
        srv.join().unwrap();
    }

    /// REST refused → `rest` reports false, and the engine's
    /// resumability verdict follows.
    #[test]
    fn rest_refusal() {
        let (port, _srv) = mock_server(b"x", false);
        let mut f = Ftp::connect("127.0.0.1", port).ok().unwrap();
        f.login("u", "p", "h").ok().unwrap();
        assert!(!f.rest(1).ok().unwrap());
    }

    fn retr_all(port: u16) -> Vec<u8> {
        let mut f = Ftp::connect("127.0.0.1", port).ok().unwrap();
        f.login("u", "p", "h").ok().unwrap();
        f.binary().ok().unwrap();
        let t = parse("ftp://h/f").ok().unwrap();
        let mut d = f.retr(&t).ok().unwrap();
        let mut got = Vec::new();
        d.read_to_end(&mut got).unwrap();
        got
    }

    /// ftp.gnu.org resets the session on PASV over IPv6 — EPSV must be
    /// tried first so such servers work at all.
    #[test]
    fn epsv_first_survives_server_that_drops_pasv() {
        let body: &[u8] = b"gnu hello tarball bytes";
        let (port, _srv) = mock_server_mode(body, true, Mode::EpsvDropsPasv);
        assert_eq!(retr_all(port), body);
    }

    /// EPSV refused -> PASV fallback still works (old servers).
    #[test]
    fn pasv_fallback_when_epsv_refused() {
        let body: &[u8] = b"old server bytes";
        let (port, _srv) = mock_server(body, true);
        assert_eq!(retr_all(port), body);
    }

    /// The 227 address is ignored: data goes to the control peer, so a
    /// NAT-private (or hostile) address can't misdirect the connection.
    #[test]
    fn pasv_reply_address_is_ignored() {
        let body: &[u8] = b"behind nat";
        let (port, _srv) = mock_server_mode(body, true, Mode::PasvBogusIp);
        assert_eq!(retr_all(port), body);
    }

    /// An FTP server that serves `body`, speaks EPSV and PORT, and logs
    /// every command it receives. `proxy_login` = it plays an FTP proxy
    /// wanting that login before `USER user@host`.
    fn logging_server(
        body: &'static [u8],
        proxy_login: Option<(&'static str, &'static str)>,
    ) -> (u16, std::sync::Arc<std::sync::Mutex<Vec<String>>>) {
        use std::sync::{Arc, Mutex};
        let ctrl = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = ctrl.local_addr().unwrap().port();
        let log = Arc::new(Mutex::new(vec![]));
        let log2 = log.clone();
        thread::spawn(move || {
            for s in ctrl.incoming().flatten() {
                let log = log2.clone();
                thread::spawn(move || {
                    let mut r = BufReader::new(s.try_clone().unwrap());
                    let mut w = s;
                    let mut active: Option<SocketAddr> = None;
                    let mut passive: Option<TcpListener> = None;
                    let mut proxy_ok = proxy_login.is_none();
                    let mut rest_at = 0usize;
                    let _ = w.write_all(b"220 ftpd\r\n");
                    loop {
                        let mut line = String::new();
                        if r.read_line(&mut line).unwrap_or(0) == 0 {
                            return;
                        }
                        let cmd = line.trim_end().to_string();
                        log.lock().unwrap().push(cmd.clone());
                        let (verb, arg) = cmd.split_once(' ').unwrap_or((cmd.as_str(), ""));
                        let reply: String = match verb {
                            "USER" if !proxy_ok => {
                                if Some(arg) == proxy_login.map(|p| p.0) {
                                    "331 proxy password".into()
                                } else {
                                    "530 proxy login first".into()
                                }
                            }
                            "PASS" if !proxy_ok => {
                                if Some(arg) == proxy_login.map(|p| p.1) {
                                    proxy_ok = true;
                                    "230 proxy ok".into()
                                } else {
                                    "530 bad proxy password".into()
                                }
                            }
                            "USER" => {
                                if proxy_login.is_some() && !arg.contains('@') {
                                    "530 user@host please".into()
                                } else {
                                    "331 password please".into()
                                }
                            }
                            "PASS" => "230 logged in".into(),
                            "TYPE" => "200 binary".into(),
                            "SIZE" => format!("213 {}", body.len()),
                            "MDTM" => "213 20240102030405".into(),
                            "REST" => {
                                rest_at = arg.trim().parse().unwrap_or(0);
                                "350 restart ok".into()
                            }
                            "EPSV" => {
                                let dl = TcpListener::bind("127.0.0.1:0").unwrap();
                                let dp = dl.local_addr().unwrap().port();
                                passive = Some(dl);
                                format!("229 Entering Extended Passive Mode (|||{dp}|)")
                            }
                            "PORT" => {
                                let n: Vec<u16> =
                                    arg.split(',').filter_map(|x| x.parse().ok()).collect();
                                active = Some(SocketAddr::from((
                                    [n[0] as u8, n[1] as u8, n[2] as u8, n[3] as u8],
                                    (n[4] << 8) | n[5],
                                )));
                                "200 PORT ok".into()
                            }
                            "RETR" => {
                                let _ = w.write_all(b"150 go\r\n");
                                let chunk = &body[rest_at.min(body.len())..];
                                if let Some(a) = active.take() {
                                    let mut d = TcpStream::connect(a).unwrap();
                                    d.write_all(chunk).unwrap();
                                } else if let Some(dl) = passive.take() {
                                    let (mut d, _) = dl.accept().unwrap();
                                    d.write_all(chunk).unwrap();
                                }
                                "226 done".into()
                            }
                            "QUIT" => {
                                let _ = w.write_all(b"221 bye\r\n");
                                return;
                            }
                            _ => "502 huh".into(),
                        };
                        let _ = w.write_all(format!("{reply}\r\n").as_bytes());
                    }
                });
            }
        });
        (port, log)
    }

    fn target(host: &str, port: u16) -> FtpTarget {
        FtpTarget {
            host: host.into(),
            port,
            url_user: None,
            url_pass: None,
            path: "/pub/data.bin".into(),
            filename: "data.bin".into(),
        }
    }

    /// "Use FTP in PASV mode" off: PORT, and the server connects back.
    #[test]
    fn active_mode_sends_port_and_accepts_the_data_connection() {
        let body: &[u8] = b"active mode bytes";
        let (port, log) = logging_server(body, None);
        let o = FtpOpts {
            socks4_proxy_dns: true,
            passive: false,
            route: FtpRoute::Direct,
        };
        let (f, mut d) = open_stream(&target("127.0.0.1", port), "anonymous", "x@y", 0, &o)
            .ok()
            .unwrap();
        let mut got = vec![];
        d.read_to_end(&mut got).unwrap();
        assert_eq!(got, body);
        drop(f);
        let log = log.lock().unwrap();
        assert!(
            log.iter().any(|c| c.starts_with("PORT 127,0,0,1,")),
            "{log:?}"
        );
        assert!(!log.iter().any(|c| c == "EPSV" || c == "PASV"));
    }

    /// D369 FTP proxy: the proxy's own login, then USER user@host
    /// (":port" when not 21), then the server's password; resume works
    /// through it.
    #[test]
    fn ftp_proxy_logs_in_then_names_the_server() {
        let body: &[u8] = b"0123456789 through an ftp proxy";
        let (port, log) = logging_server(body, Some(("pu", "pp")));
        let o = FtpOpts {
            socks4_proxy_dns: true,
            passive: true,
            route: FtpRoute::Proxy(Endpoint {
                host: "127.0.0.1".into(),
                port,
                user: "pu".into(),
                pass: "pp".into(),
            }),
        };
        let (_f, mut d) = open_stream(&target("files.example", 2121), "alice", "secret", 10, &o)
            .ok()
            .unwrap();
        let mut got = vec![];
        d.read_to_end(&mut got).unwrap();
        assert_eq!(got, &body[10..]);
        {
            let log = log.lock().unwrap();
            let logins: Vec<&String> = log
                .iter()
                .filter(|c| c.starts_with("USER") || c.starts_with("PASS"))
                .collect();
            assert_eq!(
                logins,
                [
                    "USER pu",
                    "PASS pp",
                    "USER alice@files.example:2121",
                    "PASS secret"
                ]
            );
        }
        // a wrong proxy password parks for the proxy-login prompt
        let bad = FtpOpts {
            route: FtpRoute::Proxy(Endpoint {
                host: "127.0.0.1".into(),
                port,
                user: "pu".into(),
                pass: "no".into(),
            }),
            ..o
        };
        assert!(matches!(
            open_stream(&target("files.example", 21), "alice", "secret", 0, &bad),
            Err(RunErr::Auth(AuthReq { proxy: true, .. }))
        ));
    }

    /// A SOCKS5 server that tunnels every CONNECT; counts tunnels.
    fn socks5_server() -> (u16, std::sync::Arc<std::sync::atomic::AtomicUsize>) {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let n = std::sync::Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        thread::spawn(move || {
            for mut c in l.incoming().flatten() {
                let n = n2.clone();
                thread::spawn(move || {
                    let mut b = [0u8; 2];
                    c.read_exact(&mut b).unwrap();
                    let mut m = vec![0u8; b[1] as usize];
                    c.read_exact(&mut m).unwrap();
                    c.write_all(&[5, 0]).unwrap();
                    let mut h = [0u8; 4];
                    c.read_exact(&mut h).unwrap();
                    let host = match h[3] {
                        1 => {
                            let mut a = [0u8; 4];
                            c.read_exact(&mut a).unwrap();
                            std::net::Ipv4Addr::from(a).to_string()
                        }
                        _ => {
                            let mut l = [0u8; 1];
                            c.read_exact(&mut l).unwrap();
                            let mut s = vec![0u8; l[0] as usize];
                            c.read_exact(&mut s).unwrap();
                            String::from_utf8(s).unwrap()
                        }
                    };
                    let mut p = [0u8; 2];
                    c.read_exact(&mut p).unwrap();
                    let up = TcpStream::connect((host.as_str(), u16::from_be_bytes(p))).unwrap();
                    n.fetch_add(1, Ordering::SeqCst);
                    c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
                    let (mut a, mut bb) = (up.try_clone().unwrap(), c.try_clone().unwrap());
                    thread::spawn(move || {
                        let _ = std::io::copy(&mut a, &mut bb);
                        let _ = bb.shutdown(std::net::Shutdown::Write);
                    });
                    let mut up2 = up;
                    let _ = std::io::copy(&mut c, &mut up2);
                    let _ = up2.shutdown(std::net::Shutdown::Write);
                });
            }
        });
        (port, n)
    }

    /// SOCKS carries both the control and the (passive) data connection
    /// — even with active mode asked for, which SOCKS can't do.
    #[test]
    fn socks_route_tunnels_control_and_data() {
        let body: &[u8] = b"over socks five";
        let (fport, _log) = logging_server(body, None);
        let (sport, tunnels) = socks5_server();
        let o = FtpOpts {
            socks4_proxy_dns: true,
            passive: false,
            route: FtpRoute::Socks(SocksCfg {
                ep: Endpoint {
                    host: "127.0.0.1".into(),
                    port: sport,
                    ..Default::default()
                },
                version: 5,
            }),
        };
        let (_f, mut d) = open_stream(&target("localhost", fport), "anonymous", "x@y", 0, &o)
            .ok()
            .unwrap();
        let mut got = vec![];
        d.read_to_end(&mut got).unwrap();
        assert_eq!(got, body);
        assert_eq!(tunnels.load(std::sync::atomic::Ordering::SeqCst), 2);
    }

    /// The HTTP proxy's FTP gateway: GET ftp://user:pass@host:port/path
    /// with Range; the probe asks for one byte to learn size + resume.
    #[test]
    fn http_gateway_ranges_and_logs_in_through_the_url() {
        use std::sync::{Arc, Mutex};
        let body: &'static [u8] = b"gateway served file contents";
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(vec![]));
        let seen2 = seen.clone();
        thread::spawn(move || {
            for s in l.incoming().flatten() {
                let mut r = BufReader::new(s.try_clone().unwrap());
                let mut w = s;
                let mut head = vec![];
                loop {
                    let mut line = String::new();
                    if r.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    head.push(line.trim_end().to_string());
                }
                let range = head
                    .iter()
                    .find_map(|h| h.strip_prefix("Range: bytes="))
                    .map(|v| {
                        let (a, b) = v.split_once('-').unwrap();
                        let a: usize = a.parse().unwrap();
                        let b: usize = b.parse().unwrap_or(body.len() - 1);
                        (a, b.min(body.len() - 1))
                    });
                seen2.lock().unwrap().push(head[0].clone());
                let (code, a, b) = match range {
                    Some((a, b)) => ("206 Partial Content", a, b),
                    None => ("200 OK", 0, body.len() - 1),
                };
                let _ = w.write_all(
                    format!(
                        "HTTP/1.0 {code}\r\nContent-Length: {}\r\nContent-Range: bytes {a}-{b}/{}\r\n\r\n",
                        b - a + 1,
                        body.len()
                    )
                    .as_bytes(),
                );
                let _ = w.write_all(&body[a..=b]);
            }
        });
        let p = Endpoint {
            host: "127.0.0.1".into(),
            port,
            ..Default::default()
        };
        let t = target("files.example", 21);
        let g = gateway_get(&p, &t, "alice", "p@ss", 0, Some(0))
            .ok()
            .unwrap();
        assert_eq!((g.total, g.ranged), (Some(body.len() as u64), true));
        let o = FtpOpts {
            socks4_proxy_dns: true,
            passive: true,
            route: FtpRoute::Gateway(p),
        };
        let (f, mut d) = open_stream(&t, "alice", "p@ss", 8, &o).ok().unwrap();
        assert!(f.is_none());
        let mut got = vec![];
        d.read_to_end(&mut got).unwrap();
        assert_eq!(got, &body[8..]);
        let seen = seen.lock().unwrap();
        assert_eq!(
            seen[1],
            "GET ftp://alice:p%40ss@files.example:21/pub/data.bin HTTP/1.0"
        );
    }
}
