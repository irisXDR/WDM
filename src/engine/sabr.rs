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

//! YouTube server-side adaptive bitrate playback and its UMP response framing.
//! Field numbers refer to the public googlevideo protocol descriptions.

use super::{
    agent_for_item, check_ctl, io_err, retry_wait, wait_sliced, EngOpts, Engine, EngineEvent,
    RunErr, TaskCtl, CHUNK,
};
use crate::model::{DLState, DownloadItem};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::fs::File;
use std::io::{self, Read, Seek, Write};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use url::Url;

const MIME: &str = "application/vnd.yt-ump";
const MAX_REPLY: u64 = 96 * 1024 * 1024;
const MAX_PACKET: usize = 16 * 1024 * 1024;
const MAX_CONTROL: usize = 64 * 1024;
const MAX_PARTS: usize = 4096;

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Format {
    pub itag: u32,
    pub modified: u64,
    #[serde(default)]
    pub tags: String,
    pub mime: String,
    #[serde(default)]
    pub height: u32,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Eq, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub config: String,
    pub audio: Format,
    pub video: Option<Format>,
}

impl Format {
    fn encode(&self) -> Vec<u8> {
        let mut body = Vec::new();
        number(&mut body, 1, u64::from(self.itag));
        number(&mut body, 2, self.modified);
        if !self.tags.is_empty() {
            bytes(&mut body, 3, self.tags.as_bytes());
        }
        body
    }

    fn matches(&self, message: &[u8]) -> io::Result<bool> {
        let mut itag = None;
        let mut modified = None;
        let mut tags = &[][..];
        fields(message, |tag, field| match tag {
            1 => itag = field.number(),
            2 => modified = field.number(),
            3 => tags = field.bytes().unwrap_or_default(),
            _ => {}
        })?;
        Ok(itag == Some(u64::from(self.itag))
            && modified == Some(self.modified)
            && tags == self.tags.as_bytes())
    }
}

impl Request {
    pub(crate) fn validate(&self, address: &str, video_id: &str) -> Result<(), String> {
        if !crate::youtube::valid_video_id(video_id) {
            return Err("Invalid YouTube video identifier".into());
        }
        endpoint(address).map_err(|e| e.to_string())?;
        self.config().map_err(|e| e.to_string())?;
        let valid = |f: &Format, prefix: &str| {
            f.itag > 0
                && f.modified > 0
                && f.tags.len() <= 512
                && ["/mp4", "/webm"]
                    .iter()
                    .any(|suffix| f.mime == format!("{prefix}{suffix}"))
        };
        if !valid(&self.audio, "audio")
            || self.video.as_ref().is_some_and(|v| {
                !valid(v, "video") || v.itag == self.audio.itag || v.height == 0 || v.height > 16384
            })
        {
            return Err("Invalid YouTube adaptive format".into());
        }
        Ok(())
    }

    fn config(&self) -> io::Result<Vec<u8>> {
        if self.config.is_empty() || self.config.len() > MAX_CONTROL {
            return Err(invalid("Invalid YouTube playback configuration length"));
        }
        let standard = self.config.replace('-', "+").replace('_', "/");
        crate::ntlm::base64_decode(&standard)
            .filter(|b| !b.is_empty())
            .ok_or_else(|| invalid("Invalid YouTube playback configuration"))
    }

    pub(crate) fn extension(&self) -> &'static str {
        match &self.video {
            Some(v) if v.mime == "video/mp4" && self.audio.mime == "audio/mp4" => "mp4",
            Some(_) => "mkv",
            None if self.audio.mime == "audio/mp4" => "m4a",
            None => "weba",
        }
    }

    pub(crate) fn selection_key(&self) -> String {
        format!(
            "wdm:sabr:{}:{}:{}",
            self.video.as_ref().map_or(0, |f| f.itag),
            self.audio.itag,
            self.audio.modified
        )
    }

    pub(crate) fn same_formats(&self, other: &Self) -> bool {
        self.audio == other.audio && self.video == other.video
    }

    fn formats(&self) -> Vec<&Format> {
        self.video.iter().chain([&self.audio]).collect()
    }
}

fn endpoint(address: &str) -> io::Result<Url> {
    let url = Url::parse(address).map_err(|_| invalid("Invalid YouTube playback address"))?;
    let media_host = url
        .host_str()
        .is_some_and(|host| host == "googlevideo.com" || host.ends_with(".googlevideo.com"));
    if address.len() > 16384
        || !media_host
        || url.scheme() != "https"
        || url.port().is_some()
        || !url.username().is_empty()
        || url.password().is_some()
        || url.path() != "/videoplayback"
        || url.fragment().is_some()
        || !url.query_pairs().any(|(k, v)| k == "sabr" && v == "1")
    {
        return Err(invalid(
            "The address is not a YouTube SABR playback endpoint",
        ));
    }
    Ok(url)
}

fn invalid(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message)
}

fn varint(out: &mut Vec<u8>, mut value: u64) {
    while value >= 128 {
        out.push((value as u8) | 128);
        value >>= 7;
    }
    out.push(value as u8);
}

fn number(out: &mut Vec<u8>, field: u64, value: u64) {
    varint(out, field << 3);
    varint(out, value);
}

fn bytes(out: &mut Vec<u8>, field: u64, value: &[u8]) {
    varint(out, (field << 3) | 2);
    varint(out, value.len() as u64);
    out.extend_from_slice(value);
}

fn read_varint(input: &mut &[u8]) -> io::Result<u64> {
    let mut value = 0;
    for shift in (0..64).step_by(7) {
        let Some((&b, tail)) = input.split_first() else {
            return Err(invalid("Incomplete YouTube control packet"));
        };
        *input = tail;
        if shift == 63 && b > 1 {
            return Err(invalid("Oversized YouTube control integer"));
        }
        value |= u64::from(b & 127) << shift;
        if b & 128 == 0 {
            return Ok(value);
        }
    }
    Err(invalid("Oversized YouTube control integer"))
}

enum Field<'a> {
    Number(u64),
    Bytes(&'a [u8]),
    Other,
}

impl<'a> Field<'a> {
    fn number(&self) -> Option<u64> {
        match self {
            Self::Number(n) => Some(*n),
            _ => None,
        }
    }
    fn bytes(&self) -> Option<&'a [u8]> {
        match self {
            Self::Bytes(b) => Some(b),
            _ => None,
        }
    }
}

fn fields<'a>(mut payload: &'a [u8], mut field: impl FnMut(u64, Field<'a>)) -> io::Result<()> {
    fn take<'a>(input: &mut &'a [u8], len: usize) -> io::Result<&'a [u8]> {
        let Some((value, tail)) = input.split_at_checked(len) else {
            return Err(invalid("Incomplete YouTube control packet"));
        };
        *input = tail;
        Ok(value)
    }
    while !payload.is_empty() {
        let key = read_varint(&mut payload)?;
        if key >> 3 == 0 {
            return Err(invalid("Invalid YouTube control field"));
        }
        let value = match key & 7 {
            0 => Field::Number(read_varint(&mut payload)?),
            2 => {
                let length = usize::try_from(read_varint(&mut payload)?)
                    .map_err(|_| invalid("Oversized YouTube control field"))?;
                Field::Bytes(take(&mut payload, length)?)
            }
            1 | 5 => {
                take(&mut payload, if key & 7 == 1 { 8 } else { 4 })?;
                Field::Other
            }
            _ => return Err(invalid("Unsupported YouTube control field")),
        };
        field(key >> 3, value);
    }
    Ok(())
}

fn ump_integer(input: &mut impl Read, lead: u8) -> io::Result<u32> {
    let following = match lead {
        0..=127 => 0,
        128..=191 => 1,
        192..=223 => 2,
        224..=239 => 3,
        _ => 4,
    };
    let mut tail = [0; 4];
    input.read_exact(&mut tail[..following])?;
    let high = u32::from_le_bytes(tail);
    if following == 4 {
        return Ok(high);
    }
    let bits = 7 - following;
    Ok((high << bits) | (u32::from(lead) & ((1 << bits) - 1)))
}

struct Segment {
    lane: usize,
    offset: u64,
    sequence: u64,
    end_ms: u64,
    expected: usize,
    data: Vec<u8>,
}

#[derive(Default)]
struct Reply {
    segments: Vec<Segment>,
    ends: [Option<u64>; 2],
    cookie: Option<Vec<u8>>,
    backoff: Option<Duration>,
}

struct RequestError {
    message: String,
    retry: bool,
}

fn reply(input: impl Read, video_id: &str, formats: &[&Format]) -> io::Result<Reply> {
    let mut input = input.take(MAX_REPLY + 1);
    let mut response = Reply::default();
    let mut pending: HashMap<u8, Option<Segment>> = HashMap::new();
    let mut part_count = 0;
    loop {
        let mut first = [0];
        if input.read(&mut first)? == 0 {
            break;
        }
        part_count += 1;
        if part_count > MAX_PARTS {
            return Err(invalid("Too many YouTube media packets in one response"));
        }
        let kind = ump_integer(&mut input, first[0])?;
        input.read_exact(&mut first)?;
        let length = ump_integer(&mut input, first[0])? as usize;
        if length > if kind == 21 { MAX_PACKET } else { MAX_CONTROL } {
            return Err(invalid("Oversized YouTube media packet"));
        }
        let mut packet = vec![0; length];
        input.read_exact(&mut packet)?;
        match kind {
            20 => {
                if pending.len() >= 32 {
                    return Err(invalid("Too many interleaved YouTube segments"));
                }
                let mut id = Some(0);
                let mut vid = None;
                let mut itag = None;
                let mut offset = None;
                let mut initialization = false;
                let mut sequence = None;
                let mut start = None;
                let mut duration = None;
                let mut size = None;
                let mut format_id = None;
                let mut partial = false;
                let mut compressed = false;
                fields(&packet, |key, f| match key {
                    1 => id = f.number().and_then(|n| u8::try_from(n).ok()),
                    2 => vid = f.bytes(),
                    3 => itag = f.number(),
                    6 => offset = f.number(),
                    7 => compressed = f.number().is_some_and(|n| n > 1),
                    8 => initialization = f.number() == Some(1),
                    9 => sequence = f.number(),
                    11 => start = f.number(),
                    12 => duration = f.number(),
                    13 => format_id = f.bytes(),
                    14 => size = f.number(),
                    17 | 18 => partial |= f.number().is_some_and(|n| n != 0),
                    _ => {}
                })?;
                let id = id.ok_or_else(|| invalid("Invalid YouTube segment header ID"))?;
                let mut segment = None;
                if let Some(lane) = formats
                    .iter()
                    .position(|f| Some(u64::from(f.itag)) == itag)
                    .filter(|_| vid == Some(video_id.as_bytes()))
                {
                    if compressed
                        || partial
                        || format_id.is_some_and(|m| !formats[lane].matches(m).unwrap_or(false))
                    {
                        return Err(invalid("Unsupported change in YouTube segment format"));
                    }
                    let segment_offset =
                        offset.ok_or_else(|| invalid("Missing YouTube segment byte offset"))?;
                    let expected = size
                        .and_then(|n| usize::try_from(n).ok())
                        .filter(|n| *n > 0 && *n <= MAX_PACKET)
                        .ok_or_else(|| invalid("Invalid YouTube segment length"))?;
                    let (sequence, end_ms) = if initialization {
                        (0, 0)
                    } else {
                        (
                            sequence
                                .filter(|n| *n > 0)
                                .ok_or_else(|| invalid("Missing YouTube segment number"))?,
                            start
                                .zip(duration)
                                .and_then(|(a, b)| a.checked_add(b))
                                .filter(|n| *n <= i64::MAX as u64)
                                .ok_or_else(|| invalid("Invalid YouTube segment timing"))?,
                        )
                    };
                    segment = Some(Segment {
                        lane,
                        offset: segment_offset,
                        sequence,
                        end_ms,
                        expected,
                        data: Vec::new(),
                    });
                }
                if pending.insert(id, segment).is_some() {
                    return Err(invalid("Duplicate YouTube segment header"));
                }
            }
            21 => {
                let (&id, data) = packet
                    .split_first()
                    .ok_or_else(|| invalid("Empty YouTube media packet"))?;
                let state = pending
                    .get_mut(&id)
                    .ok_or_else(|| invalid("YouTube media lacks its segment header"))?;
                if let Some(s) = state {
                    if data.len() > s.expected - s.data.len() {
                        return Err(invalid("Oversized YouTube segment"));
                    }
                    s.data.extend_from_slice(data);
                }
            }
            22 => {
                let [id] = packet.as_slice() else {
                    return Err(invalid("Invalid YouTube segment terminator"));
                };
                let state = pending
                    .remove(id)
                    .ok_or_else(|| invalid("YouTube terminator lacks its segment header"))?;
                if let Some(s) = state {
                    if s.data.len() != s.expected {
                        return Err(invalid("Incomplete YouTube media segment"));
                    }
                    response.segments.push(s);
                }
            }
            35 => fields(&packet, |key, f| match key {
                4 => response.backoff = f.number().map(|n| Duration::from_millis(n.min(30000))),
                7 => response.cookie = f.bytes().map(<[u8]>::to_vec),
                _ => {}
            })?,
            42 => {
                let mut vid = None;
                let mut format = None;
                let mut last = None;
                fields(&packet, |key, f| match key {
                    1 => vid = f.bytes(),
                    2 => format = f.bytes(),
                    4 => last = f.number().filter(|n| *n > 0 && *n <= i32::MAX as u64),
                    _ => {}
                })?;
                if let (Some(format), Some(last)) = (format, last) {
                    if vid == Some(video_id.as_bytes()) {
                        for (lane, spec) in formats.iter().enumerate() {
                            if spec.matches(format)? {
                                response.ends[lane] = Some(last);
                            }
                        }
                    }
                }
            }
            12 => return Err(invalid("YouTube returned encrypted media")),
            43..=46 => {
                return Err(invalid(
                    "YouTube changed the playback session. Refresh the video address to resume",
                ))
            }
            58 => {
                let mut status = 0;
                fields(&packet, |key, f| {
                    if key == 1 {
                        status = f.number().unwrap_or_default();
                    }
                })?;
                if status >= 3 {
                    return Err(invalid("YouTube declined to continue playback. Reopen the video and refresh the download address"));
                }
            }
            _ => {}
        }
    }
    if input.limit() == 0 || !pending.is_empty() {
        return Err(invalid("Incomplete YouTube media response"));
    }
    Ok(response)
}

#[derive(Clone, Copy, Default, Deserialize, Serialize)]
struct Lane {
    bytes: u64,
    sequence: u64,
    end_ms: u64,
    last: Option<u64>,
}

#[derive(Deserialize, Serialize)]
struct Checkpoint {
    media: String,
    lanes: [Lane; 2],
}

impl Checkpoint {
    fn load(path: &Path, video_id: &str, formats: &[&Format]) -> Result<Self, RunErr> {
        let media = serde_json::to_string(&(video_id, formats)).map_err(|e| e.to_string())?;
        let old = match File::open(path) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return Ok(Self {
                    media,
                    lanes: [Lane::default(); 2],
                });
            }
            Err(e) => return Err(io_err(e)),
        };
        let checkpoint: Self = serde_json::from_reader(old.take(MAX_CONTROL as u64))
            .map_err(|_| RunErr::Msg("Invalid YouTube download checkpoint".into()))?;
        if checkpoint.media != media {
            return Err(RunErr::Restart { changed: true });
        }
        Ok(checkpoint)
    }

    fn save(&self, item: &DownloadItem) -> Result<(), RunErr> {
        let mut tmp = tempfile::NamedTempFile::new_in(item.work_dir()).map_err(io_err)?;
        serde_json::to_writer(&mut tmp, self).map_err(|e| e.to_string())?;
        tmp.as_file().sync_all().map_err(io_err)?;
        tmp.persist(item.sidecar_path())
            .map_err(|e| io_err(e.error))?;
        Ok(())
    }
}

fn request_body(
    config: &[u8],
    selection: &Request,
    formats: &[&Format],
    lanes: &[Lane],
    (client, version): (u64, &str),
    playback_context: &[u8],
    elapsed: Duration,
) -> Vec<u8> {
    let target = lanes.iter().map(|l| l.end_ms).min().unwrap_or(0);
    let elapsed_ms = elapsed.as_millis().min(i64::MAX as u128) as u64;
    let mut state = Vec::new();
    for (tag, value) in [
        (
            21,
            selection.video.as_ref().map_or(0, |f| u64::from(f.height)),
        ),
        (22, 0),
        (28, target),
        (29, elapsed_ms),
        (34, 2),
        (36, elapsed_ms),
        (39, elapsed_ms),
        (40, u64::from(selection.video.is_none())),
        (46, 0),
    ] {
        number(&mut state, tag, value);
    }
    let mut req = Vec::new();
    bytes(&mut req, 1, &state);
    for (format, lane) in formats.iter().zip(lanes) {
        let id = format.encode();
        if lane.bytes > 0 {
            bytes(&mut req, 2, &id);
        }
        if lane.sequence > 0 {
            let mut buffered = Vec::new();
            bytes(&mut buffered, 1, &id);
            for (field, value) in [(2, 0), (3, lane.end_ms), (4, 1), (5, lane.sequence)] {
                number(&mut buffered, field, value);
            }
            let mut time = Vec::new();
            for (field, value) in [(1, 0), (2, lane.end_ms), (3, 1000)] {
                number(&mut time, field, value);
            }
            bytes(&mut buffered, 6, &time);
            bytes(&mut req, 3, &buffered);
        }
    }
    bytes(&mut req, 5, config);
    bytes(&mut req, 16, &selection.audio.encode());
    if let Some(video) = &selection.video {
        bytes(&mut req, 17, &video.encode());
    }
    let mut info = Vec::new();
    bytes(&mut info, 1, b"en");
    number(&mut info, 16, client);
    bytes(&mut info, 17, version.as_bytes());
    let mut context = Vec::new();
    bytes(&mut context, 1, &info);
    if !playback_context.is_empty() {
        bytes(&mut context, 3, playback_context);
    }
    bytes(&mut req, 19, &context);
    req
}

fn next_request_url(base: &Url, number: u64) -> Url {
    let query = base.query().unwrap_or_default();
    let new_number = format!("rn={number}");
    let mut new_query = query
        .split('&')
        .filter(|p| !p.starts_with("rn="))
        .collect::<Vec<_>>();
    new_query.push(&new_number);
    let mut next = base.clone();
    next.set_query(Some(&new_query.join("&")));
    next
}

struct LimitedReader<'a, R> {
    inner: R,
    engine: &'a Engine,
    ctl: &'a Arc<TaskCtl>,
    opts: &'a EngOpts,
}

impl<R: Read> Read for LimitedReader<'_, R> {
    fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        let stopped = |_| io::Error::other("YouTube transfer stopped");
        check_ctl(self.ctl).map_err(stopped)?;
        self.opts
            .quota
            .wait(|| check_ctl(self.ctl))
            .map_err(stopped)?;
        let size = self
            .engine
            .limiter
            .read_paced(&mut self.inner, buffer, self.ctl)?;
        self.opts.quota.record(size as u64);
        Ok(size)
    }
}

fn validated_lane_changes(
    response: &mut Reply,
    mut lanes: [Lane; 2],
    formats: &[&Format],
) -> io::Result<[Lane; 2]> {
    for (lane, declared_end) in lanes.iter_mut().zip(response.ends) {
        if let Some(end) = declared_end {
            if lane.last.is_some_and(|old| old != end) {
                return Err(invalid("YouTube changed the length of the selected track"));
            }
            lane.last = Some(end);
        }
    }
    response.segments.sort_by_key(|s| (s.lane, s.offset));
    for segment in &response.segments {
        let lane = &mut lanes[segment.lane];
        let next = segment
            .offset
            .checked_add(segment.data.len() as u64)
            .ok_or_else(|| invalid("Invalid YouTube segment byte range"))?;
        if next <= lane.bytes && segment.sequence <= lane.sequence {
            continue;
        }
        if segment.offset != lane.bytes
            || if lane.bytes == 0 {
                segment.sequence != 0
            } else {
                Some(segment.sequence) != lane.sequence.checked_add(1)
            }
            || lane.last.is_some_and(|end| segment.sequence > end)
            || segment.end_ms < lane.end_ms
        {
            return Err(invalid(
                "YouTube media segments left a gap or changed order",
            ));
        }
        if segment.sequence == 0 {
            let clear = if formats[segment.lane].mime.ends_with("/mp4") {
                crate::isom::clear_initialization(&segment.data)
            } else {
                crate::mkv::clear_initialization(&segment.data)
            };
            if !clear {
                return Err(invalid(
                    "YouTube returned a protected or invalid media initialization segment",
                ));
            }
        }
        lane.bytes = next;
        lane.sequence = segment.sequence;
        lane.end_ms = segment.end_ms;
    }
    Ok(lanes)
}

pub(super) fn download(
    engine: &Engine,
    item: &DownloadItem,
    spec: &Request,
    ctl: &Arc<TaskCtl>,
    opts: &EngOpts,
) -> Result<u64, RunErr> {
    let video_id = item.yt_vid.as_deref().unwrap_or_default();
    spec.validate(&item.url, video_id)?;
    let base = endpoint(&item.url).map_err(|e| e.to_string())?;
    let client = match base.query_pairs().find(|(k, _)| k == "c").map(|(_, v)| v) {
        Some(name) if name == "WEB" => 1,
        Some(name) if name == "MWEB" => 2,
        Some(name) if name == "WEB_EMBEDDED_PLAYER" => 56,
        _ => return Err(RunErr::Msg("Unsupported browser playback client".into())),
    };
    let version = base
        .query_pairs()
        .find_map(|(k, v)| (k == "cver").then(|| v.into_owned()))
        .filter(|version| {
            version.len() <= 40 && version.bytes().all(|b| b.is_ascii_digit() || b == b'.')
        })
        .ok_or_else(|| RunErr::Msg("YouTube did not provide a playback client version".into()))?;
    let agent = agent_for_item(opts, item, base.as_str(), false);
    transfer(
        engine,
        item,
        spec,
        ctl,
        opts,
        &base,
        (client, &version),
        |url, body| {
            let request = agent
                .post(url)
                .set("Content-Type", "application/x-protobuf")
                .set("Accept", MIME)
                .set("Accept-Encoding", "identity")
                .set("Origin", "https://www.youtube.com")
                .set("Referer", "https://www.youtube.com/")
                .set("User-Agent", item.user_agent.as_deref().unwrap_or(&opts.ua));
            let response = request.send_bytes(body).map_err(|e| match e {
                ureq::Error::Status(401 | 403, _) => RequestError {
                    message: "YouTube declined playback. Reopen the video and select the same format to refresh it".into(),
                    retry: false,
                },
                ureq::Error::Status(status, _) => RequestError {
                    message: format!("YouTube media request returned HTTP {status}"),
                    retry: status == 429 || (500..600).contains(&status),
                },
                ureq::Error::Transport(error) => RequestError {
                    message: format!("YouTube media request failed ({:?})", error.kind()),
                    retry: true,
                },
            })?;
            if response.status() != 200
                || !response
                    .header("Content-Type")
                    .is_some_and(|v| v.split(';').next() == Some(MIME))
            {
                return Err(RequestError {
                    message: "YouTube did not return an adaptive media response".into(),
                    retry: false,
                });
            }
            Ok(response.into_reader())
        },
    )
}

#[allow(clippy::too_many_arguments)]
fn transfer(
    engine: &Engine,
    item: &DownloadItem,
    spec: &Request,
    ctl: &Arc<TaskCtl>,
    opts: &EngOpts,
    base: &Url,
    client: (u64, &str),
    mut post: impl FnMut(&str, &[u8]) -> Result<Box<dyn Read + Send + Sync>, RequestError>,
) -> Result<u64, RunErr> {
    let config = spec.config().map_err(|e| e.to_string())?;
    let formats = spec.formats();
    let video_id = item.yt_vid.as_deref().unwrap_or_default();
    let part = item.part_path();
    std::fs::create_dir_all(item.work_dir()).map_err(io_err)?;
    let paths = if formats.len() == 2 {
        vec![part.with_extension("wdmpv"), part.with_extension("wdmpa")]
    } else {
        vec![part.with_extension("wdmpa")]
    };
    let mut checkpoint = Checkpoint::load(&item.sidecar_path(), video_id, &formats)?;
    let mut files = paths
        .iter()
        .zip(checkpoint.lanes)
        .map(|(path, lane)| {
            let mut file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)
                .map_err(io_err)?;
            let length = file.metadata().map_err(io_err)?.len();
            if length < lane.bytes {
                return Err(RunErr::Msg(
                    "A YouTube download part is missing data recorded in its checkpoint".into(),
                ));
            }
            if length != lane.bytes {
                file.set_len(lane.bytes).map_err(io_err)?;
            }
            file.seek(std::io::SeekFrom::Start(lane.bytes))
                .map_err(io_err)?;
            Ok(file)
        })
        .collect::<Result<Vec<_>, RunErr>>()?;
    let mut cookie = Vec::new();
    let started = Instant::now();
    let mut tries = 0;
    let complete = |lanes: &[Lane]| {
        lanes
            .iter()
            .all(|l| l.last == Some(l.sequence) && l.sequence > 0)
    };
    let committed = |lanes: &[Lane; 2]| lanes.iter().map(|l| l.bytes).sum::<u64>();
    let initial = committed(&checkpoint.lanes);
    ctl.downloaded.store(initial, Ordering::Relaxed);
    engine.ev(EngineEvent::State {
        id: item.id,
        state: DLState::Downloading,
        status: "Downloading".into(),
    });
    for number in 0.. {
        check_ctl(ctl)?;
        let lanes = &checkpoint.lanes[..formats.len()];
        if complete(lanes) {
            break;
        }
        let u = next_request_url(base, number);
        let body = request_body(
            &config,
            spec,
            &formats,
            lanes,
            client,
            &cookie,
            started.elapsed(),
        );
        let resp = match post(u.as_str(), &body) {
            Ok(r) => r,
            Err(e) => {
                check_ctl(ctl)?;
                if !e.retry || tries >= opts.retries {
                    return Err(e.message.into());
                }
                tries += 1;
                wait_sliced(retry_wait(tries, None), ctl)?;
                continue;
            }
        };
        let reading = LimitedReader {
            inner: resp,
            engine,
            ctl,
            opts,
        };
        let mut response = match reply(
            std::io::BufReader::with_capacity(CHUNK, reading),
            video_id,
            &formats,
        ) {
            Ok(r) => r,
            Err(e) => {
                check_ctl(ctl)?;
                if e.kind() == io::ErrorKind::InvalidData || tries >= opts.retries {
                    return Err(e.to_string().into());
                }
                tries += 1;
                wait_sliced(retry_wait(tries, None), ctl)?;
                continue;
            }
        };
        let next = validated_lane_changes(&mut response, checkpoint.lanes, &formats)
            .map_err(|e| e.to_string())?;
        if let Some(c) = response.cookie {
            cookie = c;
        }
        let previous = committed(&checkpoint.lanes);
        if committed(&next) == previous {
            if complete(&next[..formats.len()]) {
                checkpoint.lanes = next;
                checkpoint.save(item)?;
                break;
            }
            if tries >= opts.retries {
                return Err(RunErr::Msg(
                    "YouTube supplied no more media. Refresh the playback address and resume"
                        .into(),
                ));
            }
            tries += 1;
            wait_sliced(
                retry_wait(tries, response.backoff).max(Duration::from_millis(250)),
                ctl,
            )?;
            continue;
        }
        let mut positions = checkpoint.lanes.map(|l| l.bytes);
        for segment in response.segments {
            check_ctl(ctl)?;
            if segment.offset < positions[segment.lane] {
                continue;
            }
            files[segment.lane]
                .write_all(&segment.data)
                .map_err(io_err)?;
            positions[segment.lane] += segment.data.len() as u64;
        }
        for (file, (&before, after)) in files.iter().zip(checkpoint.lanes.iter().zip(next)) {
            if before.bytes != after.bytes {
                file.sync_data().map_err(io_err)?;
            }
        }
        checkpoint.lanes = next;
        checkpoint.save(item)?;
        let downloaded = committed(&next);
        ctl.downloaded.store(downloaded, Ordering::Relaxed);
        engine.ev(EngineEvent::Progress {
            id: item.id,
            downloaded,
            speed: ((downloaded - initial) as f64 / started.elapsed().as_secs_f64().max(0.001))
                as u64,
            status: "Downloading".into(),
            segs: vec![],
        });
        tries = 0;
    }
    drop(files);
    if formats.len() == 2 {
        let source = [&paths[0] as &Path, &paths[1] as &Path];
        let result = if spec.extension() == "mp4" {
            crate::isom::merge(&source, &part)
        } else {
            crate::mkv::merge(&source, &part)
        };
        if let Err(e) = result {
            let _ = std::fs::remove_file(&part);
            return Err(RunErr::Msg(format!(
                "Could not assemble YouTube media: {e}"
            )));
        }
    } else {
        std::fs::copy(&paths[0], &part).map_err(io_err)?;
    }
    Ok(part.metadata().map_err(io_err)?.len())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mkv::tests::{synth_webm, LiveWebm};
    use std::io::Cursor;

    const VIDEO_ID: &str = "aqz-KE-bpKQ";

    fn packet(out: &mut Vec<u8>, kind: u8, data: &[u8]) {
        out.push(kind);
        let len = data.len();
        if len < 128 {
            out.push(len as u8);
        } else {
            assert!(len < (1 << 14));
            out.extend([((len & 63) as u8) | 128, (len >> 6) as u8]);
        }
        out.extend_from_slice(data);
    }

    fn end(out: &mut Vec<u8>, format: &Format) {
        let mut metadata = Vec::new();
        bytes(&mut metadata, 1, VIDEO_ID.as_bytes());
        bytes(&mut metadata, 2, &format.encode());
        number(&mut metadata, 4, 1);
        packet(out, 42, &metadata);
    }

    fn media(out: &mut Vec<u8>, format: &Format, slot: u8, offset: usize, data: &[u8]) {
        let mut metadata = Vec::new();
        number(&mut metadata, 1, u64::from(slot));
        bytes(&mut metadata, 2, VIDEO_ID.as_bytes());
        number(&mut metadata, 3, u64::from(format.itag));
        number(&mut metadata, 6, offset as u64);
        if offset == 0 {
            number(&mut metadata, 8, 1);
        } else {
            number(&mut metadata, 9, 1);
            number(&mut metadata, 11, 0);
            number(&mut metadata, 12, 1000);
        }
        bytes(&mut metadata, 13, &format.encode());
        number(&mut metadata, 14, data.len() as u64);
        packet(out, 20, &metadata);
        for chunk in data.chunks(23) {
            let mut payload = vec![slot];
            payload.extend_from_slice(chunk);
            packet(out, 21, &payload);
        }
        packet(out, 22, &[slot]);
    }

    #[test]
    fn sabr_resumes_committed_interleaved_tracks_and_muxes() {
        let dir = tempfile::tempdir().unwrap();
        let url = "https://rr1.googlevideo.com/videoplayback?sabr=1&c=WEB&cver=2.1&rn=9";
        let mut item = DownloadItem::new(61, url.into(), dir.path().into(), "Video".into());
        item.filename = "clip.mkv".into();
        item.yt_vid = Some(VIDEO_ID.into());
        let video = Format {
            itag: 247,
            modified: 16,
            tags: String::new(),
            mime: "video/webm".into(),
            height: 720,
        };
        let audio = Format {
            itag: 251,
            modified: 17,
            tags: "track=a".into(),
            mime: "audio/webm".into(),
            height: 0,
        };
        let spec = Request {
            video: Some(video.clone()),
            audio: audio.clone(),
            config: "AQID".into(),
        };
        assert!(spec.validate(url, VIDEO_ID).is_ok());
        assert!(spec
            .validate(
                &url.replace("rr1.googlevideo.com", "badgooglevideo.com"),
                VIDEO_ID
            )
            .is_err());
        let v = synth_webm("V_VP9", true, &[(0, true), (40, false)]);
        let a = synth_webm("A_OPUS", false, &[(0, true), (20, true)]);
        let cluster = |b: &[u8]| {
            b.windows(4)
                .position(|w| w == [0x1f, 0x43, 0xb6, 0x75])
                .unwrap()
        };
        let (vi, ai) = (cluster(&v), cluster(&a));
        let mut first = Vec::new();
        end(&mut first, &video);
        end(&mut first, &audio);
        media(&mut first, &audio, 1, 0, &a[..ai]);
        media(&mut first, &video, 0, 0, &v[..vi]);
        let mut last = Vec::new();
        media(&mut last, &video, 0, vi, &v[vi..]);
        media(&mut last, &audio, 1, ai, &a[ai..]);
        let mut rejected = last.clone();
        packet(&mut rejected, 58, &[8, 3]);

        let (tx, _rx) = std::sync::mpsc::channel();
        let engine = Engine::new(tx, 0, false, crate::quota::Quota::disabled());
        let ctl = Arc::new(TaskCtl {
            cancel: false.into(),
            pause: false.into(),
            downloaded: 0.into(),
            item_lim: super::super::Limiter::new(0, false),
        });
        let opts = EngOpts::for_url(&crate::model::Settings::default(), url, &engine.proxy);
        let mut replies = [first, rejected].into_iter();
        let result = transfer(
            &engine,
            &item,
            &spec,
            &ctl,
            &opts,
            &Url::parse(url).unwrap(),
            (1, "2.1"),
            |url, _| {
                assert!(!url.contains("rn=9"));
                Ok(Box::new(Cursor::new(replies.next().unwrap())))
            },
        );
        assert!(
            matches!(result, Err(RunErr::Msg(message)) if message.contains("declined to continue playback"))
        );
        assert!(!item.part_path().exists());
        assert_eq!(ctl.downloaded.load(Ordering::Relaxed), (vi + ai) as u64);
        let video_part = item.part_path().with_extension("wdmpv");
        assert_eq!(std::fs::read(&video_part).unwrap(), v[..vi]);
        std::fs::OpenOptions::new()
            .append(true)
            .open(&video_part)
            .unwrap()
            .write_all(b"uncommitted")
            .unwrap();

        let mut replies = [last].into_iter();
        let resumed = transfer(
            &engine,
            &item,
            &spec,
            &ctl,
            &opts,
            &Url::parse(url).unwrap(),
            (1, "2.1"),
            |_, request| {
                let mut initialized = 0;
                fields(request, |tag, _| initialized += usize::from(tag == 2)).unwrap();
                assert_eq!(initialized, 2);
                Ok(Box::new(Cursor::new(replies.next().unwrap())))
            },
        );
        assert!(resumed.is_ok());
        let mut streams = LiveWebm::recorded_tracks(&item.part_path());
        streams.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(
            streams,
            [
                ("A_OPUS".into(), vec![0, 20]),
                ("V_VP9".into(), vec![0, 40])
            ]
        );
        assert!(
            video_part.exists(),
            "the media parts survive until the output is committed"
        );
    }
}
