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
//! Streamable, Rumble, SoundCloud, BitChute, Pinterest, Odysee/LBRY,
//! Tumblr and Bilibili.
//!
//! Some sites publish a player/config API WDM can fetch itself; others embed
//! stream addresses in the page, so the extension hands that HTML over with
//! the browser's session context. Every result is a row in the "Download
//! this video" list: a file, a manifest (expanded into qualities like any
//! HLS/DASH stream), audio or a subtitle.

use serde_json::Value;

/// Exact frame hostname -> player data attribute -> media MIME type.
/// This flattened shape is the browser extension's compatibility surface;
/// the richer declarative catalog below is validated into the same low-risk
/// attribute map plus carefully bounded selectors/response/probe programs.
pub(crate) type MediaSiteRules =
    std::collections::BTreeMap<String, std::collections::BTreeMap<String, String>>;
pub(crate) const MEDIA_RULE_LIMIT: u64 = 256 * 1024;
const MEDIA_RULE_SITES: usize = 256;
pub(crate) const MEDIA_RULE_ITEMS: usize = 16;
const MEDIA_RULE_EXTRACTS: usize = 16;
const MEDIA_RULE_MAX_BODY: u32 = 2 * 1024 * 1024;
const MEDIA_RULE_DEFAULT_BODY: u32 = 512 * 1024;

fn default_media_rule_body() -> u32 {
    MEDIA_RULE_DEFAULT_BODY
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn is_default_media_rule_body(value: &u32) -> bool {
    *value == MEDIA_RULE_DEFAULT_BODY
}

fn is_empty_string(value: &str) -> bool {
    value.is_empty()
}

/// Version-2 declarative rules for one frame hostname. They are data, never
/// executable code: the browser validates and interprets them with fixed
/// semantics. Remote catalogs containing these programs must be signed.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaRuleCatalog {
    /// Present in v2 JSON. Legacy host->attribute maps are upgraded to this
    /// version for cache round-trips; their `exact` flags preserve v1 scope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<u32>,
    #[serde(default)]
    pub sites: std::collections::BTreeMap<String, MediaSiteProgram>,
}

#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaSiteProgram {
    /// Version-2 host keys normally cover subdomains. Legacy version-1 rules
    /// were exact-host rules, and `exact` preserves that behavior; a v2 rule
    /// can opt into it deliberately.
    #[serde(default, skip_serializing_if = "is_false")]
    pub exact: bool,
    /// Compatibility form of `selectors`: exact data-attribute -> MIME.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub attributes: std::collections::BTreeMap<String, String>,
    /// DOM nodes to inspect when a player surface is evaluated.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub selectors: Vec<MediaSelectorRule>,
    /// Response bodies the main-world sniffer may inspect when the page's
    /// own player has already fetched them.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub responses: Vec<MediaResponseRule>,
    /// Explicit browser-authenticated metadata requests, run only when the
    /// user opens WDM's media list for a matching page.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub probes: Vec<MediaProbeRule>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaSelectorRule {
    /// CSS selector. It is first tried on the player itself and its
    /// descendants; `document: true` intentionally widens it to the frame.
    pub query: String,
    /// Attribute to read. Empty when `text` is set.
    #[serde(default, skip_serializing_if = "is_empty_string")]
    pub attribute: String,
    /// Read the node's text instead of an attribute (for embedded JSON or
    /// a bare media URL in a script/template element).
    #[serde(default, skip_serializing_if = "is_false")]
    pub text: bool,
    /// Optional JavaScript regex applied to the attribute/text. The selected
    /// capture group (or the whole match) must be the media URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub document: bool,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaResponseRule {
    /// JavaScript regex matched against the final response URL.
    pub url: String,
    /// Optional JavaScript regex matched against Content-Type.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content_type: Option<String>,
    #[serde(default = "default_media_rule_body", skip_serializing_if = "is_default_media_rule_body")]
    pub max_body: u32,
    pub extract: Vec<MediaExtractRule>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaProbeRule {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// GET or POST. POST exists for JSON/GraphQL-style player APIs; other
    /// methods are deliberately outside the declarative rule language.
    pub method: String,
    /// Absolute HTTPS URL template. Supported placeholders are {page},
    /// {host}, {path}, {query}, {path0}..{path9} and {query:name}.
    pub url: String,
    /// Additional host roots this probe may contact. Without them the probe
    /// is confined to the frame hostname and its subdomains.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hosts: Vec<String>,
    /// A small allowlisted set of request headers (Accept, Content-Type and
    /// X-* only). Credentials come from the browser session, never from the
    /// rule file.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub headers: std::collections::BTreeMap<String, String>,
    /// Optional POST body template using the same placeholders as `url`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub body: Option<String>,
    #[serde(default = "default_media_rule_body", skip_serializing_if = "is_default_media_rule_body")]
    pub max_body: u32,
    pub extract: Vec<MediaExtractRule>,
}

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct MediaExtractRule {
    /// "json" (dot path, with `*` wildcard segments) or "regex".
    #[serde(rename = "type")]
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pattern: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<u32>,
    pub mime: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

impl MediaRuleCatalog {
    pub(crate) fn len(&self) -> usize {
        self.sites.len()
    }

    /// True when this catalog contains more than passive exact data-attribute
    /// declarations. Remote catalogs with any of these programs need a valid
    /// Ed25519 catalog signature.
    pub(crate) fn has_programs(&self) -> bool {
        self.sites.values().any(|site| {
            !site.selectors.is_empty() || !site.responses.is_empty() || !site.probes.is_empty()
        })
    }

    /// The extension's original exact-attribute rule surface.
    pub(crate) fn attribute_rules(&self) -> MediaSiteRules {
        let mut out = MediaSiteRules::new();
        for (host, site) in &self.sites {
            if !site.attributes.is_empty() {
                out.insert(host.clone(), site.attributes.clone());
            }
        }
        out
    }
}

pub(crate) fn load_media_rule_catalog(dir: &std::path::Path) -> Result<MediaRuleCatalog, String> {
    use std::io::Read;
    let path = dir.join("media-site-rules.json");
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(MediaRuleCatalog::default()),
        Err(e) => return Err(e.to_string()),
    };
    let mut bytes = Vec::new();
    file.take(MEDIA_RULE_LIMIT + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    parse_media_rule_catalog(&bytes)
}

pub(crate) fn parse_media_rule_catalog(bytes: &[u8]) -> Result<MediaRuleCatalog, String> {
    if bytes.len() as u64 > MEDIA_RULE_LIMIT {
        return Err("Rule file exceeds 256 KiB".into());
    }
    let value: Value = serde_json::from_slice(bytes).map_err(|e| e.to_string())?;
    validate_media_rule_catalog(media_rule_catalog_from_value(value)?)
}

pub(crate) fn media_rule_catalog_from_value(value: Value) -> Result<MediaRuleCatalog, String> {
    let is_v2 = value.get("version").is_some() || value.get("sites").is_some();
    if is_v2 {
        if value.get("version") != Some(&Value::from(2)) {
            return Err("Media rule catalog version must be 2.".into());
        }
        return serde_json::from_value::<MediaRuleCatalog>(value).map_err(|e| e.to_string());
    }
    // Version 1 was the bare host -> data attribute -> MIME object. Keep
    // accepting it unchanged and represent it inside the v2 structure. It is
    // stamped as v2 here so the serialized cache round-trips; `exact` keeps
    // the original host semantics.
    let legacy = serde_json::from_value::<MediaSiteRules>(value).map_err(|e| e.to_string())?;
    let mut catalog = MediaRuleCatalog {
        version: Some(2),
        ..MediaRuleCatalog::default()
    };
    for (host, attributes) in legacy {
        let site = catalog.sites.entry(host).or_default();
        site.exact = true;
        site.attributes = attributes;
    }
    Ok(catalog)
}

fn valid_rule_host(host: &str) -> Option<String> {
    if host.len() > 253 || host.contains('*') {
        return None;
    }
    let parsed = url::Host::parse(host).ok()?.to_string();
    (!parsed.is_empty() && !parsed.contains('*')).then_some(parsed)
}

fn valid_media_mime(mime: &str) -> bool {
    let mime = mime.to_ascii_lowercase();
    matches!(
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
    })
}

fn valid_attribute(attr: &str) -> bool {
    attr.len() > 1
        && attr.len() <= 80
        && attr
            .bytes()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, b'-' | b'_' | b':'))
}

fn valid_legacy_attribute(attr: &str) -> bool {
    valid_attribute(attr) && attr.len() > 5 && attr.starts_with("data-")
}

fn valid_label(label: &str) -> bool {
    !label.is_empty()
        && label.len() <= 80
        && label.chars().all(|c| !c.is_control())
}

fn valid_rule_regex(pattern: &str) -> bool {
    !pattern.is_empty()
        && pattern.len() <= 512
        && pattern.chars().all(|c| !c.is_control())
}

fn valid_json_path(path: &str) -> bool {
    let parts: Vec<&str> = path.split('.').collect();
    !parts.is_empty()
        && parts.len() <= 16
        && path.len() <= 256
        && parts.iter().all(|part| {
            *part == "*"
                || (!part.is_empty()
                    && part.len() <= 64
                    && part
                        .bytes()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-')))
        })
}

fn valid_template(template: &str, max: usize) -> bool {
    if template.is_empty() || template.len() > max || template.chars().any(|c| c.is_control()) {
        return false;
    }
    let bytes = template.as_bytes();
    let mut at = 0;
    while at < bytes.len() {
        match bytes[at] {
            b'{' => {
                let Some(end) = template[at + 1..].find('}').map(|i| at + 1 + i) else {
                    return false;
                };
                let name = &template[at + 1..end];
                let path_part = name
                    .strip_prefix("path")
                    .filter(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
                    .is_some_and(|n| n.len() == 1);
                let query_name = name
                    .strip_prefix("query:")
                    .is_some_and(|n| {
                        !n.is_empty()
                            && n.len() <= 64
                            && n.bytes().all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-' | b'[' | b']'))
                    });
                if !matches!(name, "page" | "host" | "path" | "query") && !path_part && !query_name {
                    return false;
                }
                at = end + 1;
            }
            b'}' => return false,
            _ => at += 1,
        }
    }
    true
}

fn valid_probe_header(name: &str, value: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    (matches!(lower.as_str(), "accept" | "accept-language" | "content-type")
        || lower.starts_with("x-"))
        && name.len() <= 64
        && name.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        && value.len() <= 512
        && value.chars().all(|c| !c.is_control())
}

fn validate_extract(rule: &MediaExtractRule) -> Result<(), String> {
    if !valid_media_mime(&rule.mime) {
        return Err(format!("Invalid media extraction MIME: {}", rule.mime));
    }
    if let Some(label) = &rule.label {
        if !valid_label(label) {
            return Err("Invalid media extraction label.".into());
        }
    }
    match rule.kind.as_str() {
        "json" => {
            let path = rule.path.as_deref().unwrap_or_default();
            if !valid_json_path(path) || rule.pattern.is_some() || rule.group.is_some() {
                return Err("Invalid JSON media extraction rule.".into());
            }
        }
        "regex" => {
            let pattern = rule.pattern.as_deref().unwrap_or_default();
            if !valid_rule_regex(pattern)
                || rule.path.is_some()
                || rule.group.is_some_and(|group| group > 8)
            {
                return Err("Invalid regex media extraction rule.".into());
            }
        }
        _ => return Err(format!("Unknown media extraction type: {}", rule.kind)),
    }
    Ok(())
}

fn validate_extracts(extract: &[MediaExtractRule]) -> Result<(), String> {
    if extract.is_empty() || extract.len() > MEDIA_RULE_EXTRACTS {
        return Err("A media rule needs between 1 and 16 extraction entries.".into());
    }
    for rule in extract {
        validate_extract(rule)?;
    }
    Ok(())
}

pub(crate) fn validate_media_rule_catalog(raw: MediaRuleCatalog) -> Result<MediaRuleCatalog, String> {
    if raw.sites.len() > MEDIA_RULE_SITES {
        return Err("The media rule catalog contains too many sites.".into());
    }
    let mut catalog = MediaRuleCatalog {
        version: raw.version,
        ..MediaRuleCatalog::default()
    };
    for (host, site) in raw.sites {
        let exact = site.exact;
        let host = valid_rule_host(&host)
            .ok_or_else(|| format!("Invalid rule hostname: {host}"))?;
        if site.attributes.len() > MEDIA_RULE_ITEMS
            || site.selectors.len() > MEDIA_RULE_ITEMS
            || site.responses.len() > MEDIA_RULE_ITEMS
            || site.probes.len() > MEDIA_RULE_ITEMS
        {
            return Err(format!("Too many media rules for {host}."));
        }
        let mut clean = MediaSiteProgram::default();
        for (attr, mime) in site.attributes {
            let mime = mime.to_ascii_lowercase();
            if !valid_legacy_attribute(&attr) || !valid_media_mime(&mime) {
                return Err(format!("Invalid media rule for {host}: {attr} / {mime}"));
            }
            clean.attributes.insert(attr, mime);
        }
        for rule in site.selectors {
            let mime = rule.mime.to_ascii_lowercase();
            let source_ok = if rule.text {
                rule.attribute.is_empty()
            } else {
                valid_attribute(&rule.attribute)
            };
            let pattern_ok = match (&rule.pattern, rule.group) {
                (None, None) => true,
                (Some(pattern), group) => {
                    valid_rule_regex(pattern) && group.map_or(true, |group| group <= 8)
                }
                (None, Some(_)) => false,
            };
            if rule.query.len() > 256
                || rule.query.trim().is_empty()
                || rule.query.chars().any(|c| c.is_control())
                || !source_ok
                || !pattern_ok
                || !valid_media_mime(&mime)
                || rule.label.as_deref().is_some_and(|label| !valid_label(label))
            {
                return Err(format!("Invalid DOM media rule for {host}."));
            }
            clean.selectors.push(MediaSelectorRule { mime, ..rule });
        }
        for mut rule in site.responses {
            if !valid_rule_regex(&rule.url)
                || rule.content_type.as_deref().is_some_and(|mime| !valid_rule_regex(mime))
                || !(256..=MEDIA_RULE_MAX_BODY).contains(&rule.max_body)
            {
                return Err(format!("Invalid response media rule for {host}."));
            }
            validate_extracts(&rule.extract)?;
            for extract in &mut rule.extract {
                extract.mime = extract.mime.to_ascii_lowercase();
            }
            clean.responses.push(rule);
        }
        for mut rule in site.probes {
            if !matches!(rule.method.as_str(), "GET" | "POST")
                || !rule.url.starts_with("https://")
                || !valid_template(&rule.url, 1024)
                || rule.hosts.len() > 8
                || rule.headers.len() > 8
                || !(256..=MEDIA_RULE_MAX_BODY).contains(&rule.max_body)
                || rule.name.as_deref().is_some_and(|name| !valid_label(name))
            {
                return Err(format!("Invalid probe media rule for {host}."));
            }
            for root in &rule.hosts {
                if valid_rule_host(root).is_none() {
                    return Err(format!("Invalid probe host root for {host}: {root}"));
                }
            }
            for (name, value) in &rule.headers {
                if !valid_probe_header(name, value) {
                    return Err(format!("Invalid probe header for {host}: {name}"));
                }
            }
            match (rule.method.as_str(), &rule.body) {
                ("GET", Some(_)) => return Err(format!("A GET probe cannot carry a body for {host}.")),
                ("POST", Some(body)) if !valid_template(body, 16 * 1024) => {
                    return Err(format!("Invalid probe body for {host}."));
                }
                _ => {}
            }
            validate_extracts(&rule.extract)?;
            for extract in &mut rule.extract {
                extract.mime = extract.mime.to_ascii_lowercase();
            }
            clean.probes.push(rule);
        }
        let has_rules = !clean.attributes.is_empty()
            || !clean.selectors.is_empty()
            || !clean.responses.is_empty()
            || !clean.probes.is_empty();
        if has_rules {
            clean.exact = exact;
            catalog.sites.insert(host, clean);
        }
    }
    Ok(catalog)
}

/// One downloadable thing found on a page.
#[derive(Clone, Debug, PartialEq)]
pub struct SiteMedia {
    pub url: String,
    pub label: String,
    /// "mp4" (a complete file), an audio-file kind, "hls" / "dash"
    /// (a manifest) or "subtitle".
    pub kind: &'static str,
    pub height: Option<u32>,
    /// Subtitle language.
    pub lang: Option<String>,
    /// Separate audio for adaptive video-only files (Bilibili DASH).
    pub audio: Option<String>,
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
    /// Site API data the browser page itself fetched in its own network,
    /// session and TLS context (used preferentially for anti-bot/session/
    /// TLS-sensitive extractors).
    pub probe: Option<&'a Value>,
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
    Odysee,
    Tumblr,
    Bilibili,
}

pub fn site_of(page: &str) -> Option<Site> {
    if page.starts_with("lbry://") {
        return Some(Site::Odysee);
    }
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
    } else if odysee_host(&host) {
        Site::Odysee
    } else if is("tumblr.com") {
        Site::Tumblr
    } else if is("bilibili.com") || is("b23.tv") {
        Site::Bilibili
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
            let probed = ctx
                .probe
                .filter(|p| p["kind"].as_str() == Some("dailymotion_metadata"))
                .and_then(|p| p.get("data"))
                .filter(|d| d.is_object())
                .cloned();
            let meta = match probed {
                Some(meta) => meta,
                None => {
                    let id = dailymotion_id(ctx.page)
                        .ok_or("no Dailymotion video id in the address")?;
                    let embedder: String =
                        url::form_urlencoded::byte_serialize(ctx.page.as_bytes()).collect();
                    get_json(
                        ctx,
                        &format!("https://www.dailymotion.com/player/metadata/video/{id}?embedder={embedder}"),
                        "dailymotion.com",
                    )?
                }
            };
            if let Some(e) = meta.get("error") {
                return Err(e["message"]
                    .as_str()
                    .unwrap_or("video unavailable")
                    .to_string());
            }
            dailymotion_rows(&meta)
        }
        Site::Facebook => facebook_rows(ctx.html.ok_or("the page wasn't sent")?),
        Site::Instagram => instagram_rows_for(ctx)?,
        Site::Vk => vk_rows(ctx.html.ok_or("the page wasn't sent")?),
        Site::Ok => ok_rows(ctx.html.ok_or("the page wasn't sent")?),
        Site::Twitter => twitter_rows(ctx)?,
        Site::Reddit => reddit_rows(ctx)?,
        Site::TikTok => tiktok_rows(ctx)?,
        Site::Twitch => twitch_rows(ctx)?,
        Site::Streamable => streamable_rows(ctx)?,
        Site::Rumble => rumble_rows(ctx)?,
        Site::SoundCloud => soundcloud_rows(ctx)?,
        Site::BitChute => bitchute_rows(ctx)?,
        Site::Pinterest => pinterest_rows(ctx)?,
        Site::Odysee => odysee_rows(ctx)?,
        Site::Tumblr => tumblr_rows(ctx)?,
        Site::Bilibili => bilibili_rows(ctx)?,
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
                audio: None,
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
            audio: None,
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
                        audio: None,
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
                audio: None,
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
                    audio: None,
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

/// The one-based `/video/<n>` selection in an X post URL. Without it the
/// rows represent every video in the post (WDM's flat quality-list analogue
/// of yt-dlp's multi-video playlist); with it only that video is offered.
fn twitter_video_index(page: &str) -> Option<usize> {
    let u = url::Url::parse(page).ok()?;
    let segs: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    segs.windows(2).find_map(|pair| {
        (pair[0] == "video" && !pair[1].is_empty() && pair[1].bytes().all(|b| b.is_ascii_digit()))
            .then(|| pair[1].parse().ok())
            .flatten()
            .filter(|n| *n > 0)
    })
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
                audio: None,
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
/// playlist. Progressive rows are ordered best-first. `selected` is the
/// one-based `/video/<n>` choice when the page URL has one.
fn twitter_rows_from_result_selected(result: &Value, selected: Option<usize>) -> Vec<SiteMedia> {
    let mut media = vec![];
    collect_twitter_media(result, &mut media);
    let indexed: Vec<(usize, Value)> = match selected {
        Some(index) => media
            .get(index.saturating_sub(1))
            .filter(|m| m["type"].as_str() != Some("photo"))
            .map(|m| vec![(index, m.clone())])
            .unwrap_or_default(),
        None => media
            .into_iter()
            .enumerate()
            .filter(|(_, m)| m["type"].as_str() != Some("photo"))
            .map(|(i, m)| (i + 1, m))
            .collect(),
    };
    let multiple = indexed.len() > 1;
    let mut mp4s = vec![];
    let mut streams = vec![];
    for (index, m) in indexed {
        let mut media_mp4s = vec![];
        let mut media_streams = vec![];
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
                &mut media_mp4s,
                &mut media_streams,
                u,
                v["content_type"].as_str().unwrap_or(""),
                v["bitrate"].as_u64(),
            );
        }
        if multiple {
            for row in media_mp4s.iter_mut().chain(media_streams.iter_mut()) {
                row.label.push_str(&format!(" · video {index}"));
            }
        }
        mp4s.extend(media_mp4s);
        streams.extend(media_streams);
    }
    finish_twitter_rows(mp4s, streams)
}

pub fn twitter_rows_from_result(result: &Value) -> Vec<SiteMedia> {
    twitter_rows_from_result_selected(result, None)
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
                    audio: None,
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
    let selected = twitter_video_index(ctx.page);
    let mut rows = twitter_rows_from_result_selected(result, selected);
    // `/video/<n>` names one media entity; card video rows are other media
    // in the post and must not leak back into that explicit selection.
    if selected.is_some() && !rows.is_empty() {
        return rows;
    }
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

// -------------------------------------------------------------- Odysee / LBRY

fn odysee_host(host: &str) -> bool {
    host_within(host, "odysee.com") || host_within(host, "lbry.tv") || host == "lbry"
}

/// Canonical `lbry://` URI for a watch/download/embed URL. LBRY accepts
/// `#` as the claim separator in API calls even though the web uses `:`.
fn odysee_uri(page: &str) -> Option<String> {
    if let Some(rest) = page.strip_prefix("lbry://") {
        return (!rest.is_empty()).then(|| format!("lbry://{rest}"));
    }
    let u = url::Url::parse(page).ok()?;
    let mut path = u.path().trim_start_matches('/').to_string();
    for prefix in ["$/download/", "$/embed/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            path = rest.to_string();
        }
    }
    if path.is_empty() || path.starts_with("$/") {
        return None;
    }
    let path = percent_decode(&path);
    let id = if path.starts_with('@') {
        path.replace(':', "#")
    } else {
        path.replace('/', ":")
    };
    (!id.is_empty()).then(|| format!("lbry://{id}"))
}

fn odysee_api(ctx: &SiteCtx<'_>, method: &str, params: Value) -> Result<Value, String> {
    let body = serde_json::json!({"method": method, "params": params}).to_string();
    let mut req = site_request(ctx, "POST", "https://api.lbry.tv/api/v1/proxy", "odysee.com")
        .set("Accept", "application/json")
        .set("Content-Type", "application/json-rpc");
    if let Some(token) = cookie_value(ctx.cookies, "auth_token") {
        req = req.set("x-lbry-auth-token", token);
    }
    let data = json_answer(req.send_string(&body), "Odysee API")?;
    if data["error"].is_object() {
        let code = data["error"]["code"].as_str().unwrap_or("error");
        let msg = data["error"]["message"].as_str().unwrap_or("Odysee request failed");
        return Err(format!("Odysee API says: {code} - {msg}"));
    }
    Ok(data["result"].clone())
}

fn odysee_kind(media_type: &str, stream_type: &str) -> &'static str {
    let mt = media_type.to_ascii_lowercase();
    if stream_type == "audio" || mt.starts_with("audio/") {
        if mt.contains("mpeg") || mt.contains("mp3") {
            "mp3"
        } else if mt.contains("mp4") || mt.contains("aac") {
            "m4a"
        } else if mt.contains("opus") || mt.contains("ogg") {
            "opus"
        } else {
            "audio"
        }
    } else if mt.contains("webm") {
        "webm"
    } else {
        "mp4"
    }
}

/// Whether a final response target is HLS rather than the original file.
/// Odysee's player API often redirects to `.m3u8`; the v3 endpoint either
/// serves the uploaded file directly or takes the same HLS path.
fn odysee_hls_answer(final_url: &str, content_type: Option<&str>) -> bool {
    let path_is_hls = url::Url::parse(final_url)
        .map(|u| u.path().to_ascii_lowercase().ends_with(".m3u8"))
        .unwrap_or_else(|_| final_url.to_ascii_lowercase().contains(".m3u8"));
    path_is_hls || content_type.is_some_and(|t| {
        let t = t.to_ascii_lowercase();
        t.contains("mpegurl") || t.contains("vnd.apple.mpegurl")
    })
}

/// The `get` RPC accepts the same signed-claim parameters the browser URL
/// carries. yt-dlp forwards them verbatim; dropping them makes signed
/// member/paid claims look unavailable.
fn odysee_get_params(page: &str, uri: &str) -> Value {
    let mut params = serde_json::json!({"uri": uri});
    if let Ok(u) = url::Url::parse(page) {
        for (key, value) in u.query_pairs() {
            if matches!(key.as_ref(), "signature" | "signature_ts") {
                params[key.as_ref()] = Value::String(value.into_owned());
            }
        }
    }
    params
}

/// Odysee's LBRY RPC resolves the canonical claim, then `get` returns the
/// player streaming address. Follow yt-dlp's two-step classification: a
/// validated v3 address is the original upload when it does not end at HLS,
/// while a HEAD on the player address reveals the transcoded HLS target.
fn odysee_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let uri = odysee_uri(ctx.page).ok_or("no Odysee video in the address")?;
    let resolved = odysee_api(ctx, "resolve", serde_json::json!({"urls": uri.clone()}))?;
    let claim = resolved[&uri].clone();
    if claim["error"].is_object() {
        return Err(claim["error"]["message"].as_str().unwrap_or("Odysee claim unavailable").into());
    }
    let stream_type = claim["value"]["stream_type"].as_str().unwrap_or("");
    let value_type = claim["value_type"].as_str().unwrap_or("");
    if !matches!(stream_type, "video" | "audio") {
        // A channel/livestream claim has no file stream_type of its own:
        // ask Odysee's live service for the channel's active HLS address.
        if value_type == "stream" && stream_type != "binary" {
            let channel = claim["signing_channel"]["claim_id"]
                .as_str()
                .or_else(|| claim["claim_id"].as_str())
                .ok_or("no Odysee live channel in this claim")?;
            let api = format!(
                "https://api.odysee.live/livestream/is_live?channel_claim_id={channel}"
            );
            let data = json_answer(
                site_request(ctx, "GET", &api, "odysee.com").call(),
                "Odysee live API",
            )?;
            let live = &data["data"];
            if !live["Live"].as_bool().unwrap_or(false) {
                return Err("this Odysee stream is not live".into());
            }
            let video = live["VideoURL"]
                .as_str()
                .filter(|u| u.starts_with("https://"))
                .ok_or("Odysee live stream did not return a video address")?;
            if !odysee_hls_answer(video, None) {
                return Err("Odysee live stream is not HLS".into());
            }
            return Ok(vec![SiteMedia {
                url: video.into(),
                label: "Live HLS stream".into(),
                kind: "hls",
                height: None,
                lang: None,
                audio: None,
            }]);
        }
        return Err("this Odysee claim is not downloadable video or audio".into());
    }

    let got = odysee_api(ctx, "get", odysee_get_params(ctx.page, &uri))?;
    let streaming = got["streaming_url"]
        .as_str()
        .filter(|u| u.starts_with("https://"))
        .ok_or("Odysee did not return a streaming address")?;
    let media_type = claim["value"]["source"]["media_type"].as_str().unwrap_or("");
    let h = claim["value"]["video"]["height"].as_u64().map(|n| n as u32);
    let mut rows: Vec<SiteMedia> = vec![];

    // A v3 API URL returns the original upload. Validate it as yt-dlp does:
    // if the request finally lands on HLS, it is just the transcoded player
    // path and must not become a bogus progressive row.
    let direct = {
        let mut out = streaming.to_string();
        for version in ["v1", "v2", "v4", "v5", "v6"] {
            out = out.replace(&format!("/api/{version}/"), "/api/v3/");
        }
        out
    };
    let direct_is_file = site_request(ctx, "GET", &direct, "odysee.com")
        .set("Referer", "https://odysee.com/")
        .call()
        .ok()
        .is_some_and(|resp| {
            !odysee_hls_answer(resp.get_url(), resp.header("Content-Type"))
        });
    if direct_is_file {
        push_media_row(&mut rows, SiteMedia {
            url: direct,
            label: "Original upload".into(),
            kind: odysee_kind(media_type, stream_type),
            height: h,
            lang: None,
            audio: None,
        });
    }

    // HEAD follows the player endpoint's redirect without downloading the
    // stream. Only expose the final HLS address; when there is no redirect
    // answer the validated original row above is still the downloadable file.
    if let Ok(resp) = site_request(ctx, "HEAD", streaming, "odysee.com")
        .set("Referer", "https://odysee.com/")
        .call()
    {
        let final_url = resp.get_url().to_string();
        if odysee_hls_answer(&final_url, resp.header("Content-Type")) {
            push_media_row(&mut rows, SiteMedia {
                url: final_url,
                label: "HLS stream".into(),
                kind: "hls",
                height: None,
                lang: None,
                audio: None,
            });
        }
    }
    if rows.is_empty() {
        return Err("no downloadable Odysee media found".into());
    }
    Ok(rows)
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
                    audio: None,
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
            audio: None,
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
                    audio: None,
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
            audio: None,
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
        // Reddit inserts promoted videos with the same custom element.
        // They are ads, not the post the user opened.
        if tag.to_ascii_lowercase().contains("post-promoted") {
            pos = end;
            continue;
        }
        if let Some(u) = html_tag_attr(tag, "src") {
            if u.contains("HLSPlaylist.m3u8") && !rows.iter().any(|r| r.url == u) {
                rows.push(SiteMedia {
                    url: u,
                    label: "HLS stream".into(),
                    kind: "hls",
                    height: None,
                    lang: None,
                    audio: None,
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
                    audio: None,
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
            audio: None,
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
            audio: None,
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
                audio: None,
            });
        }
        "hls" => rows.push(SiteMedia {
            url: u.into(),
            label: h
                .map(|h| format!("HLS {}", crate::dash::quality_name(h)))
                .unwrap_or_else(|| "HLS stream".into()),
            kind: "hls",
            height: h,
            lang: None,
            audio: None,
        }),
        "audio" => {
            let bitrate = meta["bitrate"]
                .as_u64()
                .or_else(|| meta["bitrate"].as_str().and_then(|s| s.parse().ok()));
            let label = bitrate
                .map(|b| format!("AAC audio {b}k"))
                .unwrap_or_else(|| "AAC audio".into());
            rows.push(SiteMedia {
                url: u.into(),
                label,
                kind: "aac",
                height: None,
                lang: None,
                audio: None,
            });
        }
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
    let probe = ctx
        .probe
        .filter(|p| p["kind"].as_str() == Some("rumble_embed"));
    let probed = probe
        .and_then(|p| p.get("data"))
        .filter(|d| d.is_object());
    let probe_id = probe
        .and_then(|p| p["id"].as_str())
        .filter(|id| !id.is_empty() && id.bytes().all(|b| b.is_ascii_alphanumeric()));
    let id = match rumble_embed_id(ctx.page).or_else(|| probe_id.map(str::to_string)) {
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
    let data = match probed {
        Some(data) => data.clone(),
        None => get_json(ctx, &api, "rumble.com")?,
    };
    let rows = rumble_rows_from_embed(&data);
    if rows.is_empty() {
        if let Some(msg) = data.pointer("/sys/msg").and_then(Value::as_str) {
            if !msg.is_empty() {
                return Err(format!("Rumble says: {msg}"));
            }
        }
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
fn streamable_rows_from_data(data: &Value) -> Vec<SiteMedia> {
    let mut rows: Vec<SiteMedia> = vec![];
    if let Some(files) = data["files"].as_object() {
        for (name, f) in files {
            let Some(raw) = f["url"].as_str() else { continue };
            let u = if let Some(rest) = raw.strip_prefix("//") {
                format!("https://{rest}")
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
    rows
}

fn streamable_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let id = streamable_id(ctx.page).ok_or("no Streamable video id in the address")?;
    let api = format!("https://ajax.streamable.com/videos/{id}");
    let data = get_json(ctx, &api, "streamable.com")?;
    if data["status"].as_u64() != Some(2) {
        return Err("this Streamable video is unavailable or still processing".into());
    }
    let rows = streamable_rows_from_data(&data);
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

fn twitch_usher_url(path: &str, token: &str, signature: &str) -> String {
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
    format!("https://usher.ttvnw.net/{path}.m3u8?{query}")
}

fn twitch_playlist_url(vod: &str, token: &str, signature: &str) -> String {
    twitch_usher_url(&format!("vod/{vod}"), token, signature)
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
        audio: None,
    }])
}

fn twitch_clip_slug(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if let Some((_, value)) = u.query_pairs().find(|(k, _)| k == "clip") {
        if !value.is_empty() {
            return Some(value.into_owned());
        }
    }
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    if host == "clips.twitch.tv" {
        return seg.first().filter(|s| !s.is_empty()).map(|s| (*s).to_string());
    }
    for i in 0..seg.len().saturating_sub(1) {
        if seg[i] == "clip" && !seg[i + 1].is_empty() {
            return Some(seg[i + 1].to_string());
        }
    }
    None
}

fn twitch_channel(page: &str) -> Option<String> {
    let u = url::Url::parse(page).ok()?;
    if u.host_str()?.eq_ignore_ascii_case("player.twitch.tv") {
        if let Some((_, value)) = u.query_pairs().find(|(k, _)| k == "channel") {
            let name = value.to_ascii_lowercase();
            return (!name.is_empty()
                && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
            .then_some(name);
        }
    }
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    if seg.len() != 1 {
        return None;
    }
    let name = seg[0].to_ascii_lowercase();
    (!matches!(
        name.as_str(),
        "videos" | "video" | "clip" | "clips" | "directory" | "settings" | "dashboard" | "p"
    ) && name.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_'))
    .then_some(name)
}

fn twitch_gql(ctx: &SiteCtx<'_>, body: String) -> Result<Value, String> {
    let mut req = site_request(ctx, "POST", "https://gql.twitch.tv/gql", "twitch.tv")
        .set("Content-Type", "application/json")
        .set("Client-ID", "ue6666qo983tsx6so1t0vnawi233wa");
    if let Some(auth) = cookie_value(ctx.cookies, "auth-token") {
        req = req.set("Authorization", &format!("OAuth {auth}"));
    }
    json_answer(req.send_string(&body), "Twitch GraphQL")
}

fn twitch_access_token(
    ctx: &SiteCtx<'_>,
    kind: &str,
    param: &str,
    id: &str,
) -> Result<(String, String), String> {
    let method = format!("{kind}PlaybackAccessToken");
    let query = format!(
        "{{ {method}({param}: \"{id}\", params: {{ platform: \"web\", playerBackend: \"mediaplayer\", playerType: \"site\" }}) {{ value signature }} }}"
    );
    let data = twitch_gql(ctx, serde_json::json!({"query": query}).to_string())?;
    let tok = data
        .get("data")
        .and_then(|d| d.get(&method))
        .ok_or_else(|| "Twitch did not return a playback token".to_string())?;
    let value = tok["value"].as_str().ok_or("Twitch playback token missing value")?.to_string();
    let sig = tok["signature"].as_str().ok_or("Twitch playback token missing signature")?.to_string();
    Ok((value, sig))
}

/// Twitch clips expose progressive MP4 qualities through the same GraphQL
/// playback token as the web player.
fn twitch_clip_rows(ctx: &SiteCtx<'_>, slug: &str) -> Result<Vec<SiteMedia>, String> {
    let body = serde_json::json!([{
        "operationName": "ShareClipRenderStatus",
        "variables": {"slug": slug},
        "extensions": {"persistedQuery": {
            "version": 1,
            "sha256Hash": "2db6a3b20eabf510bd3cf465ae2408834b59eb6b8af89ca73ab1486cacecfb63"
        }}
    }]).to_string();
    let data = twitch_gql(ctx, body)?;
    let clip = data
        .pointer("/0/data/clip")
        .filter(|c| c.is_object())
        .ok_or("this Twitch clip is unavailable")?;
    let token = &clip["playbackAccessToken"];
    let (value, sig) = (token["value"].as_str(), token["signature"].as_str());
    let Some((value, sig)) = value.zip(sig) else {
        return Err("Twitch did not return the clip playback token".into());
    };
    let mut rows: Vec<SiteMedia> = vec![];
    for asset in clip["assets"].as_array().into_iter().flatten() {
        for q in asset["videoQualities"].as_array().into_iter().flatten() {
            let Some(source) = q["sourceURL"].as_str().filter(|u| u.starts_with("https://")) else {
                continue;
            };
            let url = append_query(source, &[("sig", sig.into()), ("token", value.into())]);
            let h = q["quality"].as_str().and_then(|s| s.parse().ok());
            let label = h
                .map(|h| format!("MP4 {}", crate::dash::quality_name(h)))
                .unwrap_or_else(|| "MP4".into());
            push_media_row(&mut rows, mp4_row(url, label, h));
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    if rows.is_empty() {
        return Err("no downloadable MP4 qualities found in this Twitch clip".into());
    }
    Ok(rows)
}

/// A live Twitch channel. The signed master playlist is fetched once here
/// so offline channels do not produce a phantom row; the actual download
/// still uses WDM's normal HLS engine.
fn twitch_live_rows(ctx: &SiteCtx<'_>, channel: &str) -> Result<Vec<SiteMedia>, String> {
    let (value, sig) = twitch_access_token(ctx, "stream", "channelName", channel)?;
    let url = twitch_usher_url(&format!("api/channel/hls/{channel}"), &value, &sig);
    let manifest = fetch_text_limit(ctx, &url, "twitch.tv", 1024 * 1024)
        .map_err(|_| format!("{channel} is not live now"))?;
    if !manifest.trim_start().starts_with("#EXTM3U") {
        return Err("Twitch did not return a live playlist".into());
    }
    Ok(vec![SiteMedia {
        url,
        label: "Live HLS stream".into(),
        kind: "hls",
        height: None,
        lang: None,
        audio: None,
    }])
}

fn twitch_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    if twitch_vod_id(ctx.page).is_some() {
        return twitch_vod_rows(ctx);
    }
    if let Some(slug) = twitch_clip_slug(ctx.page) {
        return twitch_clip_rows(ctx, &slug);
    }
    if let Some(channel) = twitch_channel(ctx.page) {
        return twitch_live_rows(ctx, &channel);
    }
    Err("no Twitch video, clip or live channel in the address".into())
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


// -------------------------------------------------------------- Tumblr

fn tumblr_post(page: &str) -> Option<(String, String)> {
    let u = url::Url::parse(page).ok()?;
    let host = u.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    if !host_within(&host, "tumblr.com") {
        return None;
    }
    let seg: Vec<&str> = u.path_segments()?.filter(|s| !s.is_empty()).collect();
    let mut blog = String::new();
    let mut id = "";
    if host == "tumblr.com" || host == "www.tumblr.com" {
        if seg.len() >= 2 && seg[1].bytes().all(|b| b.is_ascii_digit()) {
            blog = seg[0].to_string();
            id = seg[1];
        } else if seg.len() >= 2 && seg[0] == "post" {
            id = seg[1];
        }
    } else if let Some(name) = host.strip_suffix(".tumblr.com") {
        if name.is_empty() || name.contains('.') {
            return None;
        }
        blog = name.to_string();
        if seg.len() >= 2
            && matches!(seg[0], "post" | "video")
            && seg[1].bytes().all(|b| b.is_ascii_digit())
        {
            id = seg[1];
        } else if seg.len() >= 2 && seg[1].bytes().all(|b| b.is_ascii_digit()) {
            id = seg[1];
        }
    }
    (!id.is_empty() && id.bytes().all(|b| b.is_ascii_digit())).then_some((blog, id.to_string()))
}

fn html_meta_content(html: &str, wanted: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let mut pos = 0;
    while let Some(i) = lower[pos..].find("<meta") {
        let start = pos + i;
        let end = lower[start..]
            .find('>')
            .map(|n| start + n + 1)
            .unwrap_or(html.len());
        let tag = &html[start..end];
        let key = html_tag_attr(tag, "property").or_else(|| html_tag_attr(tag, "name"));
        if key.is_some_and(|k| k.eq_ignore_ascii_case(wanted)) {
            if let Some(content) = html_tag_attr(tag, "content") {
                return Some(content);
            }
        }
        pos = end;
    }
    None
}

/// Every absolute HTTPS address visible in HTML or embedded JSON. This is
/// deliberately small and conservative: it is used only as a fallback after
/// the page's own metadata has been tried.
fn scan_https_urls(html: &str) -> Vec<String> {
    let norm = html_unescape(html).replace("\\/", "/");
    let bytes = norm.as_bytes();
    let mut out = vec![];
    let mut pos = 0;
    while let Some(i) = norm[pos..].find("https://") {
        let start = pos + i;
        let mut end = start;
        while end < bytes.len()
            && !bytes[end].is_ascii_whitespace()
            && !matches!(bytes[end], b'"' | b'\'' | b'<' | b'>' | b'\\')
        {
            end += 1;
        }
        let url = norm[start..end].trim_end_matches(|c| matches!(c, ',' | ';' | ')' | ']'));
        if url.len() > 8 && !out.iter().any(|u| u == url) {
            out.push(url.to_string());
        }
        pos = end.max(start + 8);
    }
    out
}

fn tumblr_media_url(raw: &str) -> Option<String> {
    let u = url::Url::parse(raw).ok()?;
    if u.scheme() != "https" {
        return None;
    }
    let host = u.host_str()?.to_ascii_lowercase();
    let path = u.path().to_ascii_lowercase();
    let media_host = host_within(&host, "media.tumblr.com");
    let looks_video = path.ends_with(".mp4")
        || path.ends_with(".mov")
        || u.query_pairs().any(|(k, v)| k == "format" && v == "mp4");
    (media_host && looks_video).then(|| raw.to_string())
}

fn trailing_height(raw: &str) -> Option<u32> {
    let u = url::Url::parse(raw).ok()?;
    let file = u.path_segments()?.next_back()?;
    let stem = file.rsplit_once('.').map(|(s, _)| s).unwrap_or(file);
    stem.rsplit('_').next()?.parse().ok()
}

fn tumblr_push(rows: &mut Vec<SiteMedia>, raw: &str, hint: &str) {
    let Some(url) = tumblr_media_url(raw) else { return };
    if rows.iter().any(|r| r.url == url) {
        return;
    }
    let h = trailing_height(&url);
    // `quality_name(720+)` already carries the HD badge; don't print it twice
    // when Tumblr's player also labels the source HD.
    let hint = if hint.eq_ignore_ascii_case("hd") && h.is_some_and(|n| n >= 720) {
        ""
    } else {
        hint
    };
    let label = match (h, hint) {
        (Some(h), "") => format!("MP4 {}", crate::dash::quality_name(h)),
        (Some(h), suffix) => format!("MP4 {} · {suffix}", crate::dash::quality_name(h)),
        (None, "") => "MP4".into(),
        (None, suffix) => format!("MP4 · {suffix}"),
    };
    rows.push(SiteMedia {
        url,
        label,
        kind: "mp4",
        height: h,
        lang: None,
        audio: None,
    });
}

fn tumblr_iframe_url(html: &str, blog: &str, id: &str) -> Option<String> {
    if blog.is_empty() {
        return None;
    }
    let needle = format!("/video/{blog}/{id}/");
    scan_https_urls(html).into_iter().find(|raw| {
        url::Url::parse(raw).ok().is_some_and(|u| {
            u.host_str().is_some_and(|h| host_within(h, "tumblr.com"))
                && u.path().starts_with(&needle)
        })
    })
}

fn html_attr_near(html: &str, key: &str) -> Option<String> {
    let lower = html.to_ascii_lowercase();
    let at = lower.find(&format!("{}=", key.to_ascii_lowercase()))?;
    let start = lower[..at].rfind('<').unwrap_or(0);
    let end = lower[at..]
        .find('>')
        .map(|n| at + n + 1)
        .unwrap_or(html.len());
    html_tag_attr(&html[start..end], key)
}

fn tumblr_sd_source(iframe: &str) -> Option<String> {
    let lower = iframe.to_ascii_lowercase();
    let at = lower.find("<source")?;
    let end = lower[at..]
        .find('>')
        .map(|n| at + n + 1)
        .unwrap_or(iframe.len());
    html_tag_attr(&iframe[at..end], "src")
}

fn tumblr_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    let (blog, id) = tumblr_post(ctx.page).ok_or("no Tumblr post id in the address")?;
    let owned;
    let html = match ctx.html {
        Some(h) => h,
        None => {
            let canonical = if blog.is_empty() {
                format!("https://www.tumblr.com/post/{id}")
            } else {
                format!("https://{blog}.tumblr.com/post/{id}")
            };
            // yt-dlp uses WhatsApp's agent here: Tumblr serves a much simpler
            // page to it, avoiding several web-app/anti-bot variants.
            let r = site_request(ctx, "GET", &canonical, "tumblr.com")
                .set("User-Agent", "WhatsApp/2.0")
                .call()
                .map_err(|e| format!("Tumblr page unavailable: {e}"))?;
            owned = read_response_text(r, 4 * 1024 * 1024)?;
            &owned
        }
    };

    let mut rows = vec![];
    if let Some(frame) = tumblr_iframe_url(html, &blog, &id) {
        if let Ok(r) = site_request(ctx, "GET", &frame, "tumblr.com").call() {
            if let Ok(frame_html) = read_response_text(r, 2 * 1024 * 1024) {
                let options = html_attr_near(&frame_html, "data-crt-options")
                    .and_then(|raw| serde_json::from_str::<Value>(&raw).ok());
                if let Some(hd) = options
                    .as_ref()
                    .and_then(|v| v["hdUrl"].as_str())
                    .map(str::to_string)
                {
                    if let Some(sd) = tumblr_sd_source(&frame_html) {
                        tumblr_push(&mut rows, &sd, "SD");
                    }
                    tumblr_push(&mut rows, &hd, "HD");
                }
            }
        }
    }

    if rows.is_empty() {
        for key in ["og:video:secure_url", "og:video:url", "og:video"] {
            if let Some(u) = html_meta_content(html, key) {
                tumblr_push(&mut rows, &u, "");
            }
        }
    }
    if rows.is_empty() {
        // Last resort for the newer React pages: pick Tumblr-hosted MP4s in
        // page order. This is deliberately after the post-specific metadata
        // so related-post videos do not crowd out the opened post.
        for u in scan_https_urls(html) {
            tumblr_push(&mut rows, &u, "");
            if rows.len() >= 4 {
                break;
            }
        }
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));
    if rows.is_empty() {
        return Err("no Tumblr-hosted video found in this post".into());
    }
    Ok(rows)
}

// -------------------------------------------------------------- Bilibili

fn bilibili_page_id(page: &str) -> Option<(Option<String>, Option<String>, usize)> {
    let u = url::Url::parse(page).ok()?;
    let host = u.host_str()?.trim_end_matches('.').to_ascii_lowercase();
    if !host_within(&host, "bilibili.com") {
        return None;
    }
    let mut bvid = None;
    let mut aid = None;
    for seg in u.path_segments()?.filter(|s| !s.is_empty()) {
        let prefix = seg.get(..2);
        if seg.len() >= 12 && prefix.is_some_and(|p| p.eq_ignore_ascii_case("bv")) {
            let id: String = seg.chars().take_while(|c| c.is_ascii_alphanumeric()).collect();
            if id.len() >= 12 {
                bvid = Some(id);
            }
        } else if seg.len() >= 3 && prefix.is_some_and(|p| p.eq_ignore_ascii_case("av")) {
            let id: String = seg[2..]
                .chars()
                .take_while(|c| c.is_ascii_digit())
                .collect();
            if !id.is_empty() {
                aid = Some(id);
            }
        }
    }
    for (k, v) in u.query_pairs() {
        if k == "bvid" && v.len() >= 12 {
            bvid = Some(v.into_owned());
        } else if k == "aid" && v.bytes().all(|b| b.is_ascii_digit()) {
            aid = Some(v.into_owned());
        }
    }
    let part = u
        .query_pairs()
        .find(|(k, _)| k == "p")
        .and_then(|(_, v)| v.parse::<usize>().ok())
        .unwrap_or(1)
        .max(1);
    (bvid.is_some() || aid.is_some()).then_some((bvid, aid, part))
}

/// Parse the first JSON value after `marker =` in an inline script. Serde's
/// streaming decoder stops at the object's closing brace, so the trailing
/// JavaScript does not need to be removed first.
fn assigned_json(html: &str, marker: &str) -> Option<Value> {
    let lower = html.to_ascii_lowercase();
    let pos = lower.find(&marker.to_ascii_lowercase())?;
    let bytes = html.as_bytes();
    let mut at = pos + marker.len();
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    if bytes.get(at) != Some(&b'=') {
        return None;
    }
    at += 1;
    while at < bytes.len() && bytes[at].is_ascii_whitespace() {
        at += 1;
    }
    serde_json::Deserializer::from_str(&html[at..])
        .into_iter::<Value>()
        .next()?
        .ok()
}

fn bilibili_media_url(v: &Value) -> Option<&str> {
    v["baseUrl"]
        .as_str()
        .or_else(|| v["base_url"].as_str())
        .or_else(|| v["url"].as_str())
        .filter(|u| u.starts_with("https://") || u.starts_with("http://"))
}

fn bilibili_quality_names(play: &Value) -> std::collections::BTreeMap<i64, String> {
    let mut out = std::collections::BTreeMap::new();
    for q in play["support_formats"].as_array().into_iter().flatten() {
        if let Some(id) = q["quality"].as_i64() {
            let name = q["new_description"]
                .as_str()
                .or_else(|| q["display_desc"].as_str())
                .unwrap_or("");
            if !name.is_empty() {
                out.insert(id, name.to_string());
            }
        }
    }
    out
}

fn bilibili_audio_entries(play: &Value) -> Vec<&Value> {
    let mut out = vec![];
    for a in play["dash"]["audio"].as_array().into_iter().flatten() {
        out.push(a);
    }
    for a in play["dash"]["dolby"]["audio"].as_array().into_iter().flatten() {
        out.push(a);
    }
    if play["dash"]["flac"]["audio"].is_object() {
        out.push(&play["dash"]["flac"]["audio"]);
    }
    out
}

fn bilibili_codec_tag(codecs: &str) -> &'static str {
    let c = codecs.to_ascii_lowercase();
    if c.contains("av01") || c.contains("av1") {
        " AV1"
    } else if c.contains("hev") || c.contains("hvc") || c.contains("h265") {
        " HEVC"
    } else if c.contains("vp9") || c.contains("vp09") {
        " VP9"
    } else {
        ""
    }
}

fn bilibili_quality_height(play: &Value) -> Option<u32> {
    let quality = play["quality"].as_i64()?;
    let mut texts = vec![];
    if let Some(fmt) = play["support_formats"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|fmt| fmt["quality"].as_i64() == Some(quality))
    {
        texts.extend([
            fmt["new_description"].as_str(),
            fmt["display_desc"].as_str(),
        ]);
    }
    if let (Some(qualities), Some(descriptions)) =
        (play["accept_quality"].as_array(), play["accept_description"].as_array())
    {
        if let Some(index) = qualities.iter().position(|q| q.as_i64() == Some(quality)) {
            texts.push(descriptions.get(index).and_then(Value::as_str));
        }
    }
    for text in texts.into_iter().flatten() {
        let mut best = None;
        let mut digits = String::new();
        for ch in text.chars().chain(std::iter::once(' ')) {
            if ch.is_ascii_digit() {
                digits.push(ch);
            } else {
                if !digits.is_empty() {
                    if let Ok(n) = digits.parse::<u32>() {
                        if (144..=4320).contains(&n) {
                            best = Some(n);
                        }
                    }
                    digits.clear();
                }
                if ch == 'P' || ch == 'p' {
                    if let Some(n) = best {
                        return Some(n);
                    }
                }
            }
        }
        if let Some(n) = best {
            return Some(n);
        }
    }
    match quality {
        127 | 120 => Some(2160),
        116 | 112 | 80 => Some(1080),
        74 | 64 => Some(720),
        32 => Some(480),
        16 | 15 => Some(360),
        _ => None,
    }
}

fn bilibili_rows_from_play(play: &Value) -> Vec<SiteMedia> {
    let names = bilibili_quality_names(play);
    let audios = bilibili_audio_entries(play);
    let mut audio_rows: Vec<(u64, String, String)> = vec![];
    for a in &audios {
        let Some(url) = bilibili_media_url(a) else { continue };
        let bw = a["bandwidth"].as_u64().unwrap_or(0);
        let codec = a["codecs"].as_str().unwrap_or("").to_string();
        if !audio_rows.iter().any(|(_, u, _)| u == url) {
            audio_rows.push((bw, url.to_string(), codec));
        }
    }
    audio_rows.sort_by_key(|x| std::cmp::Reverse(x.0));
    // Dolby/FLAC rows are valid standalone premium audio, but WDM's MP4
    // pair muxer is AAC-oriented. Pair video with the best MPEG-4 AAC lane;
    // exposing the premium lane separately is better than producing a mux
    // the container writer cannot represent.
    let best_audio = audio_rows
        .iter()
        .find(|(_, _, codec)| {
            let c = codec.to_ascii_lowercase();
            c.is_empty() || c.contains("mp4a")
        })
        .map(|(_, u, _)| u.clone());

    let mut rows = vec![];
    for v in play["dash"]["video"].as_array().into_iter().flatten() {
        let Some(url) = bilibili_media_url(v).map(str::to_string) else { continue };
        if rows.iter().any(|r: &SiteMedia| r.url == url) {
            continue;
        }
        let h = v["height"].as_u64().map(|n| n as u32);
        let bw = v["bandwidth"].as_u64().unwrap_or(0);
        let codec = v["codecs"].as_str().unwrap_or("");
        let qname = h.map(crate::dash::quality_name).or_else(|| {
            v["id"]
                .as_i64()
                .and_then(|id| names.get(&id))
                .cloned()
        });
        let mut label = match qname {
            Some(q) => format!("MP4 {q}{}", bilibili_codec_tag(codec)),
            None => format!("MP4{}", bilibili_codec_tag(codec)),
        };
        if best_audio.is_some() {
            label.push_str(" · video only");
        }
        if bw > 0 {
            label.push_str(&format!(" · {}k", (bw + 500) / 1000));
        }
        rows.push(SiteMedia {
            url,
            label,
            kind: "mp4",
            height: h,
            lang: None,
            audio: if best_audio.is_some() { best_audio.clone() } else { None },
        });
    }
    rows.sort_by_key(|r| std::cmp::Reverse(r.height.unwrap_or(0)));

    for (bw, url, codec) in audio_rows {
        let kbps = if bw > 0 { format!(" {}k", (bw + 500) / 1000) } else { String::new() };
        let lower = codec.to_ascii_lowercase();
        let family = if lower.contains("flac") {
            "FLAC audio"
        } else if lower.contains("ec-3") || lower.contains("eac3") || lower.contains("ac-3") {
            "Dolby audio"
        } else {
            "M4A audio"
        };
        rows.push(SiteMedia {
            url,
            label: format!("{family}{kbps}{}", bilibili_codec_tag(&codec)),
            kind: "m4a",
            height: None,
            lang: None,
            audio: None,
        });
    }

    // Legacy playurl answers carry progressive MP4/FLV in `durl`. Multiple
    // fragments cannot be represented as one plain file without corrupting
    // timestamps, so expose only the single-file form.
    if rows.is_empty() {
        if let Some(parts) = play["durl"].as_array() {
            if parts.len() == 1 {
                if let Some(url) = bilibili_media_url(&parts[0]).map(str::to_string) {
                    let lower = url.split('?').next().unwrap_or("").to_ascii_lowercase();
                    let flv = lower.ends_with(".flv") || play["format"].as_str().is_some_and(|f| f.contains("flv"));
                    let height = bilibili_quality_height(play);
                    rows.push(SiteMedia {
                        url,
                        label: format!(
                            "{}{} · progressive",
                            if flv { "FLV" } else { "MP4" },
                            height.map(|h| format!(" {}", crate::dash::quality_name(h))).unwrap_or_default()
                        ),
                        kind: if flv { "flv" } else { "mp4" },
                        height,
                        lang: None,
                        audio: None,
                    });
                }
            }
        }
    }
    rows
}

fn bilibili_wbi_file_key(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let file = u.path_segments()?.next_back()?;
    let stem = file.split('.').next()?;
    (!stem.is_empty()).then(|| stem.to_string())
}

fn bilibili_wbi_key(ctx: &SiteCtx<'_>) -> Result<String, String> {
    let nav = json_answer(
        site_request(ctx, "GET", "https://api.bilibili.com/x/web-interface/nav", "bilibili.com")
            .call(),
        "Bilibili session",
    )?;
    let img = nav.pointer("/data/wbi_img/img_url")
        .and_then(Value::as_str)
        .and_then(bilibili_wbi_file_key)
        .ok_or("Bilibili did not return its WBI image key")?;
    let sub = nav.pointer("/data/wbi_img/sub_url")
        .and_then(Value::as_str)
        .and_then(bilibili_wbi_file_key)
        .ok_or("Bilibili did not return its WBI sub key")?;
    let lookup = format!("{img}{sub}");
    const MIXIN: [usize; 64] = [
        46, 47, 18, 2, 53, 8, 23, 32, 15, 50, 10, 31, 58, 3, 45, 35, 27, 43, 5, 49,
        33, 9, 42, 19, 29, 28, 14, 39, 12, 38, 41, 13, 37, 48, 7, 16, 24, 55, 40,
        61, 26, 17, 0, 1, 60, 51, 30, 4, 22, 25, 54, 21, 56, 59, 6, 63, 57, 62, 11,
        36, 20, 34, 44, 52,
    ];
    let bytes = lookup.as_bytes();
    let key: String = MIXIN
        .iter()
        .filter_map(|i| bytes.get(*i).copied())
        .map(char::from)
        .take(32)
        .collect();
    (key.len() == 32).then_some(key).ok_or_else(|| "Bilibili returned a short WBI key".into())
}

fn bilibili_noise_step(seed: &mut u64) -> u64 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 7;
    *seed ^= *seed << 17;
    *seed
}

fn bilibili_noise_below(seed: &mut u64, n: u64) -> u64 {
    bilibili_noise_step(seed) % n
}

fn bilibili_noise_string(seed: &mut u64, min: usize, max: usize) -> String {
    // Bilibili only expects browser-fingerprint-shaped noise here; printable
    // non-whitespace ASCII avoids needing entropy or a randomness dependency.
    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789_-+=.,;:?@#$%&/[]{}<>";
    let len = min + bilibili_noise_below(seed, (max - min + 1) as u64) as usize;
    (0..len)
        .map(|_| CHARS[bilibili_noise_below(seed, CHARS.len() as u64) as usize] as char)
        .collect()
}

fn bilibili_base64(data: &str) -> String {
    const ABC: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.as_bytes().chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(ABC[(n >> 18) as usize & 63] as char);
        out.push(ABC[(n >> 12) as usize & 63] as char);
        out.push(if chunk.len() > 1 { ABC[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if chunk.len() > 2 { ABC[n as usize & 63] as char } else { '=' });
    }
    out
}

/// The web player sends these device-fingerprint shaped fields with every
/// playurl request. yt-dlp reproduces them; without them Bilibili often
/// answers with the limited progressive ladder or a 412 risk-control page.
fn bilibili_dm_params() -> std::collections::BTreeMap<String, String> {
    use std::sync::atomic::{AtomicU64, Ordering};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0x9e3779b97f4a7c15);
    let mut seed = now ^ SEQ.fetch_add(0x9e3779b97f4a7c15, Ordering::Relaxed);
    if seed == 0 {
        seed = 0x2f6e2b1fd213ad89;
    }
    const DIMS: &[(u32, u32, u64)] = &[
        (1920, 1080, 18), (1366, 768, 18), (1536, 864, 17), (1280, 720, 8),
        (2560, 1440, 7), (1440, 900, 5), (1600, 900, 5),
    ];
    let total: u64 = DIMS.iter().map(|(_, _, w)| w).sum();
    let mut pick = bilibili_noise_below(&mut seed, total);
    let mut dim = DIMS[0];
    for d in DIMS {
        if pick < d.2 {
            dim = *d;
            break;
        }
        pick -= d.2;
    }
    let rnd_wh = bilibili_noise_below(&mut seed, 114) as u32;
    let wh = [
        (2 * dim.0 + 2 * dim.1 + 3 * rnd_wh) as i64,
        4 * dim.0 as i64 - dim.1 as i64 + rnd_wh as i64,
        rnd_wh as i64,
    ];
    let top = bilibili_noise_below(&mut seed, 101) as i64;
    let rnd_of = bilibili_noise_below(&mut seed, 514) as i64;
    let of = [3 * top + rnd_of, 4 * top + 2 * rnd_of, rnd_of];
    let img = bilibili_noise_string(&mut seed, 16, 64);
    let cover = bilibili_noise_string(&mut seed, 32, 128);
    let mut img_b64 = bilibili_base64(&img);
    let mut cover_b64 = bilibili_base64(&cover);
    // The web fingerprint script strips the final two characters, not merely
    // canonical padding. yt-dlp preserves that quirk exactly.
    for _ in 0..2 {
        img_b64.pop();
        cover_b64.pop();
    }
    let inter = format!(
        "{{\"ds\":[],\"wh\":[{},{},{}],\"of\":[{},{},{}]}}",
        wh[0], wh[1], wh[2], of[0], of[1], of[2]
    );
    std::collections::BTreeMap::from([
        ("dm_img_list".into(), "[]".into()),
        ("dm_img_str".into(), img_b64),
        ("dm_cover_img_str".into(), cover_b64),
        ("dm_img_inter".into(), inter),
    ])
}

fn bilibili_sign_wbi(
    mut params: std::collections::BTreeMap<String, String>,
    key: &str,
) -> String {
    let wts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    params.insert("wts".into(), wts.to_string());
    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        let clean: String = v.chars().filter(|c| !matches!(c, '!' | '\'' | '(' | ')' | '*')).collect();
        ser.append_pair(&k, &clean);
    }
    let query = ser.finish();
    let rid = format!("{:x}", md5::compute(format!("{query}{key}")));
    format!("{query}&w_rid={rid}")
}

fn bilibili_playinfo_answer(result: Result<ureq::Response, ureq::Error>) -> Result<Value, String> {
    let answer = json_answer(result, "Bilibili playurl")?;
    if answer["code"].as_i64() != Some(0) {
        let msg = answer["message"].as_str().unwrap_or("video unavailable");
        return Err(format!("Bilibili playurl says: {msg}"));
    }
    answer["data"]
        .as_object()
        .map(|_| answer["data"].clone())
        .ok_or_else(|| "Bilibili playurl returned no data".into())
}

fn bilibili_download_playinfo(
    ctx: &SiteCtx<'_>,
    bvid: Option<&str>,
    aid: Option<&str>,
    cid: u64,
) -> Result<Value, String> {
    let mut params = std::collections::BTreeMap::new();
    if let Some(id) = bvid {
        params.insert("bvid".into(), id.to_string());
    } else if let Some(id) = aid {
        params.insert("aid".into(), id.to_string());
    }
    params.insert("cid".into(), cid.to_string());
    params.insert("fnval".into(), "4048".into());
    params.extend(bilibili_dm_params());
    if !ctx.cookies.is_some_and(|c| c.contains("SESSDATA=")) {
        params.insert("try_look".into(), "1".into());
    }

    // The unsigned web endpoint still answers the same playurl object on
    // ordinary videos, while the WBI endpoint is the one yt-dlp prefers.
    // Try the signed form first, then the legacy form when Bilibili's risk
    // control rejects the native client outright (often HTTP 412).
    let wbi = (|| {
        let key = bilibili_wbi_key(ctx)?;
        let query = bilibili_sign_wbi(params.clone(), &key);
        let url = format!("https://api.bilibili.com/x/player/wbi/playurl?{query}");
        Ok::<Value, String>(bilibili_playinfo_answer(
            site_request(ctx, "GET", &url, "bilibili.com")
                .set("Origin", "https://www.bilibili.com")
                .call(),
        )?)
    })();
    if let Ok(play) = wbi {
        return Ok(play);
    }

    let mut ser = url::form_urlencoded::Serializer::new(String::new());
    for (k, v) in params {
        ser.append_pair(&k, &v);
    }
    let url = format!("https://api.bilibili.com/x/player/playurl?{}", ser.finish());
    match bilibili_playinfo_answer(
        site_request(ctx, "GET", &url, "bilibili.com")
            .set("Origin", "https://www.bilibili.com")
            .call(),
    ) {
        Ok(play) => Ok(play),
        Err(e) => Err(match wbi {
            Err(wbi_e) if e.contains("HTTP 412") => wbi_e,
            _ => e,
        }),
    }
}

fn bilibili_cid_from_media_url(raw: &str) -> Option<u64> {
    let u = url::Url::parse(raw).ok()?;
    let parts: Vec<&str> = u.path_segments()?.collect();
    if parts.len() >= 5 && parts[0] == "upgcxcode" {
        let cid = parts[3];
        if cid.len() >= 4
            && cid.bytes().all(|b| b.is_ascii_digit())
            && parts[4].starts_with(&format!("{cid}-"))
        {
            return cid.parse().ok();
        }
    }
    None
}

fn bilibili_cid_in_value(v: &Value) -> Option<u64> {
    if let Some(s) = v.as_str() {
        if let Some(cid) = bilibili_cid_from_media_url(s) {
            return Some(cid);
        }
    }
    if let Some(items) = v.as_array() {
        return items.iter().find_map(bilibili_cid_in_value);
    }
    if let Some(map) = v.as_object() {
        return map.values().find_map(bilibili_cid_in_value);
    }
    None
}

fn bilibili_rows(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    // b23.tv is only a shortlink. Follow it once, then treat the final
    // bilibili.com address as the page; no bilibili cookies are sent to the
    // shortener itself.
    let resolved_page;
    let mut page = ctx.page;
    if url::Url::parse(page)
        .ok()
        .and_then(|u| u.host_str().map(str::to_owned))
        .is_some_and(|host| host_within(&host, "b23.tv"))
    {
        let resp = site_request(ctx, "GET", page, "b23.tv")
            .call()
            .map_err(|e| format!("Bilibili shortlink unavailable: {e}"))?;
        resolved_page = resp.get_url().to_string();
        page = &resolved_page;
    }
    let (url_bvid, url_aid, part) =
        bilibili_page_id(page).ok_or("no Bilibili video id in the address")?;
    let owned;
    let html = match ctx.html {
        Some(h) => h,
        None => {
            owned = fetch_text(ctx, page, "bilibili.com")
                .map_err(|e| format!("Bilibili page unavailable: {e}"))?;
            &owned
        }
    };

    let embedded_play = assigned_json(html, "window.__playinfo__")
        .and_then(|v| v["data"].as_object().map(|_| v["data"].clone()));
    let embedded_rows = embedded_play
        .as_ref()
        .map(|play| bilibili_rows_from_play(play))
        .unwrap_or_default();
    let state = assigned_json(html, "window.__INITIAL_STATE__");

    let probed_play = ctx
        .probe
        .filter(|p| p["kind"].as_str() == Some("bilibili_playinfo"))
        .and_then(|p| p.get("data"))
        .filter(|d| d.is_object())
        .cloned();

    // Bilibili may remove the serialized state script after booting the
    // player. The media URLs still carry the cid in /upgcxcode/xx/yy/<cid>/,
    // which lets the signed API path work even in that reduced document.
    let video = state.as_ref().and_then(|state| {
        if state["videoData"].is_object() {
            Some(&state["videoData"])
        } else if state["videoInfo"].is_object() {
            Some(&state["videoInfo"])
        } else {
            None
        }
    });
    if let Some(state) = state.as_ref() {
        if state.pointer("/error/trueCode").and_then(Value::as_i64) == Some(-403) {
            return Err("this Bilibili video requires a permitted signed-in account".into());
        }
        if state.pointer("/error/trueCode").and_then(Value::as_i64) == Some(-404) {
            return Err("this Bilibili video is deleted or geo-restricted".into());
        }
    }
    if video.is_none() && embedded_rows.is_empty() && probed_play.is_none() {
        return Err("no Bilibili video data found on the page".into());
    }

    let bvid = video
        .and_then(|v| v["bvid"].as_str())
        .map(str::to_string)
        .or(url_bvid);
    let aid = video
        .and_then(|v| v["aid"].as_u64())
        .map(|n| n.to_string())
        .or(url_aid);
    let mut cid = video
        .and_then(|v| {
            v.pointer("/pages")
                .and_then(Value::as_array)
                .and_then(|pages| pages.get(part.saturating_sub(1)))
                .and_then(|p| p["cid"].as_u64())
                .or_else(|| v["cid"].as_u64())
        });
    if cid.is_none() {
        cid = embedded_play.as_ref().and_then(bilibili_cid_in_value);
    }

    // A page-realm probe is authoritative when present: the browser passed
    // Bilibili's client/TLS/risk checks and received the same playurl object
    // the native API ladder wanted. Native API remains the normal path;
    // embedded playinfo is the final fallback.
    let mut api_error = None;
    let mut play = probed_play;
    if play.is_none() {
        if let Some(cid) = cid {
            match bilibili_download_playinfo(ctx, bvid.as_deref(), aid.as_deref(), cid) {
                Ok(answer) => play = Some(answer),
                Err(e) => api_error = Some(e),
            }
        }
    }
    if play.is_none() {
        play = embedded_play;
    }
    let rows = play
        .as_ref()
        .map(|p| bilibili_rows_from_play(p))
        .unwrap_or_default();
    if !rows.is_empty() {
        return Ok(rows);
    }
    if !embedded_rows.is_empty() {
        return Ok(embedded_rows);
    }
    if let Some(e) = api_error {
        return Err(e);
    }
    Err("no downloadable Bilibili video formats found".into())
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
        audio: None,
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
fn instagram_rows_for(ctx: &SiteCtx<'_>) -> Result<Vec<SiteMedia>, String> {
    if let Some(data) = ctx
        .probe
        .filter(|p| p["kind"].as_str() == Some("instagram_media"))
        .and_then(|p| p.get("data"))
        .filter(|d| d.is_object())
    {
        if let Ok(serialized) = serde_json::to_string(data) {
            let rows = instagram_rows(&serialized);
            if !rows.is_empty() {
                return Ok(rows);
            }
        }
    }
    let html = ctx.html.ok_or("the page wasn't sent")?;
    Ok(instagram_rows(html))
}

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
                    audio: None,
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
                        audio: None,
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
    let probe = msg.get("probe").filter(|v| v.is_object());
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
        probe,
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
                "audio": r.audio,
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
    fn media_rule_catalog_v2_validates_declarative_programs() {
        let catalog = parse_media_rule_catalog(br##"{
            "version": 2,
            "sites": {
                "Media.Example": {
                    "attributes": {"data-stream": "application/dash+xml"},
                    "selectors": [
                        {
                            "query": "video[data-hls]", "attribute": "data-hls",
                            "mime": "application/vnd.apple.mpegurl", "label": "HLS"
                        },
                        {
                            "query": "script[data-player]", "text": true, "document": true,
                            "pattern": "https://[^\\s]+\\.mp4", "mime": "video/mp4"
                        }
                    ],
                    "responses": [{
                        "url": "^https://api\\.media\\.example/player/",
                        "content_type": "application/json",
                        "max_body": 1048576,
                        "extract": [
                            {"type":"json", "path":"playback.*.hls", "mime":"application/vnd.apple.mpegurl"},
                            {"type":"regex", "pattern":"https://[^\"]+\\.mp4", "mime":"VIDEO/mp4", "label":"MP4"}
                        ]
                    }],
                    "probes": [{
                        "name":"player", "method":"GET",
                        "url":"https://api.media.example/player{path}?page={page}",
                        "hosts":["media.example"],
                        "headers":{"Accept":"application/json","X-Player":"1"},
                        "extract":[{"type":"json", "path":"streams.*.url", "mime":"video/mp4"}]
                    }]
                }
            }
        }
        "##).unwrap();
        assert!(catalog.has_programs());
        let site = &catalog.sites["media.example"];
        assert_eq!(site.attributes["data-stream"], "application/dash+xml");
        assert_eq!(site.selectors[0].label.as_deref(), Some("HLS"));
        assert!(site.selectors[1].text);
        assert_eq!(site.selectors[1].pattern.as_deref(), Some(r"https://[^\s]+\.mp4"));
        assert_eq!(site.responses[0].extract.len(), 2);
        assert_eq!(site.responses[0].extract[1].mime, "video/mp4");
        assert_eq!(site.probes[0].method, "GET");
        assert_eq!(
            catalog.attribute_rules()["media.example"]["data-stream"],
            "application/dash+xml"
        );

        let legacy = parse_media_rule_catalog(
            br#"{"media.example":{"data-stream":"application/dash+xml"}}"#,
        ).unwrap();
        assert!(!legacy.has_programs());
        assert_eq!(legacy.len(), 1);
        assert!(legacy.sites["media.example"].exact);

        for bad in [
            r##"{"version":2,"sites":{"*":{"responses":[]}}}"##,
            r##"{"version":2,"sites":{"media.example":{"probes":[{"method":"GET","url":"http://api.example/x","extract":[]}]}}}"##,
            r##"{"version":2,"sites":{"media.example":{"probes":[{"method":"GET","url":"https://api.example/{evil}","extract":[{"type":"json","path":"x","mime":"video/mp4"}]}]}}}"##,
            r##"{"version":2,"sites":{"media.example":{"probes":[{"method":"GET","url":"https://api.example/x","headers":{"Cookie":"sid=1"},"extract":[{"type":"json","path":"x","mime":"video/mp4"}]}]}}}"##,
            r##"{"version":2,"sites":{"media.example":{"responses":[{"url":"x","extract":[{"type":"json","path":"x","mime":"text/html"}]}]}}}"##,
            r##"{"version":2,"sites":{"media.example":{"selectors":[{"query":"script","text":true,"attribute":"data-x","mime":"video/mp4"}]}}}"##,
            r##"{"version":2,"sites":{"media.example":{"selectors":[{"query":"script","text":true,"group":1,"mime":"video/mp4"}]}}}"##,
        ] {
            assert!(parse_media_rule_catalog(bad.as_bytes()).is_err(), "{bad}");
        }
    }

    #[test]
    fn sites_and_ids() {
        assert_eq!(site_of("https://vimeo.com/76979871"), Some(Site::Vimeo));
        assert_eq!(
            site_of("https://www.facebook.com/watch/?v=1"),
            Some(Site::Facebook)
        );
        assert_eq!(site_of("https://m.vk.com/video-1_2"), Some(Site::Vk));
        assert_eq!(site_of("https://example.com/"), None);
        assert_eq!(site_of("https://b23.tv/abc123"), Some(Site::Bilibili));
        assert_eq!(site_of("lbry://@lbry#3f/odysee#7"), Some(Site::Odysee));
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
    fn dailymotion_probe_metadata_is_used_without_a_native_fetch() {
        let answer = site_media(&json!({
            "page": "https://www.dailymotion.com/video/x5kesuj",
            "probe": {"kind": "dailymotion_metadata", "id": "x5kesuj", "data": {
                "qualities": {"auto": [{"type": "application/x-mpegURL", "url": "https://dm/probe.m3u8"}]}
            }}
        }));
        assert_eq!(answer["ok"], true);
        assert_eq!(answer["rows"][0]["url"], "https://dm/probe.m3u8");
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
    fn instagram_probe_rows_do_not_need_page_html() {
        let answer = site_media(&json!({
            "page": "https://www.instagram.com/reel/C6kq4auLanf/",
            "probe": {"kind": "instagram_media", "id": "C6kq4auLanf", "data": {
                "video_versions": [{"url": "https://cdn.example/probe.mp4", "height": 720}]
            }}
        }));
        assert_eq!(answer["ok"], true);
        assert_eq!(answer["rows"][0]["url"], "https://cdn.example/probe.mp4");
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
        assert_eq!(
            twitter_video_index("https://x.com/CaptainAmerica/status/719944021058060289/video/2"),
            Some(2)
        );
        assert_eq!(
            twitter_video_index("https://x.com/CaptainAmerica/status/719944021058060289"),
            None
        );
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
    fn twitter_video_url_selects_only_that_media_item() {
        let media = |id: &str, url: &str| json!({
            "type": "video", "id_str": id,
            "video_info": {"variants": [
                {"bitrate": 1000000, "content_type": "video/mp4", "url": url}
            ]}
        });
        let result = json!({"media_entities2": [
            media("first", "https://video.twimg.com/vid/640x360/one.mp4"),
            media("second", "https://video.twimg.com/vid/1280x720/two.mp4")
        ]});
        let all = twitter_rows_from_result(&result);
        assert!(all.iter().any(|r| r.url.contains("one.mp4") && r.label.ends_with("video 1")));
        assert!(all.iter().any(|r| r.url.contains("two.mp4") && r.label.ends_with("video 2")));
        let second = twitter_rows_from_result_selected(&result, Some(2));
        assert_eq!(second.len(), 1);
        assert!(second[0].url.contains("two.mp4"));
        assert!(!second[0].label.contains("video 2"));
        assert!(twitter_rows_from_result_selected(&result, Some(3)).is_empty());

        let mut selected_result = result.clone();
        selected_result["card"] = json!({"legacy": {"binding_values": [
            {"key": "player_hls_url", "value": {"string_value": "https://video.twimg.com/card.m3u8"}}
        ]}});
        let agent = ureq::AgentBuilder::new().build();
        let ctx = SiteCtx {
            page: "https://x.com/example/status/1/video/2",
            html: None,
            cookies: None,
            user_agent: None,
            probe: None,
            agent: &agent,
        };
        let rows = twitter_rows_for_result(&ctx, &selected_result);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].url.contains("two.mp4"));
    }

    #[test]
    fn bilibili_probe_playinfo_supplies_the_quality_ladder() {
        let answer = site_media(&json!({
            "page": "https://www.bilibili.com/video/BV1Yw22znEgh/",
            "html": r#"<script>window.__INITIAL_STATE__={"videoData":{"bvid":"BV1Yw22znEgh","cid":44922438277}};</script>"#,
            "probe": {"kind": "bilibili_playinfo", "data": {"dash": {
                "video": [{"id": 80, "baseUrl": "https://upos.example/video.m4s", "width": 1920, "height": 1080, "codecs": "avc1.640028", "mimeType": "video/mp4", "bandwidth": 1000}],
                "audio": [{"id": 30216, "baseUrl": "https://upos.example/audio.m4s", "codecs": "mp4a.40.2", "mimeType": "audio/mp4", "bandwidth": 128000}]
            }}}
        }));
        assert_eq!(answer["ok"], true);
        assert_eq!(answer["rows"][0]["audio"], "https://upos.example/audio.m4s");
    }

    #[test]
    fn odysee_uris_and_kinds() {
        assert_eq!(
            odysee_uri("https://odysee.com/@Mantega:1/First-day-LBRY:1").as_deref(),
            Some("lbry://@Mantega#1/First-day-LBRY#1")
        );
        assert_eq!(
            odysee_uri("https://odysee.com/$/embed/@Mantega:1/First-day-LBRY:1").as_deref(),
            Some("lbry://@Mantega#1/First-day-LBRY#1")
        );
        assert_eq!(odysee_uri("lbry://@test#1/video#2").as_deref(), Some("lbry://@test#1/video#2"));
        assert_eq!(odysee_kind("video/mp4", "video"), "mp4");
        assert_eq!(odysee_kind("video/webm", "video"), "webm");
        assert_eq!(odysee_kind("audio/mpeg", "audio"), "mp3");
        assert_eq!(odysee_kind("audio/mp4", "audio"), "m4a");
        let signed = odysee_get_params(
            "https://odysee.com/@a:b/video:c?signature=sig%20one&signature_ts=123&x=drop",
            "lbry://@a#b/video#c",
        );
        assert_eq!(signed["uri"], "lbry://@a#b/video#c");
        assert_eq!(signed["signature"], "sig one");
        assert_eq!(signed["signature_ts"], "123");
        assert!(signed.get("x").is_none());
        assert!(odysee_hls_answer("https://cdn.e/x/index.m3u8?sig=1", None));
        assert!(odysee_hls_answer("https://cdn.e/x/play", Some("application/vnd.apple.mpegurl")));
        assert!(!odysee_hls_answer("https://cdn.e/x/file.mp4?x=.m3u8", Some("video/mp4")));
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
            "hls": {"360": {"url": "https://hugh.cdn.rumble.cloud/360.m3u8", "meta": {"h": 360}}},
            "audio": {"192": {"url": "https://hugh.cdn.rumble.cloud/audio.aac", "meta": {"bitrate": 192}}},
            "tar": [{"url": "https://hugh.cdn.rumble.cloud/tar", "meta": {}}]
        }});
        let rows = rumble_rows_from_embed(&data);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].height, Some(480));
        assert!(rows.iter().any(|r| r.kind == "webm"));
        let hls = rows.iter().find(|r| r.kind == "hls").unwrap();
        assert_eq!(hls.height, Some(360));
        assert_eq!(hls.label, "HLS 360p");
        let audio = rows.iter().find(|r| r.kind == "aac").unwrap();
        assert_eq!(audio.label, "AAC audio 192k");
        assert!(!rows.iter().any(|r| r.url.ends_with("tar")));

        let answer = site_media(&json!({
            "page": "https://rumble.com/v7hs16e-example.html",
            "probe": {"kind": "rumble_embed", "id": "vx", "data": {"ua": {"audio": {"192": {
                "url": "https://hugh.cdn.rumble.cloud/audio.aac", "meta": {"bitrate": 192}
            }}}}}
        }));
        assert_eq!(answer["ok"], true);
        assert_eq!(answer["rows"][0]["kind"], "aac");
        assert_eq!(answer["rows"][0]["label"], "AAC audio 192k");
    }

    #[test]
    fn streamable_ids() {
        assert_eq!(streamable_id("https://streamable.com/dnd1").as_deref(), Some("dnd1"));
        assert_eq!(streamable_id("https://streamable.com/e/dnd1").as_deref(), Some("dnd1"));
        assert_eq!(streamable_id("https://streamable.com/s/okkqk/drxjds").as_deref(), Some("drxjds"));
        assert_eq!(streamable_id("https://streamable.com/"), None);
        let data = json!({"status": 2, "files": {"mp4": {"url": "//cdn-cf-east.streamable.com/video/mp4/dnd1.mp4", "height": 720}}});
        let rows = streamable_rows_from_data(&data);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].url, "https://cdn-cf-east.streamable.com/video/mp4/dnd1.mp4");
        assert_eq!(rows[0].height, Some(720));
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
        assert_eq!(twitch_clip_slug("https://clips.twitch.tv/FaintLightGullWholeWheat").as_deref(), Some("FaintLightGullWholeWheat"));
        assert_eq!(twitch_clip_slug("https://www.twitch.tv/xqc/clip/CulturedAmazingKuduDatSheffy-TiZ_-ixAGYR3y2Uy").as_deref(), Some("CulturedAmazingKuduDatSheffy-TiZ_-ixAGYR3y2Uy"));
        assert_eq!(twitch_clip_slug("https://clips.twitch.tv/embed?clip=InquisitiveBreakableYogurtJebaited").as_deref(), Some("InquisitiveBreakableYogurtJebaited"));
        assert_eq!(twitch_channel("https://www.twitch.tv/monstercat").as_deref(), Some("monstercat"));
        assert_eq!(twitch_channel("https://player.twitch.tv/?channel=lotsofs").as_deref(), Some("lotsofs"));
        assert_eq!(twitch_channel("https://www.twitch.tv/directory"), None);
        let live = twitch_usher_url("api/channel/hls/monstercat", "tok", "sig");
        assert!(live.starts_with("https://usher.ttvnw.net/api/channel/hls/monstercat.m3u8?"));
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
        let ad = r#"<shreddit-player post-promoted src="https://cf.v.redd.it/ad/HLSPlaylist.m3u8"></shreddit-player>
<shreddit-player src="https://v.redd.it/post/HLSPlaylist.m3u8"></shreddit-player>"#;
        let rows = reddit_rows_from_html(ad);
        assert_eq!(rows.len(), 1);
        assert!(rows[0].url.contains("/post/"));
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
    fn tumblr_ids_meta_and_media_urls() {
        assert_eq!(
            tumblr_post("https://maskofthedragon.tumblr.com/post/626907179849564160/mona-talking"),
            Some(("maskofthedragon".into(), "626907179849564160".into()))
        );
        assert_eq!(
            tumblr_post("https://www.tumblr.com/autumnsister/765162750456578048?source=share"),
            Some(("autumnsister".into(), "765162750456578048".into()))
        );
        let html = r#"<meta property="og:video" content="https://va.media.tumblr.com/tumblr_ab_720.mp4">
        <iframe src="https://www.tumblr.com/video/maskofthedragon/626907179849564160/abc/"></iframe>"#;
        assert_eq!(
            html_meta_content(html, "og:video").as_deref(),
            Some("https://va.media.tumblr.com/tumblr_ab_720.mp4")
        );
        assert_eq!(
            tumblr_iframe_url(html, "maskofthedragon", "626907179849564160").as_deref(),
            Some("https://www.tumblr.com/video/maskofthedragon/626907179849564160/abc/")
        );
        let mut rows = vec![];
        tumblr_push(&mut rows, "https://va.media.tumblr.com/tumblr_ab_720.mp4", "HD");
        tumblr_push(&mut rows, "https://64.media.tumblr.com/poster.jpg", "");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].height, Some(720));
        assert_eq!(rows[0].label, "MP4 720p HD");
    }

    #[test]
    fn assigned_json_stops_before_trailing_javascript() {
        let html = r#"<script>window.__INITIAL_STATE__={"videoData":{"bvid":"BV1abc123456"}};(boot());</script>"#;
        let state = assigned_json(html, "window.__INITIAL_STATE__").unwrap();
        assert_eq!(state["videoData"]["bvid"], "BV1abc123456");
    }

    #[test]
    fn bilibili_ids_and_dash_rows_pair_video_with_audio() {
        assert_eq!(
            bilibili_page_id("https://www.bilibili.com/video/BV1jL41167ZG/?p=2"),
            Some((Some("BV1jL41167ZG".into()), None, 2))
        );
        assert_eq!(
            bilibili_page_id("https://www.bilibili.com/video/av170001"),
            Some((None, Some("170001".into()), 1))
        );
        // A Unicode path segment is not a BV/AV id; byte slicing must not
        // panic before the prefix comparison rejects it.
        assert_eq!(bilibili_page_id("https://www.bilibili.com/video/éééééé"), None);
        assert_eq!(
            bilibili_cid_from_media_url("https://upos.example/upgcxcode/78/05/25540578/25540578-1-16.mp4?e=x"),
            Some(25540578)
        );
        let play = serde_json::json!({
            "support_formats": [{"quality": 80, "new_description": "1080P 高清"}],
            "dash": {
                "video": [
                    {"baseUrl": "https://upos.example/v1080.m4s", "height": 1080, "width": 1920,
                     "bandwidth": 2_500_000, "codecs": "avc1.640032", "id": 80},
                    {"baseUrl": "https://upos.example/v720.m4s", "height": 720, "width": 1280,
                     "bandwidth": 1_200_000, "codecs": "hev1.1.6.L120.90", "id": 64}
                ],
                "audio": [
                    {"baseUrl": "https://upos.example/a64.m4s", "bandwidth": 64000, "codecs": "mp4a.40.2"},
                    {"baseUrl": "https://upos.example/a128.m4s", "bandwidth": 128000, "codecs": "mp4a.40.2"}
                ],
                "flac": {"audio": {"baseUrl": "https://upos.example/flac.m4s", "bandwidth": 900000, "codecs": "flac"}}
            }
        });
        let rows = bilibili_rows_from_play(&play);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].height, Some(1080));
        assert_eq!(rows[0].audio.as_deref(), Some("https://upos.example/a128.m4s"));
        assert!(rows[0].label.contains("video only"));
        assert!(rows[1].label.contains("HEVC"));
        assert_eq!(rows[2].label, "FLAC audio 900k");
        assert_eq!(rows[3].kind, "m4a");
        assert_eq!(rows[3].label, "M4A audio 128k");
    }

    #[test]
    fn bilibili_wbi_signing_sanitizes_sorts_and_hashes() {
        let mut params = std::collections::BTreeMap::new();
        params.insert("bvid".into(), "BV1test".into());
        params.insert("cid".into(), "123".into());
        params.insert("dm_img_inter".into(), "a!'()*b".into());
        let signed = bilibili_sign_wbi(params, "0123456789abcdef0123456789abcdef");
        assert!(signed.contains("bvid=BV1test"));
        assert!(signed.contains("cid=123"));
        assert!(signed.contains("dm_img_inter=ab"));
        assert!(signed.contains("wts="));
        assert!(signed.ends_with(|c: char| c.is_ascii_hexdigit()));
        assert!(signed.contains("&w_rid="));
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
        let mut request = json!({"page": page});
        if let Ok(html_path) = std::env::var("WDM_LIVE_HTML") {
            request["html"] = json!(std::fs::read_to_string(html_path).unwrap());
        }
        let r = site_media(&request);
        println!("{}", serde_json::to_string_pretty(&r).unwrap());
        assert_eq!(r["ok"], true);
    }
}
