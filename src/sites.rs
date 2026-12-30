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

//! Site extractors for pages whose players build streams from page data
//! instead of a plain media URL: Vimeo, Dailymotion, Facebook, Instagram,
//! VK and OK.ru.
//!
//! Vimeo and Dailymotion publish a player config / metadata document WDM
//! fetches itself. Facebook, Instagram, VK and OK.ru embed stream addresses
//! in the signed-in page, so the extension hands that HTML over and the
//! links are read from its embedded JSON. Every result is a row in the
//! "Download this video" list: a file (mp4), a manifest (expanded into
//! qualities like any HLS/DASH stream) or a subtitle.

use serde_json::Value;

/// Exact frame hostname -> player data attribute -> media MIME type.
pub(crate) type MediaSiteRules =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;
pub(crate) const MEDIA_RULE_LIMIT: u64 = 65_536;

pub(crate) fn load_media_site_rules(dir: &std::path::Path) -> Result<MediaSiteRules, String> {
    use std::io::Read;
    let path = dir.join("media-site-rules.json");
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(MediaSiteRules::new()),
        Err(e) => return Err(e.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MEDIA_RULE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    parse_media_site_rules(&bytes)
}

pub(crate) fn parse_media_site_rules(bytes: &[u8]) -> Result<MediaSiteRules, String> {
    if bytes.len() as u64 > MEDIA_RULE_LIMIT {
        return Err("Rule file exceeds 64 KiB".into());
    }
    let raw: MediaSiteRules = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    validate_media_site_rules(raw)
}

pub(crate) fn validate_media_site_rules(raw: MediaSiteRules) -> Result<MediaSiteRules, String> {
    let mut rules = MediaSiteRules::new();
    for (host, attributes) in raw {
        let host = url::Host::parse(&host)
            .map_err(|_| format!("Invalid rule hostname: {host}"))?
            .to_string();
        for (attr, media_type) in attributes {
            let mime = media_type.to_ascii_lowercase();
            let name_ok = attr.len() > 5
                && attr.len() <= 80
                && attr.starts_with("data-")
                && attr
                    .bytes()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
            let mime_ok = matches!(
                mime.as_str(),
                "application/vnd.apple.mpegurl"
                    | "application/x-mpegurl"
                    | "application/dash+xml"
                    | "application/f4m+xml"
                    | "application/vnd.adobe.f4m+xml"
            ) || mime.split_once('/').is_some_and(|(kind, sub)| {
                matches!(kind, "video" | "audio")
                    && !sub.is_empty()
                    && sub
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || b".+-".contains(&c))
            });
            if !name_ok || !mime_ok || host.contains('*') {
                return Err(format!(
                    "Invalid media rule for {host}: {attr} / {media_type}"
                ));
            }
            rules.entry(host.clone()).or_default().insert(attr, mime);
        }
    }
    Ok(rules)
}

/// One downloadable thing found on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct SiteMedia {
    pub url: String,
    pub label: String,
    /// "mp4" (a complete file), "hls" / "dash" (a manifest) or
    /// "subtitle".
    pub kind: &'static str,
    pub height: Option<u32>,
    /// Subtitle language.
    pub lang: Option<String>,
}

/// Which extractor a page URL belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Site {
    Vimeo,
    Dailymotion,
    Facebook,
    Instagram,
    Vk,
    Ok,
}

pub fn site_of(page: &str) -> Option<Site> {
    let host = crate::util::host_of(page).to_ascii_lowercase();
    let is = |d: &str| host == d || host.ends_with(&format!(".{d}"));
    Some(if is("vimeo.com") {
        Site::Vimeo
    } else if is("dailymotion.com") || is("dai.ly") {
        Site::Dailymotion
    } else if is("facebook.com") || is("fb.watch") || is("workplace.com") {
        Site::Facebook
    } else if is("instagram.com") {
        Site::Instagram
    } else if is("vk.com") || is("vkvideo.ru") || is("vk.ru") {
        Site::Vk
    } else if is("ok.ru") {
        Site::Ok
    } else {
        return None;
    })
}

/// The media of `page`. `html` is the page as the browser has it (the
/// extension sends it for signed-in sites); Vimeo and Dailymotion fetch
/// their own config through `agent`.
pub fn extract(
    page: &str,
    html: Option<&str>,
    agent: &ureq::Agent,
) -> Result<Vec<SiteMedia>, String> {
    let site = site_of(page).ok_or("not a supported site")?;
    let rows = match site {
        Site::Vimeo => {
            let (id, hash) = vimeo_id(page).ok_or("no Vimeo video id in the address")?;
            let mut url = format!("https://player.vimeo.com/video/{id}/config");
            if let Some(h) = hash {
                url.push_str(&format!("?h={h}"));
            }
            let cfg = get_json(agent, &url, page)?;
            vimeo_rows(&cfg)
        }
        Site::Dailymotion => {
            let id = dailymotion_id(page).ok_or("no Dailymotion video id in the address")?;
            let meta = get_json(
                agent,
                &format!("https://www.dailymotion.com/player/metadata/video/{id}"),
                page,
            )?;
            if let Some(e) = meta.get("error") {
                return Err(e["message"]
                    .as_str()
                    .unwrap_or("video unavailable")
                    .to_string());
            }
            dailymotion_rows(&meta)
        }
        Site::Facebook => facebook_rows(html.ok_or("the page wasn't sent")?),
        Site::Instagram => instagram_rows(html.ok_or("the page wasn't sent")?),
        Site::Vk => vk_rows(html.ok_or("the page wasn't sent")?),
        Site::Ok => ok_rows(html.ok_or("the page wasn't sent")?),
    };
    if rows.is_empty() {
        return Err("no downloadable video found on this page".into());
    }
    Ok(rows)
}

fn get_json(agent: &ureq::Agent, url: &str, referer: &str) -> Result<Value, String> {
    let r = agent
        .get(url)
        .set("Referer", referer)
        .set(
            "User-Agent",
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36",
        )
        .call()
        .map_err(|e| e.to_string())?;
    let text = r.into_string().map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("unexpected answer: {e}"))
}

// -------------------------------------------------------------- Vimeo

/// `vimeo.com/123`, `vimeo.com/channels/x/123`, `vimeo.com/123/abcdef`
/// (unlisted, with its hash), `player.vimeo.com/video/123?h=abc`.
pub fn vimeo_id(page: &str) -> Option<(String, Option<String>)> {
    let u = url::Url::parse(page).ok()?;
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    let i = segs
        .iter()
        .position(|s| s.len() >= 5 && s.bytes().all(|b| b.is_ascii_digit()))?;
    let hash = u
        .query_pairs()
        .find(|(k, _)| k == "h")
        .map(|(_, v)| v.into_owned())
        .or_else(|| {
            segs.get(i + 1)
                .filter(|h| h.len() >= 6 && h.bytes().all(|b| b.is_ascii_hexdigit()))
                .map(|h| h.to_string())
        });
    Some((segs[i].to_string(), hash))
}

pub fn vimeo_rows(cfg: &Value) -> Vec<SiteMedia> {
    let files = &cfg["request"]["files"];
    let mut rows = vec![];
    let mut prog: Vec<&Value> = files["progressive"]
        .as_array()
        .map(|a| a.iter().collect())
        .unwrap_or_default();
    prog.sort_by_key(|p| std::cmp::Reverse(p["height"].as_u64().unwrap_or(0)));
    for p in prog {
        if let Some(u) = p["url"].as_str() {
            let h = p["height"].as_u64().map(|h| h as u32);
            rows.push(SiteMedia {
                url: u.to_string(),
                label: format!(
                    "MP4 {}",
                    p["quality"].as_str().map(String::from).unwrap_or_else(|| h
                        .map(crate::dash::quality_name)
                        .unwrap_or_default())
                ),
                kind: "mp4",
                height: h,
                lang: None,
            });
        }
    }
    let hls = &files["hls"];
    let cdn = hls["default_cdn"].as_str().unwrap_or("");
    let url = hls["cdns"][cdn]["url"].as_str().or_else(|| {
        hls["cdns"]
            .as_object()?
            .values()
            .find_map(|c| c["url"].as_str())
    });
    if let Some(u) = url {
        rows.push(SiteMedia {
            url: u.to_string(),
            label: "HLS stream".into(),
            kind: "hls",
            height: None,
            lang: None,
        });
    }
    rows
}

// -------------------------------------------------------- Dailymotion

/// Watch URLs, short links and the video selected by an embedded player.
pub fn dailymotion_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    if u.host_str() == Some("geo.dailymotion.com")
        && (segs == ["player.html"]
            || matches!(segs.as_slice(), ["player", file] if file.ends_with(".html")))
    {
        return u.query_pairs().find_map(|(key, value)| {
            (key == "video" && value.len() >= 5 && value.bytes().all(|b| b.is_ascii_alphanumeric()))
                .then(|| value.into_owned())
        });
    }
    let cand = match segs.iter().position(|s| *s == "video") {
        Some(i) => segs.get(i + 1).copied(),
        None if crate::util::host_of(page).ends_with("dai.ly") => segs.first().copied(),
        None => None,
    }?;
    let id: String = cand
        .chars()
        .take_while(|c| c.is_ascii_alphanumeric())
        .collect();
    (id.len() >= 5).then_some(id)
}

pub fn dailymotion_rows(meta: &Value) -> Vec<SiteMedia> {
    let mut rows = vec![];
    if let Some(q) = meta["qualities"].as_object() {
        let mut hls: Vec<String> = vec![];
        for (name, list) in q {
            for e in list.as_array().into_iter().flatten() {
                let (Some(u), t) = (e["url"].as_str(), e["type"].as_str().unwrap_or("")) else {
                    continue;
                };
                if t.contains("mpegURL") || t.contains("mpegurl") || u.contains(".m3u8") {
                    if !hls.contains(&u.to_string()) {
                        hls.push(u.to_string());
                    }
                } else if t.starts_with("video/mp4") {
                    rows.push(SiteMedia {
                        url: u.to_string(),
                        label: format!("MP4 {name}p"),
                        kind: "mp4",
                        height: name.parse().ok(),
                        lang: None,
                    });
                }
            }
        }
        for u in hls {
            rows.push(SiteMedia {
                url: u,
                label: "HLS stream".into(),
                kind: "hls",
                height: None,
                lang: None,
            });
        }
    }
    if let Some(subs) = meta["subtitles"]["data"].as_object() {
        for (lang, s) in subs {
            if let Some(u) = s["urls"]
                .as_array()
                .and_then(|a| a.first())
                .and_then(|v| v.as_str())
            {
                let code = lang.split('-').next().unwrap_or(lang).to_string();
                rows.push(SiteMedia {
                    url: u.to_string(),
                    label: format!(
                        "VTT {} · {}",
                        code.to_ascii_uppercase(),
                        s["label"].as_str().unwrap_or(lang)
                    ),
                    kind: "subtitle",
                    height: None,
                    lang: Some(lang.clone()),
                });
            }
        }
    }
    rows
}

// ------------------------------------------- pages with embedded JSON

/// Every JSON string value of `"key":"…"` in `html` (escapes decoded).
pub fn json_strings(html: &str, key: &str) -> Vec<String> {
    let pat = format!("\"{key}\":");
    let mut out = vec![];
    let mut from = 0;
    while let Some(i) = html[from..].find(&pat) {
        let mut at = from + i + pat.len();
        from = at;
        while html[at..].starts_with(' ') {
            at += 1;
        }
        if !html[at..].starts_with('"') {
            continue;
        }
        // the literal up to the first unescaped quote
        let bytes = html.as_bytes();
        let mut j = at + 1;
        let mut esc = false;
        while j < bytes.len() {
            match bytes[j] {
                b'\\' if !esc => esc = true,
                b'"' if !esc => break,
                _ => esc = false,
            }
            j += 1;
        }
        if j >= bytes.len() {
            break;
        }
        if let Ok(s) = serde_json::from_str::<String>(&html[at..=j]) {
            if !s.is_empty() && !out.contains(&s) {
                out.push(s);
            }
        }
        from = j;
    }
    out
}

fn mp4_row(url: String, label: String, height: Option<u32>) -> SiteMedia {
    SiteMedia {
        url,
        label,
        kind: "mp4",
        height,
        lang: None,
    }
}

/// Facebook / Workplace: the video's own progressive files (with sound)
/// — `browser_native_hd_url` / `playable_url_quality_hd` (HD) and
/// `browser_native_sd_url` / `playable_url` (SD).
pub fn facebook_rows(html: &str) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    for (key, q) in [
        ("browser_native_hd_url", "HD"),
        ("playable_url_quality_hd", "HD"),
        ("hd_src", "HD"),
        ("browser_native_sd_url", "SD"),
        ("playable_url", "SD"),
        ("sd_src", "SD"),
    ] {
        for u in json_strings(html, key) {
            if u.starts_with("http") && !rows.iter().any(|r| r.url == u) {
                rows.push(mp4_row(u, format!("MP4 {q}"), None));
            }
        }
    }
    rows
}

/// Instagram: `video_versions` (width/height/url) of the post, or the
/// older `video_url`.
pub fn instagram_rows(html: &str) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    let mut from = 0;
    while let Some(i) = html[from..].find("\"video_versions\":[") {
        let start = from + i + "\"video_versions\":".len();
        let Some(end) = matching_bracket(html, start) else {
            break;
        };
        if let Ok(Value::Array(vs)) = serde_json::from_str::<Value>(&html[start..=end]) {
            for v in vs {
                let (Some(u), h) = (v["url"].as_str(), v["height"].as_u64().map(|h| h as u32))
                else {
                    continue;
                };
                if !rows.iter().any(|r| r.url == u) {
                    let label = h
                        .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
                        .unwrap_or_else(|| "MP4".into());
                    rows.push(mp4_row(u.to_string(), label, h));
                }
            }
        }
        from = end;
    }
    for u in json_strings(html, "video_url") {
        if u.starts_with("http") && !rows.iter().any(|r| r.url == u) {
            rows.push(mp4_row(u, "MP4".into(), None));
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    rows
}

/// The `]` closing the `[` at `start` (string-aware).
fn matching_bracket(s: &str, start: usize) -> Option<usize> {
    let b = s.as_bytes();
    let (mut depth, mut in_str, mut esc) = (0i32, false, false);
    for (k, &c) in b.iter().enumerate().skip(start) {
        if in_str {
            match c {
                b'\\' if !esc => esc = true,
                b'"' if !esc => in_str = false,
                _ => esc = false,
            }
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'[' | b'{' => depth += 1,
            b']' | b'}' => {
                depth -= 1;
                if depth == 0 {
                    return Some(k);
                }
            }
            _ => {}
        }
    }
    None
}

/// VK: the player's `mp4_<h>` / `url<h>` progressive files and its `hls`
/// manifest.
pub fn vk_rows(html: &str) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    for h in [2160u32, 1440, 1080, 720, 480, 360, 240, 144] {
        for key in [format!("mp4_{h}"), format!("url{h}")] {
            for u in json_strings(html, &key) {
                if u.starts_with("http") && !rows.iter().any(|r| r.url == u) {
                    rows.push(mp4_row(
                        u,
                        format!("MP4 {}", crate::dash::quality_name(h)),
                        Some(h),
                    ));
                }
            }
        }
    }
    for key in ["hls", "hls_ondemand"] {
        for u in json_strings(html, key) {
            if u.starts_with("http") && !rows.iter().any(|r| r.url == u) {
                rows.push(SiteMedia {
                    url: u,
                    label: "HLS stream".into(),
                    kind: "hls",
                    height: None,
                    lang: None,
                });
            }
        }
    }
    rows
}

/// OK.ru: the player's `data-options` attribute (HTML-escaped JSON)
/// carries `flashvars.metadata`, itself JSON with `videos[]` (named
/// qualities) and `hlsManifestUrl`.
pub fn ok_rows(html: &str) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    let mut metas: Vec<Value> = vec![];
    let mut from = 0;
    while let Some(i) = html[from..].find("data-options=\"") {
        let start = from + i + "data-options=\"".len();
        let Some(len) = html[start..].find('"') else {
            break;
        };
        from = start + len;
        let raw = html_unescape(&html[start..start + len]);
        let Ok(opts) = serde_json::from_str::<Value>(&raw) else {
            continue;
        };
        let m = &opts["flashvars"]["metadata"];
        if let Some(s) = m.as_str() {
            if let Ok(v) = serde_json::from_str::<Value>(s) {
                metas.push(v);
            }
        } else if m.is_object() {
            metas.push(m.clone());
        }
    }
    let height_of = |name: &str| match name {
        "mobile" => Some(144),
        "lowest" => Some(240),
        "low" => Some(360),
        "sd" => Some(480),
        "hd" => Some(720),
        "full" => Some(1080),
        "quad" => Some(1440),
        "ultra" => Some(2160),
        _ => None,
    };
    for m in metas {
        let mut vids: Vec<(Option<u32>, String)> = m["videos"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| {
                Some((
                    height_of(v["name"].as_str().unwrap_or("")),
                    v["url"].as_str()?.to_string(),
                ))
            })
            .collect();
        vids.sort_by_key(|v| std::cmp::Reverse(v.0.unwrap_or(0)));
        for (h, u) in vids {
            if !rows.iter().any(|r| r.url == u) {
                let label = h
                    .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
                    .unwrap_or_else(|| "MP4".into());
                rows.push(mp4_row(u, label, h));
            }
        }
        for key in ["hlsManifestUrl", "ondemandHls", "hlsMasterPlaylistUrl"] {
            if let Some(u) = m[key].as_str() {
                if !rows.iter().any(|r| r.url == u) {
                    rows.push(SiteMedia {
                        url: u.to_string(),
                        label: "HLS stream".into(),
                        kind: "hls",
                        height: None,
                        lang: None,
                    });
                }
            }
        }
    }
    rows
}

fn html_unescape(s: &str) -> String {
    s.replace("&quot;", "\"")
        .replace("&#34;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// The `site_media` answer for the extension: `{ok, rows:[…]}`.
pub fn site_media(msg: &Value) -> Value {
    use serde_json::json;
    let page = msg.get("page").and_then(|v| v.as_str()).unwrap_or("");
    let html = msg.get("html").and_then(|v| v.as_str());
    let agent = ureq::AgentBuilder::new()
        .tls_config(crate::net::tls_config())
        .timeout(std::time::Duration::from_secs(20))
        .redirects(5)
        .resolver(crate::net::resolve_v4_first)
        .build();
    match extract(page, html, &agent) {
        Ok(rows) => json!({
            "ok": true,
            "rows": rows.iter().map(|r| json!({
                "url": r.url,
                "label": r.label,
                "kind": r.kind,
                "height": r.height,
                "lang": r.lang,
            })).collect::<Vec<_>>(),
        }),
        Err(e) => json!({"ok": false, "err": e}),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn sites_and_ids() {
        assert_eq!(site_of("https://vimeo.com/76979871"), Some(Site::Vimeo));
        assert_eq!(
            site_of("https://www.facebook.com/watch/?v=1"),
            Some(Site::Facebook)
        );
        assert_eq!(site_of("https://m.vk.com/video-1_2"), Some(Site::Vk));
        assert_eq!(site_of("https://example.com/"), None);
        assert_eq!(
            vimeo_id("https://vimeo.com/76979871"),
            Some(("76979871".into(), None))
        );
        assert_eq!(
            vimeo_id("https://vimeo.com/channels/staffpicks/123456789/abcdef12"),
            Some(("123456789".into(), Some("abcdef12".into())))
        );
        assert_eq!(
            vimeo_id("https://player.vimeo.com/video/123456?h=f00dbabe&badge=0"),
            Some(("123456".into(), Some("f00dbabe".into())))
        );
        assert_eq!(
            dailymotion_id("https://www.dailymotion.com/video/xbxheum"),
            Some("xbxheum".into())
        );
        assert_eq!(
            dailymotion_id("https://dai.ly/x8abcd1"),
            Some("x8abcd1".into())
        );
        assert_eq!(
            dailymotion_id("https://www.dailymotion.com/embed/video/x7zzzz9?autoplay=1"),
            Some("x7zzzz9".into())
        );
        for player in ["player.html", "player/x8lr5.html"] {
            let url = format!("https://geo.dailymotion.com/{player}?playlist=x5zhzj");
            assert_eq!(dailymotion_id(&url), None);
            assert_eq!(
                dailymotion_id(&format!("{url}&video=x84sh87")),
                Some("x84sh87".into())
            );
        }
    }

    #[test]
    fn vimeo_config_gives_files_and_the_stream() {
        let cfg = json!({"request": {"files": {
            "progressive": [
                {"quality": "360p", "height": 360, "url": "https://v/360.mp4"},
                {"quality": "1080p", "height": 1080, "url": "https://v/1080.mp4"}
            ],
            "hls": {"default_cdn": "b", "cdns": {"a": {"url": "https://a/m.m3u8"}, "b": {"url": "https://b/m.m3u8"}}}
        }}});
        let rows = vimeo_rows(&cfg);
        let got: Vec<(&str, &str)> = rows
            .iter()
            .map(|r| (r.label.as_str(), r.url.as_str()))
            .collect();
        assert_eq!(
            got,
            [
                ("MP4 1080p", "https://v/1080.mp4"),
                ("MP4 360p", "https://v/360.mp4"),
                ("HLS stream", "https://b/m.m3u8")
            ]
        );
    }

    #[test]
    fn dailymotion_metadata_gives_stream_and_subtitles() {
        let meta = json!({
            "qualities": {"auto": [{"type": "application/x-mpegURL", "url": "https://dm/m.m3u8"}]},
            "subtitles": {"data": {"en-auto": {"label": "English (autogenerated)", "urls": ["https://dm/en.vtt"]}}}
        });
        let rows = dailymotion_rows(&meta);
        assert_eq!(rows[0].kind, "hls");
        assert_eq!(rows[1].kind, "subtitle");
        assert_eq!(rows[1].label, "VTT EN · English (autogenerated)");
    }

    #[test]
    fn facebook_page_json() {
        let html = r#"<script>{"browser_native_hd_url":"https:\/\/video.fbcdn.net\/v\/hd.mp4?a=1&b=2","browser_native_sd_url":"https:\/\/video.fbcdn.net\/v\/sd.mp4","playable_url":"https:\/\/video.fbcdn.net\/v\/sd.mp4"}</script>"#;
        let rows = facebook_rows(html);
        assert_eq!(
            rows.iter()
                .map(|r| (r.label.as_str(), r.url.as_str()))
                .collect::<Vec<_>>(),
            [
                ("MP4 HD", "https://video.fbcdn.net/v/hd.mp4?a=1&b=2"),
                ("MP4 SD", "https://video.fbcdn.net/v/sd.mp4")
            ]
        );
    }

    #[test]
    fn instagram_page_json() {
        let html = r#"x"video_versions":[{"type":101,"width":720,"height":1280,"url":"https:\/\/ig\/hi.mp4"},{"type":102,"width":480,"height":854,"url":"https:\/\/ig\/lo.mp4"}],"x":"]" y"video_url":"https:\/\/ig\/hi.mp4""#;
        let rows = instagram_rows(html);
        assert_eq!(rows.len(), 2);
        assert_eq!(
            (rows[0].url.as_str(), rows[0].height),
            ("https://ig/hi.mp4", Some(1280))
        );
    }

    #[test]
    fn vk_page_json() {
        let html = r#"{"files":{"mp4_240":"https:\/\/vkvd\/240.mp4","mp4_720":"https:\/\/vkvd\/720.mp4","hls":"https:\/\/vkvd\/v.m3u8"}}"#;
        let rows = vk_rows(html);
        assert_eq!(
            rows.iter().map(|r| r.url.as_str()).collect::<Vec<_>>(),
            [
                "https://vkvd/720.mp4",
                "https://vkvd/240.mp4",
                "https://vkvd/v.m3u8"
            ]
        );
        assert_eq!(rows[0].label, "MP4 720p HD");
    }

    #[test]
    fn ok_ru_data_options() {
        let meta = r#"{"videos":[{"name":"low","url":"https://okcdn/low"},{"name":"hd","url":"https://okcdn/hd"}],"hlsManifestUrl":"https://okcdn/m.m3u8"}"#;
        let opts = json!({"flashvars": {"metadata": meta}}).to_string();
        let attr = opts.replace('&', "&amp;").replace('"', "&quot;");
        let html = format!(r#"<div data-module="OKVideo" data-options="{attr}"></div>"#);
        let rows = ok_rows(&html);
        assert_eq!(
            rows.iter()
                .map(|r| (r.label.as_str(), r.url.as_str()))
                .collect::<Vec<_>>(),
            [
                ("MP4 720p HD", "https://okcdn/hd"),
                ("MP4 360p", "https://okcdn/low"),
                ("HLS stream", "https://okcdn/m.m3u8")
            ]
        );
    }

    #[test]
    fn json_strings_handle_escapes_and_repeats() {
        let html = r#""a":"x\"y","a": "x\"y","a":null,"a":"é""#;
        assert_eq!(
            json_strings(html, "a"),
            vec!["x\"y".to_string(), "é".to_string()]
        );
    }

    /// Opt-in: `WDM_LIVE_SITE=<page url> cargo test -p wdm --lib
    /// live_site_extract -- --ignored --nocapture` (Vimeo, Dailymotion).
    #[test]
    #[ignore]
    fn live_site_extract() {
        let Ok(page) = std::env::var("WDM_LIVE_SITE") else {
            return;
        };
        let r = site_media(&json!({"page": page}));
        println!("{}", serde_json::to_string_pretty(&r).unwrap());
        assert_eq!(r["ok"], true);
    }
}
