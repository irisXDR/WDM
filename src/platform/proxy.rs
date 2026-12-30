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

//! System-proxy discovery for the non-Windows OSes, feeding
//! `net::SystemProxy::get` (Windows keeps its registry-first path). macOS
//! parses `scutil --proxy`; Linux reads `*_PROXY` env first, then GNOME
//! `gsettings`. The parsers are pure and unit-tested everywhere; only the
//! command runners are cfg'd.

use crate::model::{Endpoint, SocksCfg};
use crate::net::SystemProxy;

fn ep(host: &str, port: u16) -> Endpoint {
    Endpoint {
        host: host.to_string(),
        port,
        user: String::new(),
        pass: String::new(),
    }
}

#[cfg(unix)]
fn has_any(sp: &SystemProxy) -> bool {
    sp.http.is_some()
        || sp.https.is_some()
        || sp.socks.is_some()
        || !sp.bypass.is_empty()
        || sp.pac_url.is_some()
        || sp.auto_detect
}

// ─── macOS: scutil --proxy ────────────────────────────────────────────

/// Parse `scutil --proxy` output (`<dictionary> { Key : Value }`, array
/// entries as `N : v` under `ExceptionsList`). Pure.
pub fn parse_scutil(out: &str) -> SystemProxy {
    let mut kv: Vec<(String, String)> = vec![];
    let mut bypass = vec![];
    let mut in_exceptions = false;
    for line in out.lines() {
        let t = line.trim();
        if in_exceptions {
            // "0 : *.local" entries until a non-indexed key or '}'
            let is_entry = t
                .split_once(" : ")
                .map(|(k, _)| k.chars().all(|c| c.is_ascii_digit()) && !k.is_empty())
                .unwrap_or(false);
            if is_entry {
                if let Some((_, v)) = t.split_once(" : ") {
                    bypass.push(v.trim().to_string());
                }
                continue;
            }
            in_exceptions = false;
        }
        if t == "}" || t == "{" {
            continue;
        }
        if let Some((k, v)) = t.split_once(" : ") {
            let k = k.trim();
            if k == "ExceptionsList" {
                in_exceptions = true;
                continue;
            }
            kv.push((k.to_string(), v.trim().trim_matches('"').to_string()));
        }
    }
    let get = |k: &str| kv.iter().find(|(key, _)| key == k).map(|(_, v)| v.as_str());
    let on = |k: &str| get(k) == Some("1");
    let mut sp = SystemProxy {
        bypass,
        ..SystemProxy::default()
    };
    if on("HTTPEnable") {
        if let Some(h) = get("HTTPProxy") {
            let p = get("HTTPPort").and_then(|p| p.parse().ok()).unwrap_or(80);
            sp.http = Some(ep(h, p));
        }
    }
    if on("HTTPSEnable") {
        if let Some(h) = get("HTTPSProxy") {
            let p = get("HTTPSPort").and_then(|p| p.parse().ok()).unwrap_or(443);
            sp.https = Some(ep(h, p));
        }
    }
    if on("SOCKSEnable") {
        if let Some(h) = get("SOCKSProxy") {
            let p = get("SOCKSPort")
                .and_then(|p| p.parse().ok())
                .unwrap_or(1080);
            sp.socks = Some(SocksCfg {
                ep: ep(h, p),
                version: 5,
            });
        }
    }
    // The system's proxy script (unless explicitly switched off) and
    // "Auto Proxy Discovery" (WPAD).
    if get("ProxyAutoConfigEnable") != Some("0") {
        sp.pac_url = get("ProxyAutoConfigURLString")
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
    }
    sp.auto_detect = on("ProxyAutoDiscoveryEnable");
    sp
}

/// macOS: system proxy via `scutil --proxy`, env vars as fallback.
#[cfg(target_os = "macos")]
pub fn system_proxy() -> SystemProxy {
    if let Ok(out) = std::process::Command::new("scutil").arg("--proxy").output() {
        if out.status.success() {
            let sp = parse_scutil(&String::from_utf8_lossy(&out.stdout));
            if has_any(&sp) {
                return sp;
            }
        }
    }
    crate::net::SystemProxy::from_env()
}

// ─── Linux/other Unix: env first, then GNOME gsettings ───────────────

/// One `gsettings get org.gnome.system.proxy <key>` result, trimmed.
/// The pure helper forms below are the tested surface.
#[cfg(all(unix, not(target_os = "macos")))]
fn gsettings(schema: &str, key: &str) -> Option<String> {
    let out = std::process::Command::new("gsettings")
        .args(["get", schema, key])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

/// `'value'` -> `value`; numbers and keywords pass through. Pure.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn unquote(s: &str) -> String {
    s.trim().trim_matches('\'').trim_matches('"').to_string()
}

/// gsettings list syntax `['a', 'b']` -> entries. Pure.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn parse_gsettings_list(s: &str) -> Vec<String> {
    let t = s.trim();
    let inner = t.strip_prefix('[').and_then(|x| x.strip_suffix(']'));
    match inner {
        None => vec![],
        Some(inner) => inner
            .split(',')
            .map(unquote)
            .filter(|e| !e.is_empty())
            .collect(),
    }
}

/// What gsettings returned for the keys we read, as a struct so
/// `gnome_to_proxy` stays a pure function.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
#[derive(Default)]
pub(crate) struct GnomeVals {
    pub http_host: Option<String>,
    pub http_port: Option<u16>,
    pub https_host: Option<String>,
    pub https_port: Option<u16>,
    pub socks_host: Option<String>,
    pub socks_port: Option<u16>,
    pub ignore: Vec<String>,
    pub autoconfig: Option<String>,
}

/// GNOME `mode` and values -> `SystemProxy`. `manual` uses the per-protocol
/// host/port keys, `auto` maps autoconfig-url onto `pac_url` (empty = find
/// it on the network, WPAD), anything else means no proxy. Pure.
#[cfg(any(all(unix, not(target_os = "macos")), test))]
fn gnome_to_proxy(mode: &str, g: &GnomeVals) -> SystemProxy {
    let mut sp = SystemProxy {
        bypass: g.ignore.clone(),
        ..SystemProxy::default()
    };
    match mode {
        "manual" => {
            if let Some(h) = &g.http_host {
                if !h.is_empty() {
                    sp.http = Some(ep(h, g.http_port.unwrap_or(80)));
                }
            }
            if let Some(h) = &g.https_host {
                if !h.is_empty() {
                    sp.https = Some(ep(h, g.https_port.unwrap_or(443)));
                }
            }
            if let Some(h) = &g.socks_host {
                if !h.is_empty() {
                    sp.socks = Some(SocksCfg {
                        ep: ep(h, g.socks_port.unwrap_or(1080)),
                        version: 5,
                    });
                }
            }
        }
        "auto" => {
            sp.pac_url = g
                .autoconfig
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            sp.auto_detect = sp.pac_url.is_none();
        }
        _ => {}
    }
    sp
}

/// Linux/other Unix: `*_PROXY` env first (a user who exported a proxy
/// expects it to win), then GNOME `gsettings`, env as final fallback.
#[cfg(all(unix, not(target_os = "macos")))]
pub fn system_proxy() -> SystemProxy {
    let env = crate::net::SystemProxy::from_env();
    if has_any(&env) {
        return env;
    }
    let mode = gsettings("org.gnome.system.proxy", "mode")
        .map(|m| unquote(&m))
        .unwrap_or_default();
    let g = GnomeVals {
        http_host: gsettings("org.gnome.system.proxy.http", "host").map(|s| unquote(&s)),
        http_port: gsettings("org.gnome.system.proxy.http", "port").and_then(|s| s.parse().ok()),
        https_host: gsettings("org.gnome.system.proxy.https", "host").map(|s| unquote(&s)),
        https_port: gsettings("org.gnome.system.proxy.https", "port").and_then(|s| s.parse().ok()),
        socks_host: gsettings("org.gnome.system.proxy.socks", "host").map(|s| unquote(&s)),
        socks_port: gsettings("org.gnome.system.proxy.socks", "port").and_then(|s| s.parse().ok()),
        ignore: gsettings("org.gnome.system.proxy", "ignore-hosts")
            .map(|s| parse_gsettings_list(&s))
            .unwrap_or_default(),
        autoconfig: gsettings("org.gnome.system.proxy", "autoconfig-url").map(|s| unquote(&s)),
    };
    gnome_to_proxy(&mode, &g)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scutil_full_dict() {
        let out = "<dictionary> {\n  ExceptionsList : <array> {\n    0 : *.local\n    1 : 169.254/16\n  }\n  HTTPEnable : 1\n  HTTPProxy : 10.0.0.1\n  HTTPPort : 8888\n  HTTPSEnable : 1\n  HTTPSProxy : 10.0.0.2\n  HTTPSPort : 443\n  SOCKSEnable : 1\n  SOCKSProxy : 10.0.0.3\n  SOCKSPort : 1080\n  ProxyAutoConfigURLString : http://wpad/pac\n}\n";
        let sp = parse_scutil(out);
        assert_eq!(sp.http.unwrap().host, "10.0.0.1");
        assert_eq!(sp.https.unwrap().port, 443);
        assert_eq!(sp.socks.unwrap().ep.host, "10.0.0.3");
        assert_eq!(sp.bypass, vec!["*.local", "169.254/16"]);
        assert_eq!(sp.pac_url.as_deref(), Some("http://wpad/pac"));
        assert!(!sp.auto_detect);
        // switched off -> ignored; discovery flag read
        let sp = parse_scutil(concat!(
            "<dictionary> {\n",
            "  ProxyAutoConfigEnable : 0\n",
            "  ProxyAutoConfigURLString : http://x/p\n",
            "  ProxyAutoDiscoveryEnable : 1\n",
            "}\n"
        ));
        assert!(sp.pac_url.is_none());
        assert!(sp.auto_detect);
    }

    #[test]
    fn scutil_disabled_and_empty() {
        let sp = parse_scutil("<dictionary> {\n  HTTPEnable : 0\n}\n");
        assert!(sp.http.is_none() && sp.https.is_none() && sp.socks.is_none());
        assert!(sp.pac_url.is_none() && !sp.auto_detect);
        let sp = parse_scutil("");
        assert!(sp.http.is_none());
        // enable flag without a host still yields nothing
        let sp = parse_scutil("<dictionary> {\n  HTTPEnable : 1\n}\n");
        assert!(sp.http.is_none());
    }

    #[test]
    fn gsettings_decoding() {
        assert_eq!(unquote("'proxy.local'"), "proxy.local");
        assert_eq!(unquote("8080"), "8080");
        assert_eq!(
            parse_gsettings_list("['localhost', '127.0.0.0/8', '::1']"),
            vec!["localhost", "127.0.0.0/8", "::1"]
        );
        assert!(parse_gsettings_list("[]").is_empty());
        assert!(parse_gsettings_list("not a list").is_empty());
    }

    #[test]
    fn gnome_manual_mode() {
        let g = GnomeVals {
            http_host: Some("proxy.corp".into()),
            http_port: Some(3128),
            socks_host: Some("socks.corp".into()),
            socks_port: None,
            ignore: vec!["*.corp".into()],
            ..GnomeVals::default()
        };
        let sp = gnome_to_proxy("manual", &g);
        assert_eq!(sp.http.unwrap().port, 3128);
        assert_eq!(sp.socks.unwrap().ep.port, 1080); // default
        assert_eq!(sp.bypass, vec!["*.corp"]);
        let sp = gnome_to_proxy(
            "auto",
            &GnomeVals {
                autoconfig: Some("http://wpad.dat".into()),
                ..GnomeVals::default()
            },
        );
        assert_eq!(sp.pac_url.as_deref(), Some("http://wpad.dat"));
        assert!(!sp.auto_detect);
        // "auto" without a URL = find the script on the network
        let sp = gnome_to_proxy("auto", &GnomeVals::default());
        assert!(sp.pac_url.is_none() && sp.auto_detect);
        let sp = gnome_to_proxy("none", &GnomeVals::default());
        assert!(sp.http.is_none());
    }
}
