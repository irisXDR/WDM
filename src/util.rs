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

//! Formatting + filename helpers.

use crate::platform::sys::{component_len, component_prefix};
use std::path::{Path, PathBuf};

/// Schemes accepted by download entry points (drop, import and command line).
pub fn download_url(address: &str) -> Option<url::Url> {
    let (scheme, _) = address.split_once("://")?;
    if ![
        "http", "https", "ftp", "rtmp", "rtmpt", "rtmpe", "rtmpte", "mms", "mmsh", "mmst",
    ]
    .iter()
    .any(|supported| scheme.eq_ignore_ascii_case(supported))
    {
        return None;
    }
    url::Url::parse(address).ok().filter(|url| url.has_host())
}

pub fn now_ts() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

pub fn fmt_bytes(n: u64) -> String {
    const KB: f64 = 1024.0;
    let f = n as f64;
    if f < KB {
        format!("{} B", n)
    } else if f < KB * KB {
        format!("{:.1} KB", f / KB)
    } else if f < KB * KB * KB {
        format!("{:.2} MB", f / KB / KB)
    } else {
        format!("{:.2} GB", f / KB / KB / KB)
    }
}

pub fn fmt_speed(bps: u64) -> String {
    format!("{}/sec", fmt_bytes(bps))
}

pub fn fmt_time_left(secs: u64) -> String {
    if secs == u64::MAX {
        return String::new();
    }
    if secs < 60 {
        format!("{} sec", secs)
    } else if secs < 3600 {
        format!("{} min {:02} sec", secs / 60, secs % 60)
    } else {
        format!(
            "{} h {:02} min {:02} sec",
            secs / 3600,
            (secs % 3600) / 60,
            secs % 60
        )
    }
}

/// Filename candidate from a URL path segment.
pub fn filename_from_url(url: &str) -> String {
    url::Url::parse(url)
        .ok()
        .and_then(|u| {
            // path_segments() hands back the raw, still-encoded segment —
            // "%E4%B8%AD%20file.bin" must land on disk as "中 file.bin".
            // A malformed escape keeps the segment as-is; sanitize below
            // turns a decoded '/' or '\' into '_'.
            u.path_segments().and_then(|mut s| {
                s.next_back()
                    .map(|p| percent_decode(p).unwrap_or_else(|| p.to_string()))
            })
        })
        .filter(|s| !s.is_empty() && s != "/")
        .map(|s| download_filename(&s))
        .unwrap_or_else(|| "index.html".into())
}

/// YouTube video id from a page URL — `watch?v=`, `/shorts|embed|live/`,
/// or a bare youtu.be link. Mirrors the extension's `ytVideoId` so an
/// item carrying only a referer can still re-mint its media URL.
pub fn yt_video_id(url: &str) -> Option<String> {
    let u = url::Url::parse(url).ok()?;
    let host = u.host_str()?.to_ascii_lowercase();
    if host == "youtu.be" {
        return u
            .path_segments()
            .and_then(|mut s| s.next().map(|p| p.to_string()))
            .filter(|s| !s.is_empty());
    }
    if !(host == "youtube.com"
        || host == "youtube-nocookie.com"
        || host.ends_with(".youtube.com")
        || host.ends_with(".youtube-nocookie.com"))
    {
        return None;
    }
    if u.path() == "/watch" {
        return u
            .query_pairs()
            .find(|(k, _)| k == "v")
            .map(|(_, v)| v.into_owned())
            .filter(|s| !s.is_empty());
    }
    let mut segs = u.path_segments()?;
    match segs.next()? {
        "shorts" | "embed" | "live" => segs.next().map(|s| s.to_string()).filter(|s| !s.is_empty()),
        _ => None,
    }
}

/// `filename` from a Content-Disposition header if present.
pub fn filename_from_cd(cd: &str) -> Option<String> {
    // ASCII-only fold keeps byte offsets 1:1 with the original —
    // `to_lowercase` can change byte length on non-ASCII input and the
    // match index would land mid-UTF-8 → panic on remote input.
    let cd_l = cd.to_ascii_lowercase();
    // Match only at a parameter boundary — `x-filename=` must not
    // satisfy a `filename=` search.
    let find_param = |name: &str| -> Option<usize> {
        let mut off = 0usize;
        while let Some(i) = cd_l[off..].find(name) {
            let i = off + i;
            if i == 0 || matches!(cd_l.as_bytes()[i - 1], b';' | b' ' | b'\t' | b',') {
                return Some(i);
            }
            off = i + 1;
        }
        None
    };
    if let Some(i) = find_param("filename*=") {
        // RFC 5987: filename*=UTF-8''file%20name.ext
        let v = &cd[i + 10..];
        let v = v.trim().trim_matches('"');
        let v = v.rsplit("''").next().unwrap_or(v);
        return percent_decode(v).map(|s| download_filename(&s));
    }
    if let Some(i) = find_param("filename=") {
        let v = cd[i + 9..]
            .split(';')
            .next()
            .unwrap_or("")
            .trim()
            .trim_matches('"');
        if !v.is_empty() {
            // Some servers wrap non-ASCII names in an RFC 2047 encoded
            // word even though Content-Disposition never adopted it.
            if v.starts_with("=?") {
                if let Some(decoded) = rfc2047_decode(v) {
                    return Some(download_filename(&decoded));
                }
            }
            return Some(download_filename(v));
        }
    }
    None
}

/// Decode one RFC 2047 encoded word (`=?UTF-8?B?...?=` / `?Q?...?=`).
/// UTF-8 and ASCII charsets only; anything else is left literal.
fn rfc2047_decode(v: &str) -> Option<String> {
    let rest = v.strip_prefix("=?")?;
    let (charset, rest) = rest.split_once('?')?;
    if !charset.eq_ignore_ascii_case("utf-8") && !charset.eq_ignore_ascii_case("us-ascii") {
        return None;
    }
    let (enc, rest) = rest.split_once('?')?;
    let text = rest.strip_suffix("?=")?;
    if enc.eq_ignore_ascii_case("b") {
        return crate::ntlm::base64_decode(text)
            .and_then(|bytes| String::from_utf8(bytes).ok());
    }
    if enc.eq_ignore_ascii_case("q") {
        // Q-encoding: `=XX` hex bytes, underscore is a space.
        let mut bytes = Vec::new();
        let mut it = text.bytes();
        while let Some(b) = it.next() {
            match b {
                b'_' => bytes.push(b' '),
                b'=' => {
                    let hex =
                        |c: u8| (c as char).to_digit(16).map(|v| v as u8);
                    bytes.push(hex(it.next()?)? * 16 + hex(it.next()?)?);
                }
                _ => bytes.push(b),
            }
        }
        return String::from_utf8(bytes).ok();
    }
    None
}

/// File extension a download's Content-Type names, when the type is a
/// concrete file format — never for pages or generic byte streams
/// (text/html, application/octet-stream), which say nothing about the
/// file.
pub fn ext_for_content_type(ct: &str) -> Option<&'static str> {
    let t = ct
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    Some(match t.as_str() {
        "application/pdf" => "pdf",
        "application/zip" | "application/x-zip-compressed" => "zip",
        "application/x-rar-compressed" | "application/vnd.rar" => "rar",
        "application/x-7z-compressed" => "7z",
        "application/gzip" | "application/x-gzip" => "gz",
        "application/x-tar" => "tar",
        "application/x-bzip2" => "bz2",
        "application/x-xz" => "xz",
        "application/x-msdownload"
        | "application/vnd.microsoft.portable-executable"
        | "application/x-msdos-program" => "exe",
        "application/x-msi" | "application/x-ms-installer" => "msi",
        "application/vnd.android.package-archive" => "apk",
        "application/x-iso9660-image" => "iso",
        "application/x-apple-diskimage" => "dmg",
        "application/vnd.debian.binary-package" | "application/x-debian-package" => "deb",
        "application/x-rpm" => "rpm",
        "application/msword" => "doc",
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => "docx",
        "application/vnd.ms-excel" => "xls",
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx",
        "application/vnd.ms-powerpoint" => "ppt",
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => "pptx",
        "application/epub+zip" => "epub",
        "text/csv" => "csv",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        "video/x-matroska" => "mkv",
        "video/quicktime" => "mov",
        "video/x-msvideo" => "avi",
        "video/x-flv" => "flv",
        "audio/mpeg" => "mp3",
        "audio/mp4" | "audio/x-m4a" => "m4a",
        "audio/wav" | "audio/x-wav" | "audio/wave" => "wav",
        "audio/ogg" => "ogg",
        "audio/flac" | "audio/x-flac" => "flac",
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/gif" => "gif",
        "image/webp" => "webp",
        _ => return None,
    })
}

/// A URL-derived name ending in a script/page extension
/// (download.php, get.aspx, view.html) or with none takes the extension
/// the Content-Type names. A name with a real extension is left alone:
/// servers mislabel types far more often than files lie about theirs.
pub fn name_for_content_type(name: &str, ct: &str) -> String {
    let Some(ext) = ext_for_content_type(ct) else {
        return name.to_string();
    };
    const PAGE: &[&str] = &[
        "php", "php3", "php4", "php5", "phtml", "asp", "aspx", "ashx", "axd", "jsp", "jspx", "cgi",
        "pl", "py", "cfm", "do", "action", "dll", "htm", "html", "shtml", "xhtml",
    ];
    match name.rsplit_once('.') {
        Some((stem, cur)) if !stem.is_empty() => {
            let cur = cur.to_ascii_lowercase();
            if PAGE.contains(&cur.as_str()) {
                format!("{}.{}", stem, ext)
            } else {
                name.to_string()
            }
        }
        _ => format!("{}.{}", name, ext),
    }
}

/// `%XX` escapes decoded; None on a malformed escape or non-UTF-8 result.
pub(crate) fn percent_decode(s: &str) -> Option<String> {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            let h = u8::from_str_radix(std::str::from_utf8(&b[i + 1..i + 3]).ok()?, 16).ok()?;
            out.push(h);
            i += 3;
        } else {
            out.push(b[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

pub fn sanitize_filename(name: &str) -> String {
    let bad = ['\\', '/', ':', '*', '?', '"', '<', '>', '|'];
    // Bidi/format controls survive the char filter: U+202E flips the
    // displayed extension ("exe\u{202E}fdp" reads as "dpf") in dialogs.
    let bidi = [
        '\u{200e}', '\u{200f}', '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}',
        '\u{2066}', '\u{2067}', '\u{2068}', '\u{2069}', '\u{feff}',
    ];
    let cleaned: String = name
        .chars()
        .map(|c| {
            // More invisible formatting a server-chosen name can hide
            // behind: soft hyphen, word joiner, invisible operators and
            // the deprecated format controls. Variation selectors stay —
            // U+FE0F is part of legitimate emoji in file names.
            let invisible = matches!(c, '\u{00ad}' | '\u{2060}'..='\u{206f}');
            if bad.contains(&c) || (c as u32) < 32 || bidi.contains(&c) || invisible {
                '_'
            } else {
                c
            }
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c| c == ' ' || c == '.').to_string();
    if cleaned.is_empty() {
        return "file".into();
    }
    // DOS device names are still special on Win32 ("NUL.txt" maps to the
    // device): prefix when the stem collides.
    let stem = cleaned
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end_matches([' ', '.'])
        .to_uppercase();
    if matches!(
        stem.as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    ) {
        return format!("_{}", cleaned);
    }
    cleaned
}

pub(crate) const DOWNLOAD_NAME_LIMIT: usize = 240;

/// Fit a new download name, leaving room for WDM's resume-file suffixes.
pub fn download_filename(name: &str) -> String {
    fit_filename(&sanitize_filename(name), "")
}

fn fit_filename(name: &str, suffix: &str) -> String {
    use sha2::{Digest, Sha256};

    if suffix.is_empty() && component_len(name) <= DOWNLOAD_NAME_LIMIT {
        return name.to_owned();
    }
    let path = Path::new(name);
    let ext = path.extension().and_then(|e| e.to_str());
    if component_len(name) + suffix.len() <= DOWNLOAD_NAME_LIMIT {
        // Preserve existing numbering even for unusual (long) extensions when it fits.
        let (stem, ext) = ext.map_or((name, ""), |ext| name.split_at(name.len() - ext.len() - 1));
        return format!("{stem}{suffix}{ext}");
    }
    // Only the last ordinary extension stays intact on truncation; an
    // exotic longer extension cannot consume the full budget.
    let (stem, ext) = ext
        .filter(|e| component_len(e) <= 32)
        .map_or((name, ""), |ext| name.split_at(name.len() - ext.len() - 1));
    let hash = Sha256::digest(name.as_bytes());
    let hash = format!("-{:016x}", u64::from_be_bytes(hash[..8].try_into().unwrap()));
    let room = DOWNLOAD_NAME_LIMIT - component_len(ext) - hash.len() - suffix.len();
    let stem = component_prefix(stem, room);
    format!("{stem}{hash}{suffix}{ext}")
}

/// `name`/`name (n)` fitted into the component budget.
pub(crate) fn numbered_filename(name: &str, number: u32) -> String {
    fit_filename(name, &format!(" ({number})"))
}

pub fn ext_of(name: &str) -> String {
    Path::new(name)
        .extension()
        .map(|e| e.to_string_lossy().to_lowercase())
        .unwrap_or_default()
}

/// `dir/name.ext` -> `dir/name (1).ext` ... until free.
pub fn unique_path(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name);
    if !p.exists() {
        return p;
    }
    for i in 1..10_000u32 {
        let cand = dir.join(numbered_filename(name, i));
        if !cand.exists() {
            return cand;
        }
    }
    p
}

pub fn host_of(url: &str) -> String {
    url::Url::parse(url)
        .map(|u| u.host_str().unwrap_or("").to_string())
        .unwrap_or_default()
}

/// Canonical form for duplicate-link comparison: the `url` crate already
/// lowercases scheme and host and strips default ports; this also drops
/// the fragment (same document, same file) and trims. Query and path case
/// are kept: both can be significant.
pub fn normalize_url(url: &str) -> String {
    match url::Url::parse(url.trim()) {
        Ok(mut u) => {
            u.set_fragment(None);
            u.to_string()
        }
        Err(_) => url.trim().to_lowercase(),
    }
}

/// Host glob match (case-insensitive); `*` matches any byte sequence. A
/// pattern WITHOUT `*` matches the host exactly or a subdomain on a dot
/// boundary (`example.com` covers `www.example.com`, never
/// `notexample.com`). A leading `*.` also covers the bare domain.
pub fn host_matches(pattern: &str, host: &str) -> bool {
    let p = pattern.trim().to_lowercase();
    let h = host.trim().to_lowercase();
    if p.is_empty() || h.is_empty() {
        return false;
    }
    if !p.contains('*') {
        return h == p || h.ends_with(&format!(".{p}"));
    }
    if let Some(rest) = p.strip_prefix("*.") {
        if h == rest || h.ends_with(&format!(".{rest}")) {
            return true;
        }
    }
    glob_match(&p, &h)
}

/// Classic backtracking glob: `*` = any sequence, `?` = one byte.
pub(crate) fn glob_match(pat: &str, s: &str) -> bool {
    let (p, h) = (pat.as_bytes(), s.as_bytes());
    let (mut i, mut j) = (0usize, 0usize);
    let (mut star, mut mark) = (usize::MAX, 0usize);
    while j < h.len() {
        if i < p.len() && (p[i] == h[j] || p[i] == b'?') {
            i += 1;
            j += 1;
        } else if i < p.len() && p[i] == b'*' {
            star = i;
            mark = j;
            i += 1;
        } else if star != usize::MAX {
            i = star + 1;
            mark += 1;
            j = mark;
        } else {
            return false;
        }
    }
    while i < p.len() && p[i] == b'*' {
        i += 1;
    }
    i == p.len()
}

// ─── SYSTEMTIME <-> unix seconds (scheduler date/time pickers) ──────────
// Scheduler dialogs use local wall-clock time. Stored values stay
// Unix epoch seconds (absolute instants), so
// conversion runs through the Windows time-zone database: the DST rule in
// force at that instant applies on the way out, and a picked wall time maps
// back to the right instant (spring-forward gaps fold forward, ambiguous
// fall-back times take the first occurrence, as the OS does).
#[cfg(windows)]
use winapi::um::minwinbase::SYSTEMTIME;
#[cfg(windows)]
use winapi::um::timezoneapi::{
    FileTimeToSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
};

#[cfg(windows)]
const FT_EPOCH_100NS: u64 = 116_444_736_000_000_000;

#[cfg(windows)]
fn utc_systemtime(secs: u64) -> SYSTEMTIME {
    unsafe {
        let ft100 = secs.saturating_mul(10_000_000) + FT_EPOCH_100NS;
        let ft = winapi::shared::minwindef::FILETIME {
            dwLowDateTime: (ft100 & 0xFFFF_FFFF) as u32,
            dwHighDateTime: (ft100 >> 32) as u32,
        };
        let mut st: SYSTEMTIME = std::mem::zeroed();
        FileTimeToSystemTime(&ft, &mut st);
        st
    }
}

#[cfg(windows)]
fn secs_from_utc_systemtime(st: &SYSTEMTIME) -> u64 {
    unsafe {
        let mut ft: winapi::shared::minwindef::FILETIME = std::mem::zeroed();
        if SystemTimeToFileTime(st, &mut ft) == 0 {
            return 0;
        }
        let t = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
        t.saturating_sub(FT_EPOCH_100NS) / 10_000_000
    }
}

/// Unix secs -> LOCAL wall-clock fields (what a picker shows).
#[cfg(windows)]
pub fn systemtime_from_secs(secs: u64) -> SYSTEMTIME {
    unsafe {
        let utc = utc_systemtime(secs);
        let mut local: SYSTEMTIME = std::mem::zeroed();
        // null TIME_ZONE_INFORMATION: the zone currently in effect.
        if SystemTimeToTzSpecificLocalTime(std::ptr::null(), &utc, &mut local) == 0 {
            return utc;
        }
        local
    }
}

/// UTC offset in seconds east of UTC at instant `secs`, including the DST
/// rule the Windows tz database applies there. Portable callers get the
/// same value from `platform::sys::local_offset_secs`.
#[cfg(windows)]
pub fn local_offset_secs(secs: u64) -> i64 {
    let local = systemtime_from_secs(secs);
    secs_from_utc_systemtime(&local) as i64 - secs as i64
}

/// (weekday, seconds-since-midnight) of `secs` at a caller-supplied UTC
/// offset (seconds east of UTC, DST included), so AppCore's scheduler works
/// on every OS. Weekday index 0 = Sunday.
pub fn local_dow_tod_with(offset_secs: i64, secs: u64) -> (usize, u64) {
    let local = secs as i64 + offset_secs;
    let days = local.div_euclid(86_400);
    let tod = local.rem_euclid(86_400) as u64;
    // 1970-01-01 is a Thursday — weekday index 4 when 0 = Sunday.
    let dow = (((days % 7) + 7 + 4) % 7) as usize;
    (dow, tod)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_type_fixes_page_and_bare_names() {
        assert_eq!(
            name_for_content_type("getdoc.php", "application/pdf"),
            "getdoc.pdf"
        );
        assert_eq!(
            name_for_content_type("download.aspx", "application/zip; charset=binary"),
            "download.zip"
        );
        assert_eq!(name_for_content_type("getfile", "video/mp4"), "getfile.mp4");
        // A real extension wins over a (possibly wrong) server type.
        assert_eq!(
            name_for_content_type("setup.exe", "application/zip"),
            "setup.exe"
        );
        assert_eq!(name_for_content_type("movie.mkv", "video/mp4"), "movie.mkv");
        // Types that name no file format change nothing.
        assert_eq!(
            name_for_content_type("download.php", "text/html"),
            "download.php"
        );
        assert_eq!(name_for_content_type("x", "application/octet-stream"), "x");
        assert_eq!(
            name_for_content_type(".hidden", "application/pdf"),
            ".hidden.pdf"
        );
    }

    #[test]
    fn filename_from_cd_decodes_rfc2047_words() {
        // "报表.pdf" base64-encoded in an encoded word.
        assert_eq!(
            filename_from_cd("attachment; filename=\"=?UTF-8?B?5oql6KGoLnBkZg==?=\"").as_deref(),
            Some("报表.pdf")
        );
        // Q-encoding: hex bytes and underscore spaces.
        assert_eq!(
            filename_from_cd("attachment; filename=\"=?UTF-8?Q?report_=E2=82=AC_rates.pdf?=\"")
                .as_deref(),
            Some("report € rates.pdf")
        );
        // Unknown charsets and malformed words stay literal.
        assert!(filename_from_cd("attachment; filename=\"=?UTF-16?B?AAAA?=\"").is_some());
        assert_eq!(
            filename_from_cd("attachment; filename=plain.zip").as_deref(),
            Some("plain.zip")
        );
    }

    #[test]
    fn sanitize_hides_invisible_formatting() {
        assert_eq!(sanitize_filename("rep\u{00ad}ort.pdf"), "rep_ort.pdf");
        assert_eq!(sanitize_filename("a\u{2060}b.bin"), "a_b.bin");
        assert_eq!(sanitize_filename("x\u{2066}y\u{2069}.z"), "x_y_.z");
        // Emoji variation selectors are legitimate name content.
        assert_eq!(sanitize_filename("pic\u{fe0f}.png"), "pic\u{fe0f}.png");
    }

    #[test]
    fn yt_video_id_nocookie_embeds() {
        assert_eq!(
            yt_video_id("https://www.youtube-nocookie.com/embed/QdBZY2fkU-0").as_deref(),
            Some("QdBZY2fkU-0")
        );
        assert_eq!(yt_video_id("https://youtube-nocookie.evil.com/embed/x"), None);
    }

    #[test]
    fn filename_from_url_decodes_escapes() {
        assert_eq!(
            filename_from_url("http://h/t/%E4%B8%AD%E6%96%87%20file%20%23.bin"),
            "中文 file #.bin"
        );
        assert_eq!(filename_from_url("http://h/a%20b.zip?x=1"), "a b.zip");
        // A decoded separator can't escape the save folder.
        assert_eq!(
            filename_from_url("http://h/..%2F..%5Cevil.exe"),
            "_.._evil.exe"
        );
        // Malformed escapes and non-UTF-8 bytes keep the raw segment.
        assert_eq!(filename_from_url("http://h/100%zz.bin"), "100%zz.bin");
        assert_eq!(filename_from_url("http://h/%FF%FE.bin"), "%FF%FE.bin");
        assert_eq!(filename_from_url("http://h/"), "index.html");
    }

    #[test]
    fn host_matches_exact_and_boundary() {
        assert!(host_matches("example.com", "example.com"));
        assert!(host_matches("example.com", "www.example.com"));
        assert!(host_matches("example.com", "a.b.example.com"));
        assert!(!host_matches("example.com", "notexample.com"));
        assert!(!host_matches("example.com", "example.com.evil.io"));
        assert!(!host_matches("example.com", "ample.com"));
        assert!(!host_matches("", "example.com"));
        assert!(!host_matches("example.com", ""));
    }

    #[test]
    fn host_matches_wildcards() {
        assert!(host_matches("*.example.com", "cdn.example.com"));
        assert!(host_matches("*.example.com", "example.com")); // bare domain covered
        assert!(host_matches("cdn*.site.org", "cdn01.site.org"));
        assert!(host_matches("cdn*.site.org", "cdn.site.org"));
        assert!(!host_matches("cdn*.site.org", "edge.site.org"));
        assert!(!host_matches("cdn*.site.org", "cdn01.site.org.evil.io"));
        assert!(host_matches("*", "anything.at.all"));
        assert!(host_matches("*example*", "www.example.com"));
    }

    #[test]
    fn host_matches_case_insensitive() {
        assert!(host_matches("EXAMPLE.COM", "example.com"));
        assert!(host_matches("*.Example.com", "CDN.EXAMPLE.COM"));
        assert!(host_matches("  cdn.site.org ", " CDN.SITE.ORG "));
    }

    #[test]
    fn yt_video_id_variants() {
        assert_eq!(
            yt_video_id("https://www.youtube.com/watch?v=QdBZY2fkU-0").as_deref(),
            Some("QdBZY2fkU-0")
        );
        assert_eq!(
            yt_video_id("https://youtu.be/QdBZY2fkU-0?t=12").as_deref(),
            Some("QdBZY2fkU-0")
        );
        assert_eq!(
            yt_video_id("https://www.youtube.com/shorts/QdBZY2fkU-0").as_deref(),
            Some("QdBZY2fkU-0")
        );
        assert_eq!(
            yt_video_id("https://music.youtube.com/embed/QdBZY2fkU-0").as_deref(),
            Some("QdBZY2fkU-0")
        );
        assert_eq!(
            yt_video_id("https://www.youtube.com/feed/subscriptions"),
            None
        );
        assert_eq!(yt_video_id("https://vimeo.com/1234"), None);
        assert_eq!(yt_video_id("not a url"), None);
    }

    #[test]
    fn normalize_url_canonical() {
        // scheme/host case, default port, fragment, trailing slash, space
        let a = normalize_url("HTTP://Example.COM:80/dir/f.bin?x=1#frag");
        let b = normalize_url("http://example.com/dir/f.bin?x=1");
        assert_eq!(a, b);
        assert_eq!(
            normalize_url(" http://example.com/f "),
            normalize_url("http://example.com/f")
        );
        // query is significant
        assert_ne!(
            normalize_url("http://example.com/f?a=1"),
            normalize_url("http://example.com/f?a=2")
        );
        // non-default port is significant
        assert_ne!(
            normalize_url("http://example.com:8080/f"),
            normalize_url("http://example.com/f")
        );
        // path case is significant (servers may be case-sensitive)
        assert_ne!(
            normalize_url("http://example.com/F.bin"),
            normalize_url("http://example.com/f.bin")
        );
        // https default port also folds
        assert_eq!(
            normalize_url("https://Example.com:443/x"),
            normalize_url("https://example.com/x")
        );
        // unparseable input still produces a stable comparison key
        assert_eq!(normalize_url("not a url"), "not a url");
    }

    #[test]
    fn long_download_names_preserve_extension_and_work_files() {
        use crate::model::DownloadItem;

        for stem in ["a".repeat(248), "\u{4e2d}\u{1f4e6}".repeat(120)] {
            let original = format!("{stem}.zip");
            let fitted = download_filename(&original);
            assert!(component_len(&fitted) <= DOWNLOAD_NAME_LIMIT);
            assert!(fitted.ends_with(".zip"));
            // Fitting is idempotent and distinguishes near-identical names.
            assert_eq!(download_filename(&fitted), fitted);
            assert_ne!(download_filename(&format!("{stem}x.zip")), fitted);

            let dir = tempfile::tempdir().unwrap();
            let mut it = DownloadItem::new(
                1,
                "https://example.test/file".into(),
                dir.path().to_owned(),
                "General".into(),
            );
            it.filename = fitted.clone();
            // The resume suffixes fit next to the fitted name on disk.
            std::fs::write(it.sidecar_path(), b"x").unwrap();
            std::fs::write(it.part_path(), b"x").unwrap();
            assert!(it.sidecar_path().exists());
            assert!(it.part_path().exists());

            std::fs::write(dir.path().join(&fitted), b"x").unwrap();
            let uniq = unique_path(dir.path(), &fitted);
            assert_eq!(uniq.parent(), Some(dir.path()));
            let uname = uniq.file_name().unwrap().to_str().unwrap();
            assert!(uname.ends_with(".zip"));
            assert!(component_len(uname) <= DOWNLOAD_NAME_LIMIT);
            std::fs::write(&uniq, b"x").unwrap();

            // The same fitting applies to server-supplied names.
            assert_eq!(
                filename_from_cd(&format!("attachment; filename=\"{original}\"")),
                Some(fitted.clone())
            );
            let mut u = url::Url::parse("https://example.test/dl/").unwrap();
            u.path_segments_mut().unwrap().push(&original);
            assert_eq!(filename_from_url(u.as_str()), fitted);
        }
    }
}
