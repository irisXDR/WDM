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

//! Proxy auto-config (PAC): "Use automatic configuration script" (an
//! address, or nothing = find the script on the network) and the system's
//! script / "Automatically detect settings".
//!
//! WDM runs the script in
//! its own embedded QuickJS engine (the one that solves YouTube's player
//! challenges) with its own PAC helper functions (`pac_utils.js`), so every
//! OS behaves the same. Discovery (WPAD) asks Windows first, then tries
//! `http://wpad.<domain>/wpad.dat` for the DNS domain and each parent
//! domain, like WinHTTP.
//!
//! Answers are cached per request target; the script is re-fetched every 30
//! minutes, and a failed fetch retries after one. When no script can be
//! used the caller falls back (system settings -> their fixed proxy, the
//! option -> direct), as browsers do.

use std::collections::HashMap;
use std::io::Read;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const UTILS: &str = include_str!("pac_utils.js");
const SCRIPT_TTL: Duration = Duration::from_secs(30 * 60);
const ANSWER_TTL: Duration = Duration::from_secs(5 * 60);
const RETRY_AFTER: Duration = Duration::from_secs(60);
const MAX_SCRIPT: u64 = 4 * 1024 * 1024;

/// One choice from a `FindProxyForURL` answer.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PacEntry {
    Direct,
    /// `PROXY host:port` / `HTTP host:port`: an HTTP forward proxy.
    Http(String, u16),
    /// `SOCKS`/`SOCKS4` (version 4) or `SOCKS5 host:port`.
    Socks(String, u16, u8),
}

/// Parse an answer like `"PROXY a:8080; SOCKS5 b:1080; DIRECT"`.
/// Entries WDM can't speak (`HTTPS`, `QUIC`, garbage) are skipped.
pub fn parse_answer(s: &str) -> Vec<PacEntry> {
    s.split(';')
        .filter_map(|part| {
            let mut it = part.split_whitespace();
            let kind = it.next()?.to_ascii_uppercase();
            if kind == "DIRECT" {
                return Some(PacEntry::Direct);
            }
            let (host, port) = split_host_port(it.next()?)?;
            match kind.as_str() {
                "PROXY" | "HTTP" => Some(PacEntry::Http(host, port.unwrap_or(80))),
                "SOCKS" | "SOCKS4" => Some(PacEntry::Socks(host, port.unwrap_or(1080), 4)),
                "SOCKS5" => Some(PacEntry::Socks(host, port.unwrap_or(1080), 5)),
                _ => None,
            }
        })
        .collect()
}

/// `host:port`, `[v6]:port` or a bare host.
fn split_host_port(s: &str) -> Option<(String, Option<u16>)> {
    if let Some(rest) = s.strip_prefix('[') {
        let (h, tail) = rest.split_once(']')?;
        let port = tail.strip_prefix(':').and_then(|p| p.parse().ok());
        return Some((h.to_string(), port));
    }
    match s.rsplit_once(':') {
        Some((h, p)) if !h.is_empty() && !h.contains(':') => Some((h.to_string(), p.parse().ok())),
        _ if !s.is_empty() => Some((s.to_string(), None)),
        _ => None,
    }
}

/// The URL and host handed to the script. Like browsers, an https request
/// only shows its origin (path and query stay private).
fn script_args(url: &str) -> Option<(String, String)> {
    let u = url::Url::parse(url).ok()?;
    let host = u
        .host_str()?
        .trim_matches(|c| c == '[' || c == ']')
        .to_string();
    let shown = if u.scheme().eq_ignore_ascii_case("https") {
        match u.port() {
            Some(p) => format!("https://{}:{}/", u.host_str()?, p),
            None => format!("https://{}/", u.host_str()?),
        }
    } else {
        let mut v = u.clone();
        v.set_fragment(None);
        let _ = v.set_username("");
        let _ = v.set_password(None);
        v.to_string()
    };
    Some((shown, host))
}

/// Run `script`'s `FindProxyForURL(url, host)` (or IE's
/// `FindProxyForURLEx`) in a fresh, bounded JavaScript context.
pub fn evaluate(script: &str, url: &str, host: &str) -> Result<String, String> {
    use rquickjs::{CatchResultExt, Context, Function, Runtime};
    let rt = Runtime::new().map_err(|e| e.to_string())?;
    rt.set_memory_limit(64 * 1024 * 1024);
    rt.set_max_stack_size(512 * 1024);
    let deadline = Instant::now() + Duration::from_secs(5);
    rt.set_interrupt_handler(Some(Box::new(move || Instant::now() > deadline)));
    let ctx = Context::full(&rt).map_err(|e| e.to_string())?;
    // PAC files are sloppy-mode scripts (they rely on implicit globals).
    let sloppy = || {
        let mut o = rquickjs::context::EvalOptions::default();
        o.global = true;
        o.strict = false;
        o
    };
    ctx.with(|ctx| -> Result<String, String> {
        let g = ctx.globals();
        let js = |e: rquickjs::Error| e.to_string();
        g.set(
            "__wdmDnsResolve",
            Function::new(ctx.clone(), |h: String| dns_resolve(&h)).map_err(js)?,
        )
        .map_err(js)?;
        g.set(
            "__wdmDnsResolveEx",
            Function::new(ctx.clone(), |h: String| dns_resolve_ex(&h)).map_err(js)?,
        )
        .map_err(js)?;
        g.set(
            "__wdmMyIp",
            Function::new(ctx.clone(), || my_ip(false)).map_err(js)?,
        )
        .map_err(js)?;
        g.set(
            "__wdmMyIpEx",
            Function::new(ctx.clone(), || my_ip(true)).map_err(js)?,
        )
        .map_err(js)?;
        ctx.eval_with_options::<(), _>(UTILS, sloppy())
            .catch(&ctx)
            .map_err(|e| format!("PAC helpers: {e}"))?;
        ctx.eval_with_options::<(), _>(script, sloppy())
            .catch(&ctx)
            .map_err(|e| format!("proxy script: {e}"))?;
        let f: Function = g.get("__wdmFind").map_err(|e| e.to_string())?;
        f.call::<_, String>((url.to_string(), host.to_string()))
            .catch(&ctx)
            .map_err(|e| format!("FindProxyForURL: {e}"))
    })
}

/// First IPv4 address of `host` ("" when it doesn't resolve).
fn dns_resolve(host: &str) -> String {
    use std::net::ToSocketAddrs;
    if let Ok(ip) = host.parse::<std::net::Ipv4Addr>() {
        return ip.to_string();
    }
    (host, 0)
        .to_socket_addrs()
        .ok()
        .and_then(|mut a| a.find(|a| a.is_ipv4()))
        .map(|a| a.ip().to_string())
        .unwrap_or_default()
}

/// Every address of `host`, `;`-separated (IE's dnsResolveEx).
fn dns_resolve_ex(host: &str) -> String {
    use std::net::ToSocketAddrs;
    let mut v: Vec<String> = vec![];
    if let Ok(a) = (host, 0).to_socket_addrs() {
        for a in a {
            let s = a.ip().to_string();
            if !v.contains(&s) {
                v.push(s);
            }
        }
    }
    v.join(";")
}

/// The address this machine uses to reach the outside: a connected UDP
/// socket picks the outbound interface without sending anything.
fn my_ip(with_v6: bool) -> String {
    let probe = |bind: &str, to: &str| -> Option<String> {
        let s = std::net::UdpSocket::bind(bind).ok()?;
        s.connect(to).ok()?;
        let ip = s.local_addr().ok()?.ip();
        (!ip.is_unspecified()).then(|| ip.to_string())
    };
    let v4 = probe("0.0.0.0:0", "198.51.100.1:53");
    if !with_v6 {
        return v4.unwrap_or_default();
    }
    let v6 = probe("[::]:0", "[2001:db8::1]:53");
    [v4, v6].into_iter().flatten().collect::<Vec<_>>().join(";")
}

/// GET a script: `http(s)://` straight to the server (scripts are never
/// fetched through a proxy) or a local `file://` path.
pub fn fetch_script(url: &str) -> Result<String, String> {
    let lower = url.to_ascii_lowercase();
    if let Some(rest) = lower.strip_prefix("file:").map(|_| &url[5..]) {
        let p = rest.trim_start_matches('/');
        // file:///C:/x and file://C:/x -> C:/x; file:///etc/x -> /etc/x
        let path = if p.len() > 1 && p.as_bytes()[1] == b':' {
            p.to_string()
        } else {
            format!("/{p}")
        };
        let path = crate::util::percent_decode(&path).unwrap_or(path);
        let mut s = String::new();
        std::fs::File::open(&path)
            .map_err(|e| format!("{path}: {e}"))?
            .take(MAX_SCRIPT)
            .read_to_string(&mut s)
            .map_err(|e| e.to_string())?;
        return Ok(s);
    }
    let agent = ureq::AgentBuilder::new()
        .tls_config(crate::net::tls_config())
        .timeout_connect(Duration::from_secs(10))
        .timeout(Duration::from_secs(30))
        .redirects(5)
        .resolver(crate::net::resolve_v4_first)
        .build();
    let r = agent.get(url).call().map_err(|e| e.to_string())?;
    let mut s = String::new();
    r.into_reader()
        .take(MAX_SCRIPT)
        .read_to_string(&mut s)
        .map_err(|e| e.to_string())?;
    Ok(s)
}

/// The domains WPAD tries for a machine in `domain`: itself and every
/// parent down to two labels (`a.b.corp.com` → a.b.corp.com,
/// b.corp.com, corp.com).
pub fn wpad_domains(domain: &str) -> Vec<String> {
    let labels: Vec<&str> = domain
        .trim()
        .trim_matches('.')
        .split('.')
        .filter(|l| !l.is_empty())
        .collect();
    (0..labels.len())
        .filter(|i| labels.len() - i >= 2)
        .map(|i| labels[i..].join(".").to_ascii_lowercase())
        .collect()
}

/// The DNS domain in a resolv.conf: `domain x`, else the first
/// `search` entry.
pub fn resolv_domain(conf: &str) -> Option<String> {
    let mut search = None;
    for line in conf.lines() {
        let mut it = line.split_whitespace();
        match it.next() {
            Some("domain") => {
                if let Some(d) = it.next() {
                    return Some(d.trim_matches('.').to_string());
                }
            }
            Some("search") if search.is_none() => {
                search = it.next().map(|d| d.trim_matches('.').to_string())
            }
            _ => {}
        }
    }
    search.filter(|d| !d.is_empty())
}

/// Find this network's script: Windows' own detection (DHCP, DNS),
/// then `wpad.<domain>` for the machine's domain and its parents.
pub fn detect_url() -> Option<String> {
    use std::net::ToSocketAddrs;
    if let Some(u) = crate::platform::sys::detect_auto_proxy_url() {
        return Some(u);
    }
    let domain = crate::platform::sys::dns_domain()?;
    wpad_domains(&domain).into_iter().find_map(|d| {
        let host = format!("wpad.{d}");
        let found = (host.as_str(), 80)
            .to_socket_addrs()
            .map(|mut a| a.next().is_some())
            .unwrap_or(false);
        found.then(|| format!("http://{host}/wpad.dat"))
    })
}

/// A configured script source with its fetched text and answer cache.
pub struct Pac {
    /// Look for the network's script (WPAD) before `url`.
    detect: bool,
    url: Option<String>,
    st: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// WPAD outcome — None: not run yet; Some(None): nothing found.
    detected: Option<Option<String>>,
    detecting: bool,
    /// (source URL, text, when fetched).
    script: Option<(String, Arc<String>, Instant)>,
    /// (source URL, when it failed) — not retried for a minute.
    failed: Option<(String, Instant)>,
    answers: HashMap<String, (Instant, Vec<PacEntry>)>,
    last_error: Option<String>,
}

impl Pac {
    /// `background`: detection starts on its own thread now and lookups
    /// don't wait for it (system settings — most networks have no
    /// script, and the first download mustn't stall); otherwise the
    /// first lookup detects (the user chose the option).
    pub fn new(detect: bool, url: Option<String>, background: bool) -> Arc<Pac> {
        let url = url.map(|u| u.trim().to_string()).filter(|u| !u.is_empty());
        let p = Arc::new(Pac {
            detect,
            url,
            st: Mutex::new(State::default()),
        });
        if detect && background {
            p.st.lock().unwrap().detecting = true;
            let weak = Arc::downgrade(&p);
            std::thread::spawn(move || {
                let found = detect_url();
                if let Some(p) = weak.upgrade() {
                    let mut st = p.st.lock().unwrap();
                    st.detected = Some(found);
                    st.detecting = false;
                }
            });
        }
        p
    }

    /// The script's choices for `url`; None when no script can be used
    /// (none found, unreachable, broken) — the caller falls back.
    pub fn entries(&self, url: &str) -> Option<Vec<PacEntry>> {
        let (shown, host) = script_args(url)?;
        {
            let st = self.st.lock().unwrap();
            if let Some((t, e)) = st.answers.get(&shown) {
                if t.elapsed() < ANSWER_TTL {
                    return Some(e.clone());
                }
            }
        }
        let script = self.script()?;
        match evaluate(&script, &shown, &host) {
            Ok(a) => {
                let e = parse_answer(&a);
                let mut st = self.st.lock().unwrap();
                if st.answers.len() > 512 {
                    st.answers.clear();
                }
                st.answers.insert(shown, (Instant::now(), e.clone()));
                Some(e)
            }
            Err(e) => {
                self.st.lock().unwrap().last_error = Some(e);
                None
            }
        }
    }

    /// Why the last lookup couldn't use a script, if it couldn't.
    pub fn last_error(&self) -> Option<String> {
        self.st.lock().unwrap().last_error.clone()
    }

    fn source_url(&self) -> Option<String> {
        if self.detect {
            let pending = {
                let st = self.st.lock().unwrap();
                match &st.detected {
                    Some(Some(u)) => return Some(u.clone()),
                    Some(None) => false,
                    None => !st.detecting,
                }
            };
            if pending {
                let found = detect_url();
                let mut st = self.st.lock().unwrap();
                st.detected = Some(found.clone());
                if found.is_none() && self.url.is_none() {
                    st.last_error = Some(
                        "WDM cannot detect the URL of the Proxy Auto-Configuration file for this network"
                            .into(),
                    );
                }
                if let Some(u) = found {
                    return Some(u);
                }
            }
        }
        self.url.clone()
    }

    fn script(&self) -> Option<Arc<String>> {
        let src = self.source_url()?;
        {
            let st = self.st.lock().unwrap();
            if let Some((u, s, t)) = &st.script {
                if *u == src && t.elapsed() < SCRIPT_TTL {
                    return Some(s.clone());
                }
            }
            if let Some((u, t)) = &st.failed {
                if *u == src && t.elapsed() < RETRY_AFTER {
                    // Keep using a stale copy while the server is down.
                    return st
                        .script
                        .as_ref()
                        .filter(|s| s.0 == src)
                        .map(|s| s.1.clone());
                }
            }
        }
        match fetch_script(&src) {
            Ok(text) => {
                let text = Arc::new(text);
                let mut st = self.st.lock().unwrap();
                st.script = Some((src, text.clone(), Instant::now()));
                st.failed = None;
                st.answers.clear();
                Some(text)
            }
            Err(e) => {
                let mut st = self.st.lock().unwrap();
                st.last_error = Some(format!("Downloading of proxy script failed: {e}"));
                st.failed = Some((src.clone(), Instant::now()));
                st.script
                    .as_ref()
                    .filter(|s| s.0 == src)
                    .map(|s| s.1.clone())
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn answers_parse_in_order_and_skip_unknown() {
        assert_eq!(
            parse_answer("PROXY proxy.corp:8080; SOCKS5 s:1081;HTTPS t:443; SOCKS old; DIRECT"),
            vec![
                PacEntry::Http("proxy.corp".into(), 8080),
                PacEntry::Socks("s".into(), 1081, 5),
                PacEntry::Socks("old".into(), 1080, 4),
                PacEntry::Direct,
            ]
        );
        assert_eq!(
            parse_answer("PROXY [2001:db8::5]:3128"),
            vec![PacEntry::Http("2001:db8::5".into(), 3128)]
        );
        assert_eq!(parse_answer("HTTP h"), vec![PacEntry::Http("h".into(), 80)]);
        assert!(parse_answer("").is_empty());
    }

    #[test]
    fn https_requests_show_only_their_origin() {
        assert_eq!(
            script_args("https://user:pw@files.example.com:8443/a/b?token=1#x").unwrap(),
            (
                "https://files.example.com:8443/".into(),
                "files.example.com".into()
            )
        );
        assert_eq!(
            script_args("http://u:p@example.com/a/b?c=1#frag").unwrap(),
            ("http://example.com/a/b?c=1".into(), "example.com".into())
        );
    }

    /// The helper functions behave like the PAC API every corporate
    /// script relies on.
    #[test]
    fn helpers_follow_the_pac_api() {
        let script = r#"
            function FindProxyForURL(url, host) {
                var r = [];
                r.push(isPlainHostName("intranet") && !isPlainHostName("a.b"));
                r.push(dnsDomainIs("www.corp.example", ".corp.example"));
                r.push(!dnsDomainIs("corp.example", "x.corp.example"));
                r.push(localHostOrDomainIs("www", "www.corp.example"));
                r.push(localHostOrDomainIs("www.corp.example", "www.corp.example"));
                r.push(!localHostOrDomainIs("www.other", "www.corp.example"));
                r.push(isInNet("10.1.2.3", "10.0.0.0", "255.0.0.0"));
                r.push(!isInNet("11.1.2.3", "10.0.0.0", "255.0.0.0"));
                r.push(isInNet("192.168.1.200", "192.168.1.128", "255.255.255.128"));
                r.push(isInNetEx("172.16.5.4", "172.16.0.0/12"));
                r.push(shExpMatch("http://a.example/x.zip", "*.zip"));
                r.push(shExpMatch("a.b", "a?b") && !shExpMatch("aXXb", "a?b"));
                r.push(!shExpMatch("a.b", "a+b"));
                r.push(dnsDomainLevels("www.corp.example") === 2);
                r.push(dnsResolve("127.0.0.1") === "127.0.0.1");
                r.push(isResolvable("localhost"));
                r.push(myIpAddress().split(".").length === 4);
                r.push(weekdayRange("SUN", "SAT") && timeRange(0, 23) && dateRange("JAN", "DEC"));
                r.push(timeRange(0, 0, 23, 59) && dateRange(1, 31));
                return r.join(",");
            }"#;
        let a = evaluate(script, "http://x/", "x").unwrap();
        assert!(!a.contains("false"), "{a}");
    }

    #[test]
    fn typical_corporate_script_picks_proxy_or_direct() {
        let script = r#"
            function FindProxyForURL(url, host) {
                if (isPlainHostName(host) || dnsDomainIs(host, ".corp.example") ||
                    isInNet(host, "10.0.0.0", "255.0.0.0"))
                    return "DIRECT";
                if (url.substring(0, 6) == "https:") return "PROXY sec.corp.example:8443; DIRECT";
                return "PROXY proxy.corp.example:8080; DIRECT";
            }"#;
        let run = |u: &str| {
            let (s, h) = script_args(u).unwrap();
            parse_answer(&evaluate(script, &s, &h).unwrap())
        };
        assert_eq!(run("http://intranet/x"), vec![PacEntry::Direct]);
        assert_eq!(run("http://wiki.corp.example/x"), vec![PacEntry::Direct]);
        assert_eq!(run("http://10.2.3.4/f.bin"), vec![PacEntry::Direct]);
        assert_eq!(
            run("http://example.org/f.bin")[0],
            PacEntry::Http("proxy.corp.example".into(), 8080)
        );
        assert_eq!(
            run("https://example.org/f.bin")[0],
            PacEntry::Http("sec.corp.example".into(), 8443)
        );
    }

    #[test]
    fn broken_or_runaway_scripts_fail_cleanly() {
        assert!(evaluate("function FindProxyForURL(u, h) { return ", "http://x/", "x").is_err());
        assert!(
            evaluate("var x = 1;", "http://x/", "x").is_err(),
            "no entry point"
        );
        let t = Instant::now();
        assert!(evaluate(
            "function FindProxyForURL(u, h) { for(;;){} }",
            "http://x/",
            "x"
        )
        .is_err());
        assert!(t.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn ie_ex_entry_point_wins() {
        let s = "function FindProxyForURL(u,h){return 'DIRECT'} function FindProxyForURLEx(u,h){return 'PROXY ex:1'}";
        assert_eq!(evaluate(s, "http://x/", "x").unwrap(), "PROXY ex:1");
    }

    #[test]
    fn wpad_tries_each_parent_domain_down_to_two_labels() {
        assert_eq!(
            wpad_domains("Dev.Eu.Corp.Example."),
            vec!["dev.eu.corp.example", "eu.corp.example", "corp.example"]
        );
        assert_eq!(wpad_domains("corp.example"), vec!["corp.example"]);
        assert!(wpad_domains("localdomain").is_empty());
        assert!(wpad_domains("").is_empty());
    }

    #[test]
    fn resolv_conf_domain_then_search() {
        assert_eq!(
            resolv_domain("nameserver 1.1.1.1\nsearch eu.corp.example corp.example\n").as_deref(),
            Some("eu.corp.example")
        );
        assert_eq!(
            resolv_domain("search a.example\ndomain corp.example\n").as_deref(),
            Some("corp.example")
        );
        assert_eq!(resolv_domain("nameserver 1.1.1.1\n"), None);
    }

    /// A local script file is read and answers are served from it; a
    /// missing script yields no entries (the caller falls back).
    #[test]
    fn file_script_source_and_fallback() {
        let dir = std::env::temp_dir().join(format!("wdm_pac_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("proxy.pac");
        std::fs::write(
            &f,
            "function FindProxyForURL(u, h) { return h == 'direct.example' ? 'DIRECT' : 'PROXY p.example:3128'; }",
        )
        .unwrap();
        let url = format!(
            "file:///{}",
            f.to_string_lossy()
                .replace('\\', "/")
                .trim_start_matches('/')
        );
        let pac = Pac::new(false, Some(url), false);
        assert_eq!(
            pac.entries("http://a.example/x").unwrap(),
            vec![PacEntry::Http("p.example".into(), 3128)]
        );
        assert_eq!(
            pac.entries("https://direct.example/x").unwrap(),
            vec![PacEntry::Direct]
        );
        let missing = Pac::new(
            false,
            Some(format!("file:///{}/nope.pac", dir.display())),
            false,
        );
        assert!(missing.entries("http://a.example/").is_none());
        assert!(missing
            .last_error()
            .unwrap()
            .contains("proxy script failed"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
