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

//! HTTP Digest access authentication (RFC 7616, RFC 2617 compatible).
//! A 401 carrying a `Digest`
//! challenge is answered with per-request `Authorization` headers: every
//! request gets its own nonce count and client nonce, so one shared
//! `DigestAuth` serves all of a download's connections.
//!
//! Supported: MD5, MD5-sess, SHA-256, SHA-256-sess; qop `auth`, `auth-int`
//! (download requests carry no body) and the legacy no-qop form.

use std::hash::{BuildHasher, Hasher};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::Mutex;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Qop {
    /// RFC 2069 legacy: the server offered no qop.
    None,
    Auth,
    AuthInt,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Challenge {
    pub realm: String,
    pub nonce: String,
    pub opaque: Option<String>,
    /// As the server spelled it (echoed back verbatim).
    pub algorithm: String,
    pub qop: Qop,
    /// `stale=true`: the credentials were fine, only the nonce expired.
    pub stale: bool,
}

/// The first usable `Digest` challenge among WWW-Authenticate values (a
/// header may list several schemes, a server may send several headers).
/// None when no Digest challenge names a supported algorithm.
pub fn parse_challenge<'a>(values: impl IntoIterator<Item = &'a str>) -> Option<Challenge> {
    values.into_iter().find_map(parse_one)
}

fn parse_one(v: &str) -> Option<Challenge> {
    // Find "Digest" at a scheme position: value start or after a comma.
    let lower = v.to_ascii_lowercase();
    let mut at = None;
    let mut search = 0;
    while let Some(i) = lower[search..].find("digest") {
        let i = search + i;
        let before = lower[..i].trim_end();
        let after = lower.as_bytes().get(i + 6).copied();
        if (before.is_empty() || before.ends_with(',')) && matches!(after, Some(b' ') | Some(b'\t'))
        {
            at = Some(i + 6);
            break;
        }
        search = i + 6;
    }
    let params = parse_params(&v[at?..]);
    let get = |k: &str| {
        params
            .iter()
            .find(|(n, _)| n.eq_ignore_ascii_case(k))
            .map(|(_, v)| v.clone())
    };
    let nonce = get("nonce")?;
    let algorithm = get("algorithm").unwrap_or_else(|| "MD5".into());
    if !matches!(
        algorithm.to_ascii_uppercase().as_str(),
        "MD5" | "MD5-SESS" | "SHA-256" | "SHA-256-SESS"
    ) {
        return None;
    }
    let qop = match get("qop") {
        None => Qop::None,
        Some(q) => {
            let opts: Vec<String> = q
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .collect();
            if opts.iter().any(|o| o == "auth") {
                Qop::Auth
            } else if opts.iter().any(|o| o == "auth-int") {
                Qop::AuthInt
            } else {
                return None;
            }
        }
    };
    Some(Challenge {
        realm: get("realm").unwrap_or_default(),
        nonce,
        opaque: get("opaque"),
        algorithm,
        qop,
        stale: get("stale").is_some_and(|s| s.eq_ignore_ascii_case("true")),
    })
}

/// `k=v, k="quoted, value", ...` until a token that isn't a parameter
/// (the next scheme's name) or the end.
fn parse_params(s: &str) -> Vec<(String, String)> {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        while i < b.len() && (b[i] == b' ' || b[i] == b'\t' || b[i] == b',') {
            i += 1;
        }
        let ks = i;
        while i < b.len() && b[i] != b'=' && b[i] != b',' && b[i] != b' ' {
            i += 1;
        }
        if i >= b.len() || b[i] != b'=' || ks == i {
            break; // end, or a bare token = the next challenge's scheme
        }
        let key = s[ks..i].to_string();
        i += 1;
        let val = if i < b.len() && b[i] == b'"' {
            i += 1;
            let mut v = String::new();
            while i < b.len() && b[i] != b'"' {
                if b[i] == b'\\' && i + 1 < b.len() {
                    i += 1;
                }
                let ch = s[i..].chars().next().unwrap_or('\0');
                v.push(ch);
                i += ch.len_utf8();
            }
            i += 1;
            v
        } else {
            let vs = i;
            while i < b.len() && b[i] != b',' {
                i += 1;
            }
            s[vs..i].trim().to_string()
        };
        out.push((key, val));
    }
    out
}

fn hash(algorithm: &str, s: &str) -> String {
    if algorithm.to_ascii_uppercase().starts_with("SHA-256") {
        use sha2::Digest as _;
        sha2::Sha256::digest(s.as_bytes())
            .iter()
            .map(|b| format!("{:02x}", b))
            .collect()
    } else {
        format!("{:x}", md5::compute(s.as_bytes()))
    }
}

fn quote(s: &str) -> String {
    s.replace('\\', "\\\\").replace('"', "\\\"")
}

/// The `Authorization` header value for one request.
pub fn authorization(
    user: &str,
    pass: &str,
    c: &Challenge,
    method: &str,
    uri: &str,
    nc: u32,
    cnonce: &str,
) -> String {
    let h = |s: &str| hash(&c.algorithm, s);
    let mut ha1 = h(&format!("{}:{}:{}", user, c.realm, pass));
    if c.algorithm.to_ascii_uppercase().ends_with("-SESS") {
        ha1 = h(&format!("{}:{}:{}", ha1, c.nonce, cnonce));
    }
    let ha2 = match c.qop {
        Qop::AuthInt => h(&format!("{}:{}:{}", method, uri, h(""))),
        _ => h(&format!("{}:{}", method, uri)),
    };
    let (response, tail) = match c.qop {
        Qop::None => (h(&format!("{}:{}:{}", ha1, c.nonce, ha2)), String::new()),
        q => {
            let qs = if q == Qop::AuthInt {
                "auth-int"
            } else {
                "auth"
            };
            (
                h(&format!(
                    "{}:{}:{:08x}:{}:{}:{}",
                    ha1, c.nonce, nc, cnonce, qs, ha2
                )),
                format!(", qop={}, nc={:08x}, cnonce=\"{}\"", qs, nc, cnonce),
            )
        }
    };
    let mut out = format!(
        "Digest username=\"{}\", realm=\"{}\", nonce=\"{}\", uri=\"{}\", algorithm={}, response=\"{}\"",
        quote(user),
        quote(&c.realm),
        quote(&c.nonce),
        uri,
        c.algorithm,
        response
    );
    if let Some(o) = &c.opaque {
        out.push_str(&format!(", opaque=\"{}\"", quote(o)));
    }
    out.push_str(&tail);
    out
}

/// A fresh client nonce: per-process random keys hashed with a counter
/// and the clock, unique per request and unguessable enough for a value
/// the server only mixes into the hash.
fn cnonce() -> String {
    static SEQ: AtomicU32 = AtomicU32::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u32(SEQ.fetch_add(1, Ordering::Relaxed));
    h.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    format!("{:016x}", h.finish())
}

/// One download's Digest session, shared by all of its connections.
pub struct DigestAuth {
    /// Host the challenge came from: the header never goes elsewhere.
    pub host: String,
    user: String,
    pass: String,
    chal: Mutex<Challenge>,
    nc: AtomicU32,
}

impl DigestAuth {
    pub fn new(host: String, user: String, pass: String, chal: Challenge) -> Self {
        DigestAuth {
            host,
            user,
            pass,
            chal: Mutex::new(chal),
            nc: AtomicU32::new(0),
        }
    }

    /// `Authorization` value for `method` on `uri` (the request target:
    /// path plus query).
    pub fn header(&self, method: &str, uri: &str) -> String {
        let c = self.chal.lock().unwrap().clone();
        let nc = self.nc.fetch_add(1, Ordering::Relaxed) + 1;
        authorization(&self.user, &self.pass, &c, method, uri, nc, &cnonce())
    }

    /// Adopt a new challenge that arrived mid-download (`stale=true` or a
    /// fresh nonce). false when it repeats the current nonce without
    /// `stale`: the credentials themselves were refused.
    pub fn refresh(&self, chal: Challenge) -> bool {
        let mut g = self.chal.lock().unwrap();
        if chal.nonce == g.nonce && !chal.stale {
            return false;
        }
        *g = chal;
        self.nc.store(0, Ordering::Relaxed);
        true
    }
}

/// `path?query` of an absolute URL — the Digest `uri` parameter.
pub fn request_target(url: &str) -> String {
    match url::Url::parse(url) {
        Ok(u) => match u.query() {
            Some(q) => format!("{}?{}", u.path(), q),
            None => u.path().to_string(),
        },
        Err(_) => "/".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn chal(alg: &str, realm: &str, nonce: &str, opaque: Option<&str>) -> Challenge {
        Challenge {
            realm: realm.into(),
            nonce: nonce.into(),
            opaque: opaque.map(|s| s.into()),
            algorithm: alg.into(),
            qop: Qop::Auth,
            stale: false,
        }
    }

    /// RFC 2617 §3.5 worked example.
    #[test]
    fn rfc2617_md5_vector() {
        let c = chal(
            "MD5",
            "testrealm@host.com",
            "dcd98b7102dd2f0e8b11d0f600bfb0c093",
            Some("5ccc069c403ebaf9f0171e9517f40e41"),
        );
        let a = authorization(
            "Mufasa",
            "Circle Of Life",
            &c,
            "GET",
            "/dir/index.html",
            1,
            "0a4f113b",
        );
        assert!(
            a.contains("response=\"6629fae49393a05397450978507c4ef1\""),
            "{a}"
        );
        assert!(a.contains("nc=00000001") && a.contains("qop=auth"));
        assert!(a.contains("opaque=\"5ccc069c403ebaf9f0171e9517f40e41\""));
    }

    /// RFC 7616 §3.9.1 worked examples (MD5 and SHA-256).
    #[test]
    fn rfc7616_vectors() {
        let nonce = "7ypf/xlj9XXwfDPEoM4URrv/xwf94BcCAzFZH4GiTo0v";
        let cn = "f2/wE4q74E6zIJEtWaHKaf5wv/H5QzzpXusqGemxURZJ";
        let md5 = chal("MD5", "http-auth@example.org", nonce, None);
        let a = authorization(
            "Mufasa",
            "Circle of Life",
            &md5,
            "GET",
            "/dir/index.html",
            1,
            cn,
        );
        assert!(
            a.contains("response=\"8ca523f5e9506fed4657c9700eebdbec\""),
            "{a}"
        );
        let sha = chal("SHA-256", "http-auth@example.org", nonce, None);
        let a = authorization(
            "Mufasa",
            "Circle of Life",
            &sha,
            "GET",
            "/dir/index.html",
            1,
            cn,
        );
        assert!(
            a.contains(
                "response=\"753927fa0e85d155564e2e272a28d1802ca10daf4496794697cf8db5856cb6c1\""
            ),
            "{a}"
        );
        assert!(a.contains("algorithm=SHA-256"));
    }

    #[test]
    fn parses_challenges_among_other_schemes() {
        let c = parse_challenge([
            "Negotiate",
            "Basic realm=\"b, c\", Digest realm=\"dl\", qop=\"auth,auth-int\", algorithm=MD5, nonce=\"n1\", opaque=\"o\"",
        ])
        .unwrap();
        assert_eq!(c.realm, "dl");
        assert_eq!(c.nonce, "n1");
        assert_eq!(c.opaque.as_deref(), Some("o"));
        assert_eq!(c.qop, Qop::Auth);
        assert!(!c.stale);
        // Legacy: no qop, algorithm defaults to MD5.
        let c = parse_challenge(["digest realm=r, nonce=abc, stale=TRUE"]).unwrap();
        assert_eq!(
            (c.qop, c.algorithm.as_str(), c.stale),
            (Qop::None, "MD5", true)
        );
        // Unsupported algorithm or no Digest at all → None.
        assert!(
            parse_challenge(["Digest realm=\"r\", nonce=\"n\", algorithm=SHA-512-256"]).is_none()
        );
        assert!(parse_challenge(["Basic realm=\"x\"", "NTLM"]).is_none());
    }

    #[test]
    fn session_counts_and_refreshes() {
        let d = DigestAuth::new(
            "h".into(),
            "u".into(),
            "p".into(),
            chal("MD5", "r", "n1", None),
        );
        assert!(d.header("GET", "/a").contains("nc=00000001"));
        assert!(d.header("GET", "/a").contains("nc=00000002"));
        // Same nonce, not stale → the password was refused; don't loop.
        assert!(!d.refresh(chal("MD5", "r", "n1", None)));
        // Fresh nonce → adopted, count restarts.
        assert!(d.refresh(chal("MD5", "r", "n2", None)));
        let h = d.header("HEAD", "/x?y=1");
        assert!(h.contains("nonce=\"n2\"") && h.contains("nc=00000001"));
        assert_eq!(
            request_target("http://h:1/x/y.bin?a=1&b=2"),
            "/x/y.bin?a=1&b=2"
        );
    }
}
