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

//! WDM's cookie store: cookies servers set
//! on any download are kept and sent back on later requests to the same
//! site, like a browser, on top of the cookies a browser hands over with a
//! download. Persistent cookies survive restarts (`<data>/cookies.json`);
//! session cookies live until WDM exits.
//!
//! The process-wide jar is off until the app enables it (`AppCore::load`),
//! so tests and tools never share cookies by accident; `Jar::new()` gives
//! tests their own.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Lowercase, no leading dot.
    pub domain: String,
    /// Set without a Domain attribute: only for that exact host.
    pub host_only: bool,
    pub path: String,
    pub secure: bool,
    /// Unix secs; `None` = session cookie.
    pub expires: Option<u64>,
}

#[derive(Default)]
pub struct Jar {
    cookies: Mutex<Vec<Cookie>>,
    enabled: AtomicBool,
    dirty: AtomicBool,
    file: Mutex<Option<PathBuf>>,
}

/// The app's jar (disabled until `enable`).
pub fn jar() -> &'static Jar {
    static J: OnceLock<Jar> = OnceLock::new();
    J.get_or_init(Jar::default)
}

fn now() -> u64 {
    crate::util::now_ts()
}

/// RFC 6265 domain-match.
fn domain_match(host: &str, domain: &str) -> bool {
    host == domain || (host.ends_with(domain) && host[..host.len() - domain.len()].ends_with('.'))
}

/// The default path of a request URL (RFC 6265 5.1.4).
fn default_path(path: &str) -> String {
    match path.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => path[..i].to_string(),
    }
}

fn path_match(req: &str, cookie: &str) -> bool {
    req == cookie
        || (req.starts_with(cookie)
            && (cookie.ends_with('/') || req[cookie.len()..].starts_with('/')))
}

/// `Expires` dates as servers send them (`Wed, 21 Oct 2026 07:28:00 GMT`,
/// dashes included).
fn parse_http_date(s: &str) -> Option<u64> {
    let s = s.replace('-', " ");
    let parts: Vec<&str> = s.split_whitespace().collect();
    let months = [
        "jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec",
    ];
    let mut day = None;
    let mut mon = None;
    let mut year = None;
    let mut hms = None;
    for p in parts {
        let pl = p.trim_end_matches(',').to_ascii_lowercase();
        if pl.contains(':') {
            let v: Vec<u64> = pl.split(':').filter_map(|x| x.parse().ok()).collect();
            if v.len() == 3 {
                hms = Some((v[0], v[1], v[2]));
            }
        } else if let Some(m) = months.iter().position(|m| pl.starts_with(m)) {
            mon = Some(m as u64 + 1);
        } else if let Ok(n) = pl.parse::<u64>() {
            if n > 31 || day.is_some() {
                year = Some(if n < 70 {
                    2000 + n
                } else if n < 100 {
                    1900 + n
                } else {
                    n
                });
            } else {
                day = Some(n);
            }
        }
    }
    let (d, m, y, (h, mi, se)) = (day?, mon?, year?, hms?);
    // days from civil (Hinnant)
    let (y2, m2) = if m <= 2 {
        (y as i64 - 1, m + 9)
    } else {
        (y as i64, m - 3)
    };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let doy = (153 * m2 as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let t = days * 86_400 + (h * 3600 + mi * 60 + se) as i64;
    (t >= 0).then_some(t as u64)
}

impl Jar {
    pub fn new() -> Jar {
        let j = Jar::default();
        j.enabled.store(true, Ordering::SeqCst);
        j
    }

    /// Turn the jar on; with a file, load it and save there.
    pub fn enable(&self, file: Option<PathBuf>) {
        if let Some(f) = &file {
            if let Ok(s) = std::fs::read_to_string(f) {
                if let Ok(v) = serde_json::from_str::<Vec<Cookie>>(&s) {
                    let t = now();
                    *self.cookies.lock().unwrap() = v
                        .into_iter()
                        .filter(|c| c.expires.map(|e| e > t).unwrap_or(false))
                        .collect();
                }
            }
        }
        *self.file.lock().unwrap() = file;
        self.enabled.store(true, Ordering::SeqCst);
    }

    pub fn enabled(&self) -> bool {
        self.enabled.load(Ordering::SeqCst)
    }

    /// Keep the cookies a response to `url` set.
    pub fn absorb(&self, url: &str, set_cookie: &[&str]) {
        if !self.enabled() || set_cookie.is_empty() {
            return;
        }
        let Ok(u) = url::Url::parse(url) else {
            return;
        };
        let host = u.host_str().unwrap_or("").to_ascii_lowercase();
        if host.is_empty() {
            return;
        }
        let t = now();
        let mut jar = self.cookies.lock().unwrap();
        for raw in set_cookie {
            let mut parts = raw.split(';');
            let Some((name, value)) = parts.next().and_then(|kv| kv.split_once('=')) else {
                continue;
            };
            let name = name.trim();
            if name.is_empty() {
                continue;
            }
            let mut c = Cookie {
                name: name.to_string(),
                value: value.trim().to_string(),
                domain: host.clone(),
                host_only: true,
                path: default_path(u.path()),
                secure: false,
                expires: None,
            };
            let mut max_age: Option<i64> = None;
            let mut ok = true;
            for a in parts {
                let (k, v) = a
                    .split_once('=')
                    .map(|(k, v)| (k.trim(), v.trim()))
                    .unwrap_or((a.trim(), ""));
                match k.to_ascii_lowercase().as_str() {
                    "domain" => {
                        let d = v.trim_start_matches('.').to_ascii_lowercase();
                        // A server may only set cookies for itself or a
                        // parent domain, and never a bare TLD.
                        if d.is_empty() || !d.contains('.') || !domain_match(&host, &d) {
                            ok = false;
                        } else {
                            c.domain = d;
                            c.host_only = false;
                        }
                    }
                    "path" if v.starts_with('/') => c.path = v.to_string(),
                    "secure" => c.secure = true,
                    "max-age" => max_age = v.parse().ok(),
                    "expires"
                        if c.expires.is_none() => {
                            c.expires = parse_http_date(v);
                        }
                    _ => {}
                }
            }
            if !ok {
                continue;
            }
            if let Some(m) = max_age {
                c.expires = Some(if m <= 0 { 0 } else { t + m as u64 });
            }
            jar.retain(|x| !(x.name == c.name && x.domain == c.domain && x.path == c.path));
            if c.expires.map(|e| e > t).unwrap_or(true) {
                jar.push(c);
            }
            self.dirty.store(true, Ordering::SeqCst);
        }
    }

    /// The `Cookie` header value for a request to `url`.
    pub fn header_for(&self, url: &str) -> Option<String> {
        if !self.enabled() {
            return None;
        }
        let u = url::Url::parse(url).ok()?;
        let host = u.host_str()?.to_ascii_lowercase();
        let https = u.scheme() == "https";
        let path = u.path().to_string();
        let t = now();
        let jar = self.cookies.lock().unwrap();
        let mut hits: Vec<&Cookie> = jar
            .iter()
            .filter(|c| c.expires.map(|e| e > t).unwrap_or(true))
            .filter(|c| {
                if c.host_only {
                    host == c.domain
                } else {
                    domain_match(&host, &c.domain)
                }
            })
            .filter(|c| path_match(&path, &c.path))
            .filter(|c| !c.secure || https)
            .collect();
        if hits.is_empty() {
            return None;
        }
        hits.sort_by_key(|c| std::cmp::Reverse(c.path.len()));
        Some(
            hits.iter()
                .map(|c| format!("{}={}", c.name, c.value))
                .collect::<Vec<_>>()
                .join("; "),
        )
    }

    /// `existing` (a Cookie header) plus the jar's cookies for `url` whose
    /// names it doesn't already carry.
    pub fn merge_into(&self, url: &str, existing: Option<&str>) -> Option<String> {
        let mine = self.header_for(url);
        match (existing.filter(|e| !e.trim().is_empty()), mine) {
            (None, m) => m,
            (Some(e), None) => Some(e.to_string()),
            (Some(e), Some(m)) => {
                let have: Vec<&str> = e
                    .split(';')
                    .filter_map(|p| p.split_once('='))
                    .map(|(n, _)| n.trim())
                    .collect();
                let extra: Vec<&str> = m
                    .split("; ")
                    .filter(|p| {
                        p.split_once('=')
                            .map(|(n, _)| !have.contains(&n.trim()))
                            .unwrap_or(false)
                    })
                    .collect();
                Some(if extra.is_empty() {
                    e.to_string()
                } else {
                    format!("{}; {}", e, extra.join("; "))
                })
            }
        }
    }

    pub(crate) fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }

    /// `save_if_dirty` at most every 10 s (the app's tick).
    pub fn save_throttled(&self, now_secs: u64) {
        static LAST: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
        if now_secs >= LAST.load(Ordering::Relaxed) + 10 {
            LAST.store(now_secs, Ordering::Relaxed);
            self.save_if_dirty();
        }
    }

    /// Write persistent cookies when something changed.
    pub fn save_if_dirty(&self) {
        if !self.dirty.swap(false, Ordering::SeqCst) {
            return;
        }
        let Some(f) = self.file.lock().unwrap().clone() else {
            return;
        };
        let t = now();
        let keep: Vec<Cookie> = self
            .cookies
            .lock()
            .unwrap()
            .iter()
            .filter(|c| c.expires.map(|e| e > t).unwrap_or(false))
            .cloned()
            .collect();
        if let Ok(s) = serde_json::to_string_pretty(&keep) {
            let tmp = f.with_extension("tmp");
            if std::fs::write(&tmp, s).is_ok() {
                let _ = std::fs::rename(&tmp, &f);
            }
        }
    }

    pub fn len(&self) -> usize {
        self.cookies.lock().unwrap().len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domains_paths_and_secure() {
        let j = Jar::new();
        j.absorb(
            "https://www.example.com/dl/file.zip",
            &[
                "sid=1; Path=/; Domain=.example.com",
                "pref=a",
                "tok=z; Path=/dl; Secure",
                "evil=1; Domain=other.com",
                "tld=1; Domain=com",
            ],
        );
        assert_eq!(
            j.header_for("https://cdn.example.com/x").as_deref(),
            Some("sid=1")
        );
        let h = j.header_for("https://www.example.com/dl/a").unwrap();
        assert!(
            h.ends_with("sid=1"),
            "longest path first (/dl before /): {h}"
        );
        assert!(h.contains("sid=1") && h.contains("pref=a"));
        let plain = j.header_for("http://www.example.com/dl/a").unwrap();
        assert!(!plain.contains("tok="), "secure cookies only over https");
        let other = j.header_for("https://www.example.com/other").unwrap();
        assert!(
            !other.contains("pref=a") && other.contains("sid=1"),
            "default path is /dl: {other}"
        );
        assert!(
            j.header_for("https://other.com/").is_none(),
            "no planting for other domains"
        );
        assert!(j.header_for("https://notexample.com/").is_none());
    }

    #[test]
    fn expiry_replace_and_delete() {
        let j = Jar::new();
        j.absorb(
            "http://h.com/",
            &[
                "a=1; Max-Age=3600",
                "b=2; Expires=Wed, 21 Oct 2015 07:28:00 GMT",
            ],
        );
        assert_eq!(
            j.header_for("http://h.com/").as_deref(),
            Some("a=1"),
            "expired never stored"
        );
        j.absorb("http://h.com/", &["a=9"]);
        assert_eq!(
            j.header_for("http://h.com/").as_deref(),
            Some("a=9"),
            "same name replaced"
        );
        j.absorb("http://h.com/", &["a=; Max-Age=0"]);
        assert!(j.header_for("http://h.com/").is_none(), "deleted");
        assert_eq!(
            parse_http_date("Sun, 06 Nov 1994 08:49:37 GMT"),
            Some(784111777)
        );
        assert_eq!(
            parse_http_date("Sunday, 06-Nov-94 08:49:37 GMT"),
            Some(784111777)
        );
    }

    #[test]
    fn merge_keeps_browser_values() {
        let j = Jar::new();
        j.absorb("http://h.com/", &["sid=server", "extra=1"]);
        assert_eq!(
            j.merge_into("http://h.com/f", Some("sid=browser"))
                .as_deref(),
            Some("sid=browser; extra=1")
        );
        assert_eq!(
            j.merge_into("http://h.com/f", None).as_deref(),
            Some("sid=server; extra=1")
        );
        assert_eq!(
            j.merge_into("http://x.com/f", Some("a=b")).as_deref(),
            Some("a=b")
        );
    }

    #[test]
    fn persists_only_lasting_cookies() {
        let dir = std::env::temp_dir().join(format!("wdm_jar_{}_{}", std::process::id(), now()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("cookies.json");
        let j = Jar::default();
        j.enable(Some(f.clone()));
        j.absorb("http://h.com/", &["keep=1; Max-Age=600", "session=1"]);
        j.save_if_dirty();
        let k = Jar::default();
        k.enable(Some(f));
        assert_eq!(k.header_for("http://h.com/").as_deref(), Some("keep=1"));
        let off = Jar::default();
        off.absorb("http://h.com/", &["x=1"]);
        assert!(off.is_empty(), "a disabled jar keeps nothing");
        let _ = std::fs::remove_dir_all(dir);
    }
}
