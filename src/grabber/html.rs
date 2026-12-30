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

//! Link extraction for the grabber: what a page links to, with the link's
//! text ("Link Text" column), and the rewrite that points saved pages
//! at saved files ("Convert the links in downloaded html files to the local
//! files for offline browsing").

use std::path::Path;

/// What kind of reference a link is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkKind {
    /// `<a href>`, `<area href>`.
    Anchor,
    Image,
    /// `<link href>` (style sheets, icons) and CSS `url()`/`@import`.
    Style,
    Script,
    /// `<frame src>`, `<iframe src>`.
    Frame,
    /// `<embed>`, `<video>`, `<audio>`, `<source>`, `<object data>`.
    Media,
    /// A page a script opens in a new window (`window.open(...)`).
    Popup,
    /// A URL found in script text ("Process JavaScript").
    ScriptUrl,
    /// `<meta http-equiv="refresh">`.
    Refresh,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Link {
    pub url: String,
    pub text: String,
    pub kind: LinkKind,
}

/// How much of a page to read.
#[derive(Clone, Copy, Debug, Default)]
pub struct Extract {
    /// Advanced web page processing: `srcset`, CSS `url()`, inline
    /// styles, meta refresh.
    pub advanced: bool,
    /// Process JavaScript: URLs written in scripts and `window.open`.
    pub js: bool,
}

/// Resolve `link` against `base`: http(s)/ftp only, fragment dropped.
pub fn resolve(base: &str, link: &str) -> Option<String> {
    let l = decode_entities(link.trim());
    if l.is_empty() || l.starts_with('#') {
        return None;
    }
    let low = l.to_ascii_lowercase();
    if low.starts_with("javascript:")
        || low.starts_with("mailto:")
        || low.starts_with("data:")
        || low.starts_with("tel:")
        || low.starts_with("about:")
    {
        return None;
    }
    let b = url::Url::parse(base).ok()?;
    let mut u = b.join(&l).ok()?;
    if !matches!(u.scheme(), "http" | "https" | "ftp") {
        return None;
    }
    u.set_fragment(None);
    Some(u.to_string())
}

/// Every link of an HTML page, deduplicated in document order (the
/// first non-empty text wins).
pub fn extract(base: &str, html: &str, opt: Extract) -> Vec<Link> {
    let mut base = base.to_string();
    let mut out: Vec<Link> = Vec::new();
    let push = |out: &mut Vec<Link>, base: &str, raw: &str, text: &str, kind: LinkKind| {
        let Some(u) = resolve(base, raw) else {
            return;
        };
        let t = clean_text(text);
        if let Some(l) = out.iter_mut().find(|l| l.url == u) {
            if l.text.is_empty() && !t.is_empty() {
                l.text = t;
            }
            return;
        }
        out.push(Link {
            url: u,
            text: t,
            kind,
        });
    };
    let lower = html.to_ascii_lowercase();
    let bytes = html.as_bytes();
    let mut i = 0;
    while let Some(p) = lower[i..].find('<') {
        let start = i + p;
        // Comments are skipped whole.
        if lower[start..].starts_with("<!--") {
            i = lower[start..]
                .find("-->")
                .map(|e| start + e + 3)
                .unwrap_or(html.len());
            continue;
        }
        let Some(end) = tag_end(bytes, start) else {
            break;
        };
        let tag = &html[start + 1..end];
        i = end + 1;
        let (name, attrs) = parse_tag(tag);
        match name.as_str() {
            "base" => {
                if let Some(h) = attr(&attrs, "href").and_then(|h| resolve(&base, h)) {
                    base = h;
                }
            }
            "a" | "area" => {
                let text = if name == "a" {
                    let close = lower[i..].find("</a").map(|e| i + e).unwrap_or(i);
                    strip_tags(&html[i..close])
                } else {
                    attr(&attrs, "alt").unwrap_or("").to_string()
                };
                if let Some(h) = attr(&attrs, "href") {
                    let hl = h.trim().to_ascii_lowercase();
                    if hl.starts_with("javascript:") {
                        for u in window_opens(h) {
                            push(&mut out, &base, &u, &text, LinkKind::Popup);
                        }
                    } else {
                        push(&mut out, &base, h, &text, LinkKind::Anchor);
                    }
                }
                if let Some(oc) = attr(&attrs, "onclick") {
                    for u in window_opens(oc) {
                        push(&mut out, &base, &u, &text, LinkKind::Popup);
                    }
                }
            }
            "img" => {
                let alt = attr(&attrs, "alt").unwrap_or("");
                if let Some(s) = attr(&attrs, "src") {
                    push(&mut out, &base, s, alt, LinkKind::Image);
                }
                if opt.advanced {
                    if let Some(ss) = attr(&attrs, "srcset") {
                        for u in srcset(ss) {
                            push(&mut out, &base, &u, alt, LinkKind::Image);
                        }
                    }
                }
            }
            "link" => {
                if let Some(h) = attr(&attrs, "href") {
                    push(&mut out, &base, h, "", LinkKind::Style);
                }
            }
            "script" => {
                if let Some(s) = attr(&attrs, "src") {
                    push(&mut out, &base, s, "", LinkKind::Script);
                }
                let close = lower[i..].find("</script").map(|e| i + e).unwrap_or(i);
                if opt.js && close > i {
                    let body = &html[i..close];
                    for u in window_opens(body) {
                        push(&mut out, &base, &u, "", LinkKind::Popup);
                    }
                    for u in script_urls(body) {
                        push(&mut out, &base, &u, "", LinkKind::ScriptUrl);
                    }
                }
                i = close.max(i);
            }
            "style" => {
                let close = lower[i..].find("</style").map(|e| i + e).unwrap_or(i);
                if opt.advanced && close > i {
                    for u in css_refs(&html[i..close]) {
                        push(&mut out, &base, &u, "", LinkKind::Style);
                    }
                }
                i = close.max(i);
            }
            "frame" | "iframe" => {
                if let Some(s) = attr(&attrs, "src") {
                    push(&mut out, &base, s, "", LinkKind::Frame);
                }
            }
            "embed" | "audio" | "source" | "track" => {
                if let Some(s) = attr(&attrs, "src") {
                    push(&mut out, &base, s, "", LinkKind::Media);
                }
            }
            "video" => {
                if let Some(s) = attr(&attrs, "src") {
                    push(&mut out, &base, s, "", LinkKind::Media);
                }
                if let Some(s) = attr(&attrs, "poster") {
                    push(&mut out, &base, s, "", LinkKind::Image);
                }
            }
            "object" => {
                if let Some(s) = attr(&attrs, "data") {
                    push(&mut out, &base, s, "", LinkKind::Media);
                }
            }
            "meta" if opt.advanced => {
                let refresh = attr(&attrs, "http-equiv")
                    .map(|v| v.eq_ignore_ascii_case("refresh"))
                    .unwrap_or(false);
                if refresh {
                    if let Some(c) = attr(&attrs, "content") {
                        let cl = c.to_ascii_lowercase();
                        if let Some(p) = cl.find("url=") {
                            let u = c[p + 4..].trim().trim_matches(['\'', '"']);
                            push(&mut out, &base, u, "", LinkKind::Refresh);
                        }
                    }
                }
            }
            _ => {}
        }
        if opt.advanced && name != "style" {
            if let Some(st) = attr(&attrs, "style") {
                for u in css_refs(st) {
                    push(&mut out, &base, &u, "", LinkKind::Style);
                }
            }
            if let Some(bg) = attr(&attrs, "background") {
                push(&mut out, &base, bg, "", LinkKind::Image);
            }
        }
    }
    out
}

/// Index of the `>` closing the tag that opens at `start`, honouring
/// quoted attribute values.
fn tag_end(b: &[u8], start: usize) -> Option<usize> {
    let mut q: Option<u8> = None;
    for (k, &c) in b.iter().enumerate().skip(start + 1) {
        match q {
            Some(qc) if c == qc => q = None,
            Some(_) => {}
            None if c == b'"' || c == b'\'' => q = Some(c),
            None if c == b'>' => return Some(k),
            None => {}
        }
    }
    None
}

/// Tag name (lowercase) and its attributes (names lowercase, values
/// unquoted, entities left for `resolve`).
fn parse_tag(tag: &str) -> (String, Vec<(String, String)>) {
    let t = tag.trim_start_matches('/');
    let name_end = t
        .find(|c: char| c.is_whitespace() || c == '/' || c == '>')
        .unwrap_or(t.len());
    let name = t[..name_end].to_ascii_lowercase();
    let mut attrs = Vec::new();
    let b = t.as_bytes();
    let mut i = name_end;
    while i < b.len() {
        while i < b.len() && (b[i].is_ascii_whitespace() || b[i] == b'/') {
            i += 1;
        }
        let ns = i;
        while i < b.len() && !b[i].is_ascii_whitespace() && b[i] != b'=' && b[i] != b'/' {
            i += 1;
        }
        if ns == i {
            i += 1;
            continue;
        }
        let an = t[ns..i].to_ascii_lowercase();
        while i < b.len() && b[i].is_ascii_whitespace() {
            i += 1;
        }
        let mut val = String::new();
        if i < b.len() && b[i] == b'=' {
            i += 1;
            while i < b.len() && b[i].is_ascii_whitespace() {
                i += 1;
            }
            if i < b.len() && (b[i] == b'"' || b[i] == b'\'') {
                let q = b[i];
                let vs = i + 1;
                let ve = t[vs..].find(q as char).map(|e| vs + e).unwrap_or(t.len());
                val = t[vs..ve].to_string();
                i = ve + 1;
            } else {
                let vs = i;
                while i < b.len() && !b[i].is_ascii_whitespace() {
                    i += 1;
                }
                val = t[vs..i].to_string();
            }
        }
        attrs.push((an, val));
    }
    (name, attrs)
}

fn attr<'a>(attrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    attrs
        .iter()
        .find(|(n, _)| n == name)
        .map(|(_, v)| v.as_str())
}

/// Visible text of an HTML fragment.
fn strip_tags(s: &str) -> String {
    let mut out = String::new();
    let mut in_tag = false;
    for c in s.chars() {
        match c {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                out.push(' ');
            }
            _ if !in_tag => out.push(c),
            _ => {}
        }
    }
    out
}

fn clean_text(s: &str) -> String {
    decode_entities(&s.split_whitespace().collect::<Vec<_>>().join(" "))
}

/// The handful of entities link text and URLs carry.
pub fn decode_entities(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(p) = rest.find('&') {
        out.push_str(&rest[..p]);
        let tail = &rest[p..];
        // Entities are ASCII: look for the ';' in the first 10 BYTES —
        // slicing the str there could land inside a multi-byte char.
        let Some(semi) = tail.bytes().take(10).position(|b| b == b';') else {
            out.push('&');
            rest = &tail[1..];
            continue;
        };
        let ent = &tail[1..semi];
        let rep = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" | "#39" => Some('\''),
            "nbsp" => Some(' '),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse::<u32>().ok().and_then(char::from_u32),
            _ => None,
        };
        match rep {
            Some(c) => {
                out.push(c);
                rest = &tail[semi + 1..];
            }
            None => {
                out.push('&');
                rest = &tail[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// URLs of an `srcset` (`a.jpg 1x, b.jpg 2x`).
fn srcset(s: &str) -> Vec<String> {
    s.split(',')
        .filter_map(|p| p.split_whitespace().next())
        .map(String::from)
        .collect()
}

/// `url(...)` and `@import "..."` references of a style sheet.
pub fn css_refs(css: &str) -> Vec<String> {
    let mut out = Vec::new();
    let low = css.to_ascii_lowercase();
    let mut i = 0;
    while let Some(p) = low[i..].find("url(") {
        let s = i + p + 4;
        let e = low[s..].find(')').map(|e| s + e).unwrap_or(css.len());
        let u = css[s..e].trim().trim_matches(['\'', '"']).trim();
        if !u.is_empty() && !u.starts_with("data:") {
            out.push(u.to_string());
        }
        i = e.min(css.len());
        if i >= css.len() {
            break;
        }
    }
    let mut i = 0;
    while let Some(p) = low[i..].find("@import") {
        let s = i + p + 7;
        let rest = css[s..].trim_start();
        if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
            if let Some(e) = rest[1..].find(q) {
                out.push(rest[1..1 + e].to_string());
            }
        }
        i = s;
    }
    out
}

/// URLs a script opens with `window.open('...')`.
pub fn window_opens(js: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut i = 0;
    while let Some(p) = js[i..].find("open(") {
        let s = i + p + 5;
        let rest = js[s..].trim_start();
        if let Some(q) = rest.chars().next().filter(|c| *c == '"' || *c == '\'') {
            if let Some(e) = rest[1..].find(q) {
                let u = &rest[1..1 + e];
                if !u.is_empty() {
                    out.push(u.to_string());
                }
            }
        }
        i = s;
    }
    out
}

/// Quoted strings in script text that look like links: absolute URLs,
/// or paths ending in a file extension.
pub fn script_urls(js: &str) -> Vec<String> {
    let mut out = Vec::new();
    let b = js.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c == b'"' || c == b'\'' {
            if let Some(e) = js[i + 1..].find(c as char) {
                let s = &js[i + 1..i + 1 + e];
                if looks_like_link(s) {
                    out.push(s.to_string());
                }
                i += e + 2;
                continue;
            }
        }
        i += 1;
    }
    out
}

fn looks_like_link(s: &str) -> bool {
    if s.len() < 4 || s.len() > 2048 || s.contains(char::is_whitespace) || s.contains('<') {
        return false;
    }
    let low = s.to_ascii_lowercase();
    if low.starts_with("http://") || low.starts_with("https://") {
        return true;
    }
    let path = low.split(['?', '#']).next().unwrap_or("");
    let last = path.rsplit('/').next().unwrap_or("");
    match last.rsplit_once('.') {
        Some((stem, ext)) => {
            !stem.is_empty()
                && (1..=5).contains(&ext.len())
                && ext.chars().all(|c| c.is_ascii_alphanumeric())
                && (path.contains('/') || s.starts_with('.'))
        }
        None => false,
    }
}

/// Rewrite `href`/`src` values of a saved page: links whose resolved
/// URL `local` knows become the relative path it returns.
pub fn rewrite_links(html: &str, base: &str, local: impl Fn(&str) -> Option<String>) -> String {
    let lower = html.to_ascii_lowercase();
    let mut out = String::with_capacity(html.len());
    let mut last = 0;
    let mut i = 0;
    while i < lower.len() {
        let hit = ["href=", "src="]
            .iter()
            .filter_map(|k| lower[i..].find(k).map(|p| (i + p, k.len())))
            .min();
        let Some((p, klen)) = hit else {
            break;
        };
        // An attribute: the key starts a word.
        let prev = if p == 0 {
            b' '
        } else {
            lower.as_bytes()[p - 1]
        };
        let vs = p + klen;
        if !(prev.is_ascii_whitespace() || prev == b'<') || vs >= html.len() {
            i = vs;
            continue;
        }
        let q = html.as_bytes()[vs];
        let (s, e) = if q == b'"' || q == b'\'' {
            let e = html[vs + 1..].find(q as char).map(|e| vs + 1 + e);
            match e {
                Some(e) => (vs + 1, e),
                None => break,
            }
        } else {
            let e = html[vs..]
                .find(|c: char| c.is_whitespace() || c == '>')
                .map(|e| vs + e)
                .unwrap_or(html.len());
            (vs, e)
        };
        let raw = &html[s..e];
        if let Some(rel) = resolve(base, raw).and_then(|u| local(&u)) {
            out.push_str(&html[last..s]);
            out.push_str(&rel);
            last = e;
        }
        i = e.max(vs);
    }
    out.push_str(&html[last..]);
    out
}

/// `to` relative to the folder of `from` with `/` separators.
pub fn relative_path(from: &Path, to: &Path) -> String {
    let from_dir: Vec<_> = from
        .parent()
        .map(|p| p.components().collect())
        .unwrap_or_default();
    let to_c: Vec<_> = to.components().collect();
    let common = from_dir
        .iter()
        .zip(to_c.iter())
        .take_while(|(a, b)| a == b)
        .count();
    let mut parts: Vec<String> = Vec::new();
    for _ in common..from_dir.len() {
        parts.push("..".into());
    }
    for c in &to_c[common..] {
        parts.push(c.as_os_str().to_string_lossy().into_owned());
    }
    parts.join("/")
}
