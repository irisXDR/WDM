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

//! MPEG-DASH manifests: MPD -> periods -> adaptation sets ->
//! representations, with `BaseURL` resolution and all three segment
//! addressing modes (`SegmentTemplate` with or without `SegmentTimeline`,
//! `SegmentList`, `SegmentBase`), `ContentProtection` detection, and the
//! quality ladder the browser panel lists.
//!
//! Pure functions over manifest text; the engine fetches and downloads.

use std::collections::HashMap;

// ------------------------------------------------------------------ XML

/// One XML element: local name (namespace prefix dropped), attributes,
/// children and concatenated text.
#[derive(Clone, Debug, Default)]
pub struct El {
    pub name: String,
    pub attrs: Vec<(String, String)>,
    pub kids: Vec<El>,
    pub text: String,
}

impl El {
    pub fn attr(&self, k: &str) -> Option<&str> {
        self.attrs
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
    pub fn child(&self, name: &str) -> Option<&El> {
        self.kids.iter().find(|k| k.name == name)
    }
    pub fn children<'a>(&'a self, name: &'a str) -> impl Iterator<Item = &'a El> + 'a {
        self.kids.iter().filter(move |k| k.name == name)
    }
}

fn local(name: &str) -> String {
    name.rsplit(':').next().unwrap_or(name).to_string()
}

fn unescape(s: &str) -> String {
    if !s.contains('&') {
        return s.to_string();
    }
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out.push_str(&rest[..i]);
        let tail = &rest[i..];
        let Some(end) = tail.find(';') else {
            out.push_str(tail);
            return out;
        };
        let ent = &tail[1..end];
        let ch = match ent {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ if ent.starts_with("#x") || ent.starts_with("#X") => {
                u32::from_str_radix(&ent[2..], 16)
                    .ok()
                    .and_then(char::from_u32)
            }
            _ if ent.starts_with('#') => ent[1..].parse().ok().and_then(char::from_u32),
            _ => None,
        };
        match ch {
            Some(c) => out.push(c),
            None => out.push_str(&tail[..=end]),
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// A forgiving parser for the well-formed XML manifests are made of:
/// elements, attributes, text, CDATA; declarations, comments and
/// DOCTYPE are skipped. Returns the root element.
pub fn parse_xml(s: &str) -> Option<El> {
    let b = s.as_bytes();
    let mut i = 0;
    let mut stack: Vec<El> = Vec::new();
    let mut root: Option<El> = None;
    while i < b.len() {
        if b[i] != b'<' {
            let end = s[i..].find('<').map(|n| i + n).unwrap_or(b.len());
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&unescape(&s[i..end]));
            }
            i = end;
            continue;
        }
        let rest = &s[i..];
        if rest.starts_with("<?") {
            i += rest.find("?>").map(|n| n + 2)?;
        } else if rest.starts_with("<!--") {
            i += rest.find("-->").map(|n| n + 3)?;
        } else if rest.starts_with("<![CDATA[") {
            let end = rest.find("]]>")?;
            if let Some(top) = stack.last_mut() {
                top.text.push_str(&rest[9..end]);
            }
            i += end + 3;
        } else if rest.starts_with("<!") {
            i += rest.find('>').map(|n| n + 1)?;
        } else if rest.starts_with("</") {
            i += rest.find('>').map(|n| n + 1)?;
            let el = stack.pop()?;
            match stack.last_mut() {
                Some(p) => p.kids.push(el),
                None => root = Some(el),
            }
        } else {
            // Start tag: name, attributes, optional self-close.
            let mut j = i + 1;
            while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' && b[j] != b'/' {
                j += 1;
            }
            let mut el = El {
                name: local(&s[i + 1..j]),
                ..Default::default()
            };
            let mut closed = false;
            loop {
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j >= b.len() {
                    return None;
                }
                if b[j] == b'>' {
                    j += 1;
                    break;
                }
                if b[j] == b'/' {
                    closed = true;
                    j += s[j..].find('>')? + 1;
                    break;
                }
                let k0 = j;
                while j < b.len() && b[j] != b'=' && b[j] != b'>' && !b[j].is_ascii_whitespace() {
                    j += 1;
                }
                let key = s[k0..j].to_string();
                while j < b.len() && b[j].is_ascii_whitespace() {
                    j += 1;
                }
                if j < b.len() && b[j] == b'=' {
                    j += 1;
                    while j < b.len() && b[j].is_ascii_whitespace() {
                        j += 1;
                    }
                    let q = *b.get(j)?;
                    if q == b'"' || q == b'\'' {
                        let end = s[j + 1..].find(q as char)? + j + 1;
                        el.attrs.push((key, unescape(&s[j + 1..end])));
                        j = end + 1;
                    } else {
                        let v0 = j;
                        while j < b.len() && !b[j].is_ascii_whitespace() && b[j] != b'>' {
                            j += 1;
                        }
                        el.attrs.push((key, unescape(&s[v0..j])));
                    }
                } else {
                    el.attrs.push((key, String::new()));
                }
            }
            i = j;
            if closed {
                match stack.last_mut() {
                    Some(p) => p.kids.push(el),
                    None => root = Some(el),
                }
            } else {
                stack.push(el);
            }
        }
    }
    // Tolerate a truncated tail: fold open elements into their parents.
    while let Some(el) = stack.pop() {
        match stack.last_mut() {
            Some(p) => p.kids.push(el),
            None => root = Some(el),
        }
    }
    root
}

/// ISO 8601 duration (`PT1H2M3.5S`, `P1DT2H`) in seconds.
pub fn iso_duration(s: &str) -> Option<f64> {
    let s = s.trim();
    let body = s.strip_prefix('P')?;
    let (date, time) = body.split_once('T').unwrap_or((body, ""));
    let mut total = 0.0;
    let mut num = String::new();
    for c in date.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else {
            let v: f64 = num.parse().ok()?;
            num.clear();
            total += v * match c {
                'Y' => 365.0 * 86400.0,
                'M' => 30.0 * 86400.0,
                'W' => 7.0 * 86400.0,
                'D' => 86400.0,
                _ => return None,
            };
        }
    }
    for c in time.chars() {
        if c.is_ascii_digit() || c == '.' {
            num.push(c);
        } else {
            let v: f64 = num.parse().ok()?;
            num.clear();
            total += v * match c {
                'H' => 3600.0,
                'M' => 60.0,
                'S' => 1.0,
                _ => return None,
            };
        }
    }
    Some(total)
}

/// ISO 8601 date-time (`2016-01-20T21:10:02Z`, fractional seconds and
/// `+hh:mm` offsets allowed) as seconds since the Unix epoch.
pub fn iso_datetime(s: &str) -> Option<f64> {
    let s = s.trim();
    let (date, rest) = s.split_once('T')?;
    let mut d = date.split('-');
    let (y, m, day): (i64, i64, i64) = (
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
        d.next()?.parse().ok()?,
    );
    if !(1..=9999).contains(&y) || !(1..=12).contains(&m) || !(1..=31).contains(&day) {
        return None;
    }
    let (time, offset) = if let Some(t) = rest.strip_suffix('Z') {
        (t, 0.0)
    } else if let Some(i) = rest.rfind(['+', '-']).filter(|i| *i > 0) {
        let (t, o) = rest.split_at(i);
        let sign = if o.starts_with('-') { -1.0 } else { 1.0 };
        let mut hm = o[1..].split(':');
        let h: f64 = hm.next()?.parse().ok()?;
        let mi: f64 = hm.next().unwrap_or("0").parse().ok()?;
        (t, sign * (h * 3600.0 + mi * 60.0))
    } else {
        (rest, 0.0)
    };
    let mut t = time.split(':');
    let (hh, mm): (f64, f64) = (t.next()?.parse().ok()?, t.next()?.parse().ok()?);
    let ss: f64 = t.next().unwrap_or("0").parse().ok()?;
    // days from civil (proleptic Gregorian)
    let y2 = if m <= 2 { y - 1 } else { y };
    let era = y2.div_euclid(400);
    let yoe = y2 - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    Some(days as f64 * 86400.0 + hh * 3600.0 + mm * 60.0 + ss - offset)
}

/// Where a live (dynamic) presentation stands: segment templates
/// without a timeline count from the availability start.
#[derive(Clone, Copy, Debug)]
pub struct Live {
    pub now: f64,
    pub ast: f64,
    pub pstart: f64,
    /// Time-shift window (how far back segments stay available).
    pub depth: f64,
}

// ------------------------------------------------------------------ MPD

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Video,
    Audio,
    Text,
    Other,
}

/// One downloadable representation with its expanded segment list
/// (init section first when there is one).
#[derive(Clone, Debug)]
pub struct Rep {
    pub id: String,
    pub kind: Kind,
    pub bandwidth: u64,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<String>,
    pub codecs: String,
    pub mime: String,
    pub lang: Option<String>,
    /// AdaptationSet `Role` is "main" (or there's no role at all).
    pub main: bool,
    pub protected: bool,
    pub segs: Vec<Segment>,
    has_segment_init: bool,
    pub(crate) segment_timeline: Option<SegmentTimeline>,
    pub(crate) index: Option<SegmentIndex>,
    pub(crate) presentation_offset_ms: i64,
}

pub(crate) type Segment = (String, Option<(u64, u64)>);

#[derive(Clone, Debug)]
pub(crate) struct SegmentTimeline {
    pub timescale: u64,
    timing: SegmentTiming,
}

#[derive(Clone, Debug)]
enum SegmentTiming {
    Explicit(Vec<(u64, u64)>),
    Nominal {
        start: i128,
        duration: u64,
        count: usize,
    },
}

impl SegmentTimeline {
    fn nominal(timescale: u64, start: i128, duration: u64, count: usize) -> Self {
        Self {
            timescale,
            timing: SegmentTiming::Nominal {
                start,
                duration,
                count,
            },
        }
    }

    pub(crate) fn is_nominal(&self) -> bool {
        matches!(self.timing, SegmentTiming::Nominal { .. })
    }

    /// Start and duration in timescale units for a media segment.
    pub(crate) fn span(&self, index: usize) -> Option<(i128, u64)> {
        match &self.timing {
            SegmentTiming::Explicit(spans) => spans
                .get(index)
                .map(|&(start, duration)| (i128::from(start), duration)),
            SegmentTiming::Nominal {
                start,
                duration,
                count,
            } => (index < *count)
                .then(|| (*start + index as i128 * i128::from(*duration), *duration)),
        }
    }
}

#[derive(Default)]
struct MediaSegments {
    urls: Vec<Segment>,
    has_init: bool,
    timeline: Option<SegmentTimeline>,
}

#[derive(Clone, Debug)]
pub(crate) struct SegmentIndex {
    pub init: Segment,
    pub index: Segment,
}

impl Rep {
    /// A video representation that carries its own audio track.
    pub fn muxed(&self) -> bool {
        self.kind == Kind::Video && is_audio_codec(&self.codecs)
    }
    pub fn webm(&self) -> bool {
        self.mime.contains("webm")
    }

    pub(crate) fn segment_initialization(&self) -> Option<&Segment> {
        self.segs.first().filter(|_| self.has_segment_init)
    }
}

#[derive(Clone, Debug, Default)]
pub struct Mpd {
    pub dynamic: bool,
    /// Presentation duration in seconds.
    pub duration: Option<f64>,
    pub periods: usize,
    /// The first period's representations.
    pub reps: Vec<Rep>,
    /// Every period's representations, in order (`[0]` == `reps`).
    pub period_reps: Vec<Vec<Rep>>,
    /// Presentation start in seconds for each period, when it can be determined.
    pub period_starts: Vec<Option<f64>>,
    /// How often a live manifest should be re-read.
    pub min_update: Option<f64>,
    /// The manifest's advertised address for subsequent live updates.
    pub(crate) location: Option<String>,
}

fn is_audio_codec(c: &str) -> bool {
    let c = c.to_ascii_lowercase();
    [
        "mp4a", "opus", "vorbis", "ac-3", "ec-3", "flac", "dtsc", "mha1", "alac",
    ]
    .iter()
    .any(|a| c.contains(a))
}

fn is_video_codec(c: &str) -> bool {
    let c = c.to_ascii_lowercase();
    [
        "avc", "hvc", "hev", "vp8", "vp9", "vp09", "av01", "dvh", "mp4v",
    ]
    .iter()
    .any(|v| c.contains(v))
}

fn join(base: &str, rel: &str) -> String {
    let rel = rel.trim();
    if rel.is_empty() {
        return base.to_string();
    }
    url::Url::parse(base)
        .and_then(|b| b.join(rel))
        .map(|u| u.to_string())
        .unwrap_or_else(|_| rel.to_string())
}

fn base_of(el: &El, parent: &str) -> String {
    match el.child("BaseURL") {
        Some(b) => join(parent, &b.text),
        None => parent.to_string(),
    }
}

fn range(s: &str) -> Option<(u64, u64)> {
    let (a, b) = s.trim().split_once('-')?;
    let (a, b): (u64, u64) = (a.trim().parse().ok()?, b.trim().parse().ok()?);
    Some((a, b.checked_sub(a)?.checked_add(1)?))
}

/// SegmentBase attributes and children can be inherited independently.
fn segment_base(levels: &[&El], base: &str) -> (Vec<Segment>, Option<SegmentIndex>, i64) {
    let bases: Vec<_> = levels
        .iter()
        .rev()
        .filter_map(|level| level.child("SegmentBase"))
        .collect();
    let child = |name| bases.iter().find_map(|node| node.child(name));
    let source = |node: &El| join(base, node.attr("sourceURL").unwrap_or(""));
    let init =
        child("Initialization").map(|node| (source(node), node.attr("range").and_then(range)));
    let index_node = child("RepresentationIndex");
    let index_bytes = index_node
        .and_then(|node| node.attr("range"))
        .or_else(|| bases.iter().find_map(|node| node.attr("indexRange")))
        .and_then(range);
    let index_url = index_node.map_or_else(|| base.to_owned(), source);
    let offset = presentation_offset_ms(|name| bases.iter().find_map(|node| node.attr(name)));
    let index = init.clone().and_then(|init| {
        // An unbounded index is useful only when it is a separate resource.
        (index_bytes.is_some() || index_url != base).then_some(SegmentIndex {
            init,
            index: (index_url, index_bytes),
        })
    });
    let mut whole: Vec<_> = init.filter(|(url, _)| url != base).into_iter().collect();
    whole.push((base.to_owned(), None));
    (whole, index, offset)
}

fn presentation_offset_ms<'a>(attr: impl Fn(&str) -> Option<&'a str>) -> i64 {
    let offset = attr("presentationTimeOffset")
        .and_then(|value| value.parse::<u64>().ok())
        .unwrap_or(0);
    let timescale = attr("timescale")
        .and_then(|value| value.parse::<u64>().ok())
        .filter(|scale| *scale != 0)
        .unwrap_or(1);
    ((u128::from(offset) * 1000) / u128::from(timescale)).min(i64::MAX as u128) as i64
}

/// `$Number%05d$`-style template fill.
fn fill(tpl: &str, id: &str, number: u64, time: u64, bandwidth: u64) -> String {
    let mut out = String::with_capacity(tpl.len() + 16);
    let mut rest = tpl;
    while let Some(i) = rest.find('$') {
        out.push_str(&rest[..i]);
        let tail = &rest[i + 1..];
        let Some(end) = tail.find('$') else {
            out.push_str(&rest[i..]);
            return out;
        };
        let tag = &tail[..end];
        let (name, fmt) = tag.split_once('%').unwrap_or((tag, ""));
        let num = match name {
            "" => {
                out.push('$');
                rest = &tail[end + 1..];
                continue;
            }
            "RepresentationID" => {
                out.push_str(id);
                rest = &tail[end + 1..];
                continue;
            }
            "Number" => Some(number),
            "Time" => Some(time),
            "Bandwidth" => Some(bandwidth),
            _ => None,
        };
        match num {
            Some(n) => {
                let width: usize = fmt
                    .trim_start_matches('0')
                    .trim_end_matches(['d', 'u', 'i'])
                    .parse()
                    .unwrap_or(0);
                out.push_str(&format!("{:0width$}", n, width = width));
            }
            None => {
                out.push('$');
                out.push_str(tag);
                out.push('$');
            }
        }
        rest = &tail[end + 1..];
    }
    out.push_str(rest);
    out
}

/// Hard cap on expanded segments — a malformed template must not run
/// away.
const MAX_SEGS: usize = 200_000;

/// The effective SegmentTemplate: attributes merged from the period,
/// adaptation set and representation (most specific wins), and the
/// most specific SegmentTimeline.
fn template(levels: &[&El]) -> Option<(HashMap<String, String>, Option<El>)> {
    let mut attrs = HashMap::new();
    let mut timeline = None;
    let mut any = false;
    for l in levels {
        if let Some(t) = l.child("SegmentTemplate") {
            any = true;
            for (k, v) in &t.attrs {
                attrs.insert(k.clone(), v.clone());
            }
            if let Some(tl) = t.child("SegmentTimeline") {
                timeline = Some(tl.clone());
            }
        }
    }
    any.then_some((attrs, timeline))
}

fn timeline_spans(timeline: &El, period_end: Option<u64>, limit: usize) -> Vec<(u64, u64)> {
    let mut spans = Vec::new();
    let mut entries = timeline.children("S").peekable();
    let mut start = 0u64;
    while let Some(entry) = entries.next() {
        if let Some(time) = entry.attr("t").and_then(|value| value.parse().ok()) {
            start = time;
        }
        let duration: u64 = entry
            .attr("d")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        if duration == 0 {
            continue;
        }
        let repeats: i64 = entry
            .attr("r")
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let count = if repeats >= 0 {
            repeats as u64 + 1
        } else {
            let until = entries
                .peek()
                .and_then(|next| next.attr("t"))
                .and_then(|value| value.parse().ok())
                .or(period_end)
                .unwrap_or_else(|| start.saturating_add(duration));
            until.saturating_sub(start).div_ceil(duration).max(1)
        };
        for _ in 0..count.min((limit - spans.len()) as u64) {
            spans.push((start, duration));
            let Some(next) = start.checked_add(duration) else {
                return spans;
            };
            start = next;
        }
        if spans.len() == limit {
            break;
        }
    }
    spans
}

fn known_timeline(timescale: u64, spans: Vec<(u64, u64)>) -> Option<SegmentTimeline> {
    spans
        .windows(2)
        .all(|pair| pair[0].0.saturating_add(pair[0].1) <= pair[1].0)
        .then_some(SegmentTimeline {
            timescale,
            timing: SegmentTiming::Explicit(spans),
        })
}

fn expand_template(
    attrs: &HashMap<String, String>,
    timeline: Option<&El>,
    base: &str,
    id: &str,
    bandwidth: u64,
    period_dur: Option<f64>,
    live: Option<Live>,
) -> MediaSegments {
    let mut segments = MediaSegments::default();
    let segs = &mut segments.urls;
    let num = |k: &str, d: u64| attrs.get(k).and_then(|v| v.parse().ok()).unwrap_or(d);
    let timescale = num("timescale", 1).max(1);
    let start = num("startNumber", 1);
    let pto = num("presentationTimeOffset", 0);
    if let Some(init) = attrs.get("initialization") {
        segs.push((join(base, &fill(init, id, start, 0, bandwidth)), None));
        segments.has_init = true;
    }
    let Some(media) = attrs.get("media") else {
        return segments;
    };
    let end_number = attrs.get("endNumber").and_then(|v| v.parse::<u64>().ok());
    if let Some(tl) = timeline {
        let period_end =
            period_dur.map(|d| pto.saturating_add((d * timescale as f64).round() as u64));
        let count = end_number
            .unwrap_or(u64::MAX)
            .checked_sub(start)
            .map_or(0, |diff| diff.saturating_add(1));
        let limit = count.min((MAX_SEGS - segs.len()) as u64) as usize;
        let spans = timeline_spans(tl, period_end, limit);
        for (number, &(time, _)) in (start..=u64::MAX).zip(&spans) {
            segs.push((join(base, &fill(media, id, number, time, bandwidth)), None));
        }
        segments.timeline = known_timeline(timescale, spans);
    } else {
        let duration = num("duration", 0);
        if duration == 0 {
            return segments;
        }
        let delta = attrs
            .get("eptDelta")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        let segment_seconds = duration as f64 / timescale as f64;
        let delta_seconds = delta as f64 / timescale as f64;
        let period_count =
            period_dur.map(|p| ((p - delta_seconds) / segment_seconds).ceil() as u64);
        let number_count =
            end_number.map(|end| end.checked_sub(start).map_or(0, |n| n.saturating_add(1)));
        let (first, end) = match live {
            Some(lv) => {
                // Keep the segments complete by now and still inside the
                // time-shift window, bounded by the advertised final segment.
                let elapsed = lv.now - lv.ast - lv.pstart - delta_seconds;
                let completed = (elapsed / segment_seconds).floor() as u64;
                let window = (lv.depth / segment_seconds).floor().max(1.0) as u64;
                let declared_count = period_count.into_iter().chain(number_count).min();
                (
                    completed.saturating_sub(window),
                    completed.min(declared_count.unwrap_or(u64::MAX)),
                )
            }
            None => (0, number_count.or(period_count).unwrap_or(1)),
        };
        let time_at = |k: u64| pto.checked_add(k.checked_mul(duration)?);
        let init_count = segs.len();
        for k in (first..end).take(MAX_SEGS - init_count) {
            let (Some(number), Some(time)) = (start.checked_add(k), time_at(k)) else {
                break;
            };
            // The $Time$ URL omits eptDelta, but the media span includes it.
            segs.push((join(base, &fill(media, id, number, time, bandwidth)), None));
        }
        if let Some(first_time) = time_at(first) {
            segments.timeline = Some(SegmentTimeline::nominal(
                timescale,
                i128::from(first_time) + i128::from(delta),
                duration,
                segs.len() - init_count,
            ));
        }
    }
    segments
}

fn segment_list(
    levels: &[&El],
    base: &str,
    period_dur: Option<f64>,
) -> Option<(MediaSegments, i64)> {
    let lists = levels
        .iter()
        .rev()
        .filter_map(|level| level.child("SegmentList"));
    let sl = lists.clone().next()?;
    let mut segments = MediaSegments::default();
    let init = lists.clone().find_map(|list| list.child("Initialization"));
    if let Some(init) = init {
        let u = init
            .attr("sourceURL")
            .map(|u| join(base, u))
            .unwrap_or_else(|| base.to_string());
        segments.urls.push((u, init.attr("range").and_then(range)));
        segments.has_init = true;
    }
    for su in sl.children("SegmentURL") {
        let u = su
            .attr("media")
            .map(|u| join(base, u))
            .unwrap_or_else(|| base.to_string());
        segments
            .urls
            .push((u, su.attr("mediaRange").and_then(range)));
        if segments.urls.len() >= MAX_SEGS {
            break;
        }
    }
    let attr = |name: &str| lists.clone().find_map(|list| list.attr(name));
    let timescale = attr("timescale")
        .and_then(|value| value.parse().ok())
        .unwrap_or(1u64)
        .max(1);
    let pto = attr("presentationTimeOffset")
        .and_then(|value| value.parse().ok())
        .unwrap_or(0u64);
    let media_count = segments.urls.len() - usize::from(segments.has_init);
    if let Some(tl) = lists.clone().find_map(|list| list.child("SegmentTimeline")) {
        let end = period_dur.map(|d| pto.saturating_add((d * timescale as f64).round() as u64));
        let spans = timeline_spans(tl, end, media_count + 1);
        if spans.len() == media_count {
            segments.timeline = known_timeline(timescale, spans);
        }
    } else if let Some(duration) = attr("duration")
        .and_then(|value| value.parse().ok())
        .filter(|&d| d > 0)
    {
        let delta = attr("eptDelta")
            .and_then(|value| value.parse::<i64>().ok())
            .unwrap_or(0);
        segments.timeline = Some(SegmentTimeline::nominal(
            timescale,
            i128::from(pto) + i128::from(delta),
            duration,
            media_count,
        ));
    }
    Some((segments, presentation_offset_ms(attr)))
}

fn kind_of(mime: &str, content: &str, codecs: &str) -> Kind {
    let m = mime.to_ascii_lowercase();
    let c = content.to_ascii_lowercase();
    if m.starts_with("video/") || c == "video" {
        Kind::Video
    } else if m.starts_with("audio/") || c == "audio" {
        Kind::Audio
    } else if m.starts_with("text/") || c == "text" || m.contains("ttml") || m.contains("vtt") {
        Kind::Text
    } else if is_video_codec(codecs) {
        Kind::Video
    } else if is_audio_codec(codecs) {
        Kind::Audio
    } else {
        Kind::Other
    }
}

/// Parse an MPD fetched from `url` (relative `BaseURL`s resolve
/// against it). Only the first period's representations are expanded;
/// `periods` tells the caller whether that covers the whole stream.
pub fn parse_mpd(text: &str, url: &str) -> Option<Mpd> {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0);
    parse_mpd_at(text, url, now)
}

/// [`parse_mpd`] at a given wall-clock time (seconds since the epoch) —
/// what a live manifest offers then.
pub fn parse_mpd_at(text: &str, url: &str, now: f64) -> Option<Mpd> {
    let root = parse_xml(text)?;
    if root.name != "MPD" {
        return None;
    }
    let dynamic = root.attr("type") == Some("dynamic");
    let duration = root
        .attr("mediaPresentationDuration")
        .and_then(iso_duration);
    let ast = root.attr("availabilityStartTime").and_then(iso_datetime);
    let depth = root
        .attr("timeShiftBufferDepth")
        .and_then(iso_duration)
        .unwrap_or(30.0);
    let periods: Vec<&El> = root.children("Period").collect();
    let base0 = base_of(&root, url);
    let location = url::Url::parse(url).ok().and_then(|document| {
        root.children("Location")
            .map(|location| location.text.trim())
            .filter(|target| !target.is_empty())
            .filter_map(|target| document.join(target).ok())
            .find(|target| {
                target.scheme() == "https"
                    || (document.scheme() == "http" && target.scheme() == "http")
            })
            .map(|target| target.to_string())
    });
    let mut mpd = Mpd {
        dynamic,
        duration,
        periods: periods.len(),
        reps: vec![],
        period_reps: vec![],
        period_starts: vec![],
        min_update: root.attr("minimumUpdatePeriod").and_then(iso_duration),
        location,
    };
    let mut start = 0.0f64;
    let mut known_start = true;
    for (k, period) in periods.iter().enumerate() {
        if let Some(st) = period.attr("start").and_then(iso_duration) {
            start = st;
            known_start = true;
        }
        mpd.period_starts.push(known_start.then_some(start));
        let next_start = periods
            .get(k + 1)
            .and_then(|p| p.attr("start"))
            .and_then(iso_duration);
        let period_duration = period
            .attr("duration")
            .and_then(iso_duration)
            .or(next_start.filter(|_| known_start).map(|n| n - start));
        let pdur = period_duration.or(duration.map(|d| d - start));
        let live = (dynamic && ast.is_some()).then(|| Live {
            now,
            ast: ast.unwrap_or(0.0),
            pstart: start,
            depth,
        });
        let reps = period_reps(period, &base0, pdur, live);
        mpd.period_reps.push(reps);
        start += pdur.unwrap_or(0.0);
        known_start &= period_duration.is_some();
    }
    mpd.reps = mpd.period_reps.first().cloned().unwrap_or_default();
    Some(mpd)
}

fn period_reps(period: &El, base0: &str, pdur: Option<f64>, live: Option<Live>) -> Vec<Rep> {
    let mut out = vec![];
    let pbase = base_of(period, base0);
    for set in period.children("AdaptationSet") {
        let sbase = base_of(set, &pbase);
        let set_prot = set.child("ContentProtection").is_some();
        let role = set
            .children("Role")
            .find_map(|r| r.attr("value"))
            .unwrap_or("main");
        for rep in set.children("Representation") {
            let rbase = base_of(rep, &sbase);
            let a = |k: &str| rep.attr(k).or_else(|| set.attr(k));
            let id = rep.attr("id").unwrap_or("").to_string();
            let bandwidth: u64 = rep
                .attr("bandwidth")
                .and_then(|v| v.parse().ok())
                .unwrap_or(0);
            // A multiplexed representation may describe its codecs separately.
            let mut codecs: Vec<_> = a("codecs")
                .into_iter()
                .flat_map(|v| v.split(','))
                .map(str::trim)
                .collect();
            for sub in rep.children("SubRepresentation") {
                for codec in sub
                    .attr("codecs")
                    .into_iter()
                    .flat_map(|v| v.split(','))
                    .map(str::trim)
                {
                    if !codecs.contains(&codec) {
                        codecs.push(codec);
                    }
                }
            }
            let codecs = codecs.join(",");
            let mime = a("mimeType").unwrap_or("").to_string();
            let kind = kind_of(&mime, set.attr("contentType").unwrap_or(""), &codecs);
            let levels = [period, set, rep];
            let (segments, index, presentation_offset_ms) =
                if let Some((attrs, tl)) = template(&levels) {
                    (
                        expand_template(&attrs, tl.as_ref(), &rbase, &id, bandwidth, pdur, live),
                        None,
                        presentation_offset_ms(|name| attrs.get(name).map(String::as_str)),
                    )
                } else if let Some((segments, offset)) = segment_list(&levels, &rbase, pdur) {
                    (segments, None, offset)
                } else {
                    let (urls, index, offset) = segment_base(&levels, &rbase);
                    let segments = MediaSegments {
                        urls,
                        ..MediaSegments::default()
                    };
                    (segments, index, offset)
                };
            out.push(Rep {
                id,
                kind,
                bandwidth,
                width: a("width").and_then(|v| v.parse().ok()),
                height: a("height").and_then(|v| v.parse().ok()),
                fps: a("frameRate").map(|s| s.to_string()),
                codecs,
                mime,
                lang: set
                    .attr("lang")
                    .or_else(|| rep.attr("lang"))
                    .map(|s| s.to_string()),
                main: role == "main",
                protected: set_prot
                    || rep.child("ContentProtection").is_some()
                    || rep
                        .children("SubRepresentation")
                        .any(|s| s.child("ContentProtection").is_some()),
                segs: segments.urls,
                has_segment_init: segments.has_init,
                segment_timeline: segments.timeline,
                index,
                presentation_offset_ms,
            });
        }
    }
    out
}

/// In a later period (or a refreshed live manifest), the representation
/// that continues `like`: the same id when present, else the same kind
/// and container closest in height and bandwidth.
pub fn pick_like<'a>(reps: &'a [Rep], like: &Rep) -> Option<&'a Rep> {
    let usable = |r: &&Rep| !r.protected && !r.segs.is_empty() && r.kind == like.kind;
    reps.iter()
        .filter(usable)
        .find(|r| r.id == like.id)
        .or_else(|| {
            reps.iter().filter(usable).min_by_key(|r| {
                (
                    (r.webm() != like.webm()) as u8,
                    (r.height.unwrap_or(0) as i64 - like.height.unwrap_or(0) as i64).abs(),
                    (r.bandwidth as i64 - like.bandwidth as i64).abs(),
                )
            })
        })
}

/// The representations to download: the requested video (`want` is a
/// representation id from the quality list) or the best one, plus the
/// best matching audio when the video carries none. A manifest with
/// only audio yields that audio as the single lane.
pub fn pick<'a>(mpd: &'a Mpd, want: Option<&str>) -> Option<(&'a Rep, Option<&'a Rep>)> {
    let usable = |r: &&Rep| !r.protected && !r.segs.is_empty();
    let videos: Vec<&Rep> = mpd
        .reps
        .iter()
        .filter(|r| r.kind == Kind::Video)
        .filter(usable)
        .collect();
    let audios: Vec<&Rep> = mpd
        .reps
        .iter()
        .filter(|r| r.kind == Kind::Audio)
        .filter(usable)
        .collect();
    let best = |v: &[&'a Rep]| -> Option<&'a Rep> {
        v.iter()
            .copied()
            .max_by_key(|r| (r.height.unwrap_or(0), r.bandwidth))
    };
    let chosen = want
        .and_then(|w| mpd.reps.iter().filter(usable).find(|r| r.id == w))
        .or_else(|| best(&videos))
        .or_else(|| {
            audios
                .iter()
                .copied()
                .filter(|a| a.main)
                .max_by_key(|r| r.bandwidth)
        })
        .or_else(|| audios.iter().copied().max_by_key(|r| r.bandwidth))?;
    if chosen.kind != Kind::Video || chosen.muxed() {
        return Some((chosen, None));
    }
    // Audio partner: the main track, same container family as the
    // video when there's a choice (MP4 pairs stay MP4), best bitrate.
    let audio = audios
        .iter()
        .copied()
        .max_by_key(|a| (a.main as u8, (a.webm() == chosen.webm()) as u8, a.bandwidth));
    Some((chosen, audio))
}

/// Whether any representation is DRM-protected and nothing else is
/// downloadable.
pub fn all_protected(mpd: &Mpd) -> bool {
    !mpd.reps.is_empty() && mpd.reps.iter().all(|r| r.protected)
}

// --------------------------------------------------------------- ladder

/// A text representation WDM can save as a subtitle file: WebVTT or
/// TTML as plain text (not packed in MP4 segments).
pub fn subtitle_file(r: &Rep) -> bool {
    let m = r.mime.to_ascii_lowercase();
    r.kind == Kind::Text
        && !m.contains("mp4")
        && (m.contains("vtt") || m.contains("ttml") || m.starts_with("text/"))
}

/// One row of the "Download this video" quality list.
#[derive(Clone, Debug, PartialEq)]
pub struct Quality {
    /// What the download request sends back: a DASH representation id
    /// or an HLS variant playlist URL.
    pub id: String,
    pub label: String,
    pub height: Option<u32>,
    pub bandwidth: u64,
    pub audio_only: bool,
    /// Estimated size (bandwidth x duration), when the duration is known.
    pub size: Option<u64>,
    /// A subtitle track (saved as its own `.vtt` / `.ttml` file).
    pub subtitle: bool,
    /// The track's language (`en`, `pt-BR`), when the manifest says.
    pub lang: Option<String>,
}

pub fn quality_name(height: u32) -> String {
    let tag = if height >= 4320 {
        " 8K"
    } else if height >= 2160 {
        " 4K"
    } else if height >= 720 {
        " HD"
    } else {
        ""
    };
    format!("{height}p{tag}")
}

fn codec_tag(codecs: &str) -> &'static str {
    let c = codecs.to_ascii_lowercase();
    if c.contains("av01") {
        " AV1"
    } else if c.contains("hvc") || c.contains("hev") {
        " HEVC"
    } else if c.contains("vp9") || c.contains("vp09") {
        " VP9"
    } else {
        ""
    }
}

/// The DASH ladder: every downloadable video representation (best
/// first), then the audio-only ones.
pub fn dash_ladder(mpd: &Mpd) -> Vec<Quality> {
    let size = |bw: u64| mpd.duration.map(|d| (bw as f64 * d / 8.0) as u64);
    let audio_bw = pick(mpd, None)
        .and_then(|(_, a)| a)
        .map(|a| a.bandwidth)
        .unwrap_or(0);
    let mut rows: Vec<(u8, u32, u64, Quality)> = vec![];
    for r in mpd
        .reps
        .iter()
        .filter(|r| !r.protected && !r.segs.is_empty())
    {
        let cont = if r.webm() { "WebM" } else { "MP4" };
        match r.kind {
            Kind::Video => {
                let h = r.height.unwrap_or(0);
                let name = if h > 0 {
                    quality_name(h)
                } else {
                    format!("{} kbps", r.bandwidth / 1000)
                };
                let bw = r.bandwidth + if r.muxed() { 0 } else { audio_bw };
                rows.push((
                    0,
                    h,
                    r.bandwidth,
                    Quality {
                        id: r.id.clone(),
                        label: format!("{cont} {name}{}", codec_tag(&r.codecs)),
                        height: r.height,
                        bandwidth: r.bandwidth,
                        audio_only: false,
                        size: size(bw),
                        subtitle: false,
                        lang: None,
                    },
                ));
            }
            Kind::Audio => {
                let cont = if r.webm() { "WebM" } else { "M4A" };
                let lang = r
                    .lang
                    .as_deref()
                    .filter(|l| !l.is_empty() && *l != "und")
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                rows.push((
                    1,
                    0,
                    r.bandwidth,
                    Quality {
                        id: r.id.clone(),
                        label: format!("{cont} {} kbps{lang}", r.bandwidth.div_ceil(1000)),
                        height: None,
                        bandwidth: r.bandwidth,
                        audio_only: true,
                        size: size(r.bandwidth),
                        subtitle: false,
                        lang: r.lang.clone(),
                    },
                ));
            }
            // Plain-text subtitle tracks (WebVTT, TTML) — saved as
            // their own file. Subtitles packed in MP4 aren't offered.
            Kind::Text if subtitle_file(r) => {
                let lang = r.lang.clone().filter(|l| !l.is_empty() && l != "und");
                let ext = crate::subs::extension(&r.mime, &r.codecs);
                rows.push((
                    2,
                    0,
                    0,
                    Quality {
                        id: r.id.clone(),
                        label: format!(
                            "{} {}",
                            ext.to_ascii_uppercase(),
                            lang.as_deref()
                                .map(str::to_ascii_uppercase)
                                .unwrap_or_else(|| "subtitles".into())
                        ),
                        height: None,
                        bandwidth: r.bandwidth,
                        audio_only: false,
                        size: None,
                        subtitle: true,
                        lang,
                    },
                ));
            }
            _ => {}
        }
    }
    rows.sort_by(|a, b| (a.0, b.1, b.2).cmp(&(b.0, a.1, a.2)));
    rows.into_iter().map(|r| r.3).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEMPLATE_MPD: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<!-- generated by a packager -->
<MPD xmlns="urn:mpeg:dash:schema:mpd:2011" type="static" mediaPresentationDuration="PT0M10S" minBufferTime="PT2S">
  <BaseURL>https://cdn.example.com/v/</BaseURL>
  <Period id="0">
    <AdaptationSet contentType="video" mimeType="video/mp4" segmentAlignment="true">
      <SegmentTemplate timescale="1000" duration="4000" startNumber="1"
          initialization="$RepresentationID$/init.mp4" media="$RepresentationID$/seg-$Number%03d$.m4s"/>
      <Representation id="v1080" bandwidth="5000000" width="1920" height="1080" codecs="avc1.640028"/>
      <Representation id="v720" bandwidth="2500000" width="1280" height="720" codecs="avc1.4d401f"/>
      <Representation id="v4k" bandwidth="15000000" width="3840" height="2160" codecs="av01.0.12M.08">
        <ContentProtection schemeIdUri="urn:uuid:edef8ba9-79d6-4ace-a3c8-27dcd51d21ed"/>
      </Representation>
    </AdaptationSet>
    <AdaptationSet contentType="audio" mimeType="audio/mp4" lang="en">
      <Role schemeIdUri="urn:mpeg:dash:role:2011" value="main"/>
      <Representation id="a128" bandwidth="128000" codecs="mp4a.40.2">
        <SegmentTemplate timescale="48000" initialization="a/init.mp4" media="a/$Time$.m4s">
          <SegmentTimeline><S t="0" d="192000" r="1"/><S d="96000"/></SegmentTimeline>
        </SegmentTemplate>
      </Representation>
    </AdaptationSet>
    <AdaptationSet contentType="audio" mimeType="audio/mp4" lang="es">
      <Role schemeIdUri="urn:mpeg:dash:role:2011" value="dub"/>
      <Representation id="a_es" bandwidth="160000" codecs="mp4a.40.2">
        <SegmentTemplate initialization="es/init.mp4" media="es/$Number$.m4s" duration="5" startNumber="0"/>
      </Representation>
    </AdaptationSet>
  </Period>
</MPD>"#;

    #[test]
    fn xml_reader_handles_entities_comments_and_cdata() {
        let el = parse_xml(
            "<?xml version='1.0'?><!DOCTYPE x><a k='1 &amp; 2' j=\"&#x41;\"><!-- c --><b>t&lt;</b><c/><![CDATA[<raw>]]></a>",
        )
        .unwrap();
        assert_eq!(el.name, "a");
        assert_eq!(el.attr("k"), Some("1 & 2"));
        assert_eq!(el.attr("j"), Some("A"));
        assert_eq!(el.child("b").unwrap().text, "t<");
        assert!(el.child("c").is_some());
        assert!(el.text.contains("<raw>"));
        // Namespaced element names keep their local part.
        assert_eq!(
            parse_xml("<mpd:MPD><mpd:Period/></mpd:MPD>").unwrap().kids[0].name,
            "Period"
        );
    }

    #[test]
    fn iso_datetimes() {
        assert_eq!(iso_datetime("1970-01-01T00:00:00Z"), Some(0.0));
        assert_eq!(iso_datetime("2016-01-20T21:10:02Z"), Some(1_453_324_202.0));
        assert_eq!(
            iso_datetime("2016-01-20T23:10:02.5+02:00"),
            Some(1_453_324_202.5)
        );
        assert_eq!(iso_datetime("nonsense"), None);
    }

    /// Two periods, each with its own template; the later period's
    /// matching representation is found by id, else by closeness.
    #[test]
    fn multi_period_expansion_and_matching() {
        let mpd = parse_mpd_at(
            r#"<MPD type="static" mediaPresentationDuration="PT10S">
            <Period id="a" duration="PT4S"><AdaptationSet mimeType="video/mp4">
              <SegmentTemplate timescale="1" duration="2" media="a/$RepresentationID$-$Number$.m4s" initialization="a/$RepresentationID$-init.mp4"/>
              <Representation id="hi" bandwidth="3000000" height="720"/><Representation id="lo" bandwidth="500000" height="360"/>
            </AdaptationSet></Period>
            <Period id="b"><AdaptationSet mimeType="video/mp4">
              <SegmentTemplate timescale="1" duration="3" media="b/$RepresentationID$-$Number$.m4s" initialization="b/$RepresentationID$-init.mp4"/>
              <Representation id="v720" bandwidth="2800000" height="720"/><Representation id="v240" bandwidth="300000" height="240"/>
            </AdaptationSet></Period></MPD>"#,
            "https://h/m.mpd",
            0.0,
        )
        .unwrap();
        assert_eq!(mpd.periods, 2);
        assert_eq!(mpd.period_starts, [Some(0.0), Some(4.0)]);
        assert_eq!(mpd.period_reps[0][0].segs.len(), 3); // init + 4 s / 2 s
                                                         // Period b runs from 4 s to 10 s: 6 s / 3 s = 2 segments + init.
        assert_eq!(mpd.period_reps[1][0].segs.len(), 3);
        let hi = &mpd.period_reps[0][0];
        assert_eq!(pick_like(&mpd.period_reps[1], hi).unwrap().id, "v720");
        let lo = &mpd.period_reps[0][1];
        assert_eq!(pick_like(&mpd.period_reps[1], lo).unwrap().id, "v240");
    }

    #[test]
    fn live_manifest_location_keeps_https() {
        let mpd = parse_mpd(
            r#"<MPD type="dynamic"><Location>http://media.example/live.mpd</Location>
            <Location>https://edge.example/live.mpd?event=1&amp;window=2</Location></MPD>"#,
            "https://media.example/entry.mpd",
        )
        .unwrap();
        assert_eq!(
            mpd.location.as_deref(),
            Some("https://edge.example/live.mpd?event=1&window=2")
        );
    }

    /// A live number template offers the segments complete by now,
    /// back to the time-shift window.
    #[test]
    fn live_number_template_window() {
        let text = r#"<MPD type="dynamic" availabilityStartTime="1970-01-01T00:00:00Z" timeShiftBufferDepth="PT8S" minimumUpdatePeriod="PT2S">
          <Period start="PT0S"><AdaptationSet mimeType="video/mp4">
            <SegmentTemplate timescale="1000" duration="2000" startNumber="10" media="s$Number$.m4s" initialization="init.mp4"/>
            <Representation id="v" bandwidth="1" height="360"/></AdaptationSet></Period></MPD>"#;
        let at = |now: f64| -> Vec<String> {
            parse_mpd_at(text, "https://h/live.mpd", now).unwrap().reps[0]
                .segs
                .iter()
                .map(|s| s.0.rsplit('/').next().unwrap().to_string())
                .collect()
        };
        // 21 s in: segments 0..=9 are complete; an 8 s window keeps 4.
        assert_eq!(
            at(21.0),
            vec!["init.mp4", "s16.m4s", "s17.m4s", "s18.m4s", "s19.m4s"]
        );
        // Two seconds later one more segment exists.
        assert_eq!(at(23.0).last().unwrap(), "s20.m4s");
        let m = parse_mpd_at(text, "https://h/live.mpd", 21.0).unwrap();
        assert!(m.dynamic);
        assert_eq!(m.min_update, Some(2.0));
        let timeline = m.reps[0].segment_timeline.as_ref().unwrap();
        assert_eq!(timeline.span(0), Some((12000, 2000)));
        assert_eq!(timeline.span(3), Some((18000, 2000)));
        assert_eq!(timeline.span(4), None);
    }

    #[test]
    fn live_duration_template_keeps_presentation_offset_and_end_number() {
        let text = r#"<MPD type="dynamic" availabilityStartTime="1970-01-01T00:00:00Z" timeShiftBufferDepth="PT8S">
          <Period start="PT5S" duration="PT10S"><AdaptationSet mimeType="audio/mp4">
            <Representation id="a"><SegmentTemplate timescale="1000" duration="2000"
              presentationTimeOffset="700" eptDelta="-500" startNumber="20" endNumber="23"
              initialization="init.mp4" media="s$Number$-$Time$.m4s"/></Representation>
          </AdaptationSet></Period></MPD>"#;
        let mpd = parse_mpd_at(text, "https://h/live.mpd", 18.0).unwrap();
        let rep = &mpd.reps[0];
        let urls: Vec<&str> = rep.segs.iter().map(|(url, _)| url.as_str()).collect();
        assert_eq!(
            urls,
            [
                "https://h/init.mp4",
                "https://h/s22-4700.m4s",
                "https://h/s23-6700.m4s"
            ]
        );
        let timeline = rep.segment_timeline.as_ref().unwrap();
        assert!(timeline.is_nominal());
        assert_eq!(timeline.span(0), Some((4200, 2000)));
        assert_eq!(timeline.span(1), Some((6200, 2000)));
        assert_eq!(timeline.span(2), None);
    }

    #[test]
    fn iso_durations() {
        assert_eq!(iso_duration("PT1H2M3.5S"), Some(3723.5));
        assert_eq!(iso_duration("P1DT1S"), Some(86401.0));
        assert_eq!(iso_duration("PT0S"), Some(0.0));
        assert_eq!(iso_duration("10"), None);
    }

    #[test]
    fn template_fill_widths_and_escapes() {
        assert_eq!(
            fill("$RepresentationID$/s$Number%05d$.m4s", "v1", 7, 0, 0),
            "v1/s00007.m4s"
        );
        assert_eq!(
            fill("t$Time$_$Bandwidth$$$", "", 0, 9000, 128000),
            "t9000_128000$"
        );
        assert_eq!(fill("keep$Unknown$", "", 0, 0, 0), "keep$Unknown$");
    }

    #[test]
    fn segment_template_number_and_timeline() {
        let mpd = parse_mpd(TEMPLATE_MPD, "https://site.example/m/manifest.mpd").unwrap();
        assert!(!mpd.dynamic);
        assert_eq!(mpd.periods, 1);
        assert_eq!(mpd.duration, Some(10.0));
        let v = mpd.reps.iter().find(|r| r.id == "v720").unwrap();
        // 10 s at 4 s per segment = 3 segments after the init section.
        let urls: Vec<&str> = v.segs.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://cdn.example.com/v/v720/init.mp4",
                "https://cdn.example.com/v/v720/seg-001.m4s",
                "https://cdn.example.com/v/v720/seg-002.m4s",
                "https://cdn.example.com/v/v720/seg-003.m4s",
            ]
        );
        let a = mpd.reps.iter().find(|r| r.id == "a128").unwrap();
        let urls: Vec<&str> = a.segs.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(
            urls,
            vec![
                "https://cdn.example.com/v/a/init.mp4",
                "https://cdn.example.com/v/a/0.m4s",
                "https://cdn.example.com/v/a/192000.m4s",
                "https://cdn.example.com/v/a/384000.m4s",
            ]
        );
        assert!(mpd.reps.iter().find(|r| r.id == "v4k").unwrap().protected);
        // startNumber=0 with a 5 s duration over 10 s: segments 0 and 1.
        let es = mpd.reps.iter().find(|r| r.id == "a_es").unwrap();
        assert_eq!(
            es.segs.last().unwrap().0,
            "https://cdn.example.com/v/es/1.m4s"
        );
        assert!(!es.main);
    }

    #[test]
    fn timeline_repeat_until_period_end() {
        let mpd = parse_mpd(
            r#"<MPD mediaPresentationDuration="PT6S"><Period><AdaptationSet mimeType="video/mp4">
            <Representation id="v" bandwidth="1" height="360"><SegmentTemplate timescale="1" media="s$Time$.m4s">
            <SegmentTimeline><S t="0" d="2" r="-1"/></SegmentTimeline></SegmentTemplate></Representation>
            </AdaptationSet></Period></MPD>"#,
            "https://h/x.mpd",
        )
        .unwrap();
        let urls: Vec<&str> = mpd.reps[0].segs.iter().map(|s| s.0.as_str()).collect();
        assert_eq!(
            urls,
            vec!["https://h/s0.m4s", "https://h/s2.m4s", "https://h/s4.m4s"]
        );
    }

    #[test]
    fn external_init_and_multiplexed_subrepresentations() {
        let xml = r#"<MPD><Period><AdaptationSet mimeType="video/mp4"><SegmentBase><Initialization sourceURL="init.mp4" range="0-499"/></SegmentBase><Representation id="av"><BaseURL>stream.m4s</BaseURL><SegmentBase><RepresentationIndex sourceURL="seek.idx"/></SegmentBase><SubRepresentation codecs="avc1.4d401e"/><SubRepresentation codecs="mp4a.40.2"/></Representation></AdaptationSet></Period></MPD>"#;
        let mpd = parse_mpd(xml, "https://site.test/v/x.mpd").unwrap();
        let rep = &mpd.reps[0];
        assert!(rep.muxed());
        let index = rep.index.as_ref().unwrap();
        assert_eq!(index.index, ("https://site.test/v/seek.idx".into(), None));
        assert_eq!(
            index.init,
            ("https://site.test/v/init.mp4".into(), Some((0, 500)))
        );
        assert_eq!(
            rep.segs,
            vec![
                ("https://site.test/v/init.mp4".into(), Some((0, 500))),
                ("https://site.test/v/stream.m4s".into(), None)
            ]
        );
    }

    #[test]
    fn segment_list_and_segment_base() {
        let mpd = parse_mpd(
            r#"<MPD mediaPresentationDuration="PT4S"><Period>
            <AdaptationSet mimeType="video/mp4"><Representation id="sl" bandwidth="900000" height="480">
              <BaseURL>video_480.mp4</BaseURL>
              <SegmentList><Initialization range="0-799"/>
                <SegmentURL mediaRange="800-1999"/><SegmentURL mediaRange="2000-2999"/></SegmentList>
            </Representation></AdaptationSet>
            <AdaptationSet mimeType="audio/mp4"><Representation id="sb" bandwidth="64000" codecs="mp4a.40.5">
              <BaseURL>https://other.cdn/audio.m4a</BaseURL><SegmentBase indexRange="700-900"><Initialization range="0-699"/></SegmentBase>
            </Representation></AdaptationSet></Period></MPD>"#,
            "https://h/p/x.mpd",
        )
        .unwrap();
        let sl = &mpd.reps[0];
        assert_eq!(sl.segment_initialization(), sl.segs.first());
        assert_eq!(
            sl.segs,
            vec![
                ("https://h/p/video_480.mp4".to_string(), Some((0, 800))),
                ("https://h/p/video_480.mp4".to_string(), Some((800, 1200))),
                ("https://h/p/video_480.mp4".to_string(), Some((2000, 1000))),
            ]
        );
        let index = mpd.reps[1].index.as_ref().unwrap();
        assert!(mpd.reps[1].segment_initialization().is_none());
        assert_eq!(
            index.index,
            ("https://other.cdn/audio.m4a".into(), Some((700, 201)))
        );
        assert_eq!(
            index.init,
            ("https://other.cdn/audio.m4a".into(), Some((0, 700)))
        );
        // The whole-file fallback remains available.
        assert_eq!(
            mpd.reps[1].segs,
            vec![("https://other.cdn/audio.m4a".to_string(), None)]
        );
    }

    #[test]
    fn pick_best_or_requested_with_main_audio() {
        let mpd = parse_mpd(TEMPLATE_MPD, "https://site.example/m/manifest.mpd").unwrap();
        // Best usable video (the protected 4K one is skipped) + main audio.
        let (v, a) = pick(&mpd, None).unwrap();
        assert_eq!(v.id, "v1080");
        assert_eq!(a.unwrap().id, "a128");
        let (v, _) = pick(&mpd, Some("v720")).unwrap();
        assert_eq!(v.id, "v720");
        // An audio row chosen on its own downloads alone.
        let (v, a) = pick(&mpd, Some("a_es")).unwrap();
        assert_eq!((v.id.as_str(), a.is_none()), ("a_es", true));
        // A protected id falls back to the best usable one.
        assert_eq!(pick(&mpd, Some("v4k")).unwrap().0.id, "v1080");
        assert!(!all_protected(&mpd));
    }

    #[test]
    fn ladder_rows_like_reference() {
        let mpd = parse_mpd(TEMPLATE_MPD, "https://site.example/m/manifest.mpd").unwrap();
        let rows = dash_ladder(&mpd);
        let labels: Vec<&str> = rows.iter().map(|r| r.label.as_str()).collect();
        assert_eq!(
            labels,
            vec![
                "MP4 1080p HD",
                "MP4 720p HD",
                "M4A 160 kbps (es)",
                "M4A 128 kbps (en)"
            ]
        );
        // Size estimate: (video + main audio bandwidth) x 10 s / 8.
        assert_eq!(rows[0].size, Some((5_000_000 + 128_000) * 10 / 8));
        assert!(rows[2].audio_only);
        assert_eq!(quality_name(2160), "2160p 4K");
        assert_eq!(quality_name(480), "480p");
    }
}
