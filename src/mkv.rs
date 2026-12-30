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

//! Native Matroska muxer, the EBML counterpart of `isom.rs`, for the
//! WebM-class pairs (VP8/VP9/AV1 video + Opus/Vorbis/AAC audio). Reads
//! WebM inputs directly and (f)MP4 through `isom::parse`, then writes one
//! `.mkv` with no external tools; sample payloads stream from the scratch
//! files like `isom::merge`, so a 200 MB part is never held in memory
//! twice.
//!
//! Callers sniff the scratch files: a both-MP4 pair goes to
//! `isom::merge`; any pair with an EBML side comes here. Matroska accepts
//! every codec YouTube serves, so WebM video + m4a AAC audio makes one
//! playable .mkv.

use std::collections::{BTreeMap, HashMap};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::Path;

use crate::isom::{self, MuxErr};

type R<T> = Result<T, MuxErr>;
fn err<T>(m: impl Into<String>) -> R<T> {
    Err(MuxErr(m.into()))
}

// ------------------------------------------------- sample model

/// One access unit, addressed by byte range in its source file;
/// payloads are seek+streamed at write time, never held in memory.
struct MSample {
    src: usize,
    off: u64,
    size: u32,
    /// Presentation time in milliseconds.
    pts: i64,
    /// Nominal duration in ms (DefaultDuration hint only).
    dur: u32,
    // Matroska DiscardPadding in nanoseconds, negative at a block start.
    discard_ns: i64,
    key: bool,
}

struct MTrack {
    /// Matroska CodecID, e.g. "V_VP9" / "A_AAC".
    codec: String,
    codec_delay_ns: u64,
    priv_: Vec<u8>,
    is_video: bool,
    w: u32,
    h: u32,
    freq: f64,
    ch: u32,
    depth: u32,
    samples: Vec<MSample>,
}

// ------------------------------------------------- EBML reader

/// Element ID at `o`: 1–4 length-indicated bytes, marker bits kept.
fn ebml_id(b: &[u8], o: usize) -> Option<(u32, usize)> {
    let f = *b.get(o)?;
    let len = match f.leading_zeros() {
        0 => 1,
        1 => 2,
        2 => 3,
        3 => 4,
        _ => return None,
    };
    if o + len > b.len() {
        return None;
    }
    let mut v = f as u32;
    for i in 1..len {
        v = (v << 8) | b[o + i] as u32;
    }
    Some((v, len))
}

/// Element size at `o`: 1–8-byte vint with the marker bit stripped;
/// all-ones is "unknown size" → None (element runs to parent's end).
fn ebml_size(b: &[u8], o: usize) -> Option<(Option<u64>, usize)> {
    let f = *b.get(o)?;
    let lz = f.leading_zeros() as usize;
    if lz > 7 {
        return None;
    }
    let len = lz + 1;
    if o + len > b.len() {
        return None;
    }
    let mask = if lz < 7 { 0xFFu8 >> (lz + 1) } else { 0 };
    let mut v = (f & mask) as u64;
    for i in 1..len {
        v = (v << 8) | b[o + i] as u64;
    }
    Some((
        if v == (1u64 << (7 * len)) - 1 {
            None
        } else {
            Some(v)
        },
        len,
    ))
}

/// Element header at `o` inside `parent_end`: (id, data_off, end).
/// An unknown-size element ends at its parent's end.
fn el(b: &[u8], o: usize, parent_end: usize) -> Option<(u32, usize, usize)> {
    let (id, il) = ebml_id(b, o)?;
    let (sz, sl) = ebml_size(b, o + il)?;
    let d = o + il + sl;
    if d > parent_end {
        return None;
    }
    let e = match sz {
        Some(s) => {
            let e = d.checked_add(s as usize)?;
            if e > parent_end {
                return None;
            }
            e
        }
        None => parent_end,
    };
    Some((id, d, e))
}

/// Cluster boundaries from a WebM DASH initialization and Cues index.
/// Positions are relative to the start of the Segment's payload.
pub(crate) fn webm_cluster_ranges(
    init: &[u8],
    cues: &[u8],
    file_len: u64,
) -> Option<Vec<(u64, u64)>> {
    let mut offsets = webm_cluster_offsets(init, cues, Some(file_len))?;
    // Preserve the original offsets of metadata and seek entries for VOD.
    offsets.insert(0, 0);
    offsets.push(file_len);
    Some(cluster_spans(&offsets))
}

fn segment_payload(init: &[u8]) -> Option<usize> {
    let (ebml, _, header_end) = el(init, 0, init.len())?;
    if ebml != 0x1A45DFA3 {
        return None;
    }
    let (segment, id_len) = ebml_id(init, header_end)?;
    if segment != 0x18538067 {
        return None;
    }
    // Only the header is in the initialization response. The Segment
    // size can describe the whole file, so do not parse it as a full element.
    let size_at = header_end + id_len;
    let (_, size_len) = ebml_size(init, size_at)?;
    Some(size_at + size_len)
}

pub(crate) fn clear_initialization(init: &[u8]) -> bool {
    let Some(start) = segment_payload(init) else {
        return false;
    };
    let mut tracks = 0;
    let mut encoding = false;
    each(init, start, init.len(), false, &mut |id, start, end| {
        if id == 0x1654AE6B {
            each(init, start, end, false, &mut |id, start, end| {
                if id == 0xAE {
                    tracks += 1;
                    each(init, start, end, false, &mut |id, _, _| {
                        encoding |= id == 0x6D80
                    });
                }
            });
        }
    });
    tracks > 0 && !encoding
}

pub(crate) fn webm_cluster_offsets(
    init: &[u8],
    cues: &[u8],
    file_len: Option<u64>,
) -> Option<Vec<u64>> {
    let payload = segment_payload(init)?;
    let mut offsets = Vec::new();
    let mut invalid = false;
    each(cues, 0, cues.len(), false, &mut |id, start, end| {
        if id != 0x1C53BB6B {
            return;
        }
        each(cues, start, end, false, &mut |point, start, end| {
            if point != 0xBB {
                return;
            }
            each(cues, start, end, false, &mut |track, start, end| {
                if track != 0xB7 {
                    return;
                }
                each(cues, start, end, false, &mut |field, start, end| {
                    if field == 0xF1 {
                        let position = (1..=8)
                            .contains(&(end - start))
                            .then(|| uint(cues, start, end))
                            .and_then(|relative| (payload as u64).checked_add(relative))
                            .filter(|&absolute| {
                                absolute >= init.len() as u64
                                    && file_len.is_none_or(|end| absolute < end)
                            });
                        if let Some(position) = position {
                            offsets.push(position);
                        } else {
                            invalid = true;
                        }
                    }
                });
            });
        });
    });
    if invalid || offsets.is_empty() {
        return None;
    }
    offsets.sort_unstable();
    offsets.dedup();
    Some(offsets)
}

pub(crate) fn webm_cluster_size(header: &[u8]) -> Option<Option<u64>> {
    let (0x1F43B675, id_len) = ebml_id(header, 0)? else {
        return None;
    };
    let (size, size_len) = ebml_size(header, id_len)?;
    Some(size.and_then(|n| n.checked_add((id_len + size_len) as u64)))
}

pub(crate) fn cluster_spans(offsets: &[u64]) -> Vec<(u64, u64)> {
    offsets
        .windows(2)
        .map(|pair| (pair[0], pair[1] - pair[0]))
        .collect()
}

/// IDs that only exist as direct children of Segment — seeing one
/// inside an unknown-size Cluster's scope means the cluster ended.
const TOP_LEVEL: &[u32] = &[
    0x114D9B74, // SeekHead
    0x1549A966, // Info
    0x1654AE6B, // Tracks
    0x1043A770, // Chapters
    0x1F43B675, // Cluster
    0x1C53BB6B, // Cues
    0x1941A469, // Attachments
    0x1254C367, // Tags
    0x18538067, // Segment
    0x1A45DFA3, // EBML
];

/// Walk child elements in `b[o..end]`; `stop_top` breaks the walk
/// when a Segment-level ID appears inside an unknown-size scope.
fn each(b: &[u8], mut o: usize, end: usize, stop_top: bool, f: &mut impl FnMut(u32, usize, usize)) {
    while o < end {
        let Some((id, _)) = ebml_id(b, o) else {
            break;
        };
        if stop_top && TOP_LEVEL.contains(&id) {
            break;
        }
        let Some((id, d, e)) = el(b, o, end) else {
            break;
        };
        f(id, d, e);
        o = e;
    }
}

fn uint(b: &[u8], d: usize, e: usize) -> u64 {
    let mut v = 0u64;
    for &c in &b[d..e.min(d + 8)] {
        v = (v << 8) | c as u64;
    }
    v
}

fn float(b: &[u8], d: usize, e: usize) -> f64 {
    match e - d {
        4 => f32::from_be_bytes([b[d], b[d + 1], b[d + 2], b[d + 3]]) as f64,
        8 => f64::from_be_bytes([
            b[d],
            b[d + 1],
            b[d + 2],
            b[d + 3],
            b[d + 4],
            b[d + 5],
            b[d + 6],
            b[d + 7],
        ]),
        _ => 0.0,
    }
}

/// SimpleBlock/Block payload → (track number, rel timestamp, flags,
/// frame byte ranges). Lacing is decoded so every frame gets its own
/// output block — the writer never laces.
fn block_frames(b: &[u8], d: usize, e: usize) -> Option<(u64, i16, u8, Vec<(usize, usize)>)> {
    let (track, tl) = ebml_size(b, d)?;
    let track = track?;
    let mut o = d + tl;
    if o + 3 > e {
        return None;
    }
    let ts = i16::from_be_bytes([b[o], b[o + 1]]);
    let flags = b[o + 2];
    o += 3;
    let frames = match (flags >> 1) & 3 {
        0 => vec![(o, e - o)],
        1 => {
            // Xiph: u8 lace_count-1, then n-1 sizes as 255-runs.
            if o >= e {
                return None;
            }
            let n = b[o] as usize + 1;
            o += 1;
            let mut fs = Vec::with_capacity(n);
            let mut pos = o;
            for _ in 0..n - 1 {
                let mut s = 0usize;
                loop {
                    if o >= e {
                        return None;
                    }
                    let v = b[o] as usize;
                    o += 1;
                    s += v;
                    if v < 255 {
                        break;
                    }
                }
                fs.push((pos, s));
                pos += s;
            }
            if pos > e {
                return None;
            }
            fs.push((pos, e - pos));
            fs
        }
        3 => {
            // Fixed: u8 lace_count-1, all frames equal size.
            if o >= e {
                return None;
            }
            let n = b[o] as usize + 1;
            o += 1;
            if n == 0 || o > e {
                return None;
            }
            let step = (e - o) / n;
            let mut fs = Vec::with_capacity(n);
            let mut pos = o;
            for i in 0..n {
                let s = if i + 1 == n { e - pos } else { step };
                fs.push((pos, s));
                pos += s;
            }
            fs
        }
        _ => {
            // EBML lacing: first frame's size as vint, then n-2
            // signed diffs, last frame implicit.
            if o >= e {
                return None;
            }
            let n = b[o] as usize + 1;
            o += 1;
            if n < 2 {
                return None;
            }
            let (Some(first), fl) = ebml_size(b, o)? else {
                return None;
            };
            o += fl;
            let mut sizes = vec![first as i64];
            let mut prev = first as i64;
            for _ in 0..n - 2 {
                let (Some(raw), vl) = ebml_size(b, o)? else {
                    return None;
                };
                o += vl;
                let bias = (1i64 << (7 * vl - 1)) - 1;
                prev += raw as i64 - bias;
                if prev < 0 {
                    return None;
                }
                sizes.push(prev);
            }
            let mut fs = Vec::with_capacity(n);
            let mut pos = o;
            for s in sizes {
                if s < 0 {
                    return None;
                }
                fs.push((pos, s as usize));
                pos += s as usize;
            }
            if pos > e {
                return None;
            }
            fs.push((pos, e - pos));
            fs
        }
    };
    Some((track, ts, flags, frames))
}

fn track_entry(b: &[u8], d: usize, e: usize) -> Option<(u64, MTrack)> {
    let mut t = MTrack {
        codec: String::new(),
        codec_delay_ns: 0,
        priv_: Vec::new(),
        is_video: false,
        w: 0,
        h: 0,
        freq: 0.0,
        ch: 0,
        depth: 0,
        samples: Vec::new(),
    };
    let mut number = 0u64;
    let mut ttype = 0u64;
    each(b, d, e, false, &mut |id, p, s| match id {
        0xD7 => number = uint(b, p, s), // TrackNumber
        0x83 => ttype = uint(b, p, s),  // TrackType
        0x86 => t.codec = String::from_utf8_lossy(&b[p..s]).into_owned(), // CodecID
        0x63A2 => t.priv_ = b[p..s].to_vec(), // CodecPrivate
        0x56AA => t.codec_delay_ns = uint(b, p, s),
        0xE0 => each(b, p, s, false, &mut |i2, p2, s2| match i2 {
            // Video
            0xB0 => t.w = uint(b, p2, s2) as u32, // PixelWidth
            0xBA => t.h = uint(b, p2, s2) as u32, // PixelHeight
            _ => {}
        }),
        0xE1 => each(b, p, s, false, &mut |i2, p2, s2| match i2 {
            // Audio
            0xB5 => t.freq = float(b, p2, s2), // SamplingFrequency
            0x9F => t.ch = uint(b, p2, s2) as u32, // Channels
            0x6264 => t.depth = uint(b, p2, s2) as u32, // BitDepth
            _ => {}
        }),
        _ => {}
    });
    t.is_video = ttype == 1;
    if t.codec.is_empty() || number == 0 {
        return None;
    }
    Some((number, t))
}

struct FileElement {
    id: u32,
    payload: u64,
    end: u64,
    unknown_size: bool,
}

impl FileElement {
    fn read(file: &mut (impl Read + Seek), at: u64, end: u64, clipped: bool) -> R<Self> {
        let mut header = [0; 12];
        let n = (end - at).min(header.len() as u64) as usize;
        file.seek(SeekFrom::Start(at))
            .and_then(|_| file.read_exact(&mut header[..n]))
            .map_err(|e| MuxErr(e.to_string()))?;
        let (id, id_len) =
            ebml_id(&header[..n], 0).ok_or_else(|| MuxErr("invalid EBML element ID".into()))?;
        let (size, size_len) = ebml_size(&header[..n], id_len)
            .ok_or_else(|| MuxErr("invalid EBML element size".into()))?;
        let payload = at + (id_len + size_len) as u64;
        let element_end = match size.filter(|_| !clipped || id != 0x18538067) {
            Some(size) => payload
                .checked_add(size)
                .filter(|&e| e <= end)
                .ok_or_else(|| MuxErr("truncated EBML element".into()))?,
            None => end,
        };
        Ok(Self {
            id,
            payload,
            end: element_end,
            unknown_size: size.is_none(),
        })
    }

    fn close_unknown_cluster(&mut self, reader: &mut (impl Read + Seek), bound: u64) -> R<()> {
        if self.unknown_size {
            let mut child = self.payload;
            while child < self.end {
                let header = Self::read(reader, child, bound, false)?;
                if TOP_LEVEL.contains(&header.id) {
                    break;
                }
                child = header.end;
            }
            self.end = child;
        }
        Ok(())
    }

    fn read_payload(&self, file: &mut (impl Read + Seek), buf: &mut Vec<u8>) -> R<()> {
        let size = usize::try_from(self.end - self.payload)
            .map_err(|_| MuxErr("EBML element is too large".into()))?;
        buf.clear();
        buf.try_reserve_exact(size)
            .map_err(|_| MuxErr("EBML element is too large".into()))?;
        buf.resize(size, 0);
        file.seek(SeekFrom::Start(self.payload))
            .and_then(|_| file.read_exact(buf))
            .map_err(|e| MuxErr(e.to_string()))
    }
}

/// Timestamp of the first cluster in a WebM media segment, in track ticks.
pub(crate) fn first_cluster_time(
    reader: &mut (impl Read + Seek),
    segment: std::ops::Range<u64>,
) -> Option<u64> {
    let mut pos = segment.start;
    let cluster = loop {
        if pos >= segment.end {
            return None;
        }
        let element = FileElement::read(reader, pos, segment.end, false).ok()?;
        if element.id == 0x1F43B675 {
            break element;
        }
        pos = element.end;
    };
    let mut pos = cluster.payload;
    while pos < cluster.end {
        let element = FileElement::read(reader, pos, cluster.end, false).ok()?;
        if element.id == 0xE7 {
            let len = element.end.checked_sub(element.payload)?;
            if !(1..=8).contains(&len) {
                return None;
            }
            let mut bytes = [0; 8];
            let offset = bytes.len() - len as usize;
            reader.seek(SeekFrom::Start(element.payload)).ok()?;
            reader.read_exact(&mut bytes[offset..]).ok()?;
            return Some(u64::from_be_bytes(bytes));
        }
        pos = element.end;
    }
    None
}

/// Locate audio packets without depending on their cluster boundaries or
/// file positions. Unrecognized block metadata uses raw-byte matching.
pub(crate) fn cluster_audio_packets(
    input: &mut (impl Read + Seek),
    segment: std::ops::Range<u64>,
) -> Option<Vec<isom::AudioPacket>> {
    use sha2::Digest;

    let mut packets = Vec::new();
    let mut buffer = Vec::new();
    let mut pos = segment.start;
    while pos < segment.end {
        let mut cluster = FileElement::read(input, pos, segment.end, false).ok()?;
        if cluster.id != 0x1F43B675 {
            if !matches!(cluster.id, 0xEC | 0xBF | 0x1C53BB6B) {
                return None;
            }
            pos = cluster.end;
            continue;
        }
        cluster.close_unknown_cluster(input, segment.end).ok()?;
        cluster.read_payload(input, &mut buffer).ok()?;
        let mut time = None;
        let mut child = 0;
        while child < buffer.len() {
            let (id, begin, end) = el(&buffer, child, buffer.len())?;
            child = end;
            let (block, duration, padding) = match id {
                0xE7 if time.is_none() && (1..=8).contains(&(end - begin)) => {
                    time = Some(uint(&buffer, begin, end));
                    continue;
                }
                0xEC | 0xBF | 0xA7 | 0xAB => continue, // padding, CRC and cluster positions
                0xA3 => (begin..end, 0, 0),
                0xA0 => {
                    let mut at = begin;
                    let mut block = None;
                    let mut duration = 0;
                    let mut padding = 0;
                    while at < end {
                        let (id, start, stop) = el(&buffer, at, end)?;
                        match id {
                            0xA1 if block.is_none() => block = Some(start..stop),
                            0x9B if (1..=8).contains(&(stop - start)) => {
                                duration = uint(&buffer, start, stop);
                            }
                            0x75A2 if (1..=8).contains(&(stop - start)) => {
                                let shift = (8 - (stop - start)) * 8;
                                padding = ((uint(&buffer, start, stop) << shift) as i64) >> shift;
                            }
                            0xEC | 0xBF => {}
                            _ => return None,
                        }
                        at = stop;
                    }
                    (block?, duration, padding)
                }
                _ => return None,
            };
            let (track, relative, flags, frames) = block_frames(&buffer, block.start, block.end)?;
            // Multiple laced packets need track defaults to recover each timestamp.
            let &[(offset, len)] = frames.as_slice() else {
                return None;
            };
            if len == 0 || offset.checked_add(len)? > block.end {
                return None;
            }
            let timestamp = i128::from(time?) + i128::from(relative);
            let key = id == 0xA0 || flags & 0x80 != 0;
            let start = cluster.payload.checked_add(offset as u64)?;
            let mut metadata = sha2::Sha256::new();
            metadata.update(track.to_be_bytes());
            metadata.update(timestamp.to_be_bytes());
            metadata.update(duration.to_be_bytes());
            metadata.update(padding.to_be_bytes());
            metadata.update([flags & 0x79, u8::from(key)]);
            metadata.update((len as u64).to_be_bytes());
            packets.push(isom::AudioPacket {
                bytes: start..start.checked_add(len as u64)?,
                timestamp,
                metadata: metadata.finalize().into(),
            });
        }
        pos = cluster.end;
    }
    (!packets.is_empty()).then_some(packets)
}

/// Index sample locations without loading the whole recording into memory.
fn parse_ebml(
    path: &Path,
    src: usize,
    clipped: bool,
    edits: Option<&isom::AudioEdits>,
) -> R<Vec<MTrack>> {
    let mut file = File::open(path).map_err(|e| MuxErr(format!("open {}: {e}", path.display())))?;
    let len = file.metadata().map_err(|e| MuxErr(e.to_string()))?.len();
    let (tracks, _) = parse_ebml_at(&mut file, 0, len, src, clipped, edits)?;
    if tracks.iter().all(|t| t.samples.is_empty()) {
        return err("no samples found in WebM file");
    }
    Ok(tracks)
}

fn parse_ebml_at(
    file: &mut File,
    mut at: u64,
    len: u64,
    src: usize,
    clipped: bool,
    edits: Option<&isom::AudioEdits>,
) -> R<(Vec<MTrack>, u64)> {
    let segment = loop {
        if at >= len {
            return err("not a Matroska/WebM file (no Segment)");
        }
        let element = FileElement::read(file, at, len, clipped)?;
        if element.id == 0x18538067 {
            break element;
        }
        at = element.end;
    };
    let mut tcs = 1_000_000u64; // TimecodeScale, ns per tick
    let mut tracks = BTreeMap::<u64, MTrack>::new();
    let mut clusters = Vec::new();
    let mut b = Vec::new();
    at = segment.payload;
    while at < segment.end {
        let mut element = FileElement::read(file, at, segment.end, false)?;
        match element.id {
            0x1A45DFA3 if clipped => break,
            0x1549A966 => {
                element.read_payload(file, &mut b)?;
                each(&b, 0, b.len(), false, &mut |id, d, e| {
                    if id == 0x2AD7B1 {
                        tcs = uint(&b, d, e).max(1);
                    }
                });
            }
            0x1654AE6B => {
                element.read_payload(file, &mut b)?;
                each(&b, 0, b.len(), false, &mut |id, d, e| {
                    if id == 0xAE {
                        if let Some((number, track)) = track_entry(&b, d, e) {
                            tracks.insert(number, track);
                        }
                    }
                });
            }
            0x1F43B675 => {
                element.close_unknown_cluster(file, segment.end)?;
                at = element.end;
                clusters.push(element);
                continue;
            }
            _ => {}
        }
        at = element.end;
    }
    if tracks.is_empty() {
        return err("no tracks in Segment");
    }
    for cluster in clusters {
        cluster.read_payload(file, &mut b)?;
        let mut cts = 0u64; // cluster Timestamp, tcs units
                            // (block payload range, is SimpleBlock, has ReferenceBlock,
                            //  BlockDuration ticks)
        let mut blocks = Vec::new();
        each(&b, 0, b.len(), true, &mut |id, d, e| match id {
            0xE7 => cts = uint(&b, d, e), // Timestamp
            0xA3 => blocks.push((d, e, true, false, 0, 0)),
            0xA0 => {
                // BlockGroup: real Block + optional ReferenceBlock /
                // BlockDuration.
                let mut bdur = 0u64;
                let mut has_ref = false;
                let mut discard_ns = 0;
                let mut blk = None;
                each(&b, d, e, false, &mut |i, p, s| match i {
                    0x9B => bdur = uint(&b, p, s),
                    0xFB => has_ref = true,
                    0x75A2 if (1..=8).contains(&(s - p)) => {
                        let shift = (8 - (s - p)) * 8;
                        discard_ns = ((uint(&b, p, s) << shift) as i64) >> shift;
                    }
                    0xA1 => blk = Some((p, s)),
                    _ => {}
                });
                if let Some((p, s)) = blk {
                    blocks.push((p, s, false, has_ref, bdur, discard_ns));
                }
            }
            _ => {}
        });
        for (bd, be, simple, has_ref, bdur, discard_ns) in blocks {
            let Some((tn, ts, flags, frames)) = block_frames(&b, bd, be) else {
                continue;
            };
            let Some(tr) = tracks.get_mut(&tn) else {
                continue;
            };
            let key = if simple { flags & 0x80 != 0 } else { !has_ref };
            let frame_count = frames.len();
            let pts = (i128::from(cts) + i128::from(ts))
                .checked_mul(i128::from(tcs))
                .and_then(|ns| i64::try_from(ns / 1_000_000).ok())
                .ok_or_else(|| MuxErr("EBML sample timestamp is out of range".into()))?;
            let dur = u32::try_from(u128::from(bdur) * u128::from(tcs) / 1_000_000)
                .map_err(|_| MuxErr("EBML sample duration is out of range".into()))?;
            for (index, (fo, fl)) in frames.into_iter().enumerate() {
                let offset = cluster.payload + fo as u64;
                if fl == 0
                    || (!tr.is_video && edits.is_some_and(|edits| edits.omit.contains(&offset)))
                {
                    continue;
                }
                tr.samples.push(MSample {
                    src,
                    off: offset,
                    size: fl
                        .try_into()
                        .map_err(|_| MuxErr("EBML sample is too large".into()))?,
                    pts,
                    dur,
                    discard_ns: if !tr.is_video
                        && ((discard_ns < 0 && index == 0)
                            || (discard_ns > 0 && index + 1 == frame_count))
                    {
                        discard_ns
                    } else {
                        0
                    },
                    key,
                });
            }
        }
    }
    // Fill missing durations from the gap to the next sample.
    let mut out: Vec<MTrack> = tracks.into_values().collect();
    for t in out.iter_mut() {
        if let Some(edits) = edits.filter(|_| !t.is_video) {
            edits.reorder(&mut t.samples, |sample| sample.off);
        }
        let pts: Vec<i64> = t.samples.iter().map(|s| s.pts).collect();
        let n = pts.len();
        for i in 0..n {
            if t.samples[i].dur == 0 {
                let next = pts.get(i + 1).copied();
                t.samples[i].dur = next
                    .map(|p| p.saturating_sub(pts[i]).clamp(0, u32::MAX as i64) as u32)
                    .or(if i > 0 {
                        Some(t.samples[i - 1].dur)
                    } else {
                        None
                    })
                    .unwrap_or(0);
            }
        }
    }
    Ok((out, at))
}

// ------------------------------------------------- MP4 → MTrack

/// Iterate the child boxes nested in a sample entry (`avcC`, `esds`,
/// `dOps`…) starting at the codec-specific offset.
fn child_box<'a>(b: &'a [u8], o: usize, want: &[u8; 4]) -> Option<&'a [u8]> {
    let mut p = o;
    while p + 8 <= b.len() {
        let sz = u32::from_be_bytes([b[p], b[p + 1], b[p + 2], b[p + 3]]) as usize;
        if sz < 8 || p + sz > b.len() {
            return None;
        }
        if &b[p + 4..p + 8] == want {
            return Some(&b[p + 8..p + sz]);
        }
        p += sz;
    }
    None
}

/// AudioSpecificConfig out of an `esds` box payload — the descriptor
/// walk skips ES_Descriptor/DecoderConfig nesting to reach tag 0x05.
fn find_asc(p: &[u8]) -> Option<Vec<u8>> {
    let mut o = 0usize;
    while o + 2 <= p.len() {
        let tag = p[o];
        o += 1;
        let mut len = 0usize;
        for _ in 0..4 {
            if o >= p.len() {
                return None;
            }
            let c = p[o];
            o += 1;
            len = (len << 7) | (c & 0x7f) as usize;
            if c & 0x80 == 0 {
                break;
            }
        }
        let end = o + len;
        if end > p.len() {
            return None;
        }
        match tag {
            0x05 => return Some(p[o..end].to_vec()),
            0x03 => {
                if len < 3 {
                    return None;
                }
                let fl = p[o + 2];
                let mut extra = 0usize;
                if fl & 0x80 != 0 {
                    extra += 2;
                }
                if fl & 0x40 != 0 && o + 3 + extra < end {
                    extra += 1 + p[o + 3 + extra] as usize;
                }
                if fl & 0x20 != 0 {
                    extra += 2;
                }
                if o + 3 + extra <= end {
                    if let Some(r) = find_asc(&p[o + 3 + extra..end]) {
                        return Some(r);
                    }
                }
            }
            0x04
                if len > 13 => {
                    if let Some(r) = find_asc(&p[o + 13..end]) {
                        return Some(r);
                    }
                }
            _ => {}
        }
        o = end;
    }
    None
}

/// Convert one `isom::parse` track into the MTrack model — codec
/// fourcc → Matroska CodecID, codec config boxes → CodecPrivate.
fn conv_mp4_track(t: isom::Track) -> R<MTrack> {
    conv_mp4_track_with_timing(t, false)
}

fn conv_mp4_track_with_timing(t: isom::Track, use_media_timeline: bool) -> R<MTrack> {
    let is_video = t.hdlr.windows(4).any(|w| w == b"vide");
    // stsd: [8 box hdr][4 ver/flags][4 count][entry…]; entry is
    // [4 size][4 fourcc][payload].
    if t.stsd.len() < 24 {
        return err("mp4 track has no sample description");
    }
    let ent = &t.stsd[16..];
    let esz = u32::from_be_bytes([ent[0], ent[1], ent[2], ent[3]]) as usize;
    if esz < 8 || esz > ent.len() {
        return err("bad sample entry");
    }
    let fourcc: &[u8; 4] = ent[4..8].try_into().unwrap();
    let ep = &ent[8..esz];
    let (codec, priv_, freq, ch, depth) = if is_video {
        // VisualSampleEntry has 78 payload bytes before its codec config
        // boxes follow.
        let ch_off = 78;
        let cfg = |tag: &[u8; 4]| child_box(ep, ch_off, tag).unwrap_or(&[]).to_vec();
        let c: &str = match fourcc {
            b"avc1" | b"avc3" => "V_MPEG4/ISO/AVC",
            b"hvc1" | b"hev1" => "V_MPEGH/ISO/HEVC",
            b"av01" => "V_AV1",
            b"vp09" => "V_VP9",
            b"vp08" => "V_VP8",
            f => {
                return err(format!(
                    "video codec '{}' has no Matroska mapping",
                    String::from_utf8_lossy(f)
                ))
            }
        };
        (
            c.to_string(),
            cfg(match fourcc {
                b"avc1" | b"avc3" => b"avcC",
                b"hvc1" | b"hev1" => b"hvcC",
                b"av01" => b"av1C",
                _ => b"vpcC",
            }),
            0.0,
            0,
            0,
        )
    } else {
        // AudioSampleEntry fixed part = 28 bytes: …[2 ch][2 ss][2 cid]
        // [2 ps][4 rate 16.16], then children (esds/dOps/…).
        let ch = if ep.len() >= 18 {
            u16::from_be_bytes([ep[16], ep[17]]) as u32
        } else {
            2
        };
        let rate = if ep.len() >= 28 {
            u32::from_be_bytes([ep[24], ep[25], ep[26], ep[27]]) as f64 / 65536.0
        } else {
            44100.0
        };
        let ch_off = if ep.len() > 28 { 28 } else { ep.len() };
        let c: &str = match fourcc {
            b"mp4a" => "A_AAC",
            b"Opus" | b"opus" => "A_OPUS",
            b"ac-3" => "A_AC3",
            b"ec-3" => "A_EAC3",
            b".mp3" => "A_MPEG/L3",
            f => {
                return err(format!(
                    "audio codec '{}' has no Matroska mapping",
                    String::from_utf8_lossy(f)
                ))
            }
        };
        let priv_ = match fourcc {
            b"mp4a" => {
                let esds = child_box(ep, ch_off, b"esds").unwrap_or(&[]);
                esds.get(4..).and_then(find_asc).unwrap_or_default()
            }
            b"Opus" | b"opus" => child_box(ep, ch_off, b"dOps").unwrap_or(&[]).to_vec(),
            _ => Vec::new(),
        };
        (c.to_string(), priv_, rate, ch, 0)
    };
    let ts = i128::from(t.timescale.max(1));
    let mut edits = t.edits.as_slice();
    let mut delay = i128::from(t.delay);
    while let Some((length, -1)) = edits.first() {
        delay += i128::from(*length);
        edits = &edits[1..];
    }
    let (start, end) = match edits {
        [] => (0, i128::MAX),
        [(duration, start)] => (
            i128::from(*start),
            i128::from(*start) + i128::from(*duration),
        ),
        _ => return err("multiple MP4 media edits cannot be mapped to a Matroska track"),
    };
    let mut dts = 0i128;
    let mut fragments = t.fragment_decodes.iter().peekable();
    let mut audio_preroll = 0;
    let mut samples = Vec::with_capacity(t.samples.len());
    for (sample, s) in t.samples.iter().enumerate() {
        if use_media_timeline {
            while fragments.peek().is_some_and(|(index, _)| *index <= sample) {
                dts = i128::from(fragments.next().unwrap().1);
            }
        }
        let pts = dts + i128::from(s.cts);
        dts += i128::from(s.dur);
        if pts >= end || (!is_video && pts + i128::from(s.dur) < start) {
            continue;
        }
        if !is_video && samples.is_empty() {
            audio_preroll = (start - pts).max(0);
        }
        samples.push(MSample {
            src: s.file,
            off: s.src,
            size: s.size,
            pts: ((pts - start + delay + audio_preroll) * 1000 / ts) as i64,
            dur: (i128::from(s.dur.max(1)).min(end - pts) * 1000 / ts) as u32,
            discard_ns: if !is_video && pts < start {
                -(((start - pts).min(s.dur.into()) * 1_000_000_000 / ts) as i64)
            } else {
                0
            },
            key: s.key,
        });
    }
    Ok(MTrack {
        codec,
        codec_delay_ns: (audio_preroll * 1_000_000_000 / ts) as u64,
        priv_,
        is_video,
        w: t.wh.map(|w| w.0 >> 16).unwrap_or(0),
        h: t.wh.map(|w| w.1 >> 16).unwrap_or(0),
        freq,
        ch,
        depth,
        samples,
    })
}

// ------------------------------------------------- EBML writer

/// Byte length of the minimal vint size encoding for `x` (the
/// all-ones pattern is reserved, so boundaries shift by one).
fn sz_len(x: u64) -> usize {
    match x {
        x if x < 0x7F => 1,
        x if x < 0x3FFF => 2,
        x if x < 0x1F_FFFF => 3,
        x if x < 0xFFF_FFFF => 4,
        x if x < 0x7_FFFF_FFFF => 5,
        x if x < 0x3FF_FFFF_FFFF => 6,
        x if x < 0x1_FFFF_FFFF_FFFF => 7,
        _ => 8,
    }
}

fn w_sz(v: &mut Vec<u8>, x: u64) {
    let l = sz_len(x);
    if l == 8 {
        v.push(1);
        v.extend_from_slice(&x.to_be_bytes()[1..]);
        return;
    }
    v.push((0x80u8 >> (l - 1)) | (x >> (8 * (l - 1))) as u8);
    for i in 1..l {
        v.push((x >> (8 * (l - 1 - i))) as u8);
    }
}

fn w_id(v: &mut Vec<u8>, id: &[u8]) {
    v.extend_from_slice(id);
}

fn elem(id: &[u8], content: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(id.len() + 9 + content.len());
    w_id(&mut v, id);
    w_sz(&mut v, content.len() as u64);
    v.extend_from_slice(content);
    v
}

fn el_u(id: &[u8], x: u64) -> Vec<u8> {
    let b = x.to_be_bytes();
    let mut o = 0;
    while o < 7 && b[o] == 0 {
        o += 1;
    }
    elem(id, &b[o..])
}

fn el_str(id: &[u8], s: &str) -> Vec<u8> {
    elem(id, s.as_bytes())
}

fn el_f64(id: &[u8], f: f64) -> Vec<u8> {
    elem(id, &f.to_be_bytes())
}

/// Every track's codec is one the WebM profile allows (VP8/VP9/AV1,
/// Opus/Vorbis) — the file can say `webm`, which browsers play.
fn webm_codecs(tracks: &[MTrack]) -> bool {
    tracks.iter().all(|t| {
        ["V_VP8", "V_VP9", "V_AV1", "A_OPUS", "A_VORBIS"]
            .iter()
            .any(|c| t.codec.eq_ignore_ascii_case(c))
    })
}

fn ebml_header(webm: bool) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&el_u(&[0x42, 0x86], 1)); // EBMLVersion
    c.extend_from_slice(&el_u(&[0x42, 0xF7], 1)); // EBMLReadVersion
    c.extend_from_slice(&el_u(&[0x42, 0xF2], 4)); // EBMLMaxIDLength
    c.extend_from_slice(&el_u(&[0x42, 0xF3], 8)); // EBMLMaxSizeLength
    c.extend_from_slice(&el_str(
        &[0x42, 0x82],
        if webm { "webm" } else { "matroska" },
    )); // DocType
    c.extend_from_slice(&el_u(&[0x42, 0x87], 4)); // DocTypeVersion
    c.extend_from_slice(&el_u(&[0x42, 0x85], 2)); // DocTypeReadVersion
    elem(&[0x1A, 0x45, 0xDF, 0xA3], &c)
}

fn info_el(dur_ms: f64) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&el_u(&[0x2A, 0xD7, 0xB1], 1_000_000)); // TimestampScale
    c.extend_from_slice(&el_str(&[0x4D, 0x80], "WDM")); // MuxingApp
    c.extend_from_slice(&el_str(
        &[0x57, 0x41],
        concat!("WDM ", env!("CARGO_PKG_VERSION")),
    )); // WritingApp
    if dur_ms > 0.0 {
        c.extend_from_slice(&el_f64(&[0x44, 0x89], dur_ms)); // Duration
    }
    elem(&[0x15, 0x49, 0xA9, 0x66], &c)
}

/// Most common nonzero sample duration → DefaultDuration in ns.
fn nominal_dur(t: &MTrack) -> Option<u64> {
    let mut freq: HashMap<u32, usize> = HashMap::new();
    for s in &t.samples {
        if s.dur > 0 {
            *freq.entry(s.dur).or_default() += 1;
        }
    }
    freq.into_iter()
        .max_by_key(|&(_, n)| n)
        .map(|(d, _)| d as u64 * 1_000_000)
}

fn track_el(n: usize, t: &MTrack) -> Vec<u8> {
    let mut c = Vec::new();
    c.extend_from_slice(&el_u(&[0xD7], n as u64)); // TrackNumber
    c.extend_from_slice(&el_u(&[0x73, 0xC5], 0x57D4_0000 + n as u64)); // TrackUID
    c.extend_from_slice(&el_u(&[0x9C], 0)); // FlagLacing — we never lace
    c.extend_from_slice(&el_str(&[0x22, 0xB5, 0x9C], "und")); // Language
    c.extend_from_slice(&el_str(&[0x86], &t.codec)); // CodecID
    if t.codec_delay_ns > 0 {
        c.extend_from_slice(&el_u(&[0x56, 0xAA], t.codec_delay_ns));
    }
    c.extend_from_slice(&el_u(&[0x88], 1)); // FlagDefault
    c.extend_from_slice(&el_u(&[0x83], if t.is_video { 1 } else { 2 })); // TrackType
    if !t.priv_.is_empty() {
        c.extend_from_slice(&elem(&[0x63, 0xA2], &t.priv_)); // CodecPrivate
    }
    if let Some(d) = nominal_dur(t) {
        c.extend_from_slice(&el_u(&[0x23, 0xE3, 0x83], d)); // DefaultDuration
    }
    if t.is_video {
        let mut v = Vec::new();
        v.extend_from_slice(&el_u(&[0xB0], t.w as u64)); // PixelWidth
        v.extend_from_slice(&el_u(&[0xBA], t.h as u64)); // PixelHeight
        c.extend_from_slice(&elem(&[0xE0], &v));
    } else {
        let mut a = Vec::new();
        if t.freq > 0.0 {
            a.extend_from_slice(&el_f64(&[0xB5], t.freq)); // SamplingFrequency
        }
        a.extend_from_slice(&el_u(&[0x9F], t.ch.max(1) as u64)); // Channels
        if t.depth > 0 {
            a.extend_from_slice(&el_u(&[0x62, 0x64], t.depth as u64)); // BitDepth
        }
        c.extend_from_slice(&elem(&[0xE1], &a));
    }
    elem(&[0xAE], &c)
}

/// Serialized length of one SimpleBlock element.
fn block_size(track: u64, sample: &MSample) -> u64 {
    let payload = (sz_len(track) + 3) as u64 + u64::from(sample.size);
    1 + sz_len(payload) as u64 + payload
}

fn block_group_size(block: u64) -> u64 {
    // DiscardPadding uses a two-byte ID, one size byte and a signed i64.
    block + 11
}

/// Merge inputs into one `.mkv`. Each input is sniffed: EBML magic →
/// `parse_ebml`, `ftyp` → `isom::parse`. Tracks are renumbered 1..n
/// and samples interleave by pts into ~4 s clusters, split on video
/// keyframes like mkvmerge does.
pub fn merge(inputs: &[&Path], out: &Path) -> R<u64> {
    merge_with_audio_edits(inputs, out, None)
}

pub(crate) fn merge_with_audio_edits(
    inputs: &[&Path],
    out: &Path,
    edits: Option<&isom::AudioEdits>,
) -> R<u64> {
    let mut mt: Vec<MTrack> = Vec::new();
    for (i, p) in inputs.iter().enumerate() {
        let edits = edits.filter(|_| i == 1);
        mt.extend(read_tracks_with_timing(p, i, false, false, edits)?);
    }
    write_tracks(mt, inputs, out)
}

fn read_tracks(path: &Path, src: usize, clipped: bool) -> R<Vec<MTrack>> {
    read_tracks_with_timing(path, src, clipped, false, None)
}

fn read_tracks_with_timing(
    path: &Path,
    src: usize,
    clipped: bool,
    use_media_timeline: bool,
    edits: Option<&isom::AudioEdits>,
) -> R<Vec<MTrack>> {
    let mut magic = [0u8; 12];
    let read = File::open(path)
        .and_then(|mut f| f.read(&mut magic))
        .unwrap_or(0);
    if read >= 4 && magic[..4] == [0x1a, 0x45, 0xdf, 0xa3] {
        parse_ebml(path, src, clipped, edits)
    } else if read >= 8 && &magic[4..8] == b"ftyp" {
        isom::parse(path, src)?
            .into_iter()
            .map(|mut track| {
                if let Some(edits) = edits {
                    edits.apply(&mut track);
                }
                conv_mp4_track_with_timing(track, use_media_timeline)
            })
            .collect()
    } else {
        err(format!("{}: not WebM or MP4", path.display()))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RecordingEpoch {
    pub offset: u64,
    pub sequence: u64,
    pub shift_ms: Option<i64>,
}

#[derive(Clone, Copy, Debug, serde::Deserialize, serde::Serialize)]
pub(crate) struct RecordingCut {
    pub start_ms: Option<i64>,
    pub end_ms: Option<i64>,
    pub video_shift_ms: i64,
    pub audio_shift_ms: i64,
}

/// Assemble recorded WebM subranges and rebuild the seek index for the
/// retained media. Each lane can acquire a new initialization section
/// while the other lane continues to use its original timestamps.
pub(crate) fn merge_recording(
    lanes: &[(&Path, bool, Vec<RecordingEpoch>)],
    out: &Path,
    cut: Option<RecordingCut>,
    audio_edits: Option<&isom::AudioEdits>,
) -> R<u64> {
    let paths: Vec<_> = lanes.iter().map(|(path, _, _)| *path).collect();
    let mut periods = BTreeMap::<u64, BTreeMap<(usize, usize), (MTrack, Option<i64>)>>::new();
    for (src, (path, clipped, epochs)) in lanes.iter().enumerate() {
        let edits = audio_edits.filter(|_| src == 1);
        let lane_shift = cut.map(|cut| {
            if src == 0 {
                cut.video_shift_ms
            } else {
                cut.audio_shift_ms
            }
        });
        if *clipped {
            let mut file = File::open(path).map_err(|e| MuxErr(e.to_string()))?;
            let len = file.metadata().map_err(|e| MuxErr(e.to_string()))?.len();
            let mut at = 0;
            let mut ordinal = 0;
            while at < len {
                let (tracks, next) = parse_ebml_at(&mut file, at, len, src, true, edits)?;
                // Older checkpoints always changed all lanes together,
                // so their initialization sections already share an ordinal.
                let epoch = epochs.iter().find(|epoch| epoch.offset == at);
                let sequence = epoch.map_or(ordinal, |epoch| epoch.sequence);
                let shift = epoch.and_then(|epoch| epoch.shift_ms).or(lane_shift);
                let period = periods.entry(sequence).or_default();
                for (index, track) in tracks.into_iter().enumerate() {
                    if track.samples.is_empty() {
                        continue;
                    }
                    match period.entry((src, index)) {
                        std::collections::btree_map::Entry::Vacant(entry) => {
                            entry.insert((track, shift));
                        }
                        std::collections::btree_map::Entry::Occupied(mut entry) => {
                            // The encoder published a later cluster for an earlier
                            // period. Sample times still belong to the same track.
                            let (previous, previous_shift) = entry.get_mut();
                            if *previous_shift != shift || !compatible_track(previous, &track) {
                                return err("live recording source changed within a period");
                            }
                            previous.samples.extend(track.samples);
                        }
                    }
                }
                ordinal += 1;
                at = next;
            }
        } else {
            periods.entry(0).or_default().extend(
                // A segmented WebM lane may include only part of the Segment
                // declared by its initialization header.
                read_tracks_with_timing(path, src, cut.is_some(), cut.is_some(), edits)?
                    .into_iter()
                    .enumerate()
                    .filter(|(_, track)| !track.samples.is_empty())
                    .map(|(index, track)| ((src, index), (track, lane_shift))),
            );
        }
    }
    let mut joined: Vec<MTrack> = Vec::new();
    let mut lane_end = [None::<i64>; 2];
    let mut lane_last_sample = [None::<i64>; 2];
    let rolling = periods.values().filter(|group| !group.is_empty()).count() > 1;
    for group in periods.into_values().filter(|group| !group.is_empty()) {
        let origin = group
            .values()
            .flat_map(|(track, _)| &track.samples)
            .map(|s| s.pts)
            .min()
            .ok_or_else(|| MuxErr("no samples in live recording".into()))?;
        let mut roles = [false; 2];
        let paired_end = lane_end.into_iter().flatten().max();
        let paired = group.len() > 1;
        for (mut track, shift) in group.into_values() {
            let role = usize::from(track.is_video);
            if rolling && std::mem::replace(&mut roles[role], true) {
                return err("live recording contains multiple video or audio tracks in one period");
            }
            let from = if paired { paired_end } else { lane_end[role] };
            let delta = match shift {
                Some(delta) => delta,
                None => from
                    .map(|time| {
                        time.checked_sub(origin)
                            .ok_or_else(|| MuxErr("live recording time is out of range".into()))
                    })
                    .transpose()?
                    .unwrap_or(0),
            };
            for sample in &mut track.samples {
                sample.pts = sample
                    .pts
                    .checked_add(delta)
                    .ok_or_else(|| MuxErr("live recording time is out of range".into()))?;
            }
            if let Some(last) = lane_last_sample[role].filter(|_| rolling && shift.is_some()) {
                // Rounded or inferred durations can extend past the next period's
                // first frame. Trim overlapping sample timestamps at the boundary.
                let mut resync = track.is_video && track.samples.iter().any(|s| s.pts <= last);
                track.samples.retain(|sample| {
                    if sample.pts <= last || (resync && !sample.key) {
                        return false;
                    }
                    resync = false;
                    true
                });
            }
            if let Some(end) = track
                .samples
                .iter()
                .map(|s| s.pts.saturating_add(i64::from(s.dur)))
                .max()
            {
                lane_end[role] = Some(end);
                lane_last_sample[role] = track.samples.iter().map(|sample| sample.pts).max();
                if rolling {
                    append_compatible_track(&mut joined, track)?;
                } else {
                    joined.push(track);
                }
            }
        }
    }
    if let Some(cut) = cut {
        for track in &mut joined {
            let mut ready = !track.is_video;
            track.samples.retain(|sample| {
                if cut.start_ms.is_some_and(|start| sample.pts < start)
                    || cut.end_ms.is_some_and(|end| sample.pts >= end)
                {
                    return false;
                }
                ready |= sample.key;
                ready
            });
        }
        joined.retain(|track| !track.samples.is_empty());
    }
    let origin = joined
        .iter()
        .flat_map(|track| &track.samples)
        .map(|sample| sample.pts)
        .min()
        .ok_or_else(|| MuxErr("no samples in live recording".into()))?;
    for track in &mut joined {
        for sample in &mut track.samples {
            sample.pts = sample
                .pts
                .checked_sub(origin)
                .ok_or_else(|| MuxErr("live recording time is out of range".into()))?;
        }
    }
    write_tracks(joined, &paths, out)
}

/// Join the corresponding tracks of successive DASH periods. File ranges
/// still refer to their original lane, so the payloads can stream in place.
pub(crate) fn merge_periods(
    inputs: &[&Path],
    periods: &[(usize, Option<i64>)],
    out: &Path,
) -> R<u64> {
    let mut groups = Vec::new();
    let mut begin = 0;
    for &(end, start) in periods {
        let mut group = Vec::new();
        for (index, file) in inputs.iter().enumerate().take(end).skip(begin) {
            group.extend(read_tracks(file, index, false)?);
        }
        begin = end;
        groups.push((group, start));
    }
    write_tracks(combine_periods(groups)?, inputs, out)
}

fn combine_periods(groups: impl IntoIterator<Item = (Vec<MTrack>, Option<i64>)>) -> R<Vec<MTrack>> {
    let mut tracks: Vec<MTrack> = Vec::new();
    let mut end_ms = 0i64;
    for (mut group, start) in groups {
        group.retain(|track| !track.samples.is_empty());
        let origin = group
            .iter()
            .flat_map(|track| &track.samples)
            .map(|sample| sample.pts)
            .min()
            .ok_or_else(|| MuxErr("DASH period contains no samples".into()))?;
        let offset = start
            .unwrap_or(end_ms)
            .checked_sub(origin)
            .ok_or_else(|| MuxErr("DASH period time is out of range".into()))?;
        let mut seen = [false; 2];
        for mut track in group {
            if std::mem::replace(&mut seen[usize::from(track.is_video)], true) {
                return err("DASH period contains multiple video or audio tracks");
            }
            for sample in &mut track.samples {
                sample.pts = sample
                    .pts
                    .checked_add(offset)
                    .ok_or_else(|| MuxErr("DASH sample time is out of range".into()))?;
                end_ms = end_ms.max(sample.pts.saturating_add(i64::from(sample.dur)));
            }
            append_compatible_track(&mut tracks, track)?;
        }
    }
    Ok(tracks)
}

fn append_compatible_track(tracks: &mut Vec<MTrack>, track: MTrack) -> R<()> {
    if let Some(previous) = tracks.iter_mut().find(|t| t.is_video == track.is_video) {
        if !compatible_track(previous, &track) {
            return err("the stream's periods use different formats");
        }
        previous.samples.extend(track.samples);
    } else {
        tracks.push(track);
    }
    Ok(())
}

fn compatible_track(previous: &MTrack, track: &MTrack) -> bool {
    previous.codec == track.codec
        && previous.priv_ == track.priv_
        && previous.codec_delay_ns == track.codec_delay_ns
        && (
            previous.w,
            previous.h,
            previous.ch,
            previous.freq,
            previous.depth,
        ) == (track.w, track.h, track.ch, track.freq, track.depth)
}

pub(crate) fn write_demuxed(tracks: Vec<isom::Track>, inputs: &[&Path], out: &Path) -> R<u64> {
    let tracks = tracks.into_iter().map(conv_mp4_track).collect::<R<_>>()?;
    write_tracks(tracks, inputs, out)
}

fn write_tracks(mt: Vec<MTrack>, inputs: &[&Path], out: &Path) -> R<u64> {
    if mt.is_empty() {
        return err("no tracks to mux");
    }

    // Interleave the tracks while preserving decode order within each track.
    // B-frames may have presentation timestamps earlier than their references.
    let mut order = Vec::new();
    for (ti, t) in mt.iter().enumerate() {
        let mut time = i64::MIN;
        for (si, sample) in t.samples.iter().enumerate() {
            time = time.max(sample.pts);
            order.push((time, ti, si));
        }
    }
    order.sort_unstable();

    // Cluster split: prefer cutting on video keyframes once the
    // cluster spans ≥4 s; hard cut at 30 s so relative block
    // timestamps stay inside i16.
    let mut clusters: Vec<(i64, Vec<(usize, usize)>)> = Vec::new();
    let mut cur: Vec<(usize, usize)> = Vec::new();
    let mut cur_ts = 0i64;
    for &(_, ti, si) in &order {
        let s = &mt[ti].samples[si];
        if !cur.is_empty() {
            let span = s.pts - cur_ts;
            if (mt[ti].is_video && s.key && span >= 4000) || span >= 30000 {
                clusters.push((cur_ts, std::mem::take(&mut cur)));
            }
        }
        if cur.is_empty() {
            cur_ts = s.pts.max(0);
        }
        cur.push((ti, si));
    }
    if !cur.is_empty() {
        clusters.push((cur_ts, cur));
    }

    let hdr = ebml_header(webm_codecs(&mt));
    let dur_ms = order
        .iter()
        .map(|&(_, ti, si)| {
            let s = &mt[ti].samples[si];
            s.pts + s.dur as i64 - (mt[ti].codec_delay_ns / 1_000_000) as i64
        })
        .max()
        .unwrap_or(0) as f64;
    let info = info_el(dur_ms);
    let tracks_el = {
        let mut c = Vec::new();
        for (i, t) in mt.iter().enumerate() {
            c.extend_from_slice(&track_el(i + 1, t));
        }
        elem(&[0x16, 0x54, 0xAE, 0x6B], &c)
    };

    // Cluster content: Timestamp elem + SimpleBlocks; lengths are
    // computable ahead of streaming so the Segment size is definite.
    let ts_el = |ts: i64| el_u(&[0xE7], ts.max(0) as u64);
    let clus: Vec<(i64, Vec<u8>, u64)> = clusters
        .iter()
        .map(|(ts, members)| {
            let tsel = ts_el(*ts);
            let blocks: u64 = members
                .iter()
                .map(|&(ti, si)| {
                    let sample = &mt[ti].samples[si];
                    let block = block_size((ti + 1) as u64, sample);
                    if sample.discard_ns == 0 {
                        return block;
                    }
                    let group = block_group_size(block);
                    1 + sz_len(group) as u64 + group
                })
                .sum();
            let clen = tsel.len() as u64 + blocks;
            (*ts, tsel, clen)
        })
        .collect();
    // Index for seeking: a SeekHead (fixed-width positions, so its size
    // is known before the positions are) pointing at Info, Tracks and
    // the Cues, which follow the clusters — one CuePoint per cluster
    // (clusters start on video keyframes; audio-only, every cluster).
    let cue_track = mt.iter().position(|t| t.is_video).unwrap_or(0) as u64 + 1;
    let seek_entry = |id: &[u8], pos: u64| {
        let mut e = elem(&[0x53, 0xAB], id); // SeekID
        e.extend_from_slice(&elem(&[0x53, 0xAC], &pos.to_be_bytes())); // SeekPosition
        elem(&[0x4D, 0xBB], &e) // Seek
    };
    let head_len = {
        let mut c = seek_entry(&[0x15, 0x49, 0xA9, 0x66], 0);
        c.extend_from_slice(&seek_entry(&[0x16, 0x54, 0xAE, 0x6B], 0));
        c.extend_from_slice(&seek_entry(&[0x1C, 0x53, 0xBB, 0x6B], 0));
        elem(&[0x11, 0x4D, 0x9B, 0x74], &c).len() as u64
    };
    let clusters_start = head_len + (info.len() + tracks_el.len()) as u64;
    let mut cues_c = Vec::new();
    let mut at = clusters_start;
    for (ts, _, cl) in &clus {
        let mut tp = el_u(&[0xF7], cue_track); // CueTrack
        tp.extend_from_slice(&el_u(&[0xF1], at)); // CueClusterPosition
        let mut cp = el_u(&[0xB3], (*ts).max(0) as u64); // CueTime
        cp.extend_from_slice(&elem(&[0xB7], &tp)); // CueTrackPositions
        cues_c.extend_from_slice(&elem(&[0xBB], &cp)); // CuePoint
        at += 4 + sz_len(*cl) as u64 + cl;
    }
    let cues_el = elem(&[0x1C, 0x53, 0xBB, 0x6B], &cues_c);
    let seek_head = {
        let mut c = seek_entry(&[0x15, 0x49, 0xA9, 0x66], head_len);
        c.extend_from_slice(&seek_entry(
            &[0x16, 0x54, 0xAE, 0x6B],
            head_len + info.len() as u64,
        ));
        c.extend_from_slice(&seek_entry(&[0x1C, 0x53, 0xBB, 0x6B], at));
        elem(&[0x11, 0x4D, 0x9B, 0x74], &c)
    };
    debug_assert_eq!(seek_head.len() as u64, head_len);
    let seg_content = at + cues_el.len() as u64;

    let mut f =
        File::create(out).map_err(|e| MuxErr(format!("create {}: {}", out.display(), e)))?;
    let w = |f: &mut File, b: &[u8]| f.write_all(b).map_err(|e| MuxErr(e.to_string()));
    w(&mut f, &hdr)?;
    let mut sh = Vec::with_capacity(13);
    w_id(&mut sh, &[0x18, 0x53, 0x80, 0x67]);
    w_sz(&mut sh, seg_content);
    w(&mut f, &sh)?;
    w(&mut f, &seek_head)?;
    w(&mut f, &info)?;
    w(&mut f, &tracks_el)?;

    let mut readers: Vec<File> = inputs
        .iter()
        .map(|p| File::open(p).map_err(|e| MuxErr(format!("open {}: {}", p.display(), e))))
        .collect::<Result<_, _>>()?;
    let mut buf = vec![0u8; 1 << 20];
    for ((ts, members), (_, tsel, clen)) in clusters.iter().zip(clus.iter()) {
        let mut ch = Vec::with_capacity(13);
        w_id(&mut ch, &[0x1F, 0x43, 0xB6, 0x75]);
        w_sz(&mut ch, *clen);
        w(&mut f, &ch)?;
        w(&mut f, tsel)?;
        for &(ti, si) in members {
            let s = &mt[ti].samples[si];
            let mut bh = Vec::with_capacity(9);
            if s.discard_ns == 0 {
                w_id(&mut bh, &[0xA3]);
            } else {
                w_id(&mut bh, &[0xA0]); // BlockGroup
                w_sz(&mut bh, block_group_size(block_size((ti + 1) as u64, s)));
                bh.extend_from_slice(&elem(&[0x75, 0xA2], &s.discard_ns.to_be_bytes()));
                w_id(&mut bh, &[0xA1]); // Block
            }
            w_sz(
                &mut bh,
                (sz_len((ti + 1) as u64) + 3 + s.size as usize) as u64,
            );
            w_sz(&mut bh, (ti + 1) as u64);
            let rel = (s.pts - *ts).clamp(i16::MIN as i64, i16::MAX as i64) as i16;
            bh.extend_from_slice(&rel.to_be_bytes());
            bh.push(if s.key && s.discard_ns == 0 { 0x80 } else { 0 });
            w(&mut f, &bh)?;
            let rd = &mut readers[s.src];
            rd.seek(SeekFrom::Start(s.off))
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
                f.write_all(&buf[..n]).map_err(|e| MuxErr(e.to_string()))?;
                left -= n;
            }
        }
    }
    w(&mut f, &cues_el)?;
    f.sync_data().map_err(|e| MuxErr(e.to_string()))?;
    Ok(f.metadata().map(|m| m.len()).unwrap_or(0))
}

/// An audio-only WebM/Matroska file
/// is re-muxed in place, so it gets a duration, a seek index and the
/// `webm` doctype whatever state its source left it in (segments of a
/// DASH/OTF stream joined end to end have neither). `Ok(false)` = not
/// an audio-only Matroska file, left alone; a failed remux keeps the
/// original.
pub fn normalize_audio(path: &Path) -> R<bool> {
    let mut m = [0u8; 4];
    let n = File::open(path)
        .and_then(|mut f| f.read(&mut m))
        .unwrap_or(0);
    if n < 4 || m != [0x1A, 0x45, 0xDF, 0xA3] {
        return Ok(false);
    }
    let tracks = parse_ebml(path, 0, false, None)?;
    if tracks.is_empty() || tracks.iter().any(|t| t.is_video) {
        return Ok(false);
    }
    let tmp = path.with_extension("wdmnorm");
    match merge(&[path], &tmp) {
        Ok(_) => {
            std::fs::rename(&tmp, path).map_err(|e| MuxErr(e.to_string()))?;
            Ok(true)
        }
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            Err(e)
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    #[test]
    fn webm_cues_split_file_at_cluster_boundaries_without_losing_metadata() {
        let mut init = ebml_header(true);
        init.extend([0x18, 0x53, 0x80, 0x67, 0xff]);
        let base = init.len() as u64;
        let mut points = Vec::new();
        for offset in [100, 200, 200] {
            let position = el_u(&[0xf1], offset);
            points.extend(elem(&[0xbb], &elem(&[0xb7], &position)));
        }
        let cues = elem(&[0x1c, 0x53, 0xbb, 0x6b], &points);
        assert_eq!(
            webm_cluster_ranges(&init, &cues, base + 300),
            Some(vec![(0, base + 100), (base + 100, 100), (base + 200, 100)])
        );
        assert_eq!(webm_cluster_ranges(&init, &cues, base + 150), None);
        assert_eq!(
            webm_cluster_ranges(&init, &cues[..cues.len() - 1], base + 300),
            None
        );
    }

    /// Build a tiny one-track WebM in memory (video or audio) using
    /// the writer's own element helpers — then verify the full
    /// reader+writer round-trip produces a parseable mkv.
    pub(crate) fn synth_webm(codec: &str, is_video: bool, frames: &[(i64, bool)]) -> Vec<u8> {
        let mut tr = Vec::new();
        tr.extend_from_slice(&el_u(&[0xD7], 1));
        tr.extend_from_slice(&el_u(&[0x83], if is_video { 1 } else { 2 }));
        tr.extend_from_slice(&el_str(&[0x86], codec));
        if is_video {
            let mut v = Vec::new();
            v.extend_from_slice(&el_u(&[0xB0], 320));
            v.extend_from_slice(&el_u(&[0xBA], 240));
            tr.extend_from_slice(&elem(&[0xE0], &v));
        } else {
            let mut a = Vec::new();
            a.extend_from_slice(&el_f64(&[0xB5], 48000.0));
            a.extend_from_slice(&el_u(&[0x9F], 2));
            tr.extend_from_slice(&elem(&[0xE1], &a));
        }
        let tracks = elem(&[0x16, 0x54, 0xAE, 0x6B], &elem(&[0xAE], &tr));
        let info = info_el(0.0);
        let mut cl = Vec::new();
        cl.extend_from_slice(&el_u(&[0xE7], 0));
        for (ts, key) in frames {
            let mut bh = Vec::new();
            w_id(&mut bh, &[0xA3]);
            w_sz(&mut bh, 1 + 3 + 8);
            w_sz(&mut bh, 1);
            bh.extend_from_slice(&(*ts as i16).to_be_bytes());
            bh.push(if *key { 0x80 } else { 0 });
            bh.extend_from_slice(&[0xAA; 8]);
            cl.extend_from_slice(&bh);
        }
        let cluster = elem(&[0x1F, 0x43, 0xB6, 0x75], &cl);
        let mut seg = Vec::new();
        seg.extend_from_slice(&info);
        seg.extend_from_slice(&tracks);
        seg.extend_from_slice(&cluster);
        let mut f = ebml_header(true);
        f.extend_from_slice(&elem(&[0x18, 0x53, 0x80, 0x67], &seg));
        f
    }

    pub(crate) struct LiveWebm {
        pub(crate) media: Vec<u8>,
        pub(crate) init_len: usize,
        pub(crate) cluster_starts: Vec<usize>,
    }

    impl LiveWebm {
        pub(crate) fn new() -> Self {
            Self::lane(true)
        }

        pub(crate) fn lane(video: bool) -> Self {
            Self::lane_at(video, 0)
        }

        pub(crate) fn lane_at(video: bool, start_ms: u64) -> Self {
            let codec = if video { "V_VP9" } else { "A_OPUS" };
            let source = synth_webm(codec, video, &[(0, true)]);
            let payload = segment_payload(&source).unwrap();
            let mut start = payload;
            let cluster = loop {
                let (id, data, end) = el(&source, start, source.len()).unwrap();
                if id == 0x1F43B675 {
                    let (_, _, timestamp_end) = el(&source, data, end).unwrap();
                    break &source[timestamp_end..end];
                }
                start = end;
            };
            let mut content = source[payload..start].to_vec();
            let mut positions = Vec::new();
            for ts in [0, 1000, 2000, 3000, 4000, 5000, 6000] {
                positions.push(content.len());
                // A cluster with unknown size can be delimited by the
                // next cue, or by the end of a finished presentation.
                content.extend([0x1f, 0x43, 0xb6, 0x75, 0xff]);
                content.extend(el_u(&[0xe7], start_ms + ts));
                content.extend_from_slice(cluster);
            }
            let mut media = ebml_header(true);
            media.extend(elem(&[0x18, 0x53, 0x80, 0x67], &content));
            let payload = segment_payload(&media).unwrap();
            let cluster_starts: Vec<_> = positions.into_iter().map(|p| p + payload).collect();
            Self {
                media,
                init_len: cluster_starts[0],
                cluster_starts,
            }
        }

        pub(crate) fn cues(&self, count: usize) -> Vec<u8> {
            let payload = segment_payload(&self.media).unwrap();
            let mut points = Vec::new();
            for (i, start) in self.cluster_starts.iter().take(count).enumerate() {
                let mut point = el_u(&[0xb3], i as u64 * 1000);
                let mut track = el_u(&[0xf7], 1);
                track.extend(el_u(&[0xf1], (start - payload) as u64));
                point.extend(elem(&[0xb7], &track));
                points.extend(elem(&[0xbb], &point));
            }
            elem(&[0x1c, 0x53, 0xbb, 0x6b], &points)
        }

        pub(crate) fn recorded_timestamps(path: &Path) -> Vec<i64> {
            let mut tracks = Self::recorded_tracks(path);
            assert_eq!(tracks.len(), 1);
            tracks.pop().unwrap().1
        }

        pub(crate) fn recorded_tracks(path: &Path) -> Vec<(String, Vec<i64>)> {
            let bytes = std::fs::read(path).unwrap();
            let start = segment_payload(&bytes).unwrap();
            let mut indexed = false;
            each(&bytes, start, bytes.len(), false, &mut |id, _, _| {
                indexed |= id == 0x1C53BB6B;
            });
            assert!(indexed, "the finalized recording has a seek index");
            parse_ebml(path, 0, false, None)
                .unwrap()
                .into_iter()
                .map(|track| {
                    (
                        track.codec,
                        track.samples.iter().map(|sample| sample.pts).collect(),
                    )
                })
                .collect()
        }
    }

    #[test]
    fn live_webm_keeps_boundary_keyframe_when_frame_durations_round_up() {
        let temp = tempfile::tempdir().unwrap();
        let lane = temp.path().join("video.webm");
        let output = temp.path().join("video.mkv");
        let mut bytes = synth_webm("V_VP9", true, &[(0, true), (83, false), (167, false)]);
        let offset = bytes.len() as u64;
        bytes.extend(synth_webm(
            "V_VP9",
            true,
            &[(0, true), (83, false), (167, true)],
        ));
        std::fs::write(&lane, bytes).unwrap();
        merge_recording(
            &[(
                &lane,
                true,
                vec![
                    RecordingEpoch {
                        offset: 0,
                        sequence: 0,
                        shift_ms: Some(0),
                    },
                    RecordingEpoch {
                        offset,
                        sequence: 1,
                        shift_ms: Some(250),
                    },
                ],
            )],
            &output,
            None,
            None,
        )
        .unwrap();
        assert_eq!(
            LiveWebm::recorded_timestamps(&output),
            [0, 83, 167, 250, 333, 417]
        );
    }

    #[test]
    fn webm_periods_share_a_track_at_the_manifest_start_times() {
        let dir = tempfile::tempdir().unwrap();
        let clip1 = dir.path().join("p1.webm");
        let clip2 = dir.path().join("p2.webm");
        let out = dir.path().join("joined.mkv");
        std::fs::write(&clip1, synth_webm("V_VP9", true, &[(0, true), (33, false)])).unwrap();
        std::fs::write(
            &clip2,
            synth_webm("V_VP9", true, &[(40, true), (73, false)]),
        )
        .unwrap();
        merge_periods(&[&clip1, &clip2], &[(1, Some(0)), (2, Some(200))], &out).unwrap();
        let tracks = parse_ebml(&out, 0, false, None).unwrap();
        assert_eq!(tracks.len(), 1);
        let times: Vec<_> = tracks[0].samples.iter().map(|sample| sample.pts).collect();
        assert_eq!(times, [0, 33, 200, 233]);
    }

    #[test]
    fn webm_pair_to_mkv() {
        let dir = std::env::temp_dir();
        let v = dir.join("wdm_mkv_test_v.webm");
        let a = dir.join("wdm_mkv_test_a.webm");
        let o = dir.join("wdm_mkv_test.mkv");
        std::fs::write(
            &v,
            synth_webm("V_VP9", true, &[(0, true), (33, false), (66, false)]),
        )
        .unwrap();
        std::fs::write(&a, synth_webm("A_OPUS", false, &[(0, true), (20, true)])).unwrap();
        let n = merge(&[&v, &a], &o).expect("merge");
        assert!(n > 0);
        let ts = parse_ebml(&o, 0, false, None).expect("reparse");
        assert_eq!(ts.len(), 2);
        assert!(ts
            .iter()
            .any(|t| t.is_video && t.codec == "V_VP9" && t.samples.len() == 3 && t.w == 320));
        assert!(ts
            .iter()
            .any(|t| !t.is_video && t.codec == "A_OPUS" && t.samples.len() == 2));
    }

    /// An audio-only file comes back as
    /// `webm` with a duration, a SeekHead and Cues pointing at real
    /// clusters; samples survive; video files and non-EBML are left alone.
    #[test]
    fn audio_only_webm_is_normalised() {
        let dir = std::env::temp_dir();
        let a = dir.join(format!("wdm_mkv_norm_{}.weba", std::process::id()));
        let frames: Vec<(i64, bool)> = (0..20).map(|i| (i * 20, true)).collect();
        std::fs::write(&a, synth_webm("A_OPUS", false, &frames)).unwrap();
        assert!(normalize_audio(&a).expect("normalise"));
        let b = std::fs::read(&a).unwrap();
        let find = |pat: &[u8]| b.windows(pat.len()).position(|w| w == pat);
        // DocType "webm"
        assert!(find(&[0x42, 0x82, 0x84, b'w', b'e', b'b', b'm']).is_some());
        // Duration present (Info), SeekHead and Cues written
        assert!(find(&[0x44, 0x89]).is_some());
        let seg = find(&[0x18, 0x53, 0x80, 0x67]).unwrap();
        let seg_data = seg + 4 + b[seg + 4].leading_zeros() as usize + 1; // + size vint
        let head = find(&[0x11, 0x4D, 0x9B, 0x74]).unwrap();
        assert_eq!(head, seg_data, "SeekHead first in the segment");
        // the Cues element itself (its id also appears inside the SeekHead)
        let cues = b
            .windows(4)
            .rposition(|w| w == [0x1C, 0x53, 0xBB, 0x6B])
            .unwrap();
        // The SeekHead's Cues entry points at the Cues element.
        let entry = find(&[0x53, 0xAB, 0x84, 0x1C, 0x53, 0xBB, 0x6B]).unwrap();
        let pos_at = entry + 7 + 3; // SeekPosition id (2) + size (1)
        let pos = u64::from_be_bytes(b[pos_at..pos_at + 8].try_into().unwrap()) as usize;
        assert_eq!(seg_data + pos, cues);
        // The first CuePoint's cluster position lands on a Cluster id.
        let cp = cues + b[cues..].iter().position(|&x| x == 0xF1).unwrap();
        let len = (b[cp + 1] & 0x7f) as usize;
        let mut v = 0usize;
        for &x in &b[cp + 2..cp + 2 + len] {
            v = (v << 8) | x as usize;
        }
        assert_eq!(
            &b[seg_data + v..seg_data + v + 4],
            &[0x1F, 0x43, 0xB6, 0x75]
        );
        let ts = parse_ebml(&a, 0, false, None).expect("reparse");
        assert_eq!(ts[0].samples.len(), 20);
        // a video file is not touched; neither is a non-EBML file
        let v = dir.join(format!("wdm_mkv_norm_{}.webm", std::process::id()));
        std::fs::write(&v, synth_webm("V_VP9", true, &[(0, true)])).unwrap();
        let before = std::fs::read(&v).unwrap();
        assert!(!normalize_audio(&v).unwrap());
        assert_eq!(std::fs::read(&v).unwrap(), before);
        std::fs::write(&v, b"not ebml").unwrap();
        assert!(!normalize_audio(&v).unwrap());
        let _ = std::fs::remove_file(&a);
        let _ = std::fs::remove_file(&v);
    }

    /// Round-trip real scratch parts: WDM_MUX_V (webm or fmp4) +
    /// WDM_MUX_A → WDM_MUX_OUT (.mkv).
    #[test]
    fn merge_real() {
        let v = std::env::var("WDM_MUX_V").unwrap_or_default();
        let a = std::env::var("WDM_MUX_A").unwrap_or_default();
        if v.is_empty() || a.is_empty() {
            return;
        }
        let out = std::env::var("WDM_MUX_OUT").unwrap_or_else(|_| {
            std::env::temp_dir()
                .join("wdm_mkv_real.mkv")
                .display()
                .to_string()
        });
        let n = merge(&[Path::new(&v), Path::new(&a)], Path::new(&out)).expect("merge");
        assert!(n > 0);
        let ts = parse_ebml(Path::new(&out), 0, false, None).expect("reparse output");
        assert!(ts.iter().any(|t| t.is_video && !t.samples.is_empty()));
        assert!(ts.iter().any(|t| !t.is_video && !t.samples.is_empty()));
    }
}
