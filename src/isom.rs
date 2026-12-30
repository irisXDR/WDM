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

//! Minimal ISO BMFF remuxer: reads fragmented MP4 inputs (init moov +
//! moof/mdat runs, the googlevideo/DASH/HLS-fMP4 shape) and writes one
//! progressive .mp4. Codec-agnostic: sample payloads and the `stsd`
//! description box are copied verbatim; only the container tables
//! (stts/ctts/stss/stsc/stsz/co64) are rebuilt.
//!
//! Covers adaptive video+audio merge (run_pair), fMP4 concat, and, through
//! [`write`], tracks other demuxers build (`crate::mpegts` turns MPEG-TS
//! into tracks; DASH periods are joined sample by sample). Progressive
//! input tracks keep their sample tables and edit lists when merged.
//! WebM/EBML is handled by `crate::mkv`.

mod progressive;
pub(crate) use progressive::has_media_data;

use std::collections::{HashMap, HashSet};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

#[derive(Debug)]
pub struct MuxErr(pub String);
impl std::fmt::Display for MuxErr {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}", self.0)
    }
}
type R<T> = Result<T, MuxErr>;
fn err<T>(m: impl Into<String>) -> R<T> {
    Err(MuxErr(m.into()))
}

// ------------------------------------------------------------ reader
pub(crate) struct Sample {
    /// Byte offset of the payload inside the source file.
    pub(crate) src: u64,
    /// Which of the writer's source files holds the payload.
    pub(crate) file: usize,
    pub(crate) size: u32,
    pub(crate) dur: u32,
    pub(crate) cts: i64,
    pub(crate) key: bool,
}

/// A coded packet's position and decode-relevant metadata in a media segment.
pub(crate) struct AudioPacket {
    pub(crate) bytes: std::ops::Range<u64>,
    pub(crate) timestamp: i128,
    pub(crate) metadata: [u8; 32],
}

/// Packet offsets and decode order for a recording's affected audio epochs.
#[derive(Default)]
pub(crate) struct AudioEdits {
    pub(crate) omit: HashSet<u64>,
    pub(crate) order: Vec<HashMap<u64, i128>>,
}

impl AudioEdits {
    pub(crate) fn is_empty(&self) -> bool {
        self.omit.is_empty() && self.order.is_empty()
    }

    pub(crate) fn reorder<T>(&self, samples: &mut [T], offset: impl Fn(&T) -> u64) {
        for times in &self.order {
            let Some(first) = samples
                .iter()
                .position(|sample| times.contains_key(&offset(sample)))
            else {
                continue;
            };
            let end = samples
                .iter()
                .rposition(|sample| times.contains_key(&offset(sample)))
                .unwrap()
                + 1;
            let epoch = &mut samples[first..end];
            if epoch
                .iter()
                .all(|sample| times.contains_key(&offset(sample)))
            {
                epoch.sort_by_key(|sample| times[&offset(sample)]);
            }
        }
    }

    pub(crate) fn apply(&self, track: &mut Track) {
        if !track.hdlr.windows(4).any(|kind| kind == b"soun") {
            return;
        }
        let mut anchors = std::mem::take(&mut track.fragment_decodes)
            .into_iter()
            .peekable();
        let mut time = 0u64;
        let mut retained = Vec::with_capacity(track.samples.len());
        for (index, sample) in std::mem::take(&mut track.samples).into_iter().enumerate() {
            while anchors.peek().is_some_and(|(at, _)| *at <= index) {
                time = anchors.next().unwrap().1;
            }
            let next = time.saturating_add(u64::from(sample.dur));
            if !self.omit.contains(&sample.src) {
                retained.push((sample, time));
            }
            time = next;
        }
        self.reorder(&mut retained, |(sample, _)| sample.src);
        let mut expected = None;
        track.duration = 0;
        for (index, (sample, time)) in retained.into_iter().enumerate() {
            if expected != Some(time) {
                track.fragment_decodes.push((index, time));
            }
            expected = time.checked_add(u64::from(sample.dur));
            track.duration = track.duration.saturating_add(u64::from(sample.dur));
            track.samples.push(sample);
        }
    }
}

pub(crate) struct Track {
    pub(crate) track_id: u32,
    pub(crate) timescale: u32,
    pub(crate) duration: u64, // track timescale units
    /// width,height fixed-point from tkhd
    pub(crate) wh: Option<(u32, u32)>,
    /// whole hdlr box (vide/soun)
    pub(crate) hdlr: Vec<u8>,
    /// whole stsd box — codec config verbatim
    pub(crate) stsd: Vec<u8>,
    pub(crate) samples: Vec<Sample>,
    /// index of the input file it came from
    pub(crate) src: usize,
    /// Presentation delay before the first sample, in track timescale
    /// units — written as an edit list so streams that start at
    /// different times stay in sync.
    pub(crate) delay: u64,
    /// Presentation edits in track ticks. A negative media time is an empty edit.
    pub(crate) edits: Vec<(u64, i64)>,
    /// Media timeline decode time of the first sample in each fragment.
    pub(crate) fragment_decodes: Vec<(usize, u64)>,
}

pub(crate) fn r32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn r64(b: &[u8], o: usize) -> u64 {
    u64::from_be_bytes([
        b[o],
        b[o + 1],
        b[o + 2],
        b[o + 3],
        b[o + 4],
        b[o + 5],
        b[o + 6],
        b[o + 7],
    ])
}
pub(crate) fn w16(v: &mut Vec<u8>, x: u16) {
    v.extend_from_slice(&x.to_be_bytes());
}
pub(crate) fn w32(v: &mut Vec<u8>, x: u32) {
    v.extend_from_slice(&x.to_be_bytes());
}
pub(crate) fn w64(v: &mut Vec<u8>, x: u64) {
    v.extend_from_slice(&x.to_be_bytes());
}

/// Next box at `o` in `b[..end]`: (type, box_start, payload_off, end_off).
fn next_box(b: &[u8], o: usize, end: usize) -> Option<([u8; 4], usize, usize, usize)> {
    if o + 8 > end {
        return None;
    }
    let mut sz = r32(b, o) as u64;
    let mut hd = 8usize;
    let t = [b[o + 4], b[o + 5], b[o + 6], b[o + 7]];
    if sz == 1 {
        if o + 16 > end {
            return None;
        }
        sz = r64(b, o + 8);
        hd = 16;
    } else if sz == 0 {
        sz = (end - o) as u64;
    }
    if sz < hd as u64 || sz > (end - o) as u64 {
        return None;
    }
    Some((t, o, o + hd, o + sz as usize))
}

fn walk(b: &[u8], mut o: usize, end: usize, f: &mut impl FnMut(&[u8; 4], usize, usize, usize)) {
    while let Some((t, start, payload, stop)) = next_box(b, o, end) {
        f(&t, start, payload, stop);
        o = stop;
    }
}

fn decode_time(body: &[u8]) -> Option<u64> {
    match body.first() {
        Some(0) if body.len() >= 8 => Some(u64::from(r32(body, 4))),
        Some(1) if body.len() >= 12 => Some(r64(body, 4)),
        _ => None,
    }
}

/// Decode timestamp of the first fragment in a contiguous media segment.
pub(crate) fn fragment_decode_time(
    reader: &mut (impl Read + Seek),
    segment: std::ops::Range<u64>,
) -> Option<u64> {
    fn child(
        reader: &mut (impl Read + Seek),
        parent: std::ops::Range<u64>,
        wanted: &[u8; 4],
    ) -> Option<std::ops::Range<u64>> {
        let mut pos = parent.start;
        while pos < parent.end {
            let (kind, body) = progressive::file_box(reader, pos, parent.end).ok()?;
            if &kind == wanted {
                return Some(body);
            }
            pos = body.end;
        }
        None
    }
    let fragment = child(reader, segment, b"moof")?;
    let track = child(reader, fragment, b"traf")?;
    let stamp = child(reader, track, b"tfdt")?;
    let mut bytes = [0; 12];
    let len = (stamp.end - stamp.start).min(bytes.len() as u64) as usize;
    reader.read_exact(&mut bytes[..len]).ok()?;
    decode_time(&bytes[..len])
}

#[derive(Debug, PartialEq)]
enum SidxEntry {
    Index(u64, u64),
    Media(u64, u64),
}

fn sidx_entries(data: &[u8], origin: u64, separate: bool) -> Option<Vec<SidxEntry>> {
    let mut cursor = 0;
    let (payload, end) = loop {
        let (kind, _, payload, end) = next_box(data, cursor, data.len())?;
        if &kind == b"sidx" {
            break (payload, end);
        }
        cursor = end;
    };
    let body = &data[payload..end];
    if body.len() < 12 || r32(body, 8) == 0 {
        return None;
    }
    let (first_offset, count_at) = match body[0] {
        0 if body.len() >= 24 => (u64::from(r32(body, 16)), 22),
        1 if body.len() >= 32 => (r64(body, 20), 30),
        _ => return None,
    };
    let count = usize::from(u16::from_be_bytes([body[count_at], body[count_at + 1]]));
    let entries = &body[count_at + 2..];
    if count == 0 || entries.len() != count * 12 {
        return None;
    }
    let anchor = origin.checked_add(end as u64)?;
    let mut media_start = first_offset;
    let mut index_start = anchor;
    let mut inline_start = if separate {
        0
    } else {
        anchor.checked_add(first_offset)?
    };
    let mut ranges = Vec::with_capacity(count);
    for entry in entries.as_chunks::<12>().0 {
        let value = r32(entry, 0);
        let index = value & (1 << 31) != 0;
        let size = u64::from(value & 0x7fff_ffff);
        if size == 0 {
            return None;
        }
        let next = if !separate {
            &mut inline_start
        } else if index {
            &mut index_start
        } else {
            &mut media_start
        };
        ranges.push(if index {
            SidxEntry::Index(*next, size)
        } else {
            SidxEntry::Media(*next, size)
        });
        *next = next.checked_add(size)?;
    }
    Some(ranges)
}

/// Resolve nested indexes without reading the media described by their size.
/// The reader fetches byte ranges in the resource that contains the indexes.
pub(crate) fn sidx_ranges(
    data: &[u8],
    origin: u64,
    separate: bool,
    mut read: impl FnMut(u64, u64) -> Option<Vec<u8>>,
) -> Option<Vec<(u64, u64)>> {
    fn cached(data: &[u8], origin: u64, start: u64, len: u64) -> Option<&[u8]> {
        let start = usize::try_from(start.checked_sub(origin)?).ok()?;
        let end = start.checked_add(usize::try_from(len).ok()?)?;
        data.get(start..end)
    }

    let root = sidx_entries(data, origin, separate)?;
    let mut pending = vec![root.into_iter()];
    let mut budget = 1024 * 1024;
    let mut indexes_left = 128;
    let mut media = Vec::<(u64, u64)>::new();
    while let Some(level) = pending.last_mut() {
        match level.next() {
            None => {
                pending.pop();
            }
            Some(SidxEntry::Media(start, len)) => {
                if media.len() == 65_535
                    || media.last().is_some_and(|&(at, size)| start < at + size)
                {
                    return None;
                }
                media.push((start, len));
            }
            Some(SidxEntry::Index(start, len)) => {
                indexes_left = usize::checked_sub(indexes_left, 1)?;
                if len < 32 {
                    return None;
                }
                let read_window =
                    |start, len, read: &mut dyn FnMut(u64, u64) -> Option<Vec<u8>>| {
                        cached(data, origin, start, len)
                            .map(|window| window.to_vec())
                            .or_else(|| read(start, len))
                    };
                let header = read_window(start, 16, &mut read)?;
                if header.len() != 16 || &header[4..8] != b"sidx" {
                    return None;
                }
                let size = match r32(&header, 0) {
                    1 => r64(&header, 8),
                    size => u64::from(size),
                };
                if !(32..=len).contains(&size) {
                    return None;
                }
                budget = u64::checked_sub(budget, size)?;
                let child = read_window(start, size, &mut read)?;
                pending.push(sidx_entries(&child, start, separate)?.into_iter());
            }
        }
    }
    (!media.is_empty()).then_some(media)
}

/// Read samples from either ordinary MP4 tables or fragment runs.
pub(crate) fn parse(path: &std::path::Path, src: usize) -> Result<Vec<Track>, MuxErr> {
    if let Some(tracks) = progressive::tracks(path, src)? {
        return Ok(tracks);
    }
    parse_fragments(path, src)
}

fn parse_fragments(path: &std::path::Path, src: usize) -> R<Vec<Track>> {
    // Only the metadata boxes (moov/moof) are read; media payloads stay
    // on disk and the samples reference them by offset, so a multi-GB
    // lane never lands in memory.
    let mut file = File::open(path).map_err(|e| MuxErr(format!("read {}: {}", path.display(), e)))?;
    let end = file
        .metadata()
        .map_err(|e| MuxErr(format!("read {}: {}", path.display(), e)))?
        .len();
    let mut tracks: Vec<Track> = Vec::new();
    let mut pos = 0;
    while pos < end {
        let Ok((kind, body)) = progressive::file_box(&mut file, pos, end) else {
            break;
        };
        if matches!(&kind, b"moov" | b"moof") {
            let Ok(len) = usize::try_from(body.end - body.start) else {
                return err("MP4 metadata box too large");
            };
            let mut bytes = Vec::new();
            if bytes.try_reserve_exact(len).is_err() {
                return err("MP4 metadata box too large");
            }
            bytes.resize(len, 0);
            if file.read_exact(&mut bytes).is_err() {
                break;
            }
            match &kind {
                b"moov" => parse_moov(&bytes, &mut tracks),
                b"moof" => parse_moof(&bytes, pos, body.end, end, &mut tracks),
                _ => {}
            }
        }
        pos = body.end;
    }
    if tracks.is_empty() || tracks.iter().all(|t| t.samples.is_empty()) {
        return err("not a fragmented MP4 (no moof sample data)");
    }
    // A lane that spans several live periods repeats its init section
    // (`moov`); its samples all land on the first track of each id, so
    // the repeats carry nothing.
    tracks.retain(|t| !t.samples.is_empty());
    for t in tracks.iter_mut() {
        t.src = src;
        for smp in t.samples.iter_mut() {
            smp.file = src;
        }
    }
    Ok(tracks)
}

pub(crate) fn clear_initialization(init: &[u8]) -> bool {
    let mut tracks = Vec::new();
    let mut protection = false;
    walk(init, 0, init.len(), &mut |kind, _, start, end| match kind {
        b"pssh" => protection = true,
        b"moov" => {
            let moov = &init[start..end];
            walk(moov, 0, moov.len(), &mut |kind, _, _, _| {
                protection |= kind == b"pssh"
            });
            parse_moov(moov, &mut tracks);
        }
        _ => {}
    });
    !protection
        && !tracks.is_empty()
        && tracks.iter().all(|track| {
            let mut entries = 0;
            let mut encrypted = false;
            walk(&track.stsd, 16, track.stsd.len(), &mut |kind, _, _, _| {
                entries += 1;
                encrypted |= matches!(kind, b"enca" | b"encv" | b"enct" | b"encs");
            });
            entries > 0 && !encrypted
        })
}

fn parse_moov(moov: &[u8], tracks: &mut Vec<Track>) {
    walk(moov, 0, moov.len(), &mut |t, _bs, p, s| {
        if t != b"trak" {
            return;
        }
        let trak = &moov[p..s];
        let mut tk = Track {
            track_id: 0,
            timescale: 0,
            duration: 0,
            wh: None,
            hdlr: Vec::new(),
            stsd: Vec::new(),
            samples: Vec::new(),
            src: 0,
            delay: 0,
            edits: Vec::new(),
            fragment_decodes: Vec::new(),
        };
        walk(trak, 0, trak.len(), &mut |t2, _b2, p2, s2| {
            match t2 {
                b"tkhd" => {
                    if s2 - p2 >= 8 {
                        tk.wh = Some((r32(trak, s2 - 8), r32(trak, s2 - 4)));
                    }
                    // Full box: ver at p2, flags p2+1..p2+4. An empty
                    // payload (header-only box) carries no version byte.
                    // tkhd's duration is in the movie timescale, not the
                    // track's — only mdhd's below is used.
                    if p2 < s2 {
                        let v1 = trak[p2] == 1;
                        if v1 && p2 + 32 <= s2 {
                            tk.track_id = r32(trak, p2 + 20);
                        } else if p2 + 24 <= s2 {
                            tk.track_id = r32(trak, p2 + 12);
                        }
                    }
                }
                b"mdia" => {
                    let mdia = &trak[p2..s2];
                    walk(mdia, 0, mdia.len(), &mut |t3, _b3, p3, s3| match t3 {
                        b"mdhd" => {
                            // A header-only mdhd has no version byte; the
                            // size arms below reject short payloads.
                            if p3 < s3 {
                                let v1 = mdia[p3] == 1;
                                if v1 && p3 + 32 <= s3 {
                                    tk.timescale = r32(mdia, p3 + 20);
                                    tk.duration = known_duration(r64(mdia, p3 + 24), true);
                                } else if p3 + 24 <= s3 {
                                    tk.timescale = r32(mdia, p3 + 12);
                                    tk.duration =
                                        known_duration(r32(mdia, p3 + 16) as u64, false);
                                }
                            }
                        }
                        b"hdlr" => tk.hdlr = mdia[_b3..s3].to_vec(),
                        b"minf" => {
                            let minf = &mdia[p3..s3];
                            walk(minf, 0, minf.len(), &mut |t4, _b4, p4, s4| {
                                if t4 != b"stbl" {
                                    return;
                                }
                                let stbl = &minf[p4..s4];
                                walk(stbl, 0, stbl.len(), &mut |t5, b5, _p5, s5| {
                                    if t5 == b"stsd" {
                                        tk.stsd = stbl[b5..s5].to_vec();
                                    }
                                });
                            });
                        }
                        _ => {}
                    });
                }
                _ => {}
            }
        });
        if !tk.stsd.is_empty() {
            tracks.push(tk);
        }
    });
}

#[derive(Default)]
struct FragmentTrack {
    id: u32,
    description: u32,
    decode_time: Option<u64>,
    packets: Vec<(Sample, u32)>,
    fingerprintable: bool,
}

fn take_field<const N: usize>(data: &mut &[u8]) -> Option<[u8; N]> {
    let (field, rest) = data.split_first_chunk::<N>()?;
    *data = rest;
    Some(*field)
}

fn take_u32(data: &mut &[u8]) -> Option<u32> {
    take_field(data).map(u32::from_be_bytes)
}

fn take_or(data: &mut &[u8], present: bool, default: u32) -> Option<u32> {
    if present {
        take_u32(data)
    } else {
        Some(default)
    }
}

fn fragment_track(
    traf: &[u8],
    moof_start: u64,
    moof_end: u64,
    input_end: u64,
) -> Option<FragmentTrack> {
    let mut track = FragmentTrack {
        fingerprintable: true,
        ..Default::default()
    };
    let mut default_duration = 0;
    let mut default_size = 0;
    let mut default_flags = 0;
    let mut base = moof_start;
    let mut runs = Vec::new();
    let mut pos = 0;
    while pos < traf.len() {
        let (kind, _, start, end) = next_box(traf, pos, traf.len())?;
        let mut body = &traf[start..end];
        match &kind {
            b"tfhd" => {
                let flags = take_u32(&mut body)?;
                track.fingerprintable &= track.id == 0 && flags & !0x02_003A == 0;
                track.id = take_u32(&mut body)?;
                if flags & 1 != 0 {
                    base = u64::from_be_bytes(take_field(&mut body)?);
                }
                track.description = take_or(&mut body, flags & 2 != 0, 0)?;
                default_duration = take_or(&mut body, flags & 8 != 0, 0)?;
                default_size = take_or(&mut body, flags & 16 != 0, 0)?;
                default_flags = take_or(&mut body, flags & 32 != 0, 0)?;
            }
            b"tfdt" => {
                track.fingerprintable &= track.decode_time.is_none();
                track.decode_time = decode_time(body);
            }
            b"trun" => runs.push(body),
            b"free" | b"skip" => {}
            _ => track.fingerprintable = false,
        }
        pos = end;
    }

    let mut offset = moof_end.checked_add(8)?;
    for mut run in runs {
        let version_flags = take_u32(&mut run)?;
        let version = version_flags >> 24;
        let flags = version_flags & 0x00FF_FFFF;
        track.fingerprintable &= version <= 1 && flags & !0x0F05 == 0;
        let count = take_u32(&mut run)? as usize;
        if flags & 1 != 0 {
            let relative = take_u32(&mut run)? as i32;
            offset = base.checked_add_signed(i64::from(relative))?;
        }
        let first_flags = take_or(&mut run, flags & 4 != 0, default_flags)?;
        let field_bytes = ((flags & 0x0F00).count_ones() * 4) as usize;
        if count.checked_mul(field_bytes)? > run.len() {
            return None;
        }
        if flags & 0x200 == 0 && default_size == 0 {
            track.fingerprintable = false;
            continue;
        }
        for i in 0..count {
            let duration = take_or(&mut run, flags & 0x100 != 0, default_duration)?;
            let size = take_or(&mut run, flags & 0x200 != 0, default_size)?;
            let default = if i == 0 { first_flags } else { default_flags };
            let sample_flags = take_or(&mut run, flags & 0x400 != 0, default)?;
            let composition = take_or(&mut run, flags & 0x800 != 0, 0)?;
            let cts = if version == 1 {
                i64::from(composition as i32)
            } else {
                i64::from(composition)
            };
            let end = offset
                .checked_add(u64::from(size))
                .filter(|&end| end <= input_end)?;
            if size > 0 {
                track.packets.push((
                    Sample {
                        src: offset,
                        file: 0,
                        size,
                        dur: duration,
                        cts,
                        key: sample_flags & 0x0001_0000 == 0,
                    },
                    sample_flags,
                ));
            } else {
                track.fingerprintable = false;
            }
            offset = end;
        }
    }
    Some(track)
}

fn parse_moof(moof: &[u8], start: u64, end: u64, input_end: u64, tracks: &mut [Track]) {
    walk(moof, 0, moof.len(), &mut |kind, _, p, s| {
        if kind != b"traf" {
            return;
        }
        let Some(fragment) = fragment_track(&moof[p..s], start, end, input_end) else {
            return;
        };
        let track_id = fragment.id;
        // Match the tfhd track_id to a parsed trak; fall back to the
        // only track when ids are absent or unexpected.
        let ti = tracks
            .iter()
            .position(|t| t.track_id == track_id)
            .or_else(|| tracks.iter().position(|t| t.track_id == 0 || track_id == 0))
            .or(if tracks.len() == 1 { Some(0) } else { None });
        let Some(ti) = ti else { return };
        let tr = &mut tracks[ti];
        if let Some(time) = fragment.decode_time {
            tr.fragment_decodes.push((tr.samples.len(), time));
        }
        tr.samples
            .extend(fragment.packets.into_iter().map(|(sample, _)| sample));
    });
}

/// Resolve one segmented audio track to packet bytes and sample metadata.
/// Unknown metadata or non-local data references retain raw-byte matching.
pub(crate) fn fragment_audio_packets(
    input: &mut (impl Read + Seek),
    segment: std::ops::Range<u64>,
) -> Option<Vec<AudioPacket>> {
    use sha2::Digest;

    let mut packets = Vec::new();
    let mut media = Vec::new();
    let mut moof = Vec::new();
    let mut pos = segment.start;
    while pos < segment.end {
        let (kind, body) = progressive::file_box(input, pos, segment.end).ok()?;
        match &kind {
            b"moof" => {
                let len = usize::try_from(body.end - body.start).ok()?;
                moof.clear();
                moof.try_reserve_exact(len).ok()?;
                moof.resize(len, 0);
                input.read_exact(&mut moof).ok()?;
                let mut traf = None;
                let mut box_pos = 0;
                while box_pos < moof.len() {
                    let (kind, _, begin, end) = next_box(&moof, box_pos, moof.len())?;
                    match &kind {
                        b"traf" if traf.is_none() => traf = Some(&moof[begin..end]),
                        b"mfhd" | b"free" | b"skip" => {}
                        _ => return None,
                    }
                    box_pos = end;
                }
                let track = fragment_track(traf?, pos, body.end, segment.end)?;
                if !track.fingerprintable || track.id == 0 || track.packets.is_empty() {
                    return None;
                }
                let mut time = track.decode_time?;
                for (sample, flags) in track.packets {
                    if sample.dur == 0 {
                        return None;
                    }
                    let mut metadata = sha2::Sha256::new();
                    metadata.update(track.id.to_be_bytes());
                    metadata.update(track.description.to_be_bytes());
                    metadata.update(time.to_be_bytes());
                    metadata.update(sample.dur.to_be_bytes());
                    metadata.update(sample.cts.to_be_bytes());
                    metadata.update(flags.to_be_bytes());
                    metadata.update(sample.size.to_be_bytes());
                    packets.push(AudioPacket {
                        bytes: sample.src..sample.src + u64::from(sample.size),
                        timestamp: i128::from(time),
                        metadata: metadata.finalize().into(),
                    });
                    time = time.checked_add(u64::from(sample.dur))?;
                }
            }
            b"mdat" => media.push(body.clone()),
            b"styp" | b"sidx" | b"ssix" | b"emsg" | b"prft" | b"free" | b"skip" => {}
            _ => return None,
        }
        pos = body.end;
    }
    (!packets.is_empty()
        && packets.iter().all(|packet| {
            let index = media.partition_point(|span| span.end <= packet.bytes.start);
            media.get(index).is_some_and(|span| {
                packet.bytes.start >= span.start && packet.bytes.end <= span.end
            })
        }))
    .then_some(packets)
}

// ------------------------------------------------------------ writer
struct OutTrack<'a> {
    tk: &'a Track,
    /// Absolute file offset of each sample in the OUTPUT file.
    outs: Vec<u64>,
    /// Per-sample decode timestamp, zero-based, in track timescale.
    dts: Vec<u64>,
}

fn boxh(t: &[u8; 4], payload: usize) -> Vec<u8> {
    let mut v = Vec::with_capacity(8 + payload);
    v.extend_from_slice(&((payload + 8) as u32).to_be_bytes());
    v.extend_from_slice(t);
    v
}
pub(crate) fn full_box(t: &[u8; 4], ver: u8, flags: u32, payload: &[u8]) -> Vec<u8> {
    let mut v = boxh(t, payload.len() + 4);
    v.push(ver);
    v.extend_from_slice(&(flags & 0x00FF_FFFF).to_be_bytes()[1..]);
    v.extend_from_slice(payload);
    v
}
pub(crate) fn boxed(t: &[u8; 4], inner: Vec<u8>) -> Vec<u8> {
    let mut v = boxh(t, inner.len());
    v.extend_from_slice(&inner);
    v
}

const MATRIX: [u8; 36] = [
    0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x00, 0x01, 0x00, 0x00, 0, 0, 0, 0,
    0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0x00, 0x00, 0x00,
];

fn mvhd(timescale: u32, dur: u64) -> Vec<u8> {
    let mut p = Vec::with_capacity(96);
    let wide = dur >= u32::MAX as u64;
    p.resize(if wide { 16 } else { 8 }, 0); // creation and modification times
    w32(&mut p, timescale);
    if wide {
        w64(&mut p, dur);
    } else {
        w32(&mut p, dur as u32);
    }
    w32(&mut p, 0x0001_0000);
    w16(&mut p, 0x0100);
    w16(&mut p, 0);
    p.extend_from_slice(&[0; 8]);
    p.extend_from_slice(&MATRIX);
    p.extend_from_slice(&[0; 24]);
    w32(&mut p, 3);
    full_box(b"mvhd", u8::from(wide), 0, &p)
}

fn tkhd(id: u32, duration: u64, wh: Option<(u32, u32)>, is_video: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(80);
    let wide = duration >= u64::from(u32::MAX);
    p.resize(if wide { 16 } else { 8 }, 0);
    w32(&mut p, id);
    w32(&mut p, 0);
    if wide {
        w64(&mut p, duration);
    } else {
        w32(&mut p, duration as u32);
    }
    p.extend_from_slice(&[0; 8]);
    w16(&mut p, 0);
    w16(&mut p, 0);
    w16(&mut p, if is_video { 0 } else { 0x0100 });
    w16(&mut p, 0);
    p.extend_from_slice(&MATRIX);
    w32(&mut p, wh.map(|w| w.0).unwrap_or(0));
    w32(&mut p, wh.map(|w| w.1).unwrap_or(0));
    full_box(b"tkhd", u8::from(wide), 0x03, &p)
}

fn mdhd(timescale: u32, dur: u64) -> Vec<u8> {
    let mut p = Vec::with_capacity(20);
    let wide = dur >= u64::from(u32::MAX);
    p.resize(if wide { 16 } else { 8 }, 0);
    w32(&mut p, timescale);
    if wide {
        w64(&mut p, dur);
    } else {
        w32(&mut p, dur as u32);
    }
    w16(&mut p, 0x55c4); // und
    w16(&mut p, 0);
    full_box(b"mdhd", u8::from(wide), 0, &p)
}

fn stbl(t: &OutTrack) -> Vec<u8> {
    let n = t.tk.samples.len() as u32;
    let mut st = t.tk.stsd.clone();
    // stts — one run per sample (durations vary).
    st.extend_from_slice(&full_box(b"stts", 0, 0, &{
        let mut e = Vec::with_capacity(4 + 8 * t.tk.samples.len());
        w32(&mut e, n);
        for s in &t.tk.samples {
            w32(&mut e, 1);
            w32(&mut e, s.dur.max(1));
        }
        e
    }));
    // ctts — only when composition offsets exist.
    if t.tk.samples.iter().any(|s| s.cts != 0) {
        let signed = t.tk.samples.iter().any(|s| s.cts < 0);
        st.extend_from_slice(&full_box(b"ctts", u8::from(signed), 0, &{
            let mut e = Vec::with_capacity(4 + 8 * t.tk.samples.len());
            w32(&mut e, n);
            for s in &t.tk.samples {
                w32(&mut e, 1);
                w32(&mut e, s.cts as u32);
            }
            e
        }));
    }
    // stss — omitted when every sample is a sync frame.
    if !t.tk.samples.iter().all(|s| s.key) {
        let mut e = Vec::with_capacity(8);
        let keys: Vec<u32> =
            t.tk.samples
                .iter()
                .enumerate()
                .filter(|(_, s)| s.key)
                .map(|(i, _)| i as u32 + 1)
                .collect();
        w32(&mut e, keys.len() as u32);
        for k in keys {
            w32(&mut e, k);
        }
        st.extend_from_slice(&full_box(b"stss", 0, 0, &e));
    }
    // stsc — every sample is its own chunk (interleaved layout).
    st.extend_from_slice(&full_box(b"stsc", 0, 0, &{
        let mut e = Vec::new();
        w32(&mut e, 1); // one entry
        w32(&mut e, 1); // from chunk 1
        w32(&mut e, 1); // 1 sample per chunk
        w32(&mut e, 1); // sample description 1
        e
    }));
    st.extend_from_slice(&full_box(b"stsz", 0, 0, &{
        let mut e = Vec::with_capacity(8 + 4 * t.tk.samples.len());
        w32(&mut e, 0);
        w32(&mut e, n);
        for s in &t.tk.samples {
            w32(&mut e, s.size);
        }
        e
    }));
    st.extend_from_slice(&full_box(b"co64", 0, 0, &{
        let mut e = Vec::with_capacity(4 + 8 * t.outs.len());
        w32(&mut e, t.outs.len() as u32);
        for o in &t.outs {
            w64(&mut e, *o);
        }
        e
    }));
    boxed(b"stbl", st)
}

fn minf(t: &OutTrack, is_video: bool) -> Vec<u8> {
    let mut inner = if is_video {
        let mut p = Vec::with_capacity(8);
        w16(&mut p, 0);
        w16(&mut p, 0);
        w16(&mut p, 0);
        w16(&mut p, 0);
        full_box(b"vmhd", 0, 1, &p)
    } else {
        full_box(b"smhd", 0, 0, &[0, 0, 0, 0])
    };
    let url = full_box(b"url ", 0, 1, &[]);
    let dref = full_box(b"dref", 0, 0, &{
        let mut e = Vec::new();
        w32(&mut e, 1);
        e.extend_from_slice(&url);
        e
    });
    inner.extend_from_slice(&boxed(b"dinf", dref));
    inner.extend_from_slice(&stbl(t));
    boxed(b"minf", inner)
}

/// A header duration, or 0 when it is the "unknown" marker (all ones,
/// what live-profile DASH/CMAF init segments carry).
fn known_duration(v: u64, wide: bool) -> u64 {
    let unknown = if wide { u64::MAX } else { u32::MAX as u64 };
    if v == unknown {
        0
    } else {
        v
    }
}

/// `v` from timescale `from` to `to` without overflowing.
fn rescale(v: u64, to: u64, from: u64) -> u64 {
    (v as u128 * to as u128 / from.max(1) as u128).min(u64::MAX as u128) as u64
}

fn movie_timescale(tracks: &[Track]) -> u32 {
    fn gcd(mut a: u32, mut b: u32) -> u32 {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    }
    // An edit must end on the intended media tick. Millisecond rounding
    // can include the first sample of the next edit in both edits.
    tracks
        .iter()
        .filter(|track| !track.edits.is_empty() && track.timescale != 0)
        .try_fold(1000u32, |scale, track| {
            (scale / gcd(scale, track.timescale))
                .checked_mul(track.timescale)
                .filter(|scale| *scale <= i32::MAX as u32)
        })
        .unwrap_or(1000)
}

fn presentation_duration(t: &OutTrack, movie_ts: u32) -> u64 {
    let ticks = if t.tk.edits.is_empty() {
        t.dts
            .last()
            .zip(t.tk.samples.last())
            .map_or(t.tk.duration, |(d, s)| d + u64::from(s.dur))
    } else {
        t.tk.edits.iter().map(|(duration, _)| duration).sum()
    };
    rescale(ticks, movie_ts.into(), t.tk.timescale.into())
}

fn trak(id: u32, t: &OutTrack, movie_ts: u32, is_video: bool) -> Vec<u8> {
    let dur_samples = t
        .dts
        .last()
        .map(|d| d + t.tk.samples.last().map(|s| s.dur as u64).unwrap_or(0))
        .unwrap_or(0)
        // decode times start at the delay; the media itself doesn't
        .saturating_sub(t.tk.delay);
    // The samples actually written define the length — an init
    // segment's header duration can describe far more than was fetched
    // (live recordings, a source's full length).
    let dur_track = if t.tk.samples.is_empty() {
        t.tk.duration
    } else {
        dur_samples
    };
    let duration_ticks = rescale(dur_track, movie_ts.into(), t.tk.timescale.into());
    let delay_ticks = rescale(t.tk.delay, movie_ts.into(), t.tk.timescale.into());
    let mut inner = tkhd(id, presentation_duration(t, movie_ts), t.tk.wh, is_video);
    if !t.tk.edits.is_empty() {
        let mut entries = Vec::new();
        w32(&mut entries, t.tk.edits.len() as u32);
        let mut elapsed = 0u64;
        for &(duration, media_time) in &t.tk.edits {
            let end = elapsed + duration;
            let scale = |n| rescale(n, movie_ts.into(), t.tk.timescale.into());
            w64(&mut entries, scale(end) - scale(elapsed));
            w64(&mut entries, media_time as u64);
            w32(&mut entries, 0x0001_0000);
            elapsed = end;
        }
        inner.extend(boxed(b"edts", full_box(b"elst", 1, 0, &entries)));
    } else if delay_ticks > 0 {
        // An empty edit for the delay, then the media from its start.
        let mut e = Vec::with_capacity(28);
        let wide = delay_ticks.max(duration_ticks) > u64::from(u32::MAX);
        w32(&mut e, 2);
        for (duration, media_time) in [(delay_ticks, u64::MAX), (duration_ticks, 0)] {
            if wide {
                w64(&mut e, duration);
                w64(&mut e, media_time);
            } else {
                w32(&mut e, duration as u32);
                w32(&mut e, media_time as u32);
            }
            w32(&mut e, 0x0001_0000);
        }
        inner.extend_from_slice(&boxed(b"edts", full_box(b"elst", u8::from(wide), 0, &e)));
    }
    let mut mdia_in = mdhd(t.tk.timescale, dur_track);
    mdia_in.extend_from_slice(&t.tk.hdlr);
    mdia_in.extend_from_slice(&minf(t, is_video));
    inner.extend_from_slice(&boxed(b"mdia", mdia_in));
    boxed(b"trak", inner)
}

/// Merge MP4 inputs into one self-contained progressive movie.
pub fn merge(inputs: &[&std::path::Path], out: &std::path::Path) -> R<u64> {
    if let Some(size) = progressive::merge(inputs, out)? {
        return Ok(size);
    }
    merge_fragments(inputs, out)
}

pub(crate) fn merge_with_audio_edits(
    inputs: &[&std::path::Path],
    out: &std::path::Path,
    edits: Option<&AudioEdits>,
) -> R<u64> {
    let Some(edits) = edits else {
        return merge(inputs, out);
    };
    let mut tracks = Vec::new();
    for (index, path) in inputs.iter().enumerate() {
        let mut parsed = parse(path, index)?;
        if index == 1 {
            for track in &mut parsed {
                edits.apply(track);
            }
        }
        tracks.extend(parsed.into_iter().filter(|track| !track.samples.is_empty()));
    }
    write(&tracks, inputs, out)
}

fn merge_fragments(inputs: &[&std::path::Path], out: &std::path::Path) -> R<u64> {
    let mut tracks: Vec<Track> = Vec::new();
    for (i, p) in inputs.iter().enumerate() {
        tracks.extend(parse_fragments(p, i)?);
    }
    write(&tracks, inputs, out)
}

/// Join DASH periods: each group holds one period's tracks (one per
/// lane file); tracks of the same kind continue sample by sample. The
/// periods must use the same stream setup (`stsd`) — a period that
/// switches codec or resolution can't share one MP4 track.
pub(crate) fn concat_periods(groups: Vec<Vec<Track>>) -> R<Vec<Track>> {
    let kind = |t: &Track| -> [u8; 4] {
        t.hdlr
            .windows(4)
            .find(|w| *w == b"vide" || *w == b"soun")
            .map(|w| [w[0], w[1], w[2], w[3]])
            .unwrap_or(*b"othr")
    };
    let mut out: Vec<Track> = vec![];
    for g in groups {
        for mut t in g {
            t.duration = t.samples.iter().map(|s| u64::from(s.dur)).sum();
            match out.iter_mut().find(|o| kind(o) == kind(&t)) {
                Some(o) => {
                    if o.timescale != t.timescale
                        || !progressive::same_sample_description(&o.stsd, &t.stsd)
                    {
                        return err("the stream's periods use different formats");
                    }
                    let elapsed = o.duration;
                    if !o.edits.is_empty() || !t.edits.is_empty() {
                        if o.edits.is_empty() {
                            o.edits.push((elapsed, 0));
                        }
                        if t.edits.is_empty() {
                            t.edits.push((t.duration, 0));
                        }
                        for (length, start) in t.edits {
                            let start = if start < 0 {
                                start
                            } else {
                                start
                                    .checked_add(
                                        i64::try_from(elapsed)
                                            .map_err(|_| MuxErr("period too long".into()))?,
                                    )
                                    .ok_or_else(|| MuxErr("period too long".into()))?
                            };
                            o.edits.push((length, start));
                        }
                    }
                    o.duration = elapsed
                        .checked_add(t.duration)
                        .ok_or_else(|| MuxErr("period too long".into()))?;
                    o.samples.extend(t.samples);
                }
                None => out.push(t),
            }
        }
    }
    Ok(out)
}

/// Write `tracks` as one progressive .mp4: each sample's payload is read
/// from `files[sample.file]` at `sample.src`.
pub(crate) fn write(tracks: &[Track], files: &[&std::path::Path], out: &std::path::Path) -> R<u64> {
    if tracks.is_empty() || tracks.iter().all(|t| t.samples.is_empty()) {
        return err("no tracks to mux");
    }
    let inputs = files;
    let movie_ts = movie_timescale(tracks);

    let mut outs: Vec<OutTrack> = tracks
        .iter()
        .map(|tk| {
            if tk.timescale == 0
                || tk
                    .edits
                    .iter()
                    .try_fold(0u64, |sum, e| sum.checked_add(e.0))
                    .is_none()
            {
                return err("invalid track timeline");
            }
            if tk.samples.iter().any(|s| s.cts < 0)
                && tk.samples.iter().any(|s| i32::try_from(s.cts).is_err())
            {
                return err("composition offsets exceed signed MP4 table range");
            }
            let mut acc = tk.delay;
            let mut dts = Vec::with_capacity(tk.samples.len());
            for s in &tk.samples {
                dts.push(acc);
                acc = acc
                    .checked_add(u64::from(s.dur))
                    .ok_or_else(|| MuxErr("track too long".into()))?;
            }
            Ok(OutTrack {
                tk,
                outs: vec![0; tk.samples.len()],
                dts,
            })
        })
        .collect::<R<_>>()?;

    // Interleave order across all tracks by decode time.
    let mut order: Vec<(usize, usize)> = Vec::new();
    for (ti, o) in outs.iter().enumerate() {
        for si in 0..o.tk.samples.len() {
            order.push((ti, si));
        }
    }
    order.sort_by_key(|&(ti, si)| {
        let o = &outs[ti];
        (
            rescale(o.dts[si], movie_ts.into(), o.tk.timescale.into()),
            ti,
        )
    });

    // Serialize once to learn sizes (co64 is fixed-width, so moov
    // length doesn't change when real offsets go in).
    let build_moov = |outs: &[OutTrack]| -> Vec<u8> {
        let mut inner = mvhd(
            movie_ts,
            outs.iter()
                .map(|o| presentation_duration(o, movie_ts))
                .max()
                .unwrap_or(0),
        );
        for (i, o) in outs.iter().enumerate() {
            let is_video = o.tk.hdlr.windows(4).any(|w| w == b"vide");
            inner.extend_from_slice(&trak(i as u32 + 1, o, movie_ts, is_video));
        }
        boxed(b"moov", inner)
    };

    let ftyp = {
        let mut p = Vec::with_capacity(24);
        p.extend_from_slice(b"isom");
        w32(&mut p, 0x200);
        p.extend_from_slice(b"isomiso5mp41");
        if tracks.iter().any(|track| {
            let mut eac3 = false;
            walk(&track.stsd, 16, track.stsd.len(), &mut |kind, _, _, _| {
                eac3 |= kind == b"ec-3";
            });
            eac3
        }) {
            p.extend_from_slice(b"dby1");
        }
        boxed(b"ftyp", p)
    };

    // mdat payload start = ftyp + moov + mdat header(8 or 16).
    let moov_probe = build_moov(&outs);
    let big = order
        .iter()
        .map(|&(ti, si)| outs[ti].tk.samples[si].size as u64)
        .sum::<u64>()
        + 8
        > u32::MAX as u64;
    let mdat_payload = (ftyp.len() + moov_probe.len() + if big { 16 } else { 8 }) as u64;
    {
        let mut off = mdat_payload;
        for &(ti, si) in &order {
            outs[ti].outs[si] = off;
            off += outs[ti].tk.samples[si].size as u64;
        }
    }
    let moov = build_moov(&outs);

    let mut f =
        File::create(out).map_err(|e| MuxErr(format!("create {}: {}", out.display(), e)))?;
    let w = |f: &mut File, b: &[u8]| f.write_all(b).map_err(|e| MuxErr(e.to_string()));
    w(&mut f, &ftyp)?;
    w(&mut f, &moov)?;
    if big {
        let mut h = Vec::with_capacity(16);
        w32(&mut h, 1);
        h.extend_from_slice(b"mdat");
        w64(
            &mut h,
            order
                .iter()
                .map(|&(t, s)| outs[t].tk.samples[s].size as u64)
                .sum::<u64>()
                + 16,
        );
        w(&mut f, &h)?;
    } else {
        let mut h = Vec::with_capacity(8);
        w32(
            &mut h,
            (order
                .iter()
                .map(|&(t, s)| outs[t].tk.samples[s].size as u64)
                .sum::<u64>()
                + 8) as u32,
        );
        h.extend_from_slice(b"mdat");
        w(&mut f, &h)?;
    }

    // Stream payloads in interleave order — only a 1 MiB buffer is
    // ever held, regardless of file size.
    let mut readers: Vec<File> = inputs
        .iter()
        .map(|p| File::open(p).map_err(|e| MuxErr(format!("open {}: {}", p.display(), e))))
        .collect::<Result<_, _>>()?;
    let mut buf = vec![0u8; 1 << 20];
    for &(ti, si) in &order {
        let o = &outs[ti];
        let s = &o.tk.samples[si];
        let rd = readers
            .get_mut(s.file)
            .ok_or_else(|| MuxErr("sample source missing".into()))?;
        rd.seek(SeekFrom::Start(s.src))
            .map_err(|e| MuxErr(e.to_string()))?;
        let mut left = s.size as usize;
        let cap = buf.len();
        while left > 0 {
            let n = rd
                .read(&mut buf[..left.min(cap)])
                .map_err(|e| MuxErr(e.to_string()))?;
            if n == 0 {
                return err("short read on source sample");
            }
            w(&mut f, &buf[..n])?;
            left -= n;
        }
    }
    f.sync_data().map_err(|e| MuxErr(e.to_string()))?;
    Ok(f.metadata().map(|m| m.len()).unwrap_or(0))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_movie_and_media_ticks_use_wide_track_headers() {
        let duration = u64::from(u32::MAX) + 1_152;
        let track = tkhd(3, duration, None, false);
        let media = mdhd(44_100, duration);
        assert_eq!(track[8], 1);
        assert_eq!(r32(&track[8..], 20), 3);
        assert_eq!(r64(&track[8..], 28), duration);
        assert_eq!(media[8], 1);
        assert_eq!(r32(&media[8..], 20), 44_100);
        assert_eq!(r64(&media[8..], 24), duration);
    }

    #[test]
    fn sidx_uses_wide_offsets_and_rejects_incomplete_indexes() {
        let mut index = vec![0, 0, 0, 1, 0, 0, 0, 1];
        w64(&mut index, 0);
        w64(&mut index, 1 << 33);
        w16(&mut index, 0);
        w16(&mut index, 1);
        w32(&mut index, 25);
        w32(&mut index, 1);
        w32(&mut index, 0);
        let boxed = full_box(b"sidx", 1, 0, &index);
        let missing = |_, _| None;
        assert_eq!(
            sidx_ranges(&boxed, 0, true, missing),
            Some(vec![(1 << 33, 25)])
        );
        assert_eq!(sidx_ranges(&boxed, u64::MAX - 16, false, missing), None);
        assert_eq!(
            sidx_ranges(&boxed[..boxed.len() - 1], 0, true, missing),
            None
        );
        index[28] |= 0x80;
        assert_eq!(
            sidx_ranges(&full_box(b"sidx", 1, 0, &index), 0, true, missing),
            None
        );
    }

    /// Live-profile init segments say "duration unknown" with all ones;
    /// treating that as a real length overflowed the mux (seen on
    /// Envivio's public DASH test stream).
    #[test]
    fn unknown_durations_and_safe_rescale() {
        assert_eq!(known_duration(u32::MAX as u64, false), 0);
        assert_eq!(known_duration(u64::MAX, true), 0);
        assert_eq!(known_duration(90_000, false), 90_000);
        assert_eq!(rescale(u64::MAX / 2, 90_000, 1), u64::MAX);
        assert_eq!(rescale(180_000, 1000, 90_000), 2000);
        assert_eq!(rescale(5, 1000, 0), 5000);
    }

    /// A header-only mdhd/tkhd (size 8, no payload) must not panic the
    /// fragment reader: the version byte sits past the end of the box.
    #[test]
    fn empty_full_boxes_do_not_panic_the_fragment_reader() {
        let mut file_bytes = boxed(b"ftyp", b"iso5\0\0\0\x01iso5mp41".to_vec());
        let mdia = boxed(b"mdia", boxed(b"mdhd", Vec::new()));
        let mut trak_inner = Vec::new();
        w32(&mut trak_inner, 8);
        trak_inner.extend_from_slice(b"tkhd");
        trak_inner.extend_from_slice(&mdia);
        file_bytes.extend_from_slice(&boxed(b"moov", boxed(b"trak", trak_inner)));
        file_bytes.extend_from_slice(&boxed(b"free", vec![0; 4]));
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("empty.mp4");
        std::fs::write(&input, &file_bytes).unwrap();
        // No panic; the lane carries no samples, so it is rejected.
        assert!(parse_fragments(&input, 0).is_err());
    }

    /// Round-trip real fragmented MP4s: set WDM_MUX_V / WDM_MUX_A to
    /// fMP4 fixture files; writes WDM_MUX_OUT (or a temp file).
    #[test]
    fn merge_real_fmp4() {
        let v = std::env::var("WDM_MUX_V").unwrap_or_default();
        let a = std::env::var("WDM_MUX_A").unwrap_or_default();
        if v.is_empty() || a.is_empty() {
            return;
        }
        let out = std::env::var("WDM_MUX_OUT").unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("wdm_mux_test.mp4")
                .display()
                .to_string()
        });
        let n = merge(
            &[std::path::Path::new(&v), std::path::Path::new(&a)],
            std::path::Path::new(&out),
        )
        .expect("merge");
        assert!(n > 0);
        assert!(has_media_data(std::path::Path::new(&out)).unwrap());
    }
}
