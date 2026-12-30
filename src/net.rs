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

//! Network plumbing shared by every HTTP path: structured proxy
//! configuration (`model::ProxyCfg`), system/environment proxy
//! resolution, bypass matching, and the single `ureq::Agent` builder every
//! engine request site funnels through.
//!
//! Resolution order per request:
//! - None: always direct.
//! - Manual: bypass wins, then the per-protocol override (D369
//!   adv_http/adv_https), then `main` when its protocol checkbox is on,
//!   then SOCKS, else direct.
//! - System: the system's proxy script when it has one (`AutoConfigURL`
//!   or WPAD from "Automatically detect settings", found in the
//!   background), else bypass (registry `ProxyOverride` or `NO_PROXY`),
//!   then the per-scheme endpoint, then SOCKS, else direct. The Windows
//!   registry is read once per snapshot; `HTTP(S)_PROXY`/`ALL_PROXY`/
//!   `NO_PROXY` fill in whatever it didn't provide.
//! - Script: the configured script (or the network's, WPAD, when the
//!   address is empty); no usable script = direct.
//!
//! Script answers come from `crate::pac`. A proxy chosen by a script or the
//! system settings carries no login of its own, so it uses the manual
//! block's user/password when that block names no other host.
//!
//! Credentials go into the proxy URL verbatim: ureq 2.x parses
//! `user:pass@host:port` without percent-decoding, so encoding would
//! corrupt the password on the wire. Control characters
//! (and a `:` inside the username, which cannot be represented) make
//! the spec unbuildable — `to_ureq` then returns None and the caller
//! connects directly rather than speaking to a guessed address.

use crate::model::{Endpoint, ProxyCfg, ProxyMode, SocksCfg};
use crate::pac::{Pac, PacEntry};
use crate::util;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::Duration;

/// Wire protocol a resolved proxy speaks.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProxyProto {
    Http,
    Socks4,
    Socks4Local,
    Socks5,
}

/// One concrete proxy chosen for one request.
#[derive(Clone, Debug)]
pub struct ProxySpec {
    pub proto: ProxyProto,
    pub ep: Endpoint,
}

impl ProxyProto {
    fn socks(version: u8, remote: bool) -> Self {
        match (version, remote) {
            (4, false) => Self::Socks4Local,
            (4, true) => Self::Socks4,
            _ => Self::Socks5,
        }
    }
}

impl ProxySpec {
    /// `scheme://[user:pass@]host:port` string — pub(crate) so tests can
    /// assert on it (ureq::Proxy's fields are private). Credentials go
    /// in verbatim: ureq 2.x parses `user:pass@` without decoding.
    pub(crate) fn proxy_url(&self) -> Option<String> {
        let ep = &self.ep;
        if !ep.is_set() {
            return None;
        }
        for s in [&ep.host, &ep.user, &ep.pass] {
            if s.bytes().any(|b| b < 0x20) {
                return None;
            }
        }
        if ep.user.contains(':') || ep.host.contains([':', '/', '@']) {
            return None;
        }
        let scheme = match self.proto {
            ProxyProto::Http => "http",
            ProxyProto::Socks4 => "socks4a",
            ProxyProto::Socks4Local => "socks4",
            ProxyProto::Socks5 => "socks5",
        };
        let auth = if ep.user.is_empty() {
            String::new()
        } else {
            format!("{}:{}@", ep.user, ep.pass)
        };
        Some(format!("{scheme}://{auth}{}:{}", ep.host, ep.port))
    }

    /// `proxy_url` → `ureq::Proxy`. Returns None when the credentials/
    /// host can't be represented (control bytes, `:` in the username,
    /// `/`/`@` in the host) — the caller then connects directly rather
    /// than speaking to a guessed address.
    pub fn to_ureq(&self) -> Option<ureq::Proxy> {
        self.proxy_url().and_then(|u| ureq::Proxy::new(u).ok())
    }
}

/// Resolved system proxy — parsed once per `ProxySnapshot`, never per
/// request (registry reads aren't free).
#[derive(Clone, Debug, Default)]
pub struct SystemProxy {
    /// `ProxyServer` `http=` entry / `HTTP_PROXY`, or the single
    /// "use one server for all" entry.
    pub http: Option<Endpoint>,
    /// `https=` entry / `HTTPS_PROXY`.
    pub https: Option<Endpoint>,
    /// `ftp=` entry / `FTP_PROXY` — an HTTP proxy's FTP gateway.
    pub ftp: Option<Endpoint>,
    /// `socks=` entry / `ALL_PROXY` when its scheme is `socks*`.
    pub socks: Option<SocksCfg>,
    /// `ProxyOverride` / `NO_PROXY` entries (`;`- and `,`-separated
    /// respectively — both are normalized to this list).
    pub bypass: Vec<String>,
    /// The system's proxy script (`AutoConfigURL`, macOS/GNOME
    /// auto-config URL).
    pub pac_url: Option<String>,
    /// "Automatically detect settings" — look for the network's script
    /// (WPAD).
    pub auto_detect: bool,
}

impl SystemProxy {
    /// Registry first (Windows Internet Settings), env as fallback on
    /// every OS. An enabled registry proxy wins over `*_PROXY` — that
    /// mirrors what browsers do on Windows. Non-Windows delegates to
    /// the platform discovery (`scutil` on macOS, env → GNOME
    /// `gsettings` on Linux) which itself falls back to env vars.
    pub fn get() -> SystemProxy {
        #[cfg(windows)]
        {
            if let Some(s) = Self::from_registry() {
                return s;
            }
            Self::from_env()
        }
        #[cfg(unix)]
        {
            crate::platform::proxy::system_proxy()
        }
        #[cfg(not(any(windows, unix)))]
        {
            Self::from_env()
        }
    }

    /// Parse the registry strings (pure — unit-tested without touching
    /// the hive). `server` is either `host:port` for all schemes or
    /// `proto=h:p;proto2=h2:p2`. `pac` = the AutoConfigURL value.
    pub fn parse_registry(
        enable: u32,
        server: &str,
        bypass: &str,
        pac: Option<&str>,
    ) -> SystemProxy {
        let mut sp = SystemProxy {
            pac_url: pac
                .map(str::trim)
                .filter(|u| !u.is_empty())
                .map(String::from),
            ..SystemProxy::default()
        };
        sp.bypass = bypass
            .split(';')
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .collect();
        if enable == 0 {
            return sp;
        }
        let s = server.trim();
        if s.is_empty() {
            return sp;
        }
        if s.contains('=') {
            for part in s.split(';') {
                let Some((k, v)) = part.trim().split_once('=') else {
                    continue;
                };
                match k.trim().to_ascii_lowercase().as_str() {
                    "http" => sp.http = parse_endpoint(v, 80).map(|e| e.1),
                    "https" => sp.https = parse_endpoint(v, 443).map(|e| e.1),
                    "ftp" => sp.ftp = parse_endpoint(v, 80).map(|e| e.1),
                    "socks" => {
                        sp.socks = parse_endpoint(v, 1080).map(|(sch, ep)| SocksCfg {
                            ep,
                            version: sch.map(|s| socks_version(&s)).unwrap_or(5),
                        })
                    }
                    _ => {} // gopher and friends
                }
            }
        } else if let Some((_, ep)) = parse_endpoint(s, 80) {
            sp.http = Some(ep.clone());
            sp.https = Some(ep);
        }
        sp
    }

    /// Windows registry → `SystemProxy`; None when nothing is
    /// configured there (callers then fall back to env).
    #[cfg(windows)]
    pub fn from_registry() -> Option<SystemProxy> {
        let (enable, server, bypass, pac, auto) = registry_values()?;
        let mut sp = Self::parse_registry(enable, &server, &bypass, pac.as_deref());
        sp.auto_detect = auto;
        let fixed = sp.http.is_some() || sp.https.is_some() || sp.socks.is_some();
        if !fixed && sp.pac_url.is_none() {
            if !sp.auto_detect {
                return None;
            }
            // Only "detect automatically" (Windows' default): env
            // proxies keep applying until a network script turns up.
            let mut env = Self::from_env();
            env.auto_detect = true;
            return Some(env);
        }
        Some(sp)
    }

    /// `HTTP_PROXY` / `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`
    /// (case-insensitive names — Windows env is case-insensitive).
    pub fn from_env() -> SystemProxy {
        fn var(name: &str) -> Option<String> {
            std::env::var(name)
                .ok()
                .or_else(|| std::env::var(name.to_ascii_lowercase()).ok())
                .filter(|s| !s.trim().is_empty())
        }
        let mut sp = SystemProxy::default();
        if let Some(v) = var("HTTP_PROXY") {
            sp.http = parse_endpoint(&v, 80).map(|e| e.1);
        }
        if let Some(v) = var("HTTPS_PROXY") {
            sp.https = parse_endpoint(&v, 443).map(|e| e.1);
        }
        if let Some(v) = var("FTP_PROXY") {
            sp.ftp = parse_endpoint(&v, 80).map(|e| e.1);
        }
        if let Some(v) = var("ALL_PROXY") {
            if let Some((sch, ep)) = parse_endpoint(&v, 1080) {
                let is_socks = sch
                    .as_deref()
                    .map(|s| s.to_ascii_lowercase().starts_with("socks"))
                    .unwrap_or(false);
                if is_socks {
                    sp.socks = Some(SocksCfg {
                        ep,
                        version: sch.map(|s| socks_version(&s)).unwrap_or(5),
                    });
                } else {
                    if sp.http.is_none() {
                        sp.http = Some(ep.clone());
                    }
                    if sp.https.is_none() {
                        sp.https = Some(ep);
                    }
                }
            }
        }
        if let Some(v) = var("NO_PROXY") {
            sp.bypass = v
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
        }
        sp
    }
}

/// `socks4`/`socks4a` → 4, everything else (`socks5`, `socks5h`, bare
/// `socks`) → 5.
fn socks_version(scheme: &str) -> u8 {
    if scheme.to_ascii_lowercase().starts_with("socks4") {
        4
    } else {
        5
    }
}

/// Live proxy state shared between the engine and its `EngOpts`:
/// settings commit + the one-shot system-proxy resolution. Every
/// agent build reads the cell, so Options edits reach in-flight
/// downloads on their next (re)connect.
#[derive(Default)]
pub struct ProxySnapshot {
    pub cfg: ProxyCfg,
    pub sys: SystemProxy,
    /// The proxy script in force — the option's, or the system's.
    pub pac: Option<std::sync::Arc<Pac>>,
}

impl ProxySnapshot {
    /// `cfg` + a freshly read system proxy + the script they call for.
    /// The system's auto-detection runs in the background (lookups
    /// don't wait); the option's runs on first use.
    pub fn new(cfg: &ProxyCfg) -> ProxySnapshot {
        let sys = SystemProxy::get();
        let pac = match cfg.mode {
            ProxyMode::Script => {
                let url = cfg.pac_url.trim().to_string();
                Some(Pac::new(url.is_empty(), Some(url), false))
            }
            ProxyMode::System if sys.auto_detect || sys.pac_url.is_some() => {
                Some(Pac::new(sys.auto_detect, sys.pac_url.clone(), true))
            }
            _ => None,
        };
        ProxySnapshot {
            cfg: cfg.clone(),
            sys,
            pac,
        }
    }
}

/// `Arc<RwLock<ProxySnapshot>>` — `Engine::proxy`, cloned into every
/// `EngOpts`.
pub type SharedProxy = Arc<RwLock<ProxySnapshot>>;

/// A fresh cell holding `cfg` + a freshly-read system proxy.
pub fn shared_proxy(cfg: &ProxyCfg) -> SharedProxy {
    Arc::new(RwLock::new(ProxySnapshot::new(cfg)))
}

/// Replace a live cell (Options Apply, 407 credentials, startup).
pub fn set_shared(shared: &SharedProxy, cfg: &ProxyCfg) {
    let fresh = ProxySnapshot::new(cfg);
    if let Ok(mut w) = shared.write() {
        *w = fresh;
    }
}

/// Read the cell for one request; a poisoned lock degrades to
/// "no proxy" instead of panicking a worker thread.
fn snapshot(shared: &SharedProxy) -> (ProxyCfg, SystemProxy, Option<Arc<Pac>>) {
    shared
        .read()
        .map(|s| (s.cfg.clone(), s.sys.clone(), s.pac.clone()))
        .unwrap_or_default()
}

/// The proxy for one request under the live snapshot — see the module
/// docs. Evaluating a script may block briefly (fetch, DNS) on first
/// use; answers are cached.
pub fn resolve(shared: &SharedProxy, url: &str) -> Option<ProxySpec> {
    let (cfg, sys, pac) = snapshot(shared);
    let out = resolve_with(&cfg, url, &sys, pac.as_deref());
    #[cfg(windows)]
    if out.is_none()
        && crate::platform::divert::engine_proxy_active()
        && url::Url::parse(url).map(|u| u.scheme() == "http").unwrap_or(false)
    {
        return Some(ProxySpec {
            proto: ProxyProto::Http,
            ep: Endpoint {
                host: "127.0.0.1".into(),
                port: crate::platform::divert::INTERCEPT_PORT,
                ..Default::default()
            },
        });
    }
    out
}

/// `resolve` with every input passed in.
pub fn resolve_with(
    cfg: &ProxyCfg,
    url: &str,
    sys: &SystemProxy,
    pac: Option<&Pac>,
) -> Option<ProxySpec> {
    if cfg.mode == ProxyMode::None {
        return None;
    }
    if let Some(p) = pac {
        if let Some(entries) = p.entries(url) {
            // The first choice WDM can use; DIRECT (or nothing usable)
            // means no proxy.
            return entries.into_iter().map(|e| match e {
                PacEntry::Direct => Some(None),
                PacEntry::Http(h, port) => Some(Some(ProxySpec {
                    proto: ProxyProto::Http,
                    ep: with_login(
                        Endpoint {
                            host: h,
                            port,
                            ..Default::default()
                        },
                        &cfg.main,
                    ),
                })),
                PacEntry::Socks(h, port, v) => {
                    let login = cfg.socks.as_ref().map(|s| &s.ep).unwrap_or(&cfg.main);
                    Some(Some(ProxySpec {
                        proto: ProxyProto::socks(v, cfg.socks4_proxy_dns),
                        ep: with_login(
                            Endpoint {
                                host: h,
                                port,
                                ..Default::default()
                            },
                            login,
                        ),
                    }))
                }
            }).next().flatten()?;
        }
        if cfg.mode == ProxyMode::Script {
            return None;
        }
    }
    proxy_for(cfg, url, sys)
}

/// How an `ftp://` download reaches its server under the live
/// snapshot (D140 / D369): the FTP proxy, the HTTP proxy's FTP gateway
/// ("ftp" protocol checkbox, the system's `ftp=` proxy, a script's
/// PROXY), SOCKS, or direct — plus the PASV-mode choice.
pub fn ftp_opts(shared: &SharedProxy, url: &str) -> crate::ftp::FtpOpts {
    use crate::ftp::{FtpOpts, FtpRoute};
    let (cfg, sys, pac) = snapshot(shared);
    let host = util::host_of(url);
    let socks = |s: &Option<SocksCfg>| {
        s.as_ref()
            .filter(|s| s.ep.is_set())
            .map(|s| FtpRoute::Socks(s.clone()))
    };
    let scripted = || -> Option<FtpRoute> {
        let entries = pac.as_deref()?.entries(url)?;
        Some(
            entries
                .into_iter()
                .map(|e| match e {
                    PacEntry::Direct => Some(FtpRoute::Direct),
                    PacEntry::Http(h, port) => Some(FtpRoute::Gateway(with_login(
                        Endpoint {
                            host: h,
                            port,
                            ..Default::default()
                        },
                        &cfg.main,
                    ))),
                    PacEntry::Socks(h, port, v) => Some(FtpRoute::Socks(SocksCfg {
                        ep: Endpoint {
                            host: h,
                            port,
                            ..Default::default()
                        },
                        version: v,
                    })),
                })
                .next()
                .flatten()
                .unwrap_or(FtpRoute::Direct),
        )
    };
    let route = match cfg.mode {
        ProxyMode::None => FtpRoute::Direct,
        ProxyMode::Manual => {
            if bypass_hit(&cfg.bypass, &host) {
                FtpRoute::Direct
            } else if let Some(p) = cfg.adv_ftp.as_ref().filter(|e| e.is_set()) {
                FtpRoute::Proxy(p.clone())
            } else if cfg.use_for_ftp && cfg.main.is_set() {
                FtpRoute::Gateway(cfg.main.clone())
            } else {
                socks(&cfg.socks).unwrap_or(FtpRoute::Direct)
            }
        }
        ProxyMode::Script => scripted().unwrap_or(FtpRoute::Direct),
        ProxyMode::System => scripted().unwrap_or_else(|| {
            if bypass_hit(&sys.bypass, &host) {
                FtpRoute::Direct
            } else if let Some(e) = sys.ftp.as_ref().filter(|e| e.is_set()) {
                FtpRoute::Gateway(with_login(e.clone(), &cfg.main))
            } else {
                socks(&sys.socks).unwrap_or(FtpRoute::Direct)
            }
        }),
    };
    FtpOpts {
        socks4_proxy_dns: cfg.socks4_proxy_dns,
        passive: cfg.ftp_pasv,
        route,
    }
}

pub(crate) fn socks4_ipv4(host: &str, port: u16) -> std::io::Result<String> {
    use std::net::ToSocketAddrs;
    (host, port)
        .to_socket_addrs()?
        .find(|a| a.is_ipv4())
        .map(|a| a.ip().to_string())
        .ok_or_else(|| std::io::Error::other("SOCKS4 requires an IPv4 destination"))
}

/// A TCP connection to `host:port` through a SOCKS 4/4a/5 server. The
/// name is resolved by the server (SOCKS5 domain addresses, SOCKS4a);
/// SOCKS5 logs in with the server's user/password when set.
pub fn socks_connect(s: &SocksCfg, host: &str, port: u16) -> std::io::Result<std::net::TcpStream> {
    use std::io::{Error, Read, Write};
    let fail = |m: &str| Error::other(m.to_string());
    let addrs = resolve_v4_first(&format!("{}:{}", s.ep.host, s.ep.port))?;
    let mut conn = None;
    let mut last = fail("socks server has no address");
    for a in addrs {
        match std::net::TcpStream::connect_timeout(&a, std::time::Duration::from_secs(30)) {
            Ok(c) => {
                conn = Some(c);
                break;
            }
            Err(e) => last = e,
        }
    }
    let mut c = conn.ok_or(last)?;
    c.set_read_timeout(Some(std::time::Duration::from_secs(60)))?;
    if s.version == 4 {
        let mut m = vec![4u8, 1];
        m.extend_from_slice(&port.to_be_bytes());
        match host.parse::<std::net::Ipv4Addr>() {
            Ok(ip) => {
                m.extend_from_slice(&ip.octets());
                m.extend_from_slice(s.ep.user.as_bytes());
                m.push(0);
            }
            Err(_) => {
                // SOCKS4a: 0.0.0.1 + the name after the user id.
                m.extend_from_slice(&[0, 0, 0, 1]);
                m.extend_from_slice(s.ep.user.as_bytes());
                m.push(0);
                m.extend_from_slice(host.as_bytes());
                m.push(0);
            }
        }
        c.write_all(&m)?;
        let mut r = [0u8; 8];
        c.read_exact(&mut r)?;
        if r[1] != 0x5a {
            return Err(fail("Socks server cannot connect"));
        }
        c.set_read_timeout(None)?;
        return Ok(c);
    }
    let login = !s.ep.user.is_empty();
    c.write_all(if login { &[5, 2, 0, 2] } else { &[5, 1, 0] })?;
    let mut r = [0u8; 2];
    c.read_exact(&mut r)?;
    match r[1] {
        0 => {}
        2 if login => {
            let (u, p) = (s.ep.user.as_bytes(), s.ep.pass.as_bytes());
            let mut m = vec![1u8, u.len().min(255) as u8];
            m.extend_from_slice(&u[..u.len().min(255)]);
            m.push(p.len().min(255) as u8);
            m.extend_from_slice(&p[..p.len().min(255)]);
            c.write_all(&m)?;
            c.read_exact(&mut r)?;
            if r[1] != 0 {
                return Err(fail(
                    "Cannot connect via socks server, authorization failed!",
                ));
            }
        }
        _ => {
            return Err(fail(
                "Cannot connect to socks server, authorization required",
            ))
        }
    }
    let mut m = vec![5u8, 1, 0];
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(ip)) => {
            m.push(1);
            m.extend_from_slice(&ip.octets());
        }
        Ok(std::net::IpAddr::V6(ip)) => {
            m.push(4);
            m.extend_from_slice(&ip.octets());
        }
        Err(_) => {
            m.push(3);
            m.push(host.len().min(255) as u8);
            m.extend_from_slice(&host.as_bytes()[..host.len().min(255)]);
        }
    }
    m.extend_from_slice(&port.to_be_bytes());
    c.write_all(&m)?;
    let mut head = [0u8; 4];
    c.read_exact(&mut head)?;
    if head[1] != 0 {
        return Err(fail(&format!("Socks server cannot connect to {host} ")));
    }
    let skip = match head[3] {
        1 => 4,
        4 => 16,
        3 => {
            let mut l = [0u8; 1];
            c.read_exact(&mut l)?;
            l[0] as usize
        }
        _ => return Err(fail("Cannot connect via socks server, unknown socks type")),
    };
    let mut rest = vec![0u8; skip + 2];
    c.read_exact(&mut rest)?;
    c.set_read_timeout(None)?;
    Ok(c)
}

/// `resolve`, then — when the chosen HTTP proxy is known to want NTLM,
/// Negotiate or Digest and a login is at hand — WDM's local
/// authenticating relay in its place (`crate::authrelay`). What ureq
/// connects to; `resolve` stays the proxy the user sees.
pub fn resolve_routed(shared: &SharedProxy, url: &str) -> Option<ProxySpec> {
    let spec = resolve(shared, url)?;
    if spec.proto != ProxyProto::Http || spec.ep.user.is_empty() {
        return Some(spec);
    }
    match crate::authrelay::scheme_for(&spec.ep.host, spec.ep.port)
        .and_then(|s| crate::authrelay::relay_endpoint(&spec.ep, s))
    {
        Some(ep) => Some(ProxySpec {
            proto: ProxyProto::Http,
            ep,
        }),
        None => Some(spec),
    }
}

/// A proxy chosen without a login of its own (script, system settings)
/// borrows `login`'s user/password — the manual block, where a 407
/// answer is stored — unless that block is set up for another host.
fn with_login(mut ep: Endpoint, login: &Endpoint) -> Endpoint {
    let same_host =
        login.host.trim().is_empty() || login.host.trim().eq_ignore_ascii_case(ep.host.trim());
    if ep.user.is_empty() && !login.user.is_empty() && same_host {
        ep.user = login.user.clone();
        ep.pass = login.pass.clone();
    }
    ep
}


/// Pick the proxy for one request — see the module docs for the
/// precedence rules. Pure: every input is passed in.
pub fn proxy_for(cfg: &ProxyCfg, url: &str, sys: &SystemProxy) -> Option<ProxySpec> {
    let host = util::host_of(url);
    if host.is_empty() {
        return None;
    }
    let scheme = url::Url::parse(url)
        .map(|u| u.scheme().to_ascii_lowercase())
        .unwrap_or_default();
    let socks_spec = |s: &SocksCfg| -> Option<ProxySpec> {
        s.ep.is_set().then(|| ProxySpec {
            proto: ProxyProto::socks(s.version, cfg.socks4_proxy_dns),
            ep: s.ep.clone(),
        })
    };
    let http_spec = |e: &Endpoint| -> Option<ProxySpec> {
        e.is_set().then(|| ProxySpec {
            proto: ProxyProto::Http,
            ep: e.clone(),
        })
    };
    match cfg.mode {
        ProxyMode::None => None,
        ProxyMode::Manual => {
            if bypass_hit(&cfg.bypass, &host) {
                return None;
            }
            let adv = match scheme.as_str() {
                "http" => &cfg.adv_http,
                "https" => &cfg.adv_https,
                _ => &None,
            };
            if let Some(s) = adv.as_ref().and_then(http_spec) {
                return Some(s);
            }
            let use_main =
                (scheme == "http" && cfg.use_for_http) || (scheme == "https" && cfg.use_for_https);
            if use_main {
                if let Some(s) = http_spec(&cfg.main) {
                    return Some(s);
                }
            }
            cfg.socks.as_ref().and_then(socks_spec)
        }
        ProxyMode::System => {
            if bypass_hit(&sys.bypass, &host) {
                return None;
            }
            let direct = match scheme.as_str() {
                "http" => sys.http.as_ref().and_then(http_spec),
                "https" => sys.https.as_ref().and_then(http_spec),
                _ => None,
            };
            direct
                .or_else(|| sys.socks.as_ref().and_then(socks_spec))
                .map(|mut s| {
                    s.ep = with_login(s.ep, &cfg.main);
                    s
                })
        }
        // Without a usable script the option means direct.
        ProxyMode::Script => None,
    }
}

/// Resolve `host:port` with IPv4 addresses first, keeping the
/// resolver's order inside each family. ureq (and our FTP client) try
/// addresses one at a time, so a first IPv6 address that refuses or is
/// unreachable stalls every connection: Windows takes ~2 s to refuse
/// `::1` (`localhost`), and a broken IPv6 path waits out the whole
/// connect timeout before IPv4 is even tried.
/// Opt-in network trace for diagnosing slow downloads:
/// `WDM_NET_TRACE=<file>` appends one line per connection event (probe
/// answers, range requests, refusals, splits) with seconds since the
/// first event. Unset, it costs one atomic load.
pub fn trace(line: impl FnOnce() -> String) {
    static T: OnceLock<Option<(std::time::Instant, Mutex<std::fs::File>)>> = OnceLock::new();
    let t = T.get_or_init(|| {
        let p = std::env::var_os("WDM_NET_TRACE")?;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
            .ok()?;
        Some((std::time::Instant::now(), Mutex::new(f)))
    });
    if let Some((t0, f)) = t {
        use std::io::Write;
        let s = format!("{:9.3} {}\n", t0.elapsed().as_secs_f64(), line());
        if let Ok(mut f) = f.lock() {
            let _ = f.write_all(s.as_bytes());
        }
    }
}

pub fn resolve_v4_first(netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::net::ToSocketAddrs;
    let mut v: Vec<std::net::SocketAddr> = netloc.to_socket_addrs()?.collect();
    v.sort_by_key(|a| a.is_ipv6());
    // The server the browser used for this host goes first (ureq tries
    // the next address when it fails).
    if let Some(ip) = preferred_ip(netloc.rsplit_once(':').map_or(netloc, |(h, _)| h)) {
        put_first(&mut v, ip);
    }
    Ok(v)
}

/// `ip` (on the resolved port) leads the address list.
fn put_first(v: &mut Vec<std::net::SocketAddr>, ip: std::net::IpAddr) {
    let Some(port) = v.first().map(|a| a.port()) else {
        return;
    };
    let first = std::net::SocketAddr::new(ip, port);
    v.retain(|a| *a != first);
    v.insert(0, first);
}

/// Servers the browser connected to (`host -> (ip, when)`), learned from
/// the extension's hand-offs.
fn preferred() -> &'static Mutex<HashMap<String, (std::net::IpAddr, std::time::Instant)>> {
    static M: OnceLock<Mutex<HashMap<String, (std::net::IpAddr, std::time::Instant)>>> =
        OnceLock::new();
    M.get_or_init(Default::default)
}

/// How long a browser-reported server address is preferred.
const PREFER_TTL: Duration = Duration::from_secs(30 * 60);

/// Try `ip` first for `host` for a while: CDN tokens may be tied to
/// the edge server the browser reached.
pub fn prefer_ip(host: &str, ip: std::net::IpAddr) {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    if host.is_empty()
        || host.parse::<std::net::IpAddr>().is_ok()
        || ip.is_loopback()
        || ip.is_unspecified()
    {
        return;
    }
    let mut m = preferred().lock().unwrap_or_else(|e| e.into_inner());
    m.retain(|_, (_, t)| t.elapsed() < PREFER_TTL);
    if m.len() >= 256 {
        return;
    }
    m.insert(host, (ip, std::time::Instant::now()));
}

pub(crate) fn preferred_ip(host: &str) -> Option<std::net::IpAddr> {
    let host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let m = preferred().lock().unwrap_or_else(|e| e.into_inner());
    m.get(&host)
        .filter(|(_, t)| t.elapsed() < PREFER_TTL)
        .map(|(ip, _)| *ip)
}

/// The single agent constructor: `builder` carries the caller's
/// timeouts/redirect policy; we bolt the resolved proxy on top.
/// ureq's `AgentBuilder::proxy` also disables its own env-proxy
/// discovery, so an explicit choice can never leak the wrong proxy.
/// TLS for every request: the bundled Mozilla roots plus the operating
/// system's certificate store — a company proxy that inspects HTTPS
/// installs its root there. Built once.
pub fn tls_config() -> std::sync::Arc<rustls::ClientConfig> {
    static CFG: std::sync::OnceLock<std::sync::Arc<rustls::ClientConfig>> =
        std::sync::OnceLock::new();
    CFG.get_or_init(|| {
        let mut roots = rustls::RootCertStore::empty();
        roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
        let native = rustls_native_certs::load_native_certs();
        let (added, _ignored) = roots.add_parsable_certificates(native.certs);
        OS_ROOTS.store(added, std::sync::atomic::Ordering::Relaxed);
        let provider = std::sync::Arc::new(rustls::crypto::ring::default_provider());
        std::sync::Arc::new(
            rustls::ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .expect("ring supports TLS 1.2 and 1.3")
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    })
    .clone()
}

/// How many certificates the OS store added (diagnostics).
pub static OS_ROOTS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

pub fn agent(shared: &SharedProxy, url: &str, builder: ureq::AgentBuilder) -> ureq::Agent {
    let builder = builder.resolver(resolve_v4_first).tls_config(tls_config());
    match resolve_routed(shared, url).and_then(|s| s.to_ureq()) {
        Some(p) => builder.proxy(p).build(),
        None => builder.build(),
    }
}

/// `Proxy-Authorization` header value for an `http://` request that the
/// resolution routes through an authenticated HTTP proxy. ureq 2.x
/// only sends the header inside the HTTPS CONNECT handshake — on
/// origin-form proxying a Basic-auth HTTP proxy gets nothing and
/// answers 407 forever. Returns None for https (CONNECT carries the
/// header), for SOCKS endpoints (auth lives at the handshake), and for
/// credential-less or bypassed/direct routes.
pub fn proxy_auth_header(shared: &SharedProxy, url: &str) -> Option<String> {
    if !url.starts_with("http://") {
        return None;
    }
    let spec = resolve_routed(shared, url)?;
    if spec.proto != ProxyProto::Http || spec.ep.user.is_empty() {
        return None;
    }
    let b64 = crate::engine::base64_encode(format!("{}:{}", spec.ep.user, spec.ep.pass).as_bytes());
    Some(format!("Basic {}", b64))
}

/// Host matches any bypass pattern: `host_matches` globs plus the
/// `<local>` pseudo-token (dotless names, loopback, RFC1918/LLA).
pub fn bypass_hit(patterns: &[String], host: &str) -> bool {
    let h = host.trim().to_lowercase();
    if h.is_empty() {
        return false;
    }
    patterns.iter().any(|p| {
        let p = p.trim();
        if p.eq_ignore_ascii_case("<local>") {
            return is_local_host(&h);
        }
        util::host_matches(p, &h)
    })
}

/// `<local>` semantics: no-dot hostnames, localhost/loopback,
/// RFC1918, and link-local addresses.
pub fn is_local_host(host: &str) -> bool {
    let h = host
        .trim()
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_lowercase();
    // A trailing root-label dot ("localhost.") survives the url crate
    // and Windows still resolves it to loopback — normalise it away
    // before classifying or the forced-confirm guard misses (WDM-013).
    let h = h.trim_end_matches('.');
    if h.is_empty() {
        return false;
    }
    if h == "localhost" || h == "::1" || h == "0:0:0:0:0:0:0:1" {
        return true;
    }
    if let Ok(ip) = h.parse::<std::net::Ipv4Addr>() {
        let o = ip.octets();
        return o[0] == 127
            || o[0] == 10
            || (o[0] == 172 && (16..=31).contains(&o[1]))
            || (o[0] == 192 && o[1] == 168)
            || (o[0] == 169 && o[1] == 254);
    }
    // dotless hostname → intranet machine name
    !h.contains('.') && !h.contains(':')
}

/// `[scheme://][user[:pass]@]host[:port]` → (scheme, Endpoint).
/// Scheme is returned separately because registry `socks=` entries and
/// `ALL_PROXY` need it to pick SOCKS4 vs 5. Percent-escapes inside the
/// userinfo ARE decoded here — env vars/registry carry them, and this
/// is the encode/decode boundary (see module docs).
pub fn parse_endpoint(s: &str, default_port: u16) -> Option<(Option<String>, Endpoint)> {
    let mut rest = s.trim();
    if rest.is_empty() {
        return None;
    }
    let mut scheme = None;
    if let Some((sch, tail)) = rest.split_once("://") {
        scheme = Some(sch.to_ascii_lowercase());
        rest = tail.trim();
    }
    if rest.is_empty() {
        return None;
    }
    let (mut user, mut pass) = (String::new(), String::new());
    if let Some((creds, hp)) = rest.rsplit_once('@') {
        match creds.split_once(':') {
            Some((u, p)) => {
                user = pct_decode(u);
                pass = pct_decode(p);
            }
            None => user = pct_decode(creds),
        }
        rest = hp.trim();
    }
    if rest.is_empty() {
        return None;
    }
    let (host, port) = if let Some(v6) = rest.strip_prefix('[') {
        match v6.split_once(']') {
            Some((h, tail)) => (
                h.to_string(),
                tail.trim_start_matches(':').parse().unwrap_or(default_port),
            ),
            None => (rest.to_string(), default_port),
        }
    } else if rest.matches(':').count() > 1 {
        (rest.to_string(), default_port) // bare IPv6 literal, no port
    } else {
        match rest.rsplit_once(':') {
            Some((h, ps)) if !h.is_empty() => match ps.trim().parse() {
                Ok(p) => (h.trim().to_string(), p),
                Err(_) => (rest.to_string(), default_port),
            },
            _ => (rest.to_string(), default_port),
        }
    };
    if host.is_empty() {
        return None;
    }
    Some((
        scheme,
        Endpoint {
            host,
            port,
            user,
            pass,
        },
    ))
}

fn pct_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    // Work on bytes end to end — slicing the &str at i+1..i+3 panics
    // when a % is followed by a multi-byte UTF-8 char (reachable via
    // HTTP_PROXY, the registry ProxyServer value and the pipe's
    // `proxy` field — WDM-014).
    let hex = |c: u8| -> Option<u8> {
        match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            b'A'..=b'F' => Some(c - b'A' + 10),
            _ => None,
        }
    };
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let (Some(hi), Some(lo)) = (hex(b[i + 1]), hex(b[i + 2])) {
                out.push(hi * 16 + lo);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

/// "Automatically detect settings" in a WinINet connection blob
/// (`Connections\DefaultConnectionSettings`): flags DWORD at offset 8,
/// bit 0x08 = PROXY_TYPE_AUTO_DETECT.
pub fn blob_auto_detect(blob: &[u8]) -> bool {
    blob.len() >= 12 && blob[8] & 0x08 != 0
}

#[cfg(windows)]
fn registry_values() -> Option<(u32, String, String, Option<String>, bool)> {
    use winapi::shared::minwindef::HKEY;
    use winapi::um::winnt::KEY_READ;
    use winapi::um::winreg::*;
    fn w(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let kn = w(r"Software\Microsoft\Windows\CurrentVersion\Internet Settings");
        if RegOpenKeyExW(HKEY_CURRENT_USER, kn.as_ptr(), 0, KEY_READ, &mut key) != 0 {
            return None;
        }
        let dword = |name: &str| -> Option<u32> {
            let n = w(name);
            let (mut ty, mut len) = (0u32, 4u32);
            let mut buf = [0u8; 4];
            if RegQueryValueExW(
                key,
                n.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                buf.as_mut_ptr(),
                &mut len,
            ) == 0
                && len == 4
            {
                Some(u32::from_le_bytes(buf))
            } else {
                None
            }
        };
        let string = |name: &str| -> Option<String> {
            let n = w(name);
            let (mut ty, mut len) = (0u32, 0u32);
            if RegQueryValueExW(
                key,
                n.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                std::ptr::null_mut(),
                &mut len,
            ) != 0
                || len < 2
            {
                return None;
            }
            let mut buf = vec![0u16; (len / 2) as usize + 1];
            if RegQueryValueExW(
                key,
                n.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                buf.as_mut_ptr() as *mut u8,
                &mut len,
            ) != 0
            {
                return None;
            }
            Some(
                String::from_utf16_lossy(&buf)
                    .trim_end_matches('\0')
                    .to_string(),
            )
        };
        let enable = dword("ProxyEnable").unwrap_or(0);
        let server = string("ProxyServer").unwrap_or_default();
        let bypass = string("ProxyOverride").unwrap_or_default();
        let pac = string("AutoConfigURL").filter(|s| !s.trim().is_empty());
        // "Automatically detect settings" lives in the binary
        // connection blob under the Connections subkey.
        let mut auto = false;
        let mut sub: HKEY = std::ptr::null_mut();
        let sn = w("Connections");
        if RegOpenKeyExW(key, sn.as_ptr(), 0, KEY_READ, &mut sub) == 0 {
            let vn = w("DefaultConnectionSettings");
            let (mut ty, mut len) = (0u32, 0u32);
            if RegQueryValueExW(
                sub,
                vn.as_ptr(),
                std::ptr::null_mut(),
                &mut ty,
                std::ptr::null_mut(),
                &mut len,
            ) == 0
                && len >= 12
            {
                let mut blob = vec![0u8; len as usize];
                if RegQueryValueExW(
                    sub,
                    vn.as_ptr(),
                    std::ptr::null_mut(),
                    &mut ty,
                    blob.as_mut_ptr(),
                    &mut len,
                ) == 0
                {
                    auto = blob_auto_detect(&blob[..len as usize]);
                }
            }
            RegCloseKey(sub);
        }
        RegCloseKey(key);
        Some((enable, server, bypass, pac, auto))
    }
}

#[cfg(test)]
mod tests {
    /// The server the browser reached leads the resolved list; IP
    /// hosts, loopback answers and unknown hosts are left alone.
    #[test]
    fn browser_server_address_goes_first() {
        use std::net::{IpAddr, SocketAddr};
        let edge: IpAddr = "203.0.113.7".parse().unwrap();
        prefer_ip("Pref.Example.test", edge);
        assert_eq!(preferred_ip("pref.example.test"), Some(edge));
        prefer_ip("10.0.0.1", edge);
        assert_eq!(preferred_ip("10.0.0.1"), None, "IP hosts are literal");
        prefer_ip("loop.example.test", "127.0.0.1".parse().unwrap());
        assert_eq!(preferred_ip("loop.example.test"), None);
        let a: SocketAddr = "198.51.100.1:443".parse().unwrap();
        let b: SocketAddr = "203.0.113.7:443".parse().unwrap();
        let mut v = vec![a, b];
        put_first(&mut v, edge);
        assert_eq!(v, vec![b, a], "moved, not duplicated");
        let mut none: Vec<SocketAddr> = vec![];
        put_first(&mut none, edge);
        assert!(none.is_empty());
    }

    /// Every agent shares one TLS config: Mozilla's roots plus whatever
    /// the OS store holds (read-only here; the count is the machine's).
    #[test]
    fn tls_config_has_bundled_and_os_roots() {
        let a = super::tls_config();
        let b = super::tls_config();
        assert!(std::sync::Arc::ptr_eq(&a, &b), "built once");
        assert!(webpki_roots::TLS_SERVER_ROOTS.len() > 100);
        #[cfg(windows)]
        assert!(
            super::OS_ROOTS.load(std::sync::atomic::Ordering::Relaxed) > 0,
            "Windows always has root certificates"
        );
    }
    use super::*;

    #[test]
    fn resolve_v4_first_orders_families() {
        let v = resolve_v4_first("localhost:80").unwrap();
        assert!(!v.is_empty());
        // Every IPv4 address precedes every IPv6 one.
        let first_v6 = v.iter().position(|a| a.is_ipv6()).unwrap_or(v.len());
        assert!(v[first_v6..].iter().all(|a| a.is_ipv6()));
        assert!(
            v.iter().any(|a| a.is_ipv4()),
            "localhost always has 127.0.0.1"
        );
        assert!(v[0].is_ipv4());
    }
    use crate::model::{Endpoint, ProxyCfg, ProxyMode, SocksCfg};

    fn ep(host: &str, port: u16) -> Endpoint {
        Endpoint {
            host: host.into(),
            port,
            user: String::new(),
            pass: String::new(),
        }
    }

    #[test]
    fn pct_decode_multibyte_does_not_panic() {
        // WDM-014: '%' followed by a multi-byte char used to panic on
        // the &str byte-offset slice. Now byte-decoded: the % stays
        // literal, the UTF-8 bytes pass through.
        assert_eq!(pct_decode("%C3%A9"), "é");
        assert_eq!(pct_decode("%20x"), " x");
        let out = pct_decode("%é");
        assert!(out.contains('é'));
        assert_eq!(pct_decode("100%zz%2f"), "100%zz/");
    }

    #[test]
    fn localhost_trailing_dot_is_local() {
        // WDM-013: "localhost." resolves to loopback on Windows but
        // used to classify as public (the dot defeated the check).
        assert!(is_local_host("localhost."));
        assert!(is_local_host("LOCALHOST."));
        assert!(!is_local_host("example.com."));
    }

    fn ep_auth(host: &str, port: u16, u: &str, p: &str) -> Endpoint {
        Endpoint {
            host: host.into(),
            port,
            user: u.into(),
            pass: p.into(),
        }
    }

    fn manual() -> ProxyCfg {
        ProxyCfg {
            mode: ProxyMode::Manual,
            ..ProxyCfg::default()
        }
    }

    const H: &str = "http://site.test/f";
    const HS: &str = "https://site.test/f";

    #[test]
    fn parse_endpoint_forms() {
        let (s, e) = parse_endpoint("proxy.local:3128", 80).unwrap();
        assert!(s.is_none());
        assert_eq!((e.host.as_str(), e.port), ("proxy.local", 3128));
        let (s, e) = parse_endpoint("http://proxy.local", 80).unwrap();
        assert_eq!(s.as_deref(), Some("http"));
        assert_eq!((e.host.as_str(), e.port), ("proxy.local", 80));
        let (s, e) = parse_endpoint("socks5://u:p@socks.local:1080", 80).unwrap();
        assert_eq!(s.as_deref(), Some("socks5"));
        assert_eq!(
            (e.host.as_str(), e.port, e.user.as_str(), e.pass.as_str()),
            ("socks.local", 1080, "u", "p")
        );
        // userinfo percent-escapes are decoded at this boundary
        let (_, e) = parse_endpoint("http://u%40x:p%3Ay@h:1", 80).unwrap();
        assert_eq!((e.user.as_str(), e.pass.as_str()), ("u@x", "p:y"));
        // bare IPv6 + bracketed with port
        let (_, e) = parse_endpoint("::1", 80).unwrap();
        assert_eq!((e.host.as_str(), e.port), ("::1", 80));
        let (_, e) = parse_endpoint("[::1]:3128", 80).unwrap();
        assert_eq!((e.host.as_str(), e.port), ("::1", 3128));
        assert!(parse_endpoint("", 80).is_none());
        assert!(parse_endpoint("http://", 80).is_none());
        // garbage port falls back to the default
        let (_, e) = parse_endpoint("h:notaport", 9).unwrap();
        assert_eq!((e.host.as_str(), e.port), ("h:notaport", 9));
    }

    #[test]
    fn parse_registry_both_forms() {
        // single endpoint for everything
        let s = SystemProxy::parse_registry(1, "px.corp:8080", "", None);
        assert_eq!(s.http.as_ref().unwrap().host, "px.corp");
        assert_eq!(s.https.as_ref().unwrap().port, 8080);
        assert!(s.socks.is_none());
        // per-protocol form incl. socks + bypass + <local>
        let s = SystemProxy::parse_registry(
            1,
            "http=h1:1;https=h2:2;socks=s3:3;ftp=ignored:9",
            "example.com;*.intra;<local>",
            None,
        );
        assert_eq!(s.http.as_ref().unwrap().host, "h1");
        assert_eq!(s.https.as_ref().unwrap().port, 2);
        let sk = s.socks.as_ref().unwrap();
        assert_eq!((sk.ep.host.as_str(), sk.ep.port, sk.version), ("s3", 3, 5));
        assert_eq!(s.bypass, vec!["example.com", "*.intra", "<local>"]);
        // disabled → endpoints ignored but bypass kept
        let s = SystemProxy::parse_registry(0, "px:1", "x.com", Some(" http://wpad/p.pac "));
        assert!(s.http.is_none() && s.https.is_none() && s.socks.is_none());
        assert_eq!(s.pac_url.as_deref(), Some("http://wpad/p.pac"));
        assert!(SystemProxy::parse_registry(0, "", "", Some("  "))
            .pac_url
            .is_none());
        assert_eq!(s.bypass, vec!["x.com"]);
        // scheme-tagged socks entry keeps its version
        let s = SystemProxy::parse_registry(1, "socks=socks4://s4:1080", "", None);
        assert_eq!(s.socks.as_ref().unwrap().version, 4);
    }

    #[test]
    fn bypass_matching() {
        let pats = vec![
            "example.com".to_string(),
            "*.intra".to_string(),
            "cdn*".to_string(),
        ];
        assert!(bypass_hit(&pats, "example.com"));
        assert!(bypass_hit(&pats, "www.example.com"));
        assert!(bypass_hit(&pats, "a.intra"));
        assert!(bypass_hit(&pats, "cdn01.x.org"));
        assert!(!bypass_hit(&pats, "other.org"));
        // <local>
        let local = vec!["<local>".to_string()];
        assert!(bypass_hit(&local, "printer"));
        assert!(bypass_hit(&local, "localhost"));
        assert!(bypass_hit(&local, "127.0.0.1"));
        assert!(bypass_hit(&local, "10.1.2.3"));
        assert!(bypass_hit(&local, "172.16.5.5"));
        assert!(bypass_hit(&local, "192.168.1.1"));
        assert!(bypass_hit(&local, "[::1]"));
        assert!(!bypass_hit(&local, "example.com"));
        assert!(!bypass_hit(&local, "8.8.8.8"));
        assert!(!bypass_hit(&local, "172.32.0.1"));
    }

    #[test]
    fn proxy_for_manual_matrix() {
        let mut c = manual();
        // no endpoints configured → direct
        assert!(proxy_for(&c, H, &SystemProxy::default()).is_none());
        c.main = ep("main", 8000);
        // main applies to both protocols by default
        assert_eq!(
            proxy_for(&c, H, &SystemProxy::default()).unwrap().ep.host,
            "main"
        );
        assert_eq!(
            proxy_for(&c, HS, &SystemProxy::default()).unwrap().ep.host,
            "main"
        );
        // protocol checkbox off → that scheme falls to socks/direct
        c.use_for_https = false;
        assert!(proxy_for(&c, HS, &SystemProxy::default()).is_none());
        // socks fallback
        c.socks = Some(SocksCfg {
            ep: ep("sk", 1080),
            version: 5,
        });
        let s = proxy_for(&c, HS, &SystemProxy::default()).unwrap();
        assert_eq!((s.proto, s.ep.host.as_str()), (ProxyProto::Socks5, "sk"));
        // adv override beats main
        c.adv_https = Some(ep("adv", 9000));
        let s = proxy_for(&c, HS, &SystemProxy::default()).unwrap();
        assert_eq!((s.proto, s.ep.host.as_str()), (ProxyProto::Http, "adv"));
        // bypass wins over everything
        c.bypass = vec!["site.test".into()];
        assert!(proxy_for(&c, H, &SystemProxy::default()).is_none());
        assert!(proxy_for(&c, HS, &SystemProxy::default()).is_none());
        c.bypass = vec!["*.test".into()];
        assert!(proxy_for(&c, H, &SystemProxy::default()).is_none());
        // socks4 version honored
        c.bypass.clear();
        c.use_for_http = false;
        c.adv_http = None;
        c.socks = Some(SocksCfg {
            ep: ep("sk4", 1080),
            version: 4,
        });
        assert_eq!(
            proxy_for(&c, H, &SystemProxy::default()).unwrap().proto,
            ProxyProto::Socks4
        );
    }

    #[test]
    fn proxy_for_system_matrix() {
        let mut c = ProxyCfg::default(); // mode System
        let mut sys = SystemProxy::default();
        // nothing configured anywhere → direct
        assert!(proxy_for(&c, H, &sys).is_none());
        sys.http = Some(ep("sysh", 8080));
        sys.https = Some(ep("syss", 8443));
        assert_eq!(proxy_for(&c, H, &sys).unwrap().ep.host, "sysh");
        assert_eq!(proxy_for(&c, HS, &sys).unwrap().ep.host, "syss");
        // socks entry covers a scheme with no own endpoint
        sys.https = None;
        sys.socks = Some(SocksCfg {
            ep: ep("sk", 1080),
            version: 5,
        });
        assert_eq!(proxy_for(&c, HS, &sys).unwrap().proto, ProxyProto::Socks5);
        // system bypass (registry ProxyOverride / NO_PROXY) wins
        sys.bypass = vec!["site.test".into()];
        assert!(proxy_for(&c, H, &sys).is_none());
        // None mode is always direct
        c.mode = ProxyMode::None;
        sys.bypass.clear();
        assert!(proxy_for(&c, H, &sys).is_none());
    }

    #[test]
    fn proxy_url_building() {
        let spec = ProxySpec {
            proto: ProxyProto::Http,
            ep: ep_auth("p.local", 8080, "u@x", "p:a@ss"),
        };
        // raw creds — ureq does not percent-decode; @/colon pass through
        assert_eq!(
            spec.proxy_url().as_deref(),
            Some("http://u@x:p:a@ss@p.local:8080")
        );
        assert!(spec.to_ureq().is_some());
        let spec = ProxySpec {
            proto: ProxyProto::Socks5,
            ep: ep("s.local", 1080),
        };
        assert!(spec.to_ureq().is_some());
        // unrepresentable creds/host → None (direct), never a bad URL
        let bad = ProxySpec {
            proto: ProxyProto::Http,
            ep: ep_auth("h", 1, "u:x", "p"),
        };
        assert!(bad.to_ureq().is_none());
        let bad2 = ProxySpec {
            proto: ProxyProto::Http,
            ep: ep_auth("h", 1, "u", "p\r\nq"),
        };
        assert!(bad2.to_ureq().is_none());
        // empty endpoint → None
        let empty = ProxySpec {
            proto: ProxyProto::Http,
            ep: Endpoint::default(),
        };
        assert!(empty.to_ureq().is_none());
    }

    #[test]
    fn socks4_dns_choice_changes_the_wire_destination() {
        use std::io::{BufRead, BufReader, Read, Write};
        for remote in [true, false] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let (mut socket, _) = listener.accept().unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut r = BufReader::new(socket.try_clone().unwrap());
                let mut frame = [0; 8];
                r.read_exact(&mut frame).unwrap();
                assert_eq!(&frame[..4], &[4, 1, 0, 80]);
                let mut user = Vec::new();
                r.read_until(0, &mut user).unwrap();
                if remote {
                    assert_eq!(&frame[4..], &[0, 0, 0, 1]);
                    let mut name = Vec::new();
                    r.read_until(0, &mut name).unwrap();
                    assert_eq!(name, b"media.invalid\0");
                } else {
                    assert_eq!(&frame[4..], &[127, 0, 0, 1]);
                }
                socket.write_all(&[0, 90, 0, 0, 0, 0, 0, 0]).unwrap();
                let mut request = String::new();
                loop {
                    let mut line = String::new();
                    assert!(r.read_line(&mut line).unwrap() > 0);
                    if line == "\r\n" {
                        break;
                    }
                    request.push_str(&line);
                }
                assert!(request.starts_with("GET /test HTTP/1.1"));
                assert!(request.to_lowercase().contains(if remote {
                    "host: media.invalid"
                } else {
                    "host: localhost"
                }));
                socket
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\nConnection: close\r\n\r\nok",
                    )
                    .unwrap();
            });
            let cfg = ProxyCfg {
                mode: ProxyMode::Manual,
                socks4_proxy_dns: remote,
                socks: Some(SocksCfg {
                    version: 4,
                    ep: ep("127.0.0.1", port),
                }),
                ..Default::default()
            };
            let live = Arc::new(RwLock::new(ProxySnapshot {
                cfg,
                ..Default::default()
            }));
            let url = if remote {
                "http://media.invalid/test"
            } else {
                "http://localhost/test"
            };
            let http = agent(
                &live,
                url,
                ureq::AgentBuilder::new().timeout(Duration::from_secs(6)),
            );
            let response = http.get(url).call().unwrap().into_string().unwrap();
            server.join().unwrap();
            assert_eq!(response, "ok");
        }
    }

    #[test]
    fn socks4_url_builds() {
        // proves the ureq socks-proxy feature is linked — Proxy::new
        // rejects socks schemes when the feature is off.
        let s = ProxySpec {
            proto: ProxyProto::Socks4,
            ep: ep("s4", 1080),
        };
        assert!(s.to_ureq().is_some());
    }

    fn pac_file(tag: &str, body: &str) -> (std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("wdm_netpac_{}_{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("proxy.pac");
        std::fs::write(&f, body).unwrap();
        let url = format!(
            "file:///{}",
            f.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        (dir, url)
    }

    /// Script mode follows the script's first usable choice (with the
    /// manual block's login); no usable script means direct there, and
    /// the system's fixed proxy in System mode.
    #[test]
    fn script_choices_and_fallbacks() {
        let (dir, url) = pac_file(
            "modes",
            "function FindProxyForURL(u, h) {
               if (h == 'direct.example') return 'DIRECT';
               if (h == 's.example') return 'HTTPS tls:1; SOCKS5 sk:1081';
               return 'PROXY p.example:3128; DIRECT';
             }",
        );
        let pac = Pac::new(false, Some(url), false);
        let mut cfg = ProxyCfg {
            mode: ProxyMode::Script,
            ..ProxyCfg::default()
        };
        cfg.main.user = "u".into();
        cfg.main.pass = "pw".into();
        let none = SystemProxy::default();
        let s = resolve_with(&cfg, "http://a.example/x", &none, Some(&pac)).unwrap();
        assert_eq!(
            (
                s.proto,
                s.ep.host.as_str(),
                s.ep.port,
                s.ep.user.as_str(),
                s.ep.pass.as_str()
            ),
            (ProxyProto::Http, "p.example", 3128, "u", "pw")
        );
        assert!(resolve_with(&cfg, "https://direct.example/", &none, Some(&pac)).is_none());
        let s = resolve_with(&cfg, "https://s.example/f", &none, Some(&pac)).unwrap();
        assert_eq!(
            (s.proto, s.ep.host.as_str(), s.ep.port),
            (ProxyProto::Socks5, "sk", 1081)
        );
        // None mode ignores any script.
        cfg.mode = ProxyMode::None;
        assert!(resolve_with(&cfg, "http://a.example/x", &none, Some(&pac)).is_none());

        let missing = Pac::new(
            false,
            Some(format!("file:///{}/nope.pac", dir.display())),
            false,
        );
        let sys = SystemProxy {
            http: Some(ep("sysproxy", 8080)),
            ..SystemProxy::default()
        };
        cfg.mode = ProxyMode::Script;
        assert!(resolve_with(&cfg, "http://a.example/", &sys, Some(&missing)).is_none());
        cfg.mode = ProxyMode::System;
        let s = resolve_with(&cfg, "http://a.example/", &sys, Some(&missing)).unwrap();
        assert_eq!(s.ep.host, "sysproxy");
        // ...and the system proxy borrows the stored proxy login.
        assert_eq!(s.ep.user, "u");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A login meant for another proxy host is never sent elsewhere.
    #[test]
    fn borrowed_login_only_for_its_host() {
        let mut login = ep("", 0);
        login.user = "u".into();
        login.pass = "p".into();
        assert_eq!(with_login(ep("any", 1), &login).user, "u");
        login.host = "Proxy.Corp".into();
        assert_eq!(with_login(ep("proxy.corp", 1), &login).user, "u");
        assert!(with_login(ep("other", 1), &login).user.is_empty());
        let mut own = ep("own", 1);
        own.user = "mine".into();
        assert_eq!(with_login(own, &login).user, "mine");
    }

    #[test]
    fn auto_detect_flag_in_connection_blob() {
        let mut blob = vec![0x46, 0, 0, 0, 7, 0, 0, 0, 0x09, 0, 0, 0];
        assert!(blob_auto_detect(&blob));
        blob[8] = 0x03;
        assert!(!blob_auto_detect(&blob));
        assert!(!blob_auto_detect(&blob[..8]));
    }

    /// Which way an ftp:// download goes, per D140 / D369.
    #[test]
    fn ftp_routes_follow_the_proxy_page() {
        use crate::ftp::FtpRoute;
        let route = |cfg: &ProxyCfg, url: &str| ftp_opts(&shared_proxy(cfg), url);
        let mut cfg = ProxyCfg {
            mode: ProxyMode::Manual,
            main: ep("gw", 3128),
            ..ProxyCfg::default()
        };
        let u = "ftp://files.example/pub/x.bin";
        assert_eq!(route(&cfg, u).route, FtpRoute::Direct, "ftp box off");
        assert!(route(&cfg, u).passive);
        cfg.use_for_ftp = true;
        assert_eq!(route(&cfg, u).route, FtpRoute::Gateway(ep("gw", 3128)));
        cfg.adv_ftp = Some(ep("ftpproxy", 21));
        assert_eq!(
            route(&cfg, u).route,
            FtpRoute::Proxy(ep("ftpproxy", 21)),
            "FTP proxy wins"
        );
        cfg.bypass = vec!["*.example".into()];
        assert_eq!(route(&cfg, u).route, FtpRoute::Direct, "bypass");
        cfg.bypass.clear();
        cfg.adv_ftp = None;
        cfg.use_for_ftp = false;
        cfg.socks = Some(SocksCfg {
            ep: ep("sk", 1080),
            version: 5,
        });
        assert!(matches!(route(&cfg, u).route, FtpRoute::Socks(_)));
        cfg.ftp_pasv = false;
        assert!(!route(&cfg, u).passive);
        cfg.mode = ProxyMode::None;
        assert_eq!(route(&cfg, u).route, FtpRoute::Direct);
        // registry ftp= entry → the system's gateway
        let s = SystemProxy::parse_registry(1, "http=h:1;ftp=fp:2121", "", None);
        assert_eq!(
            s.ftp.as_ref().map(|e| (e.host.as_str(), e.port)),
            Some(("fp", 2121))
        );
    }

    /// A snapshot builds the script its mode calls for.
    #[test]
    fn snapshot_carries_the_script_for_its_mode() {
        let cfg = ProxyCfg {
            mode: ProxyMode::Script,
            pac_url: "file:///nowhere.pac".into(),
            ..ProxyCfg::default()
        };
        assert!(ProxySnapshot::new(&cfg).pac.is_some());
        let cfg = ProxyCfg {
            mode: ProxyMode::Manual,
            ..ProxyCfg::default()
        };
        assert!(ProxySnapshot::new(&cfg).pac.is_none());
    }
}
