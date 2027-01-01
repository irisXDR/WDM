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

//! Site extractors for pages whose players build streams from page data or
//! private site APIs instead of a plain media URL: Vimeo, Dailymotion,
//! Facebook, Instagram, VK, OK.ru, X/Twitter, Reddit, TikTok, Twitch,
//! Streamable, Rumble, SoundCloud, BitChute and Pinterest.
//!
//! Some sites publish a player/config API WDM can fetch itself; others embed
//! stream addresses in the page, so the extension hands that HTML over with
//! the browser's session context. Every result is a row in the "Download
//! this video" list: a file, a manifest (expanded into qualities like any
//! HLS/DASH stream), audio or a subtitle.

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

/// Everything an extractor may use: the page as the browser has it,
/// the browser's session for that page and a shareable HTTP agent.
/// Cookies are attached only to the extractor's own site family below —
/// never to media CDNs or unrelated endpoints.
pub struct SiteCtx<'a> {
    pub page: &'a str,
    pub html: Option<&'a str>,
    pub cookies: Option<&'a str>,
    pub user_agent: Option<&'a str>,
    pub agent: &'a ureq::Agent,
}

fn host_within(host: &str, root: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    let root = root.trim_start_matches('.').to_ascii_lowercase();
    host == root || host.ends_with(&format!(".{root}"))
}

fn site_request(
    ctx: &SiteCtx<'_>,
    method: &str,
    url: &str,
    cookie_root: &str,
) -> ureq::Request {
    let mut req = ctx.agent.request(method, url).set("Referer", ctx.page).set(
        "User-Agent",
        ctx.user_agent.unwrap_or(
            "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/124.0 Safari/537.36",
        ),
    );
    let cookie_ok = url::Url::parse(url)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|host| host_within(&host, cookie_root));
    if let (Some(cookies), true) = (ctx.cookies.filter(|c| !c.trim().is_empty()), cookie_ok) {
        req = req.set("Cookie", cookies);
    }
    req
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
    Twitter,
    Reddit,
    TikTok,
    Twitch,
    Streamable,
    Rumble,
    SoundCloud,
    BitChute,
    Pinterest,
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
    } else if is("x.com") || is("twitter.com") {
        Site::Twitter
    } else if is("reddit.com") || is("redditmedia.com") {
        Site::Reddit
    } else if is("tiktok.com") || is("tiktokv.com") {
        Site::TikTok
    } else if is("twitch.tv") {
        Site::Twitch
    } else if is("streamable.com") {
        Site::Streamable
    } else if is("rumble.com") {
        Site::Rumble
    } else if is("soundcloud.com") {
        Site::SoundCloud
    } else if is("bitchute.com") {
        Site::BitChute
    } else if pinterest_host(&host) {
        Site::Pinterest
    } else {
        return None;
    })
}

/// The media of `page`. `html` is the page as the browser has it (the
/// extension sends it for signed-in sites); Vimeo and Dailymotion fetch
/// their own config through `agent`.
pub fn extract(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let site = site_of(ctx.page).ok_or("not a supported site")?;
    let rows = match site {
        Site::Vimeo => {
            let (id, hash) = vimeo_id(ctx.page).ok_or("no Vimeo video id in the address")?;
            let mut url = format!("https://player.vimeo.com/video/{id}/config");
            if let Some(h) = hash {
                url.push_str(&format!("?h={h}"));
            }
            let cfg = get_json(ctx, &url, "vimeo.com")?;
            vimeo_rows(&cfg)
        }
        Site::Dailymotion => {
            let id =
                dailymotion_id(ctx.page).ok_or("no Dailymotion video id in the address")?;
            let meta = get_json(
                ctx,
                &format!("https://www.dailymotion.com/player/metadata/video/{id}"),
                "dailymotion.com",
            )?;
            if let Some(e) = meta.get("error") {
                return Err(e["message"]
                    .as_str()
                    .unwrap_or("video unavailable")
                    .to_string());
            }
            dailymotion_rows(&meta)
        }
        Site::Facebook => facebook_rows(ctx.html.ok_or("the page wasn't sent")?),
        Site::Instagram => instagram_rows(ctx.html.ok_or("the page wasn't sent")?),
        Site::Vk => vk_rows(ctx.html.ok_or("the page wasn't sent")?),
        Site::Ok => ok_rows(ctx.html.ok_or("the page wasn't sent")?),
        Site::Twitter => twitter_rows(ctx)?,
        Site::Reddit => reddit_rows(ctx)?,
        Site::TikTok => tiktok_rows(ctx)?,
        Site::Twitch => twitch_vod_rows(ctx)?,
        Site::Streamable => streamable_rows(ctx)?,
        Site::Rumble => rumble_rows(ctx)?,
        Site::SoundCloud => soundcloud_rows(ctx)?,
        Site::BitChute => bitchute_rows(ctx)?,
        Site::Pinterest => pinterest_rows(ctx)?,
    };
    if rows.is_empty() {
        return Err("no downloadable video found on this page".into());
    }
    Ok(rows)
}

fn get_json(ctx: &SiteCtx<'_>, url: &str, cookie_root: &str) -> Result<Value, String> {
    let r = site_request(ctx, "GET", url, cookie_root)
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
                let ext = url::Url::parse(u)
                    .ok()
                    .and_then(|url| {
                        std::path::Path::new(url.path())
                            .extension()
                            .and_then(|e| e.to_str())
                            .map(str::to_ascii_lowercase)
                    })
                    .filter(|e| matches!(e.as_str(), "vtt" | "srt" | "ass" | "ssa"))
                    .unwrap_or_else(|| "vtt".into());
                rows.push(SiteMedia {
                    url: u.to_string(),
                    label: format!(
                        "{} {} · {}",
                        ext.to_ascii_uppercase(),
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

// -------------------------------------------------------- X / Twitter

/// The public web-client bearer token. X also ships it in each page's
/// early-GraphQL bootstrap; the bootstrap value wins when present.
const TWITTER_AUTH: &str =
    "Bearer AAAAAAAAAAAAAAAAAAAAANRILgAAAAAAnNwIzUejRCOuH5E6I8xnZz4puTs%3D1Zv7ttfk8LF81IUq16cHjhLTvJu4FA33AGWWjCpTnA";

/// `/user/status/<id>`, `/i/web/status/<id>`, `/statuses/<id>` and the
/// embed/card forms. The numeric id is the only part extraction needs.
pub fn twitter_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    for (i, seg) in segs.iter().enumerate() {
        if matches!(*seg, "status" | "statuses") || (*seg == "tweet" && i > 0) {
            if let Some(id) = segs.get(i + 1) {
                if id.len() >= 5 && id.bytes().all(|b| b.is_ascii_digit()) {
                    return Some((*id).to_string());
                }
            }
        }
    }
    // `/i/cards/tfw/v1/<id>` carries the tweet id as its final component.
    if segs.len() >= 5 && segs[0] == "i" && segs[1] == "cards" {
        let id = segs.last()?;
        if id.len() >= 5 && id.bytes().all(|b| b.is_ascii_digit()) {
            return Some((*id).to_string());
        }
    }
    None
}

fn cookie_value<'a>(cookies: Option<&'a str>, name: &str) -> Option<&'a str> {
    cookies?.split(';').map(str::trim).find_map(|part| {
        let (k, v) = part.split_once('=')?;
        (k == name).then_some(v)
    })
}

fn read_response_text(r: ureq::Response, limit: u64) -> Result<String, String> {
    use std::io::Read;
    let mut text = String::new();
    r.into_reader()
        .take(limit + 1)
        .read_to_string(&mut text)
        .map_err(|e| e.to_string())?;
    if text.len() as u64 > limit {
        return Err("answer exceeds the safety limit".into());
    }
    Ok(text)
}

fn api_error_text(v: &Value) -> Option<String> {
    let errors = v["errors"].as_array()?;
    let mut parts: Vec<String> = vec![];
    for e in errors {
        if let Some(m) = e["message"].as_str() {
            if !parts.iter().any(|p| p == m) {
                parts.push(m.to_string());
            }
        } else if let Some(c) = e["code"].as_u64() {
            parts.push(format!("error {c}"));
        }
    }
    (!parts.is_empty()).then(|| parts.join(", "))
}

fn json_answer(result: Result<ureq::Response, ureq::Error>, what: &str) -> Result<Value, String> {
    let (status, r) = match result {
        Ok(r) => (r.status(), r),
        Err(ureq::Error::Status(status, r)) => (status, r),
        Err(e) => return Err(e.to_string()),
    };
    let text = read_response_text(r, 8 * 1024 * 1024)?;
    let value: Value = serde_json::from_str(&text)
        .map_err(|e| format!("unexpected {what} answer (HTTP {status}): {e}"))?;
    if let Some(err) = api_error_text(&value) {
        return Err(format!("{what} says: {err}"));
    }
    if status >= 400 {
        return Err(format!("{what} HTTP {status}"));
    }
    Ok(value)
}

fn twitter_cookie_root(page: &str) -> &'static str {
    if crate::util::host_of(page)
        .to_ascii_lowercase()
        .ends_with("twitter.com")
    {
        "twitter.com"
    } else {
        "x.com"
    }
}

fn bearer_value(bearer: &str) -> String {
    if bearer.starts_with("Bearer ") {
        bearer.to_string()
    } else {
        format!("Bearer {bearer}")
    }
}

fn twitter_headers(
    ctx: &SiteCtx<'_>,
    method: &str,
    url: &str,
    bearer: &str,
    guest_token: Option<&str>,
) -> ureq::Request {
    let mut req = site_request(ctx, method, url, twitter_cookie_root(ctx.page))
        .set("Authorization", &bearer_value(bearer))
        .set("x-twitter-client-language", "en")
        .set("Accept", "application/json");
    if cookie_value(ctx.cookies, "auth_token").is_some() {
        req = req
            .set("x-twitter-auth-type", "OAuth2Session")
            .set("x-twitter-active-user", "yes");
        if let Some(ct0) = cookie_value(ctx.cookies, "ct0") {
            req = req.set("x-csrf-token", ct0);
        }
    } else if let Some(token) = guest_token {
        req = req.set("x-guest-token", token);
    }
    req
}

fn twitter_guest_token(ctx: &SiteCtx<'_>, bearer: &str) -> Result<String, String> {
    if cookie_value(ctx.cookies, "auth_token").is_some() {
        return Ok(String::new());
    }
    let req = twitter_headers(
        ctx,
        "POST",
        "https://api.x.com/1.1/guest/activate.json",
        bearer,
        None,
    );
    let v = json_answer(req.send_bytes(&[]), "guest-token")?;
    v["guest_token"]
        .as_str()
        .map(str::to_owned)
        .ok_or_else(|| "X did not return a guest token".into())
}

struct TwitterBootstrap {
    bearer: String,
    graphql_url: String,
    op_id: String,
    op_name: String,
    rest_id: String,
    static_vars: Value,
}

/// The current X web page embeds an early-GraphQL call with the current
/// operation id, endpoint, bearer token and server-selected variables.
/// Using that page data is much more durable than hard-coding a relay id.
fn twitter_bootstrap(html: &str, twid: &str) -> Option<TwitterBootstrap> {
    let needle = "\"opName\":\"TweetResultByRestId\"";
    let mut from = 0;
    while let Some(i) = html[from..].find(needle) {
        let at = from + i;
        let before = &html[..at];
        let start = before.rfind("{\"bearer\":")?;
        if at - start < 32_768 {
            if let Some(end) = matching_bracket(html, start) {
                if let Ok(v) = serde_json::from_str::<Value>(&html[start..=end]) {
                    let text = |key: &str| v[key].as_str().map(str::to_owned);
                    let (Some(bearer), Some(graphql_url), Some(op_id), Some(op_name)) = (
                        text("bearer"),
                        text("graphqlUrl"),
                        text("opId"),
                        text("opName"),
                    ) else {
                        from = at + needle.len();
                        continue;
                    };
                    if op_name == "TweetResultByRestId"
                        && op_id.bytes().all(|b| b.is_ascii_alphanumeric())
                        && graphql_url.starts_with("https://")
                    {
                        return Some(TwitterBootstrap {
                            bearer,
                            graphql_url,
                            op_id,
                            op_name,
                            rest_id: text("restId").unwrap_or_else(|| twid.to_string()),
                            static_vars: v["staticVars"].clone(),
                        });
                    }
                }
            }
        }
        from = at + needle.len();
    }
    None
}

fn fetch_text(ctx: &SiteCtx<'_>, url: &str, cookie_root: &str) -> Result<String, String> {
    let r = site_request(ctx, "GET", url, cookie_root)
        .call()
        .map_err(|e| e.to_string())?;
    read_response_text(r, 4 * 1024 * 1024)
}

fn encoded_query(pairs: &[(&str, String)]) -> String {
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in pairs {
        out.append_pair(k, v);
    }
    out.finish()
}

fn graphql_result<'a>(data: &'a Value) -> Result<&'a Value, String> {
    if let Some(err) = api_error_text(data) {
        return Err(format!("X API says: {err}"));
    }
    let mut result = data
        .pointer("/data/tweet_result_by_rest_id/result")
        .or_else(|| data.pointer("/data/tweetResult/result"))
        .ok_or_else(|| "X answer did not contain the tweet".to_string())?;
    if result["__typename"].as_str() == Some("TweetWithVisibilityResults") {
        result = result
            .get("tweet")
            .ok_or_else(|| "X answer did not contain the visibility-wrapped tweet".to_string())?;
    }
    if result.get("tombstone").is_some() {
        let cause = result
            .pointer("/tombstone/text/text")
            .and_then(Value::as_str)
            .unwrap_or("tweet unavailable");
        return Err(format!("X says: {cause}"));
    }
    if result["__typename"].as_str() == Some("TweetUnavailable") {
        let reason = result["reason"].as_str().unwrap_or("tweet unavailable");
        return Err(match reason {
            "NsfwLoggedOut" | "NsfwViewerHasNoStatedAge" => {
                "this NSFW post requires a signed-in X session".into()
            }
            "Protected" => "this protected post requires an authorized X session".into(),
            _ => format!("X says the post is unavailable: {reason}"),
        });
    }
    Ok(result)
}

fn height_in_media_url(url: &str) -> Option<u32> {
    let parsed = url::Url::parse(url).ok()?;
    for seg in parsed.path_segments()?.filter(|s| !s.is_empty()) {
        let Some((w, h)) = seg.split_once('x') else {
            continue;
        };
        if !w.is_empty()
            && !h.is_empty()
            && w.bytes().all(|b| b.is_ascii_digit())
            && h.bytes().all(|b| b.is_ascii_digit())
        {
            return h.parse().ok();
        }
    }
    None
}

fn push_media_row(rows: &mut Vec<SiteMedia>, row: SiteMedia) {
    if row.url.starts_with("https://") && !rows.iter().any(|r| r.url == row.url) {
        rows.push(row);
    }
}

fn collect_twitter_media(node: &Value, out: &mut Vec<Value>) {
    for arr in [
        node.get("media_entities2").and_then(Value::as_array),
        node.pointer("/legacy/extended_entities/media")
            .and_then(Value::as_array),
        node.pointer("/extended_entities/media")
            .and_then(Value::as_array),
    ]
    .into_iter()
    .flatten()
    {
        for media in arr {
            if media.is_object() && !out.iter().any(|m| *m == *media) {
                out.push(media.clone());
            }
        }
    }
    for key in [
        "quoted_status_result",
        "retweeted_status_result",
        "quoted_status",
        "retweeted_status",
    ] {
        if let Some(next) = node.get(key).and_then(|v| v.get("result").or(Some(v))) {
            if next.is_object() {
                collect_twitter_media(next, out);
            }
        }
    }
}

fn push_twitter_variant(
    mp4s: &mut Vec<SiteMedia>,
    streams: &mut Vec<SiteMedia>,
    url: &str,
    content_type: &str,
    bitrate: Option<u64>,
) {
    let ct = content_type.to_ascii_lowercase();
    if ct.contains("mpegurl") || url.contains(".m3u8") {
        push_media_row(
            streams,
            SiteMedia {
                url: url.to_string(),
                label: "HLS stream".into(),
                kind: "hls",
                height: None,
                lang: None,
            },
        );
    } else if ct.starts_with("video/mp4") || url.contains(".mp4") {
        let h = height_in_media_url(url);
        let kbps = bitrate.map(|n| n / 1000);
        let label = h
            .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
            .or_else(|| kbps.map(|k| format!("MP4 {k} kbps")))
            .unwrap_or_else(|| "MP4".into());
        push_media_row(mp4s, mp4_row(url.to_string(), label, h));
    }
}

fn finish_twitter_rows(mut mp4s: Vec<SiteMedia>, streams: Vec<SiteMedia>) -> Vec<SiteMedia> {
    mp4s.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    mp4s.extend(streams);
    mp4s
}

/// The variants in X's `video_info`: progressive MP4 files plus the HLS
/// playlist. Progressive rows are ordered best-first.
pub fn twitter_rows_from_result(result: &Value) -> Vec<SiteMedia> {
    let mut media = vec![];
    collect_twitter_media(result, &mut media);
    let mut mp4s = vec![];
    let mut streams = vec![];
    for m in media {
        if m["type"].as_str() == Some("photo") {
            continue;
        }
        for v in m
            .pointer("/video_info/variants")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            let Some(u) = v["url"].as_str() else {
                continue;
            };
            push_twitter_variant(
                &mut mp4s,
                &mut streams,
                u,
                v["content_type"].as_str().unwrap_or(""),
                v["bitrate"].as_u64(),
            );
        }
    }
    finish_twitter_rows(mp4s, streams)
}

fn twitter_card_value(result: &Value, wanted: &str) -> Option<String> {
    for binding in result
        .pointer("/card/legacy/binding_values")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if binding["key"].as_str() != Some(wanted) {
            continue;
        }
        let value = &binding["value"];
        if let Some(s) = value["string_value"].as_str() {
            return Some(s.to_string());
        }
        if let Some(s) = value.pointer("/image_value/url").and_then(Value::as_str) {
            return Some(s.to_string());
        }
    }
    None
}

fn twitter_card_hls_rows(result: &Value) -> Vec<SiteMedia> {
    let mut rows = vec![];
    for key in ["player_hls_url", "cover_player_hls_url"] {
        if let Some(u) = twitter_card_value(result, key) {
            push_media_row(
                &mut rows,
                SiteMedia {
                    url: u,
                    label: "HLS stream".into(),
                    kind: "hls",
                    height: None,
                    lang: None,
                },
            );
        }
    }
    rows
}

fn twitter_card_vmap_urls(result: &Value) -> Vec<String> {
    let mut urls = vec![];
    for key in [
        "player_stream_url",
        "player_url",
        "amplify_url_vmap",
        "cover_player_stream_url",
        "cover_player_url",
    ] {
        if let Some(u) = twitter_card_value(result, key) {
            if u.contains(".vmap") && !urls.contains(&u) {
                urls.push(u);
            }
        }
    }
    urls
}

fn percent_decode(s: &str) -> String {
    let hex = |b: u8| -> Option<u8> {
        match b {
            b'0'..=b'9' => Some(b - b'0'),
            b'a'..=b'f' => Some(b - b'a' + 10),
            b'A'..=b'F' => Some(b - b'A' + 10),
            _ => None,
        }
    };
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(h), Some(l)) = (hex(bytes[i + 1]), hex(bytes[i + 2])) {
                out.push(h * 16 + l);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// X card videos point at a VMAP document. Its `videoVariant` attributes
/// are percent-encoded MP4/HLS addresses; the single MediaFile usually
/// duplicates the best MP4 variant.
pub fn twitter_rows_from_vmap(xml: &str) -> Vec<SiteMedia> {
    let Ok(doc) = roxmltree::Document::parse(xml) else {
        return vec![];
    };
    let mut mp4s = vec![];
    let mut streams = vec![];
    for node in doc
        .descendants()
        .filter(|n| n.is_element() && n.tag_name().name() == "videoVariant")
    {
        let Some(encoded) = node.attribute("url") else {
            continue;
        };
        let url = percent_decode(encoded);
        let bitrate = node
            .attribute("bit_rate")
            .or_else(|| node.attribute("bitrate"))
            .and_then(|v| v.parse().ok());
        push_twitter_variant(
            &mut mp4s,
            &mut streams,
            &url,
            node.attribute("content_type").unwrap_or(""),
            bitrate,
        );
    }
    finish_twitter_rows(mp4s, streams)
}

fn twitter_vmap_rows(ctx: &SiteCtx<'_>, url: &str) -> Result<Vec<SiteMedia>, String> {
    let r = site_request(ctx, "GET", url, twitter_cookie_root(ctx.page))
        .call()
        .map_err(|e| e.to_string())?;
    let text = read_response_text(r, 1024 * 1024)?;
    Ok(twitter_rows_from_vmap(&text))
}

/// Ordinary tweet media plus card video rows. Card VMAP failures are not
/// fatal when the card already exposed an HLS address or the tweet had media.
fn twitter_rows_for_result(ctx: &SiteCtx<'_>, result: &Value) -> Vec<SiteMedia> {
    let mut rows = twitter_rows_from_result(result);
    rows.extend(twitter_card_hls_rows(result));
    let mut errors = vec![];
    for url in twitter_card_vmap_urls(result) {
        match twitter_vmap_rows(ctx, &url) {
            Ok(vrows) => rows.extend(vrows),
            Err(e) => errors.push(e),
        }
    }
    let mut unique: Vec<SiteMedia> = vec![];
    for row in rows {
        push_media_row(&mut unique, row);
    }
    unique.sort_by_key(|r| {
        (
            if r.kind == "mp4" { 0 } else { 1 },
            std::cmp::Reverse(r.height.unwrap_or(0)),
        )
    });
    unique
}

fn twitter_dynamic_rows(
    ctx: &SiteCtx<'_>,
    boot: &TwitterBootstrap,
) -> Result<Vec<SiteMedia>, String> {
    let guest = twitter_guest_token(ctx, &boot.bearer)?;
    let mut vars = if boot.static_vars.is_object() {
        boot.static_vars.clone()
    } else {
        serde_json::json!({})
    };
    vars["restId"] = Value::String(boot.rest_id.clone());
    let query = encoded_query(&[("variables", vars.to_string())]);
    let url = format!(
        "{}/{}/{}?{}",
        boot.graphql_url.trim_end_matches('/'),
        boot.op_id,
        boot.op_name,
        query
    );
    let req = twitter_headers(ctx, "GET", &url, &boot.bearer, Some(&guest));
    let data = json_answer(req.call(), "GraphQL")?;
    Ok(twitter_rows_for_result(ctx, graphql_result(&data)?))
}

/// The older, yt-dlp-style TweetResultByRestId operation. X still answered
/// it at implementation time; it is a fallback when page HTML does not carry
/// the current bootstrap operation.
fn twitter_legacy_rows(ctx: &SiteCtx<'_>, twid: &str) -> Result<Vec<SiteMedia>, String> {
    use serde_json::json;
    let guest = twitter_guest_token(ctx, TWITTER_AUTH)?;
    let variables = json!({
        "tweetId": twid,
        "withCommunity": false,
        "includePromotedContent": false,
        "withVoice": false,
    });
    let features = json!({
        "creator_subscriptions_tweet_preview_api_enabled": true,
        "tweetypie_unmention_optimization_enabled": true,
        "responsive_web_edit_tweet_api_enabled": true,
        "graphql_is_translatable_rweb_tweet_is_translatable_enabled": true,
        "view_counts_everywhere_api_enabled": true,
        "longform_notetweets_consumption_enabled": true,
        "responsive_web_twitter_article_tweet_consumption_enabled": false,
        "tweet_awards_web_tipping_enabled": false,
        "freedom_of_speech_not_reach_fetch_enabled": true,
        "standardized_nudges_misinfo": true,
        "tweet_with_visibility_results_prefer_gql_limited_actions_policy_enabled": true,
        "longform_notetweets_rich_text_read_enabled": true,
        "longform_notetweets_inline_media_enabled": true,
        "responsive_web_graphql_exclude_directive_enabled": true,
        "verified_phone_label_enabled": false,
        "responsive_web_media_download_video_enabled": false,
        "responsive_web_graphql_skip_user_profile_image_extensions_enabled": false,
        "responsive_web_graphql_timeline_navigation_enabled": true,
        "responsive_web_enhance_cards_enabled": false,
    });
    let toggles = json!({"withArticleRichContentState": false});
    let query = encoded_query(&[
        ("variables", variables.to_string()),
        ("features", features.to_string()),
        ("fieldToggles", toggles.to_string()),
    ]);
    let url = format!(
        "https://x.com/i/api/graphql/2ICDjqPd81tulZcYrtpTuQ/TweetResultByRestId?{query}"
    );
    let req = twitter_headers(ctx, "GET", &url, TWITTER_AUTH, Some(&guest));
    let data = json_answer(req.call(), "GraphQL")?;
    Ok(twitter_rows_for_result(ctx, graphql_result(&data)?))
}

fn twitter_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let twid = twitter_id(ctx.page).ok_or("no X/Twitter post id in the address")?;
    let browser_boot = ctx
        .html
        .and_then(|html| twitter_bootstrap(html, &twid));
    let boot = match browser_boot {
        Some(b) => Some(b),
        None => fetch_text(ctx, ctx.page, twitter_cookie_root(ctx.page))
            .ok()
            .as_deref()
            .and_then(|html| twitter_bootstrap(html, &twid)),
    };
    let mut first_err = None;
    if let Some(boot) = boot {
        match twitter_dynamic_rows(ctx, &boot) {
            Ok(rows) if !rows.is_empty() => return Ok(rows),
            Ok(_) => {}
            Err(e) => first_err = Some(e),
        }
    }
    match twitter_legacy_rows(ctx, &twid) {
        Ok(rows) if !rows.is_empty() => Ok(rows),
        Ok(_) => Err(first_err.unwrap_or_else(|| "no downloadable video found in this post".into())),
        Err(e) => Err(first_err.unwrap_or(e)),
    }
}

// -------------------------------------------------------------- Pinterest

fn pinterest_host(host: &str) -> bool {
    let host = host.trim_end_matches('.').to_ascii_lowercase();
    host.split('.').any(|part| part == "pinterest")
}

fn pinterest_pin_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    if seg.first() != Some(&"pin") {
        return None;
    }
    let slug = seg.get(1)?;
    let id = slug.rsplit("--").next().unwrap_or(slug);
    (id.len() >= 5 && id.bytes().all(|b| b.is_ascii_digit())).then(|| id.to_string())
}

fn pinterest_video_lists<'a>(v: &'a Value, out: &mut Vec<&'a Value>) {
    if let Some(obj) = v.as_object() {
        if obj.get("video_list").is_some_and(|list| list.is_object()) {
            out.push(&obj["video_list"]);
        }
        for child in obj.values() {
            pinterest_video_lists(child, out);
        }
    } else if let Some(arr) = v.as_array() {
        for child in arr {
            pinterest_video_lists(child, out);
        }
    }
}

/// Pinterest's unauthenticated Pin resource. Ordinary pins carry
/// `videos.video_list`; story pins nest the same shape inside their pages.
fn pinterest_rows_from_data(data: &Value) -> Vec<SiteMedia> {
    let mut lists = vec![];
    pinterest_video_lists(data, &mut lists);
    let mut mp4s: Vec<SiteMedia> = vec![];
    let mut streams: Vec<SiteMedia> = vec![];
    for list in lists {
        let Some(obj) = list.as_object() else { continue };
        for (key, format) in obj {
            let Some(u) = format["url"].as_str().filter(|u| u.starts_with("https://")) else {
                continue;
            };
            let lower_key = key.to_ascii_lowercase();
            if lower_key.contains("hls") || u.to_ascii_lowercase().contains(".m3u8") {
                push_media_row(&mut streams, SiteMedia {
                    url: u.into(),
                    label: "HLS stream".into(),
                    kind: "hls",
                    height: None,
                    lang: None,
                });
            } else {
                let h = format["height"].as_u64().map(|n| n as u32);
                let label = h
                    .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
                    .unwrap_or_else(|| "MP4".into());
                push_media_row(&mut mp4s, mp4_row(u.into(), label, h));
            }
        }
    }
    mp4s.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    mp4s.extend(streams);
    mp4s
}

fn pinterest_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let id = pinterest_pin_id(ctx.page).ok_or("no Pinterest pin id in the address")?;
    let options = serde_json::json!({"options": {"field_set_key": "unauth_react_main_pin", "id": id}}).to_string();
    let query = encoded_query(&[("data", options)]);
    let api = format!("https://www.pinterest.com/resource/PinResource/get/?{query}");
    let req = site_request(ctx, "GET", &api, "pinterest.com")
        .set("Accept", "application/json")
        .set("X-Pinterest-PWS-Handler", "www/[username].js");
    let data = json_answer(req.call(), "Pinterest API")?;
    let response = &data["resource_response"];
    if response["status"].as_str().is_some_and(|s| s != "success") {
        return Err(response["message"].as_str().unwrap_or("Pinterest pin unavailable").into());
    }
    let rows = pinterest_rows_from_data(&response["data"]);
    if rows.is_empty() {
        return Err("no downloadable Pinterest video found in this pin".into());
    }
    Ok(rows)
}

// -------------------------------------------------------------- BitChute

fn bitchute_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    let id = match seg.as_slice() {
        ["video" | "embed", id] => *id,
        ["torrent", _, file] => file.strip_suffix(".webtorrent").unwrap_or(file),
        _ => return None,
    };
    (!id.is_empty()
        && id.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')))
    .then(|| id.to_string())
}

/// BitChute's current beta API returns one media address for a public id.
/// It is normally a progressive seed MP4; live streams can be HLS.
fn bitchute_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let id = bitchute_id(ctx.page).ok_or("no BitChute video id in the address")?;
    let body = serde_json::json!({"video_id": id}).to_string();
    let req = site_request(ctx, "POST", "https://api.bitchute.com/api/beta/video/media", "bitchute.com")
        .set("Accept", "application/json")
        .set("Content-Type", "application/json");
    let data = json_answer(req.send_string(&body), "BitChute API")?;
    let media = data["media_url"]
        .as_str()
        .filter(|u| u.starts_with("https://"))
        .ok_or("BitChute did not return a media address")?;
    let lower = media.to_ascii_lowercase();
    Ok(vec![if lower.contains(".m3u8") {
        SiteMedia {
            url: media.into(),
            label: "HLS stream".into(),
            kind: "hls",
            height: None,
            lang: None,
        }
    } else {
        mp4_row(media.into(), "MP4".into(), None)
    }])
}

// -------------------------------------------------------------- SoundCloud

static SOUNDCLOUD_CLIENT_ID: std::sync::Mutex<Option<String>> = std::sync::Mutex::new(None);

/// SoundCloud rotates its public web `client_id`; yt-dlp discovers it the
/// same way: scan the application's script bundles, newest first. The
/// native host process keeps the answer for later page extractions.
fn soundcloud_client_id_in_script(script: &str) -> Option<String> {
    let bytes = script.as_bytes();
    let mut pos = 0;
    while let Some(i) = script[pos..].find("client_id") {
        let mut at = pos + i + "client_id".len();
        while at < bytes.len() && bytes[at].is_ascii_whitespace() {
            at += 1;
        }
        if at < bytes.len() && bytes[at] == b':' {
            at += 1;
            while at < bytes.len() && bytes[at].is_ascii_whitespace() {
                at += 1;
            }
            if at < bytes.len() && (bytes[at] == b'"' || bytes[at] == b'\'') {
                let start = at + 1;
                let end = start + 32;
                if end <= bytes.len() {
                    let candidate = &script[start..end];
                    if candidate.bytes().all(|b| b.is_ascii_alphanumeric()) {
                        return Some(candidate.to_string());
                    }
                }
            }
        }
        pos += i + "client_id".len();
    }
    None
}

fn html_script_srcs(html: &str) -> Vec<String> {
    let lower = html.to_ascii_lowercase();
    let mut out = vec![];
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("<script") {
        let start = pos + i;
        let end = lower[start..]
            .find('>')
            .map(|n| start + n + 1)
            .unwrap_or(html.len());
        if let Some(src) = html_tag_attr(&html[start..end], "src") {
            if !out.contains(&src) {
                out.push(src);
            }
        }
        pos = end;
    }
    out
}

fn absolute_url(base: &str, link: &str) -> Option<String> {
    if let Some(rest) = link.strip_prefix("//") {
        return url::Url::parse(base)
            .ok()
            .map(|b| format!("{}:{rest}", b.scheme()));
    }
    url::Url::parse(base).ok()?.join(link).ok().map(|u| u.to_string())
}

fn fetch_text_limit(ctx: &SiteCtx<'_>, url: &str, cookie_root: &str, limit: u64) -> Result<String, String> {
    let r = site_request(ctx, "GET", url, cookie_root)
        .call()
        .map_err(|e| e.to_string())?;
    read_response_text(r, limit)
}

fn discover_soundcloud_client_id(ctx: &SiteCtx<'_>) -> Result<String, String> {
    let home = fetch_text(ctx, "https://soundcloud.com/", "soundcloud.com")?;
    let mut scripts = html_script_srcs(&home);
    scripts.reverse();
    for src in scripts {
        let Some(url) = absolute_url("https://soundcloud.com/", &src) else {
            continue;
        };
        let host = crate::util::host_of(&url);
        if !host_within(&host, "sndcdn.com") && !host_within(&host, "soundcloud.com") {
            continue;
        }
        // The current bundle is a few MiB. A truncated answer must not be
        // mistaken for an absent id, so this uses a wider cap than pages.
        if let Ok(script) = fetch_text_limit(ctx, &url, "soundcloud.com", 8 * 1024 * 1024) {
            if let Some(id) = soundcloud_client_id_in_script(&script) {
                return Ok(id);
            }
        }
    }
    Err("SoundCloud did not expose its web client id".into())
}

fn soundcloud_client_id(ctx: &SiteCtx<'_>, refresh: bool) -> Result<String, String> {
    if !refresh {
        if let Some(id) = SOUNDCLOUD_CLIENT_ID.lock().ok().and_then(|c| c.clone()) {
            return Ok(id);
        }
    }
    let id = discover_soundcloud_client_id(ctx)?;
    if let Ok(mut cache) = SOUNDCLOUD_CLIENT_ID.lock() {
        *cache = Some(id.clone());
    }
    Ok(id)
}

fn clear_soundcloud_client_id() {
    if let Ok(mut cache) = SOUNDCLOUD_CLIENT_ID.lock() {
        *cache = None;
    }
}

fn append_query(url: &str, pairs: &[(&str, String)]) -> String {
    if pairs.is_empty() {
        return url.to_string();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    format!("{url}{sep}{}", encoded_query(pairs))
}

fn soundcloud_api_json(
    ctx: &SiteCtx<'_>,
    url: &str,
    extra: &[(&str, String)],
) -> Result<Value, String> {
    for attempt in 0..2 {
        let client = soundcloud_client_id(ctx, attempt == 1)?;
        let mut pairs = vec![("client_id", client)];
        pairs.extend_from_slice(extra);
        let full = append_query(url, &pairs);
        let mut req = site_request(ctx, "GET", &full, "soundcloud.com")
            .set("Accept", "application/json");
        if let Some(token) = cookie_value(ctx.cookies, "oauth_token") {
            req = req.set("Authorization", &format!("OAuth {token}"));
        }
        let result = req.call();
        let stale = matches!(
            &result,
            Err(ureq::Error::Status(401, _)) | Err(ureq::Error::Status(403, _))
        );
        if stale && attempt == 0 {
            clear_soundcloud_client_id();
            continue;
        }
        return json_answer(result, "SoundCloud API");
    }
    Err("SoundCloud API request failed".into())
}

/// The public track URL forms yt-dlp accepts: normal uploader/title
/// pages, optional `/s-…` share tokens and direct API track URLs.
fn soundcloud_target(page: &str) -> Option<(String, Option<String>, Vec<(&'static str, String)>)> {
    let u = url::Url::parse(page).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    if host == "api.soundcloud.com" || host == "api-v2.soundcloud.com" {
        let i = seg.iter().position(|s| *s == "tracks")?;
        let raw_id = seg.get(i + 1)?;
        let id = raw_id
            .strip_prefix("soundcloud%3Atracks%3A")
            .or_else(|| raw_id.strip_prefix("soundcloud:tracks:"))
            .unwrap_or(raw_id);
        if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        let secret = u.query_pairs().find(|(k, _)| k == "secret_token").map(|(_, v)| v.into_owned());
        let extra = secret
            .clone()
            .map(|s| vec![("secret_token", s)])
            .unwrap_or_default();
        return Some((format!("https://api-v2.soundcloud.com/tracks/{id}"), secret, extra));
    }
    if !host_within(&host, "soundcloud.com") || seg.len() < 2 {
        return None;
    }
    if seg[0] == "stations"
        || matches!(
            seg[1],
            "tracks" | "albums" | "sets" | "reposts" | "likes" | "spotlight" | "comments"
        )
    {
        return None;
    }
    let secret = seg.get(2).and_then(|s| {
        (!matches!(*s, "albums" | "sets" | "recommended")).then(|| (*s).to_string())
    });
    let mut resolve = format!("https://soundcloud.com/{}/{}", seg[0], seg[1]);
    if let Some(s) = &secret {
        resolve.push('/');
        resolve.push_str(s);
    }
    let extra = vec![("url", resolve)];
    Some(("https://api-v2.soundcloud.com/resolve".into(), secret, extra))
}

fn soundcloud_codec(mime: &str, preset: &str) -> String {
    let lower = mime.to_ascii_lowercase();
    if let Some(i) = lower.find("codecs=\"") {
        let start = i + 8;
        if let Some(end) = lower[start..].find('"') {
            return lower[start..start + end].to_string();
        }
    }
    if lower.contains("mpeg") || preset.contains("mp3") {
        "mp3".into()
    } else if lower.contains("mp4") || preset.contains("aac") {
        "mp4a".into()
    } else if lower.contains("opus") || preset.contains("opus") {
        "opus".into()
    } else {
        preset.split('_').next().unwrap_or("audio").to_string()
    }
}

fn soundcloud_direct_kind(codec: &str) -> &'static str {
    if codec.starts_with("mp4a") || codec.starts_with("aac") {
        "m4a"
    } else if codec.starts_with("opus") {
        "opus"
    } else if codec.starts_with("mp3") {
        "mp3"
    } else {
        "audio"
    }
}

/// Resolve a track through SoundCloud's public API and turn every clear
/// transcoding into a row. Encrypted formats are intentionally skipped. A
/// signed-in browser's `oauth_token` cookie is used as the web client's
/// OAuth token, so entitled downloads use the user's own session.
fn soundcloud_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let (endpoint, secret, extra) =
        soundcloud_target(ctx.page).ok_or("no SoundCloud track in the address")?;
    let info = soundcloud_api_json(ctx, &endpoint, &extra)?;
    let id = info["id"]
        .as_u64()
        .map(|n| n.to_string())
        .or_else(|| info["id"].as_str().map(str::to_owned))
        .ok_or("SoundCloud answer did not identify the track")?;
    let mut query = vec![];
    if let Some(secret) = secret.as_ref() {
        query.push(("secret_token", secret.clone()));
    }

    let mut rows: Vec<SiteMedia> = vec![];
    if info["downloadable"].as_bool() == Some(true)
        && info["has_downloads_left"].as_bool() == Some(true)
    {
        let download = format!("https://api-v2.soundcloud.com/tracks/{id}/download");
        if let Ok(data) = soundcloud_api_json(ctx, &download, &query) {
            if let Some(u) = data["redirectUri"].as_str().filter(|u| u.starts_with("https://")) {
                rows.push(SiteMedia {
                    url: u.to_string(),
                    label: "Original audio".into(),
                    kind: "audio",
                    height: None,
                    lang: None,
                });
            }
        }
    }

    let mut saw_drm = false;
    let mut errors = vec![];
    for t in info
        .pointer("/media/transcodings")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let Some(api) = t["url"].as_str().filter(|u| u.starts_with("https://")) else {
            continue;
        };
        let preset = t["preset"].as_str().unwrap_or("audio");
        if preset.starts_with("abr_") {
            continue;
        }
        let mut protocol = t["format"]["protocol"].as_str().unwrap_or("http").to_string();
        if protocol.starts_with("ctr-") || protocol.starts_with("cbc-") {
            saw_drm = true;
            continue;
        }
        if protocol == "progressive" {
            protocol = "http".into();
        }
        if protocol == "encrypted-hls" || api.contains("/encrypted-hls") {
            saw_drm = true;
            continue;
        }
        if protocol != "hls" && api.contains("/hls") {
            protocol = "hls".into();
        }
        let data = match soundcloud_api_json(ctx, api, &query) {
            Ok(v) => v,
            Err(e) => {
                errors.push(e);
                continue;
            }
        };
        let Some(media) = data["url"].as_str().filter(|u| u.starts_with("https://")) else {
            continue;
        };
        if rows.iter().any(|r| r.url == media) {
            continue;
        }
        let mime = t["format"]["mime_type"].as_str().unwrap_or("");
        let codec = soundcloud_codec(mime, preset);
        let premium = t["quality"].as_str() == Some("hq");
        let base = match codec.as_str() {
            c if c.starts_with("mp4a") => "AAC",
            c if c.starts_with("opus") => "Opus",
            c if c.starts_with("mp3") => "MP3",
            _ => "Audio",
        };
        let bitrate = preset
            .rsplit('_')
            .next()
            .filter(|s| s.ends_with('k'))
            .map(|s| format!(" {s}"))
            .unwrap_or_default();
        let label = if protocol == "hls" {
            format!("HLS {base}{bitrate}{}", if premium { " · premium" } else { "" })
        } else {
            format!("{base}{bitrate}{}", if premium { " · premium" } else { "" })
        };
        rows.push(SiteMedia {
            url: media.to_string(),
            label,
            kind: if protocol == "hls" { "hls" } else { soundcloud_direct_kind(&codec) },
            height: None,
            lang: None,
        });
    }
    if rows.is_empty() {
        if saw_drm {
            return Err("this SoundCloud track only exposes protected streams".into());
        }
        if let Some(e) = errors.pop() {
            return Err(e);
        }
        return Err("no downloadable SoundCloud audio found".into());
    }
    Ok(rows)
}
// -------------------------------------------------------------- Reddit

fn reddit_api_url(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let path = u.path().trim_end_matches('/');
    if !path.contains("/comments/") {
        return None;
    }
    Some(format!("https://www.reddit.com{path}/.json"))
}

fn reddit_video_id(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    if !host_within(u.host_str()?, "v.redd.it") {
        return None;
    }
    let id = u.path_segments()?.find(|s| !s.is_empty())?;
    (!id.is_empty()).then(|| id.to_string())
}

fn reddit_video_from_post(post: &Value) -> Option<&Value> {
    for key in ["secure_media", "media"] {
        if let Some(rv) = post.pointer(&format!("/{key}/reddit_video")) {
            if rv.is_object() {
                return Some(rv);
            }
        }
    }
    for parent in post["crosspost_parent_list"]
        .as_array()
        .into_iter()
        .flatten()
    {
        for key in ["secure_media", "media"] {
            if let Some(rv) = parent.pointer(&format!("/{key}/reddit_video")) {
                if rv.is_object() {
                    return Some(rv);
                }
            }
        }
    }
    None
}

fn reddit_url(v: &Value, key: &str) -> Option<String> {
    let raw = v[key].as_str()?;
    let u = html_unescape(raw);
    u.starts_with("https://").then_some(u)
}

fn html_tag_attr(tag: &str, key: &str) -> Option<String> {
    let lower = tag.to_ascii_lowercase();
    let needle = format!("{}=", key.to_ascii_lowercase());
    let start = lower.find(&needle)? + needle.len();
    let bytes = tag.as_bytes();
    let mut i = start;
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= bytes.len() {
        return None;
    }
    let (value, end) = if bytes[i] == b'\'' || bytes[i] == b'"' {
        let quote = bytes[i];
        i += 1;
        let end = bytes[i..].iter().position(|b| *b == quote)? + i;
        (&tag[i..end], end)
    } else {
        let end = bytes[i..]
            .iter()
            .position(|b| b.is_ascii_whitespace() || *b == b'>')
            .map(|n| n + i)
            .unwrap_or(bytes.len());
        (&tag[i..end], end)
    };
    let _ = end;
    (!value.is_empty()).then(|| html_unescape(value))
}

/// The current Reddit web page renders hosted videos as a
/// `<shreddit-player src="…HLSPlaylist.m3u8…" caption-url="…">` element.
/// Reading it is a useful browser-HTML fallback because Reddit's JSON API
/// aggressively blocks anonymous non-browser clients.
fn reddit_rows_from_html(html: &str) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("<shreddit-player") {
        let start = pos + i;
        let end = lower[start..]
            .find('>')
            .map(|n| start + n + 1)
            .unwrap_or(html.len());
        let tag = &html[start..end];
        if let Some(u) = html_tag_attr(tag, "src") {
            if u.contains("HLSPlaylist.m3u8") && !rows.iter().any(|r| r.url == u) {
                rows.push(SiteMedia {
                    url: u,
                    label: "HLS stream".into(),
                    kind: "hls",
                    height: None,
                    lang: None,
                });
            }
        }
        if let Some(u) = html_tag_attr(tag, "caption-url") {
            if u.starts_with("https://") && !rows.iter().any(|r| r.url == u) {
                rows.push(SiteMedia {
                    url: u,
                    label: "VTT EN · English".into(),
                    kind: "subtitle",
                    height: None,
                    lang: Some("en".into()),
                });
            }
        }
        pos = end;
    }
    rows
}

/// Reddit's public post JSON. Hosted videos expose a video-only fallback
/// MP4 plus HLS/DASH playlists; the HLS playlist carries its audio
/// renditions, which WDM's normal HLS path downloads and muxes.
fn reddit_rows_from_post(post: &Value) -> Vec<SiteMedia> {
    let mut rows = vec![];
    let Some(rv) = reddit_video_from_post(post) else {
        return rows;
    };
    let fallback = reddit_url(rv, "fallback_url");
    let id = fallback
        .as_deref()
        .and_then(reddit_video_id)
        .unwrap_or_default();
    if let Some(u) = fallback {
        let h = rv["height"].as_u64().map(|n| n as u32);
        let label = h
            .map(|h| format!("MP4 {} · video only", crate::dash::quality_name(h)))
            .unwrap_or_else(|| "MP4 · video only".into());
        rows.push(mp4_row(u, label, h));
    }
    let hls = reddit_url(rv, "hls_url")
        .or_else(|| (!id.is_empty()).then(|| format!("https://v.redd.it/{id}/HLSPlaylist.m3u8")));
    if let Some(u) = hls {
        rows.push(SiteMedia {
            url: u,
            label: "HLS stream".into(),
            kind: "hls",
            height: None,
            lang: None,
        });
    }
    let dash = reddit_url(rv, "dash_url")
        .or_else(|| (!id.is_empty()).then(|| format!("https://v.redd.it/{id}/DASHPlaylist.mpd")));
    if let Some(u) = dash {
        rows.push(SiteMedia {
            url: u,
            label: "DASH stream".into(),
            kind: "dash",
            height: None,
            lang: None,
        });
    }
    rows
}

fn reddit_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let mut rows = ctx.html.map(reddit_rows_from_html).unwrap_or_default();
    let mut first_err = None;
    if let Some(api) = reddit_api_url(ctx.page) {
        let req = site_request(ctx, "GET", &api, "reddit.com").set("Accept", "application/json");
        match json_answer(req.call(), "Reddit post") {
            Ok(data) => {
                if let Some(post) = data.pointer("/0/data/children/0/data") {
                    for row in reddit_rows_from_post(post) {
                        if !rows.iter().any(|r| r.url == row.url) {
                            rows.push(row);
                        }
                    }
                }
            }
            Err(e) => first_err = Some(e),
        }
    }
    if rows.is_empty() {
        return Err(first_err.unwrap_or_else(|| "no Reddit-hosted video found in this post".into()));
    }
    Ok(rows)
}

// -------------------------------------------------------------- Rumble

fn rumble_embed_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    if seg.first() != Some(&"embed") {
        return None;
    }
    let last = seg.get(1)?;
    let id = last.rsplit('.').next().unwrap_or(last);
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_string())
}

/// Public Rumble pages name a different slug id; the playable embed id is
/// in the page's JSON-LD `embedUrl`. Scan the HTML rather than depending
/// on one exact script shape, accepting escaped slashes too.
fn rumble_embed_from_html(html: &str) -> Option<String> {
    let norm = html.replace("\\/", "/");
    let lower = norm.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("rumble.com/embed/") {
        let start = pos + i + "rumble.com/embed/".len();
        let end = norm[start..]
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '.'))
            .map(|n| start + n)
            .unwrap_or(norm.len());
        let raw = &norm[start..end];
        let id = raw.rsplit('.').next().unwrap_or(raw);
        if !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()) {
            return Some(id.to_string());
        }
        pos = end.max(start + 1);
    }
    None
}

fn rumble_push_file(rows: &mut Vec<SiteMedia>, format_type: &str, info: &Value, fallback_h: Option<u32>) {
    let Some(u) = info["url"].as_str() else { return };
    if !u.starts_with("https://") || rows.iter().any(|r| r.url == u) {
        return;
    }
    let meta = &info["meta"];
    let h = meta["h"]
        .as_u64()
        .map(|n| n as u32)
        .or_else(|| meta["h"].as_str().and_then(|s| s.parse().ok()))
        .or(fallback_h);
    match format_type {
        "mp4" => {
            let label = h
                .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
                .unwrap_or_else(|| "MP4".into());
            rows.push(mp4_row(u.into(), label, h));
        }
        "webm" => {
            let label = h
                .map(|h| format!("WebM {}", crate::dash::quality_name(h)))
                .unwrap_or_else(|| "WebM".into());
            rows.push(SiteMedia {
                url: u.into(),
                label,
                kind: "webm",
                height: h,
                lang: None,
            });
        }
        "hls" => rows.push(SiteMedia {
            url: u.into(),
            label: "HLS stream".into(),
            kind: "hls",
            height: None,
            lang: None,
        }),
        _ => {}
    }
}

fn rumble_rows_from_embed(video: &Value) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    if let Some(ua) = video["ua"].as_object() {
        for (format_type, format_info) in ua {
            if matches!(format_type.as_str(), "tar" | "timeline") {
                continue;
            }
            if let Some(list) = format_info.as_array() {
                for info in list {
                    rumble_push_file(&mut rows, format_type, info, None);
                }
            } else if let Some(by_height) = format_info.as_object() {
                for (height, info) in by_height {
                    rumble_push_file(&mut rows, format_type, info, height.parse().ok());
                }
            }
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    rows
}

fn rumble_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let id = match rumble_embed_id(ctx.page) {
        Some(id) => id,
        None => {
            let owned;
            let html = match ctx.html {
                Some(h) => h,
                None => {
                    owned = fetch_text(ctx, ctx.page, "rumble.com")
                        .map_err(|e| format!("Rumble page unavailable: {e}"))?;
                    &owned
                }
            };
            rumble_embed_from_html(html).ok_or("no Rumble embed id found on the page")?
        }
    };
    let api = format!("https://rumble.com/embedJS/u3/?request=video&ver=2&v={id}");
    let data = get_json(ctx, &api, "rumble.com")?;
    let rows = rumble_rows_from_embed(&data);
    if rows.is_empty() {
        return Err("no downloadable Rumble media found in the embed metadata".into());
    }
    Ok(rows)
}

// -------------------------------------------------------------- Streamable

fn streamable_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    let id = match seg.as_slice() {
        [one] => *one,
        ["e" | "s", rest @ ..] => rest.last()?,
        _ => return None,
    };
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric())).then(|| id.to_string())
}

/// Streamable's public ajax metadata: progressive MP4 files keyed by
/// quality names, exactly the small API yt-dlp uses for this site.
fn streamable_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let id = streamable_id(ctx.page).ok_or("no Streamable video id in the address")?;
    let api = format!("https://ajax.streamable.com/videos/{id}");
    let data = get_json(ctx, &api, "streamable.com")?;
    if data["status"].as_u64() != Some(2) {
        return Err("this Streamable video is unavailable or still processing".into());
    }
    let mut rows: Vec<SiteMedia> = vec![];
    if let Some(files) = data["files"].as_object() {
        for (name, f) in files {
            let Some(raw) = f["url"].as_str() else { continue };
            let u = if let Some(rest) = raw.strip_prefix("//") {
                format!("https:{rest}")
            } else {
                raw.to_string()
            };
            if !u.starts_with("https://") || rows.iter().any(|r| r.url == u) {
                continue;
            }
            let h = f["height"].as_u64().map(|n| n as u32);
            let label = h
                .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
                .unwrap_or_else(|| format!("MP4 {name}"));
            rows.push(mp4_row(u, label, h));
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    if rows.is_empty() {
        return Err("no Streamable MP4 files in the metadata".into());
    }
    Ok(rows)
}

// -------------------------------------------------------------- Twitch

fn twitch_vod_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    for (key, value) in u.query_pairs() {
        if matches!(key.as_ref(), "video" | "vodID") {
            let digits = value.trim_start_matches('v');
            if !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit()) {
                return Some(digits.into());
            }
        }
    }
    let seg: Vec<&str> = u.path_segments()?.collect();
    for i in 0..seg.len().saturating_sub(1) {
        if matches!(seg[i], "videos" | "video" | "v") && seg[i + 1].chars().all(|c| c.is_ascii_digit()) {
            return Some(seg[i + 1].into());
        }
    }
    None
}

fn twitch_playlist_url(vod: &str, token: &str, signature: &str) -> String {
    let query = encoded_query(&[
        ("allow_source", "true".into()),
        ("allow_audio_only", "true".into()),
        ("allow_spectre", "true".into()),
        ("p", "4167053".into()),
        ("platform", "web".into()),
        ("player", "twitchweb".into()),
        ("supported_codecs", "av1,h265,h264".into()),
        ("playlist_include_framerate", "true".into()),
        ("sig", signature.into()),
        ("token", token.into()),
    ]);
    format!("https://usher.ttvnw.net/vod/{vod}.m3u8?{query}")
}

/// Twitch VOD playback. The public web client id and playback token are
/// the same mechanism yt-dlp uses; the result is one signed master HLS
/// playlist, which WDM then expands into its quality rows. A browser
/// `auth-token` cookie is forwarded as the web player's OAuth token, so
/// entitled subscriber VODs use the user's own session.
fn twitch_vod_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let vod = twitch_vod_id(ctx.page).ok_or("no Twitch VOD id in the address")?;
    let query = format!(
        "{{ videoPlaybackAccessToken(id: \"{vod}\", params: {{ platform: \"web\", playerBackend: \"mediaplayer\", playerType: \"site\" }}) {{ value signature }} }}"
    );
    let body = serde_json::json!({"query": query}).to_string();
    let mut req = site_request(ctx, "POST", "https://gql.twitch.tv/gql", "twitch.tv")
        .set("Content-Type", "text/plain;charset=UTF-8")
        .set("Client-ID", "ue6666qo983tsx6so1t0vnawi233wa");
    if let Some(auth) = cookie_value(ctx.cookies, "auth-token") {
        req = req.set("Authorization", &format!("OAuth {auth}"));
    }
    let data = json_answer(req.send_string(&body), "Twitch GraphQL")?;
    let tok = data
        .pointer("/data/videoPlaybackAccessToken")
        .ok_or_else(|| "Twitch did not return a playback token".to_string())?;
    let value = tok["value"].as_str().ok_or("Twitch playback token missing value")?;
    let sig = tok["signature"].as_str().ok_or("Twitch playback token missing signature")?;
    Ok(vec![SiteMedia {
        url: twitch_playlist_url(&vod, value, sig),
        label: "HLS stream".into(),
        kind: "hls",
        height: None,
        lang: None,
    }])
}

// -------------------------------------------------------------- TikTok

fn tiktok_id(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let seg: Vec<&str> = u.path_segments()?.collect();
    for i in 0..seg.len().saturating_sub(1) {
        if matches!(seg[i], "video" | "embed") && seg[i + 1].chars().all(|c| c.is_ascii_digit()) {
            return Some(seg[i + 1].into());
        }
    }
    None
}

/// JSON inside one `<script id="…">` element. TikTok writes its hydration
/// state this way; the raw text is JSON first and HTML-unescaped JSON as a
/// fallback for server-rendered variants.
fn script_json(html: &str, id: &str) -> Option<Value> {
    let lower = html.to_ascii_lowercase();
    let id_pos = lower.find(&id.to_ascii_lowercase())?;
    let tag_end = lower[id_pos..].find('>').map(|n| id_pos + n + 1)?;
    let close = lower[tag_end..].find("</script").map(|n| tag_end + n)?;
    let text = html[tag_end..close].trim();
    serde_json::from_str(text)
        .ok()
        .or_else(|| serde_json::from_str(&html_unescape(text)).ok())
}

fn tiktok_item<'a>(data: &'a Value, id: &str) -> Option<&'a Value> {
    data.pointer("/__DEFAULT_SCOPE__/webapp.video-detail/itemInfo/itemStruct")
        .filter(|v| v.is_object())
        .or_else(|| data.pointer(&format!("/ItemModule/{id}")).filter(|v| v.is_object()))
        .or_else(|| data.pointer("/webapp.video-detail/itemInfo/itemStruct").filter(|v| v.is_object()))
}

fn tiktok_abs_url(raw: &str) -> Option<String> {
    let u = html_unescape(raw);
    let u = if let Some(rest) = u.strip_prefix("//") {
        format!("https:{rest}")
    } else {
        u
    };
    if !u.starts_with("https://") {
        return None;
    }
    let host = url::Url::parse(&u).ok()?.host_str()?.to_string();
    (host != "www.tiktok.com").then_some(u)
}

fn tiktok_urls(v: &Value) -> Vec<String> {
    let mut out = vec![];
    if let Some(u) = v.as_str().and_then(tiktok_abs_url) {
        out.push(u);
    }
    if let Some(a) = v.as_array() {
        for x in a {
            if let Some(u) = x.as_str().and_then(tiktok_abs_url) {
                out.push(u);
            } else if let Some(u) = x["src"].as_str().and_then(tiktok_abs_url) {
                out.push(u);
            }
        }
    }
    if let Some(a) = v["url_list"].as_array().or_else(|| v["UrlList"].as_array()) {
        for x in a {
            if let Some(u) = x.as_str().and_then(tiktok_abs_url) {
                out.push(u);
            }
        }
    }
    out
}

/// TikTok's UrlKey resolution is the width for portrait videos and the
/// height for landscape videos (matching yt-dlp). Return the actual
/// vertical pixels where the key declares a dimension.
fn tiktok_height(key: &str, width: Option<u32>, height: Option<u32>) -> Option<u32> {
    let mut dim = None;
    for part in key.split('_') {
        if part.len() > 1 && part.ends_with('p') && part[..part.len() - 1].chars().all(|c| c.is_ascii_digit()) {
            dim = part[..part.len() - 1].parse::<u32>().ok();
        }
    }
    let mut dim = dim?;
    if dim == 540 {
        dim = 576;
    }
    let (w, h) = (width?, height?);
    if w == 0 || h == 0 {
        return Some(dim);
    }
    if w < h {
        let y = (dim as u64 * h as u64 / w as u64) as u32;
        Some(y - (y % 2))
    } else {
        Some(dim)
    }
}

fn tiktok_rows_from_item(item: &Value) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    let video = &item["video"];
    let width = video["width"].as_u64().map(|n| n as u32);
    let height = video["height"].as_u64().map(|n| n as u32);
    let mut push = |u: String, label: String, h: Option<u32>| {
        if !rows.iter().any(|r| r.url == u) {
            rows.push(mp4_row(u, label, h));
        }
    };
    if let Some(list) = video["bitrateInfo"].as_array() {
        for bit in list {
            let play = &bit["PlayAddr"];
            let key = play["UrlKey"].as_str().unwrap_or("");
            if key.contains("bytevc2") {
                continue; // ByteDance's h266/vvc variant is not generally playable.
            }
            let h = tiktok_height(key, width, height);
            let codec = if key.contains("bytevc1") || key.contains("h265") { " h265" } else { "" };
            let label = h
                .map(|h| format!("MP4 {}{}", crate::dash::quality_name(h), codec))
                .unwrap_or_else(|| format!("MP4{}", codec));
            for u in tiktok_urls(play) {
                push(u, label.clone(), h);
            }
        }
    }
    for u in tiktok_urls(&video["playAddr"]) {
        let label = height
            .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
            .unwrap_or_else(|| "MP4".into());
        push(u, label, height);
    }
    for u in tiktok_urls(&video["downloadAddr"]) {
        let label = height
            .map(|h| format!("MP4 {} · watermarked", crate::dash::quality_name(h)))
            .unwrap_or_else(|| "MP4 · watermarked".into());
        push(u, label, height);
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    rows
}

fn tiktok_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let id = tiktok_id(ctx.page).ok_or("no TikTok video id in the address")?;
    let owned;
    let html = match ctx.html {
        Some(h) => h,
        None => {
            owned = fetch_text(ctx, ctx.page, "tiktok.com")
                .map_err(|e| format!("TikTok page unavailable: {e}"))?;
            &owned
        }
    };
    let data = script_json(html, "__UNIVERSAL_DATA_FOR_REHYDRATION__")
        .or_else(|| script_json(html, "SIGI_STATE"))
        .or_else(|| script_json(html, "sigi-persisted-data"))
        .ok_or("no TikTok hydration data found on the page")?;
    if let Some(status) = data
        .pointer("/__DEFAULT_SCOPE__/webapp.video-detail/statusCode")
        .and_then(|v| v.as_i64())
    {
        if matches!(status, 10216 | 10222) {
            return Err("this TikTok post requires a permitted signed-in account".into());
        }
        if status == 10204 {
            return Err("TikTok blocked this post for the current network".into());
        }
    }
    let item = tiktok_item(&data, &id).ok_or("no TikTok video data found on the page")?;
    let rows = tiktok_rows_from_item(item);
    if rows.is_empty() {
        return Err("no downloadable TikTok video found in this post".into());
    }
    Ok(rows)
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
    let cookies = msg.get("cookies").and_then(|v| v.as_str());
    let user_agent = msg.get("user_agent").and_then(|v| v.as_str());
    let agent = ureq::AgentBuilder::new()
        .tls_config(crate::net::tls_config())
        .timeout(std::time::Duration::from_secs(20))
        .redirects(5)
        .resolver(crate::net::resolve_v4_first)
        .build();
    let ctx = SiteCtx {
        page,
        html,
        cookies,
        user_agent,
        agent: &agent,
    };
    match extract(&ctx) {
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
    fn twitter_ids_and_bootstrap() {
        assert_eq!(
            twitter_id("https://x.com/CaptainAmerica/status/719944021058060289/video/1"),
            Some("719944021058060289".into())
        );
        assert_eq!(
            twitter_id("https://twitter.com/i/web/status/719944021058060289"),
            Some("719944021058060289".into())
        );
        assert_eq!(twitter_id("https://x.com/home"), None);
        let html = r#"<script>({"bearer":"Bearer B","graphqlUrl":"https://api.x.com/graphql","opId":"Abcd123","opName":"TweetResultByRestId","restId":"719944021058060289","staticVars":{"withFocalTweet":true}})</script>"#;
        let boot = twitter_bootstrap(html, "719944021058060289").expect("bootstrap");
        assert_eq!(boot.op_id, "Abcd123");
        assert_eq!(boot.static_vars["withFocalTweet"], true);
    }

    #[test]
    fn twitter_media_rows_cover_new_and_legacy_shapes() {
        let variant = |bitrate, url, ct| json!({"bitrate": bitrate, "content_type": ct, "url": url});
        let media = json!({"type":"video","video_info":{"variants":[
            variant(Value::Null, "https://video.twimg.com/pl/v.m3u8", "application/x-mpegURL"),
            variant(json!(320000), "https://video.twimg.com/vid/320x180/lo.mp4", "video/mp4"),
            variant(json!(2176000), "https://video.twimg.com/vid/1280x720/hi.mp4", "video/mp4")
        ]}});
        let rows = twitter_rows_from_result(&json!({"media_entities2":[media.clone()]}));
        assert_eq!(
            rows.iter()
                .map(|r| (r.label.as_str(), r.kind, r.height))
                .collect::<Vec<_>>(),
            [("MP4 720p HD", "mp4", Some(720)), ("MP4 180p", "mp4", Some(180)), ("HLS stream", "hls", None)]
        );
        let legacy = twitter_rows_from_result(
            &json!({"legacy":{"extended_entities":{"media":[media]}}}),
        );
        assert_eq!(legacy.len(), rows.len());
    }

    #[test]
    fn pinterest_ids_hosts_and_rows() {
        assert!(pinterest_host("www.pinterest.com"));
        assert!(pinterest_host("pinterest.co.uk"));
        assert!(!pinterest_host("notpinterest.com"));
        assert_eq!(pinterest_pin_id("https://www.pinterest.com/pin/664281013778109217/").as_deref(), Some("664281013778109217"));
        assert_eq!(pinterest_pin_id("https://pinterest.com/pin/some-slug--2885187256207927").as_deref(), Some("2885187256207927"));
        assert_eq!(pinterest_pin_id("https://www.pinterest.com/user/board/"), None);
        let data: Value = serde_json::from_str(r#"{
          "videos": {"video_list": {
            "V_720P": {"url": "https://v1.pinimg.com/v.mp4", "width": 1080, "height": 1920},
            "V_HLSV4": {"url": "https://v1.pinimg.com/v.m3u8"}
          }},
          "story_pin_data": {"pages": [{"blocks": [{"video": {"video_list": {
            "V_480P": {"url": "https://v1.pinimg.com/low.mp4", "height": 854}
          }}}]}]}
        }"#).unwrap();
        let rows = pinterest_rows_from_data(&data);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].height, Some(1920));
        assert!(rows.iter().any(|r| r.kind == "hls"));
    }

    #[test]
    fn bitchute_ids() {
        assert_eq!(bitchute_id("https://www.bitchute.com/video/UGlrF9o9b-Q/").as_deref(), Some("UGlrF9o9b-Q"));
        assert_eq!(bitchute_id("https://www.bitchute.com/embed/lbb5G1hjPhw/").as_deref(), Some("lbb5G1hjPhw"));
        assert_eq!(bitchute_id("https://www.bitchute.com/torrent/Zee5BE49045h/szoMrox2JEI.webtorrent").as_deref(), Some("szoMrox2JEI"));
        assert_eq!(bitchute_id("https://www.bitchute.com/channel/bitchute/"), None);
    }

    #[test]
    fn soundcloud_client_id_target_and_labels() {
        let script = r#"x={client_id:"0123456789abcdef0123456789abcdef"};y={client_id: "not-it"}"#;
        assert_eq!(
            soundcloud_client_id_in_script(script).as_deref(),
            Some("0123456789abcdef0123456789abcdef")
        );
        let (endpoint, secret, extra) = soundcloud_target("https://soundcloud.com/jaimemf/youtube-dl-test-video-a-y-baw/s-8Pjrp").unwrap();
        assert_eq!(endpoint, "https://api-v2.soundcloud.com/resolve");
        assert_eq!(secret.as_deref(), Some("s-8Pjrp"));
        assert_eq!(extra[0].1, "https://soundcloud.com/jaimemf/youtube-dl-test-video-a-y-baw/s-8Pjrp");
        let (endpoint, secret, extra) = soundcloud_target("https://api.soundcloud.com/tracks/123998367?secret_token=s-8Pjrp").unwrap();
        assert_eq!(endpoint, "https://api-v2.soundcloud.com/tracks/123998367");
        assert_eq!(secret.as_deref(), Some("s-8Pjrp"));
        assert_eq!(extra[0], ("secret_token", "s-8Pjrp".to_string()));
        let (endpoint, ..) = soundcloud_target("https://api.soundcloud.com/tracks/soundcloud%3Atracks%3A1083788353").unwrap();
        assert_eq!(endpoint, "https://api-v2.soundcloud.com/tracks/1083788353");
        assert!(soundcloud_target("https://soundcloud.com/jaimemf/sets").is_none());
        assert_eq!(soundcloud_codec("audio/mp4; codecs=\"mp4a.40.2\"", "aac_256k"), "mp4a.40.2");
        assert_eq!(soundcloud_direct_kind("mp4a.40.2"), "m4a");
        assert_eq!(soundcloud_direct_kind("opus"), "opus");
    }

    #[test]
    fn rumble_embed_scan_and_rows() {
        assert_eq!(rumble_embed_id("https://rumble.com/embed/v5pv5f").as_deref(), Some("v5pv5f"));
        assert_eq!(rumble_embed_id("https://rumble.com/embed/u3.v5pv5f/").as_deref(), Some("v5pv5f"));
        let html = r#"{"embedUrl":"https:\/\/rumble.com\/embed\/vb0ofn\/"}"#;
        assert_eq!(rumble_embed_from_html(html).as_deref(), Some("vb0ofn"));
        let data = serde_json::json!({"ua": {
            "mp4": {
                "360": {"url": "https://hugh.cdn.rumble.cloud/360.mp4", "meta": {"w": 640, "h": 360}},
                "480": {"url": "https://hugh.cdn.rumble.cloud/480.mp4", "meta": {"w": 854, "h": 480}}
            },
            "webm": {"480": {"url": "https://hugh.cdn.rumble.cloud/480.webm", "meta": {"h": 480}}},
            "hls": [{"url": "https://hugh.cdn.rumble.cloud/master.m3u8", "meta": {}}],
            "tar": [{"url": "https://hugh.cdn.rumble.cloud/tar", "meta": {}}]
        }});
        let rows = rumble_rows_from_embed(&data);
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[0].height, Some(480));
        assert!(rows.iter().any(|r| r.kind == "webm"));
        assert!(rows.iter().any(|r| r.kind == "hls"));
        assert!(!rows.iter().any(|r| r.url.ends_with("tar")));
    }

    #[test]
    fn streamable_ids() {
        assert_eq!(streamable_id("https://streamable.com/dnd1").as_deref(), Some("dnd1"));
        assert_eq!(streamable_id("https://streamable.com/e/dnd1").as_deref(), Some("dnd1"));
        assert_eq!(streamable_id("https://streamable.com/s/okkqk/drxjds").as_deref(), Some("drxjds"));
        assert_eq!(streamable_id("https://streamable.com/"), None);
    }

    #[test]
    fn twitch_vod_ids_and_playlist_query() {
        for (page, id) in [
            ("https://www.twitch.tv/videos/635475444", "635475444"),
            ("https://www.twitch.tv/riotgames/v/6528877?t=5m10s", "6528877"),
            ("https://player.twitch.tv/?t=5m10s&video=v6528877", "6528877"),
            ("https://www.twitch.tv/tangotek/schedule?vodID=1822395420", "1822395420"),
        ] {
            assert_eq!(twitch_vod_id(page).as_deref(), Some(id));
        }
        assert_eq!(twitch_vod_id("https://www.twitch.tv/videos/notanum"), None);
        let u = twitch_playlist_url("1", "{\"vod_id\":1}", "sig+1");
        assert!(u.starts_with("https://usher.ttvnw.net/vod/1.m3u8?"));
        assert!(u.contains("allow_source=true"));
        assert!(u.contains("sig=sig%2B1"));
        assert!(u.contains("token=%7B%22vod_id%22%3A1%7D"));
        assert_eq!(cookie_value(Some("a=1; auth-token=abc; b=2"), "auth-token"), Some("abc"));
    }

    #[test]
    fn tiktok_hydration_rows_cover_bitrate_play_and_download() {
        let html = r##"<html><script id="__UNIVERSAL_DATA_FOR_REHYDRATION__" type="application/json">{
          "__DEFAULT_SCOPE__": {"webapp.video-detail": {"statusCode": 0, "itemInfo": {"itemStruct": {
            "id": "7206382937372134662",
            "video": {
              "width": 576, "height": 1024,
              "bitrateInfo": [{"PlayAddr": {
                "UrlKey": "v09044g50000c_h264_540p_1500000",
                "UrlList": ["https://api16-normal-c-useast1a.tiktokv.com/aweme/v1/play/?video_id=one"]
              }}],
              "playAddr": "https://sf16.tiktokcdn.com/play.mp4",
              "downloadAddr": "https://sf16.tiktokcdn.com/download.mp4"
            }
          }}}}
        }</script></html>"##;
        let data = script_json(html, "__UNIVERSAL_DATA_FOR_REHYDRATION__").unwrap();
        let item = tiktok_item(&data, "7206382937372134662").unwrap();
        let rows = tiktok_rows_from_item(item);
        assert_eq!(rows.len(), 3);
        assert!(rows.iter().any(|r| r.url.contains("video_id=one")));
        assert!(rows.iter().any(|r| r.url.ends_with("play.mp4")));
        assert!(rows.iter().any(|r| r.label.contains("watermarked")));
        let keyed = rows.iter().find(|r| r.url.contains("video_id=one")).unwrap();
        assert_eq!(keyed.height, Some(1024));
        assert_eq!(tiktok_id("https://www.tiktok.com/@u/video/7206382937372134662").as_deref(), Some("7206382937372134662"));
        assert_eq!(tiktok_id("https://www.tiktok.com/@u/photo/7206382937372134662"), None);
    }

    #[test]
    fn reddit_html_player_rows_include_caption() {
        let html = r#"<div><shreddit-player src="https://cf.v.redd.it/zv89llsvexdz/HLSPlaylist.m3u8?f=sd&amp;v=1" caption-url="https://cf.v.redd.it/zv89llsvexdz/wh_ben_en.vtt"></shreddit-player></div>"#;
        let rows = reddit_rows_from_html(html);
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].kind, "hls");
        assert!(rows[0].url.contains("f=sd&v=1"));
        assert_eq!(rows[1].kind, "subtitle");
        assert_eq!(rows[1].lang.as_deref(), Some("en"));
    }

    #[test]
    fn reddit_rows_cover_direct_and_crosspost_video() {
        let media = |dash: &str, hls: &str| {
            serde_json::json!({
                "fallback_url": "https://v.redd.it/zv89llsvexdz/DASH_2_4_M?source=fallback",
                "height": 480,
                "width": 264,
                "dash_url": dash,
                "hls_url": hls,
                "duration": 12,
                "is_gif": false,
                "transcoding_status": "completed"
            })
        };
        let post = serde_json::json!({
            "secure_media": { "reddit_video": media(
                "https://v.redd.it/zv89llsvexdz/DASHPlaylist.mpd?a=1&amp;v=1",
                "https://v.redd.it/zv89llsvexdz/HLSPlaylist.m3u8?a=1&amp;v=1") }
        });
        let rows = reddit_rows_from_post(&post);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0].kind, "mp4");
        assert_eq!(rows[0].height, Some(480));
        assert!(rows[0].label.contains("video only"));
        assert_eq!(rows[1].kind, "hls");
        assert!(rows[1].url.contains("a=1&v=1"));
        assert!(!rows[1].url.contains("&amp;"));
        assert_eq!(rows[2].kind, "dash");

        let cross = serde_json::json!({
            "crosspost_parent_list": [{ "media": { "reddit_video": media("", "") } }]
        });
        let rows = reddit_rows_from_post(&cross);
        assert_eq!(rows.len(), 3);
        assert_eq!(
            rows[1].url,
            "https://v.redd.it/zv89llsvexdz/HLSPlaylist.m3u8"
        );
        assert_eq!(
            rows[2].url,
            "https://v.redd.it/zv89llsvexdz/DASHPlaylist.mpd"
        );
    }

    #[test]
    fn twitter_vmap_variants_and_card_values() {
        let xml = r#"<vmap:VMAP xmlns:vmap="http://www.iab.net/vmap-1.0" xmlns:tw="http://twitter.com/schema/videoVMapV2.xsd"><tw:videoVariants>
            <tw:videoVariant url="https%3A%2F%2Fvideo.twimg.com%2Fvid%2F320x180%2Flo.mp4" content_type="video/mp4" bit_rate="288000"/>
            <tw:videoVariant url="https%3A%2F%2Fvideo.twimg.com%2Fvid%2F1280x720%2Fhi.mp4" content_type="video/mp4" bit_rate="2176000"/>
            <tw:videoVariant url="https%3A%2F%2Fvideo.twimg.com%2Fpl%2Fv.m3u8" content_type="application/x-mpegURL"/>
        </tw:videoVariants></vmap:VMAP>"#;
        let rows = twitter_rows_from_vmap(xml);
        assert_eq!(
            rows.iter()
                .map(|r| (r.label.as_str(), r.kind, r.url.as_str()))
                .collect::<Vec<_>>(),
            [
                ("MP4 720p HD", "mp4", "https://video.twimg.com/vid/1280x720/hi.mp4"),
                ("MP4 180p", "mp4", "https://video.twimg.com/vid/320x180/lo.mp4"),
                ("HLS stream", "hls", "https://video.twimg.com/pl/v.m3u8")
            ]
        );
        let result = json!({"card":{"legacy":{"binding_values":[
            {"key":"player_stream_url","value":{"type":"STRING","string_value":"https://video.twimg.com/v/1.vmap"}},
            {"key":"player_hls_url","value":{"type":"STRING","string_value":"https://video.twimg.com/v/1.m3u8"}}
        ]}}});
        assert_eq!(twitter_card_vmap_urls(&result), ["https://video.twimg.com/v/1.vmap"]);
        assert_eq!(twitter_card_hls_rows(&result)[0].url, "https://video.twimg.com/v/1.m3u8");
    }

    #[test]
    fn twitter_graphql_errors_are_explicit() {
        let unavailable = json!({"data":{"tweetResult":{"result":{
            "__typename":"TweetUnavailable", "reason":"NsfwLoggedOut"
        }}}});
        assert!(graphql_result(&unavailable)
            .unwrap_err()
            .contains("signed-in X session"));
        let errors = json!({"errors":[{"message":"boom"}]});
        assert_eq!(graphql_result(&errors).unwrap_err(), "X API says: boom");
    }

    #[test]
    fn extractor_cookie_hosts_are_exact_site_families() {
        assert!(host_within("api.x.com", "x.com"));
        assert!(host_within("player.vimeo.com", "vimeo.com"));
        assert!(!host_within("video.twimg.com", "x.com"));
        assert!(!host_within("evilx.com", "x.com"));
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
