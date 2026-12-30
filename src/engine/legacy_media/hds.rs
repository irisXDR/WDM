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

//! Adobe HTTP Dynamic Streaming. The bootstrap indexes map fragment numbers
//! to segment numbers. Each F4F mdat contains complete FLV tags.
use super::*;
use std::collections::HashSet;
use std::path::PathBuf;
use url::Url;

const CHECKPOINT: &str = "#hds=";
const HEADER: &[u8] = b"FLV\x01\x05\0\0\0\x09\0\0\0\0";

#[derive(serde::Deserialize, serde::Serialize)]
struct TrackCheckpoint {
    bytes: u64,
    number: u32,
    time_ms: u64,
    flags: u8,
    source: String,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(in crate::engine) struct Checkpoint {
    #[serde(flatten)]
    primary: TrackCheckpoint,
    #[serde(default)]
    audio: Option<TrackCheckpoint>,
    #[serde(default)]
    audio_source: Option<String>,
    #[serde(default)]
    start_ms: Option<u64>,
    pub(in crate::engine) live: bool,
}

impl Checkpoint {
    pub(in crate::engine) fn load(item: &DownloadItem) -> Option<Self> {
        let seen = load_sidecar_hls(item)?;
        let entry = seen.iter().find_map(|key| key.strip_prefix(CHECKPOINT))?;
        let saved: Self = serde_json::from_str(entry).ok()?;
        let (primary, audio) = paths(item, saved.audio_source.is_some());
        (primary.is_file()
            && saved.primary.bytes > HEADER.len() as u64
            && lane_resume_pos(&seen, "") == Some(saved.primary.bytes)
            && saved
                .audio
                .as_ref()
                .is_none_or(|track| track.bytes > HEADER.len() as u64 && audio.is_file()))
        .then_some(saved)
    }

    fn save(&self, item: &DownloadItem) -> Result<(), RunErr> {
        let entry = serde_json::to_string(self).map_err(|error| invalid(&error.to_string()))?;
        save_sidecar_hls_checked(
            item,
            &HashSet::from([
                format!("#pos={}", self.primary.bytes),
                format!("{CHECKPOINT}{entry}"),
            ]),
        )
    }

    pub(in crate::engine) fn durable_bytes(&self, item: &DownloadItem) -> Option<u64> {
        let (primary, audio) = paths(item, self.audio_source.is_some());
        let has = |file: &std::path::Path, bytes| {
            file.metadata()
                .is_ok_and(|info| info.is_file() && info.len() >= bytes)
        };
        if !has(&primary, self.primary.bytes)
            || self
                .audio
                .as_ref()
                .is_some_and(|track| !has(&audio, track.bytes))
        {
            return None;
        }
        Some(
            self.primary
                .bytes
                .saturating_add(self.audio.as_ref().map_or(0, |track| track.bytes)),
        )
    }
}

fn paths(item: &DownloadItem, paired: bool) -> (PathBuf, PathBuf) {
    let part = item.part_path();
    let audio = part.with_extension("wdmha");
    (
        if paired {
            part.with_extension("wdmpv")
        } else {
            part
        },
        audio,
    )
}

const FLV: &str = "wdm:hds-flv";
const MP4: &str = "wdm:hds-mp4";
const AUDIO_SELECTION: &str = ":audio=";

pub(in crate::engine) fn is_selection(variant: Option<&str>) -> bool {
    [FLV, MP4].iter().any(|name| {
        variant.is_some_and(|variant| {
            variant == *name
                || variant
                    .strip_prefix(name)
                    .is_some_and(|suffix| suffix.starts_with(AUDIO_SELECTION))
        })
    })
}

pub(in crate::engine) fn mp4_selection(variant: Option<&str>) -> bool {
    variant.is_some_and(|variant| {
        variant == MP4
            || variant
                .strip_prefix(MP4)
                .is_some_and(|suffix| suffix.starts_with(AUDIO_SELECTION))
    })
}

#[derive(Clone, Copy)]
struct AudioSelection<'a> {
    language: &'a str,
    codec: Option<&'a str>,
}

fn audio_selection(variant: Option<&str>) -> Option<AudioSelection<'_>> {
    let (_, tail) = variant
        .filter(|value| is_selection(Some(value)))?
        .split_once(AUDIO_SELECTION)?;
    let (language, codec) = tail
        .split_once(":codec=")
        .map_or((tail, None), |(lang, codec)| (lang, Some(codec)));
    Some(AudioSelection { language, codec })
}

fn invalid(message: &str) -> RunErr {
    RunErr::Msg(format!("HDS: {message}"))
}

struct Cursor<'a>(&'a [u8]);
impl<'a> Cursor<'a> {
    fn take(&mut self, n: usize) -> Result<&'a [u8], RunErr> {
        let (v, rest) = self
            .0
            .split_at_checked(n)
            .ok_or_else(|| invalid("truncated bootstrap"))?;
        self.0 = rest;
        Ok(v)
    }
    fn u8(&mut self) -> Result<u8, RunErr> {
        Ok(self.take(1)?[0])
    }
    fn u32(&mut self) -> Result<u32, RunErr> {
        Ok(u32::from_be_bytes(self.take(4)?.try_into().unwrap()))
    }
    fn u64(&mut self) -> Result<u64, RunErr> {
        Ok(u64::from_be_bytes(self.take(8)?.try_into().unwrap()))
    }
    fn string(&mut self) -> Result<(), RunErr> {
        let n = self
            .0
            .iter()
            .position(|&x| x == 0)
            .ok_or_else(|| invalid("unterminated bootstrap string"))?;
        self.take(n + 1)?;
        Ok(())
    }
    fn strings(&mut self) -> Result<(), RunErr> {
        for _ in 0..self.u8()? {
            self.string()?;
        }
        Ok(())
    }
    fn atom(&mut self) -> Result<([u8; 4], Cursor<'a>), RunErr> {
        let n = self.u32()?;
        let tag = self.take(4)?.try_into().unwrap();
        let len = match n {
            0 => self.0.len() as u64,
            1 => self
                .u64()?
                .checked_sub(16)
                .ok_or_else(|| invalid("invalid extended box"))?,
            n => u64::from(n)
                .checked_sub(8)
                .ok_or_else(|| invalid("invalid box length"))?,
        };
        Ok((
            tag,
            Cursor(self.take(usize::try_from(len).map_err(|_| invalid("box too large"))?)?),
        ))
    }
}

#[derive(Clone)]
struct Run {
    first: u32,
    time: u64,
    duration: u32,
}

#[derive(Clone)]
struct Bootstrap {
    version: u32,
    live: bool,
    clock: u32,
    current: u64,
    segments: Vec<(u32, u32)>,
    scale: u32,
    runs: Vec<Run>,
    end_fragment: Option<u32>,
}

fn parse_bootstrap(bootstrap: &[u8], base: Option<&Bootstrap>) -> Result<Bootstrap, RunErr> {
    let (tag, mut b) = Cursor(bootstrap).atom()?;
    if &tag != b"abst" {
        return Err(invalid("missing bootstrap box"));
    }
    b.take(4)?;
    let version = b.u32()?;
    let flags = b.u8()?;
    let clock = b.u32()?;
    let current = b.u64()?;
    if clock == 0 {
        return Err(invalid("zero bootstrap timescale"));
    }
    b.take(8)?;
    b.string()?;
    b.strings()?;
    b.strings()?;
    b.string()?;
    b.string()?;
    let mut segments = Vec::new();
    let mut update_segments = false;
    for _ in 0..b.u8()? {
        let (tag, mut s) = b.atom()?;
        if &tag != b"asrt" {
            return Err(invalid("missing segment table"));
        }
        let update = s.u32()? & 0x00ff_ffff == 1;
        s.strings()?;
        let n = s.u32()?;
        if n > 100_000 {
            return Err(invalid("segment table too large"));
        }
        if segments.is_empty() {
            update_segments = update;
            for _ in 0..n {
                segments.push((s.u32()?, s.u32()?));
            }
        }
    }
    let mut runs = Vec::new();
    let mut scale = 0;
    let mut update_runs = false;
    let mut end_fragment = None;
    for _ in 0..b.u8()? {
        let (tag, mut f) = b.atom()?;
        if &tag != b"afrt" {
            return Err(invalid("missing fragment table"));
        }
        let update = f.u32()? & 0x00ff_ffff == 1;
        let rate = f.u32()?;
        f.strings()?;
        let n = f.u32()?;
        if n > 100_000 {
            return Err(invalid("fragment table too large"));
        }
        if runs.is_empty() {
            update_runs = update;
            scale = rate;
            for entry in 0..n {
                let first = f.u32()?;
                let time = f.u64()?;
                let duration = f.u32()?;
                if duration == 0 && f.u8()? == 0 {
                    if entry + 1 != n {
                        return Err(invalid("end of presentation precedes a fragment run"));
                    }
                    end_fragment = Some(first);
                    continue;
                }
                runs.push(Run {
                    first,
                    time,
                    duration,
                });
            }
        }
    }
    if segments.windows(2).any(|pair| pair[1].0 <= pair[0].0)
        || runs.windows(2).any(|pair| pair[1].first <= pair[0].first)
    {
        return Err(invalid("inconsistent media index"));
    }
    if flags & 0x10 != 0 {
        let base = base
            .filter(|base| {
                base.version == version
                    && base.clock == clock
                    && (scale == 0 || scale == base.scale)
            })
            .ok_or_else(|| invalid("bootstrap update has no matching full index"))?;
        if current < base.current {
            return Ok(base.clone());
        }
        // Updates for a version carry the cumulative changes to that full index.
        if update_segments || segments.is_empty() {
            segments = base
                .segments
                .iter()
                .copied()
                .chain(segments)
                .collect::<std::collections::BTreeMap<_, _>>()
                .into_iter()
                .collect();
        }
        if update_runs || runs.is_empty() {
            runs = base
                .runs
                .iter()
                .cloned()
                .chain(runs)
                .map(|run| (run.first, run))
                .collect::<std::collections::BTreeMap<_, _>>()
                .into_values()
                .collect();
            end_fragment = end_fragment.or(base.end_fragment);
        }
        scale = base.scale;
    } else if update_runs || update_segments {
        return Err(invalid("partial run table without a bootstrap update"));
    }
    if segments.is_empty()
        || runs.is_empty()
        || scale == 0
        || segments[0].1 == 0
        || segments.len() > 100_000
        || runs.len() > 100_000
        || end_fragment.is_some_and(|end| end != 0 && runs.last().is_some_and(|run| end <= run.first))
    {
        return Err(invalid("inconsistent media index"));
    }
    Ok(Bootstrap {
        version,
        live: flags & 0x20 != 0,
        clock,
        current,
        segments,
        scale,
        runs,
        end_fragment,
    })
}

struct Fragment {
    segment: u32,
    number: u32,
    time_ms: u64,
    end_ms: u64,
}

fn fragments(
    index: &Bootstrap,
    duration: Option<f64>,
    table_bounds: bool,
) -> Result<Vec<Fragment>, RunErr> {
    let Bootstrap {
        clock,
        current,
        segments,
        scale,
        runs,
        ..
    } = index;
    let time = duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .unwrap_or(*current as f64 / *clock as f64);
    let stop = (time * *scale as f64).ceil() as u64;
    // An unnumbered end marker also uses the segment table to bound the recording.
    let bounded = table_bounds || index.end_fragment == Some(0);
    let advertised_end = if bounded {
        segments
            .windows(2)
            .try_fold(u64::from(runs[0].first), |start, pair| {
                start.checked_add(u64::from(pair[1].0 - pair[0].0) * u64::from(pair[0].1))
            })
            .and_then(|start| start.checked_add(u64::from(segments.last().unwrap().1)))
            .filter(|end| *end <= u64::from(u32::MAX) + 1)
            .ok_or_else(|| invalid("fragment index overflow"))?
    } else {
        u64::MAX
    };
    let mut result = vec![];
    let mut group = 0;
    let mut start = u64::from(runs[0].first);
    for (i, run) in runs.iter().enumerate() {
        if run.duration == 0 {
            continue;
        }
        let first = u64::from(run.first);
        let count = if let Some(next) = runs.get(i + 1) {
            u64::from(next.first) - first
        } else if let Some(end) = index.end_fragment.filter(|end| *end != 0) {
            u64::from(end) - first
        } else if bounded {
            advertised_end.saturating_sub(first)
        } else {
            stop.saturating_sub(run.time)
                .div_ceil(u64::from(run.duration))
        }
        .min(advertised_end.saturating_sub(first));
        if count > 100_000 - result.len() as u64 {
            return Err(invalid("presentation exceeds fragment limit"));
        }
        for num in first..first.saturating_add(count) {
            while let Some(next) = segments.get(group + 1) {
                let boundary = start.saturating_add(
                    u64::from(next.0 - segments[group].0) * u64::from(segments[group].1),
                );
                if num < boundary {
                    break;
                }
                start = boundary;
                group += 1;
            }
            let (seg, per) = segments[group];
            if per == 0 {
                return Err(invalid("fragment exceeds segment index"));
            }
            let time = run
                .time
                .checked_add((num - first) * u64::from(run.duration))
                .ok_or_else(|| invalid("fragment timestamp overflow"))?;
            result.push(Fragment {
                segment: u32::try_from(u64::from(seg) + (num - start) / u64::from(per))
                    .map_err(|_| invalid("segment overflow"))?,
                number: u32::try_from(num).map_err(|_| invalid("fragment overflow"))?,
                time_ms: (u128::from(time) * 1000 / u128::from(*scale)).min(u128::from(u64::MAX))
                    as u64,
                end_ms: ((u128::from(time) + u128::from(run.duration)) * 1000)
                    .div_ceil(u128::from(*scale))
                    .min(u128::from(u64::MAX)) as u64,
            });
        }
    }
    Ok(result)
}

#[cfg(test)]
#[test]
fn unnumbered_end_marker_uses_the_last_fragment_in_the_segment_table() {
    // A recorded bootstrap from nginx-vod-module with 16 one-second
    // fragments, a 21 ms tail, and an all-zero end-of-presentation marker.
    let data = crate::ntlm::base64_decode(concat!(
        "AAAAi2Fic3QAAAAAAAAAAQAAAAPoAAAAAAAAPpUAAAAAAAAAAAAAAAAAAQAAABlhc3J0",
        "AAAAAAAAAAABAAAAAQAAABEBAAAARmFmcnQAAAAAAAAD6AAAAAADAAAAAQAAAAAAAAAA",
        "AAAD6AAAABEAAAAAAAA+gAAAABUAAAAAAAAAAAAAAAAAAAAAAA=="
    ))
    .unwrap();
    let index = parse_bootstrap(&data, None).unwrap_or_else(|error| {
        panic!("{}", run_err_text(&error));
    });
    assert_eq!(index.end_fragment, Some(0));
    let entries = fragments(&index, None, false).unwrap_or_else(|error| {
        panic!("{}", run_err_text(&error));
    });
    assert_eq!(entries.len(), 17);
    let tail = entries.last().unwrap();
    assert_eq!(
        (tail.segment, tail.number, tail.time_ms, tail.end_ms),
        (1, 17, 16_000, 16_021)
    );
}

fn web_url(base: &Url, path: &str) -> Result<Url, RunErr> {
    let next = base.join(path).map_err(|_| invalid("invalid media URL"))?;
    if !matches!(next.scheme(), "http" | "https")
        || (base.scheme() == "https" && next.scheme() == "http")
    {
        return Err(invalid("unsupported media URL"));
    }
    Ok(next)
}
fn response(item: &DownloadItem, opts: &EngOpts, url: &Url) -> Result<ureq::Response, RunErr> {
    call_follow(url.as_str(), None, |u, _| {
        item_headers(agent_for_item(opts, item, u, false).get(u), item, u, opts)
    })
    .map_err(|e| match e {
        CallErr::Http(e) => RunErr::from(e),
        CallErr::Refused(s) => RunErr::Msg(s),
    })
}

fn get(
    item: &DownloadItem,
    opts: &EngOpts,
    ctl: &Arc<TaskCtl>,
    url: &Url,
    limit: usize,
) -> Result<(Url, Vec<u8>), RunErr> {
    check_ctl(ctl)?;
    let resp = response(item, opts, url)?;
    read_response(resp, ctl, limit)
}

fn read_response(
    resp: ureq::Response,
    ctl: &Arc<TaskCtl>,
    limit: usize,
) -> Result<(Url, Vec<u8>), RunErr> {
    let target = Url::parse(resp.get_url()).map_err(|_| invalid("invalid redirect"))?;
    let mut reader = response_body(resp)?;
    let mut data = Vec::new();
    let mut buf = [0; 32768];
    loop {
        check_ctl(ctl)?;
        let n = reader.read(&mut buf).map_err(io_err)?;
        if n == 0 {
            break;
        }
        if data.len() + n > limit {
            return Err(invalid("media response exceeds size limit"));
        }
        data.extend_from_slice(&buf[..n]);
    }
    Ok((target, data))
}

fn response_body(resp: ureq::Response) -> Result<Box<dyn Read>, RunErr> {
    Ok(http_body::reader(resp, 0, None)?)
}

fn copy_fragment(
    resp: ureq::Response,
    ctl: &Arc<TaskCtl>,
    write: &mut dyn FnMut(&[u8]) -> Result<(), RunErr>,
) -> Result<u8, RunErr> {
    use std::io::BufRead;
    let mut input = std::io::BufReader::new(response_body(resp)?);
    let mut flags = 0;
    let mut has_media = false;
    while !input.fill_buf().map_err(io_err)?.is_empty() {
        check_ctl(ctl)?;
        let mut header = [0; 8];
        input.read_exact(&mut header).map_err(io_err)?;
        let size = u32::from_be_bytes(header[..4].try_into().unwrap());
        let body = match size {
            0 => None,
            1 => {
                let mut ext = [0; 8];
                input.read_exact(&mut ext).map_err(io_err)?;
                Some(
                    u64::from_be_bytes(ext)
                        .checked_sub(16)
                        .ok_or_else(|| invalid("invalid extended box"))?,
                )
            }
            _ => Some(u64::from(
                size.checked_sub(8)
                    .ok_or_else(|| invalid("invalid fragment box"))?,
            )),
        };
        let mut data = Read::by_ref(&mut input).take(body.unwrap_or(u64::MAX));
        if &header[4..] == b"mdat" {
            has_media |= body != Some(0);
            flags |= copy_flv_tags(&mut data, ctl, write)?;
        } else {
            let mut discard = [0; 8192];
            loop {
                check_ctl(ctl)?;
                if data.read(&mut discard).map_err(io_err)? == 0 {
                    break;
                }
            }
        }
        if body.is_some() && data.limit() != 0 {
            return Err(invalid("truncated fragment box"));
        }
    }
    if !has_media {
        return Err(invalid("fragment has no media data"));
    }
    Ok(flags)
}

struct Rendition {
    stream: Url,
    bootstrap: Bootstrap,
    duration: Option<f64>,
    table_bounds: bool,
    live: bool,
    rate: Option<u64>,
    identity: String,
}

struct Manifest {
    root: Url,
    primary: Rendition,
    audio: Option<Rendition>,
}

#[derive(Clone, Copy)]
enum Role {
    Audio,
    Video,
    Muxed,
}

type Node<'a, 'input> = roxmltree::Node<'a, 'input>;

fn track_attr<'a, 'input: 'a>(node: Node<'a, 'input>, name: &str) -> Option<&'a str> {
    node.attribute(name).or_else(|| {
        node.parent()
            .filter(|parent| parent.has_tag_name("adaptiveSet"))?
            .attribute(name)
    })
}

fn role(node: Node<'_, '_>) -> Role {
    match track_attr(node, "type") {
        Some("audio") => Role::Audio,
        Some("video") => Role::Video,
        _ => Role::Muxed,
    }
}

fn alternates(node: Node<'_, '_>) -> bool {
    track_attr(node, "alternate").is_some_and(|value| matches!(value, "true" | "1"))
}

fn rate(node: Node<'_, '_>) -> Option<u64> {
    node.attribute("bitrate")?.parse().ok()
}

fn offered_media<'a, 'input: 'a>(root: Node<'a, 'input>) -> impl Iterator<Item = Node<'a, 'input>> {
    root.descendants().filter(move |node| {
        node.has_tag_name("media")
            && node.parent().is_some_and(|parent| {
                parent == root
                    || (parent.has_tag_name("adaptiveSet") && parent.parent() == Some(root))
            })
            && track_attr(*node, "drmAdditionalHeaderId").is_none()
            && track_attr(*node, "drmAdditionalHeaderSetId").is_none()
            && !matches!(
                track_attr(*node, "type"),
                Some("video-keyframe-only" | "data")
            )
            && (node.attribute("url").is_some() || node.attribute("href").is_some())
    })
}

fn language<'a, 'input: 'a>(node: Node<'a, 'input>) -> Option<&'a str> {
    track_attr(node, "lang").map(str::trim).filter(|value| {
        !value.is_empty()
            && value.len() <= 35
            && value
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
    })
}

#[derive(Clone, Copy)]
struct AudioCodec {
    id: &'static str,
    label: &'static str,
    mp4: bool,
}

fn declared_audio(node: Node<'_, '_>) -> Option<AudioCodec> {
    let codec = track_attr(node, "audioCodec")
        .map(str::trim)
        .unwrap_or("")
        .to_ascii_lowercase();
    let (id, label, mp4) = match codec.as_str() {
        "" | "aac" | "aac-lc" | "mp4a" | "mp4a.40.2" => ("aac", "AAC", true),
        "mp3" | ".mp3" | "mp4a.69" | "mp4a.6b" => ("mp3", "MP3", true),
        "ac-3" | "ac3" => ("ac-3", "AC-3", true),
        "ec-3" | "e-ac-3" | "eac3" => ("ec-3", "E-AC-3", true),
        "he-aac" | "mp4a.40.5" | "mp4a.40.29" => ("he-aac", "HE-AAC", false),
        "opus" => ("opus", "Opus", false),
        "flac" => ("flac", "FLAC", false),
        "speex" => ("speex", "Speex", false),
        _ => return None,
    };
    Some(AudioCodec { id, label, mp4 })
}

fn child_text<'a, 'input: 'a>(root: Node<'a, 'input>, name: &str) -> Option<&'a str> {
    root.children()
        .find(|node| node.has_tag_name(name))?
        .text()
        .map(str::trim)
}

fn pick_audio<'a, 'input: 'a>(
    root: Node<'a, 'input>,
    selected: Option<AudioSelection<'_>>,
    mp4: bool,
) -> Option<Node<'a, 'input>> {
    let tracks = || {
        offered_media(root)
            .filter(|node| matches!(role(*node), Role::Audio))
            .filter_map(|node| {
                declared_audio(node)
                    .filter(|codec| !mp4 || codec.mp4)
                    .map(|codec| (node, codec))
            })
    };
    if let Some(selected) = selected {
        return tracks()
            .filter(|(node, codec)| {
                selected.codec.is_none_or(|name| name == codec.id)
                    && language(*node)
                        .is_some_and(|lang| lang.eq_ignore_ascii_case(selected.language))
            })
            // Old language-only choices referred to AAC when several
            // encodings shared that language.
            .max_by_key(|(node, codec)| {
                (
                    selected.codec.is_none() && codec.id == "aac",
                    rate(*node).unwrap_or_default(),
                )
            })
            .map(|(node, _)| node);
    }
    let default = child_text(root, "lang");
    let tracks = || tracks().map(|(node, _)| node);
    tracks()
        .filter(|node| !alternates(*node))
        .max_by_key(|node| rate(*node).unwrap_or_default())
        .or_else(|| {
            tracks().find(|node| {
                language(*node)
                    .zip(default)
                    .is_some_and(|(a, b)| a.eq_ignore_ascii_case(b))
            })
        })
        .or_else(|| tracks().next())
}

pub(in crate::engine) fn ladder(xml: &str) -> Option<serde_json::Value> {
    use serde_json::json;
    let doc = roxmltree::Document::parse(xml).ok()?;
    let root = doc.root_element();
    if !root.has_tag_name("manifest") {
        return None;
    }
    if offered_media(root).next().is_none() {
        let protected = root.descendants().any(|node| {
            node.has_tag_name("media")
                && (track_attr(node, "drmAdditionalHeaderId").is_some()
                    || track_attr(node, "drmAdditionalHeaderSetId").is_some())
        });
        return Some(json!({"ok": false, "kind": "hds", "protected": protected, "rows": []}));
    }
    let mut rows = vec![json!({"id": FLV, "label": "Adobe HDS stream", "extension": "flv"})];
    if offered_media(root).any(|node| match role(node) {
        Role::Video => true,
        Role::Muxed | Role::Audio => declared_audio(node).is_some_and(|codec| codec.mp4),
    }) {
        rows.push(json!({"id": MP4, "label": "MP4", "extension": "mp4"}));
    }
    let mut seen = HashSet::new();
    for node in offered_media(root).filter(|node| matches!(role(*node), Role::Audio)) {
        let Some(codec) = declared_audio(node) else {
            continue;
        };
        let Some(lang) = language(node).map(str::to_ascii_lowercase) else {
            continue;
        };
        if !seen.insert((lang.clone(), codec.id)) {
            continue;
        }
        let label = track_attr(node, "label")
            .map(str::trim)
            .filter(|label| !label.is_empty())
            .unwrap_or(&lang);
        let label = label.chars().take(100).collect::<String>();
        let (suffix, label) = if codec.id == "aac" {
            (lang, label)
        } else {
            (
                format!("{lang}:codec={}", codec.id),
                format!("{label} ({})", codec.label),
            )
        };
        for (format, ext) in [(FLV, "flv"), (MP4, "mp4")]
            .into_iter()
            .filter(|(format, _)| *format != MP4 || codec.mp4)
        {
            rows.push(json!({"id": format!("{format}{AUDIO_SELECTION}{suffix}"),
                "label": format!("{} · {label}", ext.to_ascii_uppercase()),
                "extension": ext}));
        }
    }
    Some(json!({"ok": true, "kind": "hds", "rows": rows}))
}

enum Location {
    Manifest(Url),
    Stream {
        url: Url,
        bootstrap: BootstrapSource,
    },
}

enum BootstrapSource {
    Inline(String),
    External(Url),
}

struct Offer {
    location: Location,
    live: Option<bool>,
    duration: Option<f64>,
    table_bounds: bool,
    rate: Option<u64>,
    stream_id: Option<String>,
    codec: Option<AudioCodec>,
    language: Option<String>,
}

impl Offer {
    fn new(root: Node<'_, '_>, node: Node<'_, '_>, url: &Url) -> Result<Self, RunErr> {
        let base = web_url(url, child_text(root, "baseURL").unwrap_or(""))?;
        let location = if let Some(href) = node.attribute("href") {
            Location::Manifest(web_url(&base, href)?)
        } else {
            let url = web_url(
                &base,
                node.attribute("url")
                    .ok_or_else(|| invalid("missing media URL"))?,
            )?;
            let id = node.attribute("bootstrapInfoId");
            let boot = root
                .children()
                .find(|candidate| {
                    candidate.has_tag_name("bootstrapInfo")
                        && id.is_none_or(|id| candidate.attribute("id") == Some(id))
                })
                .ok_or_else(|| invalid("missing bootstrap info"))?;
            let bootstrap = match boot.attribute("url") {
                Some(path) => BootstrapSource::External(web_url(&base, path)?),
                None => {
                    BootstrapSource::Inline(boot.text().unwrap_or("").split_whitespace().collect())
                }
            };
            Location::Stream { url, bootstrap }
        };
        let live = match child_text(root, "streamType") {
            Some("live") => Some(true),
            Some("recorded") => Some(false),
            _ => None,
        };
        Ok(Self {
            location,
            live,
            duration: child_text(root, "duration").and_then(|d| d.parse().ok()),
            table_bounds: root
                .attribute("version")
                .and_then(|v| v.split('.').next())
                .and_then(|v| v.parse::<u32>().ok())
                .is_some_and(|version| version >= 3),
            rate: rate(node),
            stream_id: node.attribute("streamId").map(str::to_owned),
            codec: track_attr(node, "audioCodec").and_then(|_| declared_audio(node)),
            language: language(node).map(str::to_owned),
        })
    }

    fn resolve(
        mut self,
        item: &DownloadItem,
        opts: &EngOpts,
        ctl: &Arc<TaskCtl>,
        previous: Option<&Rendition>,
    ) -> Result<Rendition, RunErr> {
        for _ in 0..5 {
            match self.location {
                Location::Manifest(url) => {
                    let (final_url, bytes) = get(item, opts, ctl, &url, 4 << 20)?;
                    let doc = document(&bytes)?;
                    let root = doc.root_element();
                    // A stream-level child can omit @type when its set-level
                    // entry already identifies it as audio.
                    let mp4 = mp4_selection(item.variant.as_deref());
                    let expected = self.codec.map(|codec| codec.id);
                    let chosen = offered_media(root)
                        .filter(|node| {
                            matches!(role(*node), Role::Audio)
                                || track_attr(*node, "type").is_none()
                        })
                        .filter(|node| {
                            self.language.as_deref().is_none_or(|requested| {
                                language(*node)
                                    .is_none_or(|lang| lang.eq_ignore_ascii_case(requested))
                            }) && declared_audio(*node).is_some_and(|codec| {
                                track_attr(*node, "audioCodec").is_none()
                                    || ((!mp4 || codec.mp4)
                                        && expected.is_none_or(|id| codec.id == id))
                            })
                        })
                        .max_by_key(|node| {
                            (
                                track_attr(*node, "audioCodec").is_some(),
                                !alternates(*node),
                                rate(*node).unwrap_or_default(),
                            )
                        })
                        .ok_or_else(|| invalid("missing clear audio rendition"))?;
                    let mut next = Self::new(root, chosen, &final_url)?;
                    next.live = next.live.or(self.live);
                    next.codec = next.codec.or(self.codec);
                    next.language = next.language.or(self.language);
                    self = next;
                }
                Location::Stream { mut url, bootstrap } => {
                    url.set_fragment(None);
                    let mut locator = url.clone();
                    locator.set_query(None);
                    let mut identity = format!(
                        "{}/{}",
                        self.stream_id.as_deref().unwrap_or(locator.as_str()),
                        self.rate.unwrap_or_default()
                    );
                    if let Some(codec) = self.codec.filter(|codec| codec.id != "aac") {
                        identity.push_str(":codec=");
                        identity.push_str(codec.id);
                    }
                    let data = match bootstrap {
                        BootstrapSource::Inline(text) => crate::ntlm::base64_decode(&text)
                            .ok_or_else(|| invalid("invalid inline bootstrap"))?,
                        BootstrapSource::External(url) => get(item, opts, ctl, &url, 4 << 20)?.1,
                    };
                    let baseline = previous
                        .filter(|prior| prior.identity == identity)
                        .map(|prior| &prior.bootstrap);
                    let bootstrap = parse_bootstrap(&data, baseline)?;
                    let live = bootstrap.end_fragment.is_none()
                        && self.live.unwrap_or(
                            bootstrap.live || (self.table_bounds && self.duration.is_none()),
                        );
                    return Ok(Rendition {
                        stream: url,
                        bootstrap,
                        duration: self.duration,
                        table_bounds: self.table_bounds,
                        live,
                        rate: self.rate,
                        identity,
                    });
                }
            }
        }
        Err(invalid("nested audio manifest limit exceeded"))
    }
}

fn document(bytes: &[u8]) -> Result<roxmltree::Document<'_>, RunErr> {
    let xml = std::str::from_utf8(bytes).map_err(|_| invalid("manifest encoding"))?;
    let doc = roxmltree::Document::parse(xml).map_err(|_| invalid("invalid manifest XML"))?;
    if !doc.root_element().has_tag_name("manifest") {
        return Err(invalid("missing manifest"));
    }
    Ok(doc)
}

fn load_manifest(
    item: &DownloadItem,
    opts: &EngOpts,
    ctl: &Arc<TaskCtl>,
    mut url: Url,
    mut initial: Option<ureq::Response>,
    previous: Option<&Manifest>,
) -> Result<Manifest, RunErr> {
    let selected = audio_selection(item.variant.as_deref());
    let mp4 = mp4_selection(item.variant.as_deref());
    let mut entry = url.clone();
    let mut companion = None;
    let mut video_only = false;
    let mut inherited_live = None;
    for level in 0..5 {
        let (final_url, bytes) = match initial.take() {
            Some(response) => read_response(response, ctl, 4 << 20)?,
            None => get(item, opts, ctl, &url, 4 << 20)?,
        };
        if level == 0 {
            entry = final_url.clone();
        }
        let doc = document(&bytes)?;
        let root = doc.root_element();
        if let Some(choice) =
            selected.filter(|_| !offered_media(root).any(|node| !matches!(role(node), Role::Audio)))
        {
            let node = pick_audio(root, Some(choice), mp4)
                .ok_or_else(|| invalid("selected audio language is unavailable"))?;
            let mut offer = Offer::new(root, node, &final_url)?;
            offer.live = offer.live.or(inherited_live);
            let primary = offer.resolve(item, opts, ctl, previous.map(|prior| &prior.primary))?;
            return Ok(Manifest {
                root: entry,
                primary,
                audio: None,
            });
        }
        let quality = previous
            .and_then(|last| last.primary.rate)
            .or_else(|| item.variant.as_deref().and_then(|value| value.parse().ok()));
        let chosen = offered_media(root)
            .filter(|node| {
                !mp4 || !matches!(role(*node), Role::Audio)
                    || declared_audio(*node).is_some_and(|codec| codec.mp4)
            })
            .max_by_key(|node| {
                let video = !matches!(role(*node), Role::Audio);
                (
                    !alternates(*node) && video,
                    video,
                    !alternates(*node),
                    quality.is_some() && rate(*node) == quality,
                    rate(*node).unwrap_or_default(),
                )
            })
            .ok_or_else(|| invalid("no clear media rendition"))?;
        video_only |= matches!(role(chosen), Role::Video)
            || (mp4
                && matches!(role(chosen), Role::Muxed)
                && declared_audio(chosen).is_none_or(|codec| !codec.mp4));
        let mut offer = Offer::new(root, chosen, &final_url)?;
        offer.live = offer.live.or(inherited_live);
        if !matches!(role(chosen), Role::Audio)
            && (selected.is_some() || video_only || matches!(offer.location, Location::Manifest(_)))
        {
            if let Some(node) = pick_audio(root, selected, mp4) {
                match Offer::new(root, node, &final_url) {
                    Ok(offer) => companion = Some(offer),
                    Err(error) if selected.is_some() || video_only => return Err(error),
                    Err(_) => {}
                }
            }
        }
        if let Location::Manifest(href) = offer.location {
            url = href;
            inherited_live = offer.live;
            continue;
        }
        let primary = offer.resolve(item, opts, ctl, previous.map(|prior| &prior.primary))?;
        let audio = if selected.is_some() || video_only {
            if selected.is_some() && companion.is_none() {
                return Err(invalid("selected audio language is unavailable"));
            }
            companion
                .map(|mut offer| {
                    offer.live = offer.live.or(primary.live.then_some(true));
                    offer.resolve(
                        item,
                        opts,
                        ctl,
                        previous.and_then(|prior| prior.audio.as_ref()),
                    )
                })
                .transpose()?
        } else {
            None
        };
        return Ok(Manifest {
            root: entry,
            primary,
            audio,
        });
    }
    Err(invalid("nested manifest limit exceeded"))
}

fn available(
    rendition: &Rendition,
    saved: Option<&TrackCheckpoint>,
    start_ms: Option<u64>,
) -> Result<Vec<Fragment>, RunErr> {
    let index = fragments(
        &rendition.bootstrap,
        rendition.duration,
        rendition.table_bounds,
    )?;
    if let Some(saved) = saved {
        if saved.source != rendition.identity
            || index
                .iter()
                .find(|frag| frag.number == saved.number)
                .is_some_and(|frag| frag.time_ms.abs_diff(saved.time_ms) > 1)
            || index
                .iter()
                .any(|frag| frag.number > saved.number && frag.time_ms < saved.time_ms)
        {
            return Err(RunErr::Restart { changed: true });
        }
    }
    let from = if let Some(saved) = saved {
        index.partition_point(|frag| frag.number <= saved.number)
    } else if let Some(start_ms) = start_ms {
        // Keep the fragment containing the first saved video time even
        // when audio and video fragments start at different boundaries.
        index.partition_point(|frag| frag.end_ms <= start_ms)
    } else if rendition.live {
        index.len().saturating_sub(3)
    } else {
        0
    };
    Ok(index.into_iter().skip(from).collect())
}

fn capture(
    output: &mut MediaOutput<'_>,
    rendition: &Rendition,
    fragment: &Fragment,
    saved: Option<&TrackCheckpoint>,
) -> Result<TrackCheckpoint, RunErr> {
    let MediaOutput {
        item, opts, ctl, ..
    } = *output;
    check_ctl(ctl)?;
    if free_space(item.work_dir()).is_some_and(|bytes| bytes < DISK_FLOOR) {
        return Err(invalid("disk nearly full"));
    }
    if output.received == 0 {
        output.write(HEADER)?;
    }
    let mut url = rendition.stream.clone();
    url.set_path(&format!(
        "{}Seg{}-Frag{}",
        rendition.stream.path(),
        fragment.segment,
        fragment.number
    ));
    let at = output.received;
    let mut attempt = 0;
    let flags = loop {
        let fetched = response(item, opts, &url)
            .and_then(|rsp| copy_fragment(rsp, ctl, &mut |data| output.write(data)));
        match fetched {
            Ok(flags) => break flags,
            Err(error) => {
                output.rewind(at)?;
                if !matches!(error, RunErr::Msg(_)) || attempt >= opts.retries {
                    return Err(error);
                }
                attempt += 1;
                wait_sliced(retry_wait(attempt, None), ctl)?;
            }
        }
    };
    output.file.flush().map_err(io_err)?;
    output.file.get_ref().sync_data().map_err(io_err)?;
    Ok(TrackCheckpoint {
        bytes: output.received,
        number: fragment.number,
        time_ms: fragment.time_ms,
        flags: saved.map_or(flags, |saved| saved.flags | flags),
        source: rendition.identity.clone(),
    })
}

pub(in crate::engine) fn discard_paired_sources(item: &DownloadItem) {
    let (primary, audio) = paths(item, true);
    if primary.is_file() && Checkpoint::load(item).is_some_and(|saved| saved.audio_source.is_some())
    {
        let _ = std::fs::remove_file(primary);
        let _ = std::fs::remove_file(audio);
    }
}

pub(super) fn download(
    engine: &Engine,
    item: &DownloadItem,
    ctl: &Arc<TaskCtl>,
    opts: &EngOpts,
    initial: Option<ureq::Response>,
) -> Result<u64, RunErr> {
    let start = Url::parse(&item.url).map_err(|_| invalid("invalid manifest URL"))?;
    let mut saved = Checkpoint::load(item);
    let mut manifest = load_manifest(item, opts, ctl, start, initial, None)?;
    let audio_source = manifest.audio.as_ref().map(|track| track.identity.clone());
    if saved
        .as_ref()
        .is_some_and(|prior| prior.audio_source != audio_source)
    {
        return Err(RunErr::Restart { changed: true });
    }
    let paired = audio_source.is_some();
    let (primary_path, audio_path) = paths(item, paired);
    let mut primary = MediaOutput::open(
        engine,
        item,
        ctl,
        opts,
        &primary_path,
        saved.as_ref().map(|prior| prior.primary.bytes),
    )?;
    let mut audio = if paired {
        Some(MediaOutput::open(
            engine,
            item,
            ctl,
            opts,
            &audio_path,
            saved
                .as_ref()
                .and_then(|prior| prior.audio.as_ref())
                .map(|track| track.bytes),
        )?)
    } else {
        None
    };
    let mut recording = saved.as_ref().is_some_and(|prior| prior.live);
    let result = (|| {
        loop {
            recording |=
                manifest.primary.live || manifest.audio.as_ref().is_some_and(|track| track.live);
            if manifest.audio.as_ref().map(|track| &track.identity) != audio_source.as_ref() {
                return Err(RunErr::Restart { changed: true });
            }
            let index = available(
                &manifest.primary,
                saved.as_ref().map(|prior| &prior.primary),
                None,
            )?;
            let start_ms = saved.as_ref().and_then(|prior| prior.start_ms).or_else(|| {
                index
                    .first()
                    .filter(|_| recording)
                    .map(|fragment| fragment.time_ms)
            });
            primary.other_bytes = audio.as_ref().map_or(0, |out| out.received);
            for fragment in &index {
                let checkpoint = capture(
                    &mut primary,
                    &manifest.primary,
                    fragment,
                    saved.as_ref().map(|prior| &prior.primary),
                )?;
                let current = Checkpoint {
                    primary: checkpoint,
                    live: recording,
                    start_ms,
                    audio_source: audio_source.clone(),
                    audio: saved.take().and_then(|prior| prior.audio),
                };
                current.save(item)?;
                saved = Some(current);
            }
            if let (Some(rendition), Some(output), Some(checkpoint)) =
                (&manifest.audio, &mut audio, &mut saved)
            {
                let index = available(rendition, checkpoint.audio.as_ref(), start_ms)?;
                output.other_bytes = primary.received;
                for fragment in &index {
                    checkpoint.audio = Some(capture(
                        output,
                        rendition,
                        fragment,
                        checkpoint.audio.as_ref(),
                    )?);
                    checkpoint.save(item)?;
                }
            }
            let live =
                manifest.primary.live || manifest.audio.as_ref().is_some_and(|track| track.live);
            if !live {
                break;
            }
            let interval = manifest
                .primary
                .bootstrap
                .runs
                .iter()
                .rev()
                .find(|run| run.duration != 0)
                .map_or(1.0, |run| {
                    f64::from(run.duration) / f64::from(manifest.primary.bootstrap.scale)
                });
            wait_sliced(
                Duration::from_secs_f64((interval / 2.0).clamp(1.0, 10.0)),
                ctl,
            )?;
            let mut attempt = 0;
            manifest = loop {
                match load_manifest(
                    item,
                    opts,
                    ctl,
                    manifest.root.clone(),
                    None,
                    Some(&manifest),
                ) {
                    Err(RunErr::Msg(_)) if attempt < opts.retries => {
                        attempt += 1;
                        wait_sliced(retry_wait(attempt, None), ctl)?;
                    }
                    refreshed => break refreshed?,
                }
            };
        }
        Ok(())
    })();
    let flags = saved.as_ref().map_or(0, |prior| prior.primary.flags);
    match result {
        Err(RunErr::Stopped) if recording && flags != 0 => {
            ctl.cancel.store(false, Ordering::Relaxed)
        }
        other => other?,
    }
    if flags == 0 {
        return Err(invalid("presentation has no audio or video"));
    }
    if let Some(mut audio) = audio {
        if !saved
            .as_ref()
            .and_then(|prior| prior.audio.as_ref())
            .is_some_and(|audio| audio.flags & 4 != 0)
        {
            return Err(invalid("selected rendition has no audio"));
        }
        if flags & 1 == 0 {
            return Err(invalid("selected rendition has no video"));
        }
        primary.file.flush().map_err(io_err)?;
        audio.file.flush().map_err(io_err)?;
        drop(primary);
        drop(audio);
        let result = tempfile::NamedTempFile::new_in(item.work_dir()).map_err(io_err)?;
        let bytes =
            crate::mpegts::flv::join_tracks(&primary_path, &audio_path, result.path(), || {
                check_ctl(ctl).is_err()
            });
        check_ctl(ctl)?;
        let bytes = bytes.map_err(io_err)?;
        result
            .persist(item.part_path())
            .map_err(|error| io_err(error.error))?;
        return Ok(bytes);
    }
    primary.file.seek(SeekFrom::Start(4)).map_err(io_err)?;
    primary.file.write_all(&[flags]).map_err(io_err)?;
    primary.file.flush().map_err(io_err)?;
    Ok(primary.received)
}
