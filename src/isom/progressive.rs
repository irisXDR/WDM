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

//! Read progressive MP4 sample tables. Direct MP4 merges relocate the original
//! tables. Matroska and multi-period writers use the expanded sample timings.

use super::{boxed, err, full_box, merge_fragments, mvhd, next_box, r32, r64, rescale, MuxErr, R};
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;

impl From<io::Error> for MuxErr {
    fn from(e: io::Error) -> Self {
        Self(e.to_string())
    }
}

struct Input {
    file: File,
    moov: Vec<u8>,
    media: Vec<Range<u64>>,
}

fn invalid() -> MuxErr {
    MuxErr("invalid progressive MP4 table".into())
}

pub(super) fn file_box(
    file: &mut (impl Read + Seek),
    pos: u64,
    len: u64,
) -> R<([u8; 4], Range<u64>)> {
    if len.saturating_sub(pos) < 8 {
        return Err(invalid());
    }
    file.seek(SeekFrom::Start(pos))?;
    let mut header = [0; 8];
    file.read_exact(&mut header)?;
    let (size, head) = match r32(&header, 0) {
        0 => (len - pos, 8),
        1 => {
            if len - pos < 16 {
                return Err(invalid());
            }
            let mut wide = [0; 8];
            file.read_exact(&mut wide)?;
            (u64::from_be_bytes(wide), 16)
        }
        n => (u64::from(n), 8),
    };
    if size < head || size > len - pos {
        return Err(invalid());
    }
    Ok((header[4..].try_into().unwrap(), pos + head..pos + size))
}

/// A stopped live recording can have just the initialization segment.
pub(crate) fn has_media_data(path: &Path) -> R<bool> {
    let mut file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut pos = 0;
    while pos < len {
        let (kind, body) = file_box(&mut file, pos, len)?;
        if &kind == b"mdat" && !body.is_empty() {
            return Ok(true);
        }
        pos = body.end;
    }
    Ok(false)
}

impl Input {
    fn open(path: &Path) -> R<Option<Self>> {
        let mut file = File::open(path)?;
        let len = file.metadata()?.len();
        let mut moov = Vec::new();
        let mut media = Vec::new();
        let mut pos = 0;
        while pos < len {
            let (kind, body) = file_box(&mut file, pos, len)?;
            pos = body.end;
            match &kind {
                b"moof" => return Ok(None),
                b"moov" => {
                    if !moov.is_empty() {
                        return err("multiple progressive MP4 movie headers");
                    }
                    let n = usize::try_from(body.end - body.start).map_err(|_| invalid())?;
                    moov.try_reserve_exact(n).map_err(|_| invalid())?;
                    moov.resize(n, 0);
                    file.read_exact(&mut moov)?;
                    // Fragment init segments already identify the existing
                    // fragment reader, even when the first moof is far away.
                    if children(&moov).any(|b| matches!(b, Ok((b"mvex", _)))) {
                        return Ok(None);
                    }
                }
                b"mdat" => media.push(body),
                _ => {}
            }
        }
        if moov.is_empty() || media.is_empty() {
            return err("MP4 has no movie or media data");
        }
        Ok(Some(Self { file, moov, media }))
    }
}

fn children(mut bytes: &[u8]) -> impl Iterator<Item = R<(&[u8; 4], &[u8])>> {
    std::iter::from_fn(move || {
        if bytes.is_empty() {
            return None;
        }
        let Some((_, _, p, end)) = next_box(bytes, 0, bytes.len()) else {
            bytes = &[];
            return Some(Err(invalid()));
        };
        let kind = bytes[4..8].try_into().unwrap();
        let payload = &bytes[p..end];
        bytes = &bytes[end..];
        Some(Ok((kind, payload)))
    })
}

fn child<'a>(bytes: &'a [u8], name: &[u8; 4]) -> R<&'a [u8]> {
    optional_child(bytes, name)?.ok_or_else(invalid)
}

fn optional_child<'a>(bytes: &'a [u8], name: &[u8; 4]) -> R<Option<&'a [u8]>> {
    for part in children(bytes) {
        let (kind, body) = part?;
        if kind == name {
            return Ok(Some(body));
        }
    }
    Ok(None)
}

fn timescale(header: &[u8]) -> R<u32> {
    let at = match header.first() {
        Some(0) => 12,
        Some(1) => 20,
        _ => return Err(invalid()),
    };
    let scale = r32(header.get(at..at + 4).ok_or_else(invalid)?, 0);
    if scale == 0 {
        return Err(invalid());
    }
    Ok(scale)
}

fn entries(body: &[u8], width: usize) -> R<std::slice::ChunksExact<'_, u8>> {
    let rows = body.get(8..).ok_or_else(invalid)?.chunks_exact(width);
    if !rows.remainder().is_empty() || rows.len() != r32(body, 4) as usize {
        return Err(invalid());
    }
    Ok(rows)
}

// MP4 stores buffer size and measured bitrates alongside the decoder setup.
// Two periods encoded with the same codec can legitimately disagree on these.
fn decoder_config_header(esds: &[u8]) -> Option<usize> {
    fn descriptor(bytes: &[u8], mut pos: usize, tag: u8) -> Option<usize> {
        if *bytes.get(pos)? != tag {
            return None;
        }
        pos += 1;
        let mut size = 0usize;
        for _ in 0..4 {
            let b = *bytes.get(pos)?;
            pos += 1;
            size = (size << 7) | usize::from(b & 127);
            if b & 128 == 0 {
                return (size <= bytes.len() - pos).then_some(pos);
            }
        }
        None
    }
    let header = descriptor(esds, 4, 3)?;
    let flags = *esds.get(header + 2)?;
    let mut pos = header + 3;
    if flags & 0x80 != 0 {
        pos += 2;
    }
    if flags & 0x40 != 0 {
        pos += 1 + usize::from(*esds.get(pos)?);
    }
    if flags & 0x20 != 0 {
        pos += 2;
    }
    descriptor(esds, pos, 4)
}

pub(super) fn same_sample_description(a: &[u8], b: &[u8]) -> bool {
    fn setup(stsd: &[u8]) -> R<Vec<u8>> {
        let body = child(stsd, b"stsd")?;
        if body.get(..8) != Some(&[0, 0, 0, 0, 0, 0, 0, 1]) {
            return Err(invalid());
        }
        let (codec, data) = children(&body[8..]).next().ok_or_else(invalid)??;
        let fixed = match codec {
            b"avc1" | b"avc3" | b"hvc1" | b"hev1" | b"av01" | b"vp09" => 78,
            b"mp4a" if data.get(8..10) == Some(&[0, 0]) => 28,
            _ => return Err(invalid()),
        };
        let (header, rest) = data.split_at_checked(fixed).ok_or_else(invalid)?;
        let mut out = codec.to_vec();
        out.extend(header);
        for field in children(rest) {
            let (kind, value) = field?;
            if kind == b"btrt" {
                continue;
            }
            let mut value = value.to_vec();
            if kind == b"esds" {
                let pos = decoder_config_header(&value).ok_or_else(invalid)?;
                value
                    .get_mut(pos + 2..pos + 13)
                    .ok_or_else(invalid)?
                    .fill(0);
            }
            out.extend(boxed(kind, value));
        }
        Ok(out)
    }
    a == b || matches!((setup(a), setup(b)), (Ok(x), Ok(y)) if x == y)
}

/// Expand chunk offsets, sample sizes, decode times and composition offsets
/// only for consumers that need individual samples (Matroska and DASH joins).
fn samples(stbl: &[u8], src: usize, media: &[Range<u64>]) -> R<Vec<super::Sample>> {
    let (count, field, fixed, sizes) = if let Some(b) = optional_child(stbl, b"stsz")? {
        let sizes = b.get(12..).ok_or_else(invalid)?;
        (r32(b, 8) as usize, 32usize, r32(b, 4), sizes)
    } else {
        let b = child(stbl, b"stz2")?;
        let sizes = b.get(12..).ok_or_else(invalid)?;
        let bits = usize::from(b[7]);
        if !matches!(bits, 4 | 8 | 16) {
            return Err(invalid());
        }
        (r32(b, 8) as usize, bits, 0, sizes)
    };
    if count == 0 {
        return Ok(Vec::new());
    }
    if fixed == 0 {
        if count.checked_mul(field).ok_or_else(invalid)?.div_ceil(8) != sizes.len() {
            return Err(invalid());
        }
    } else if (count as u64) * u64::from(fixed) > media.iter().map(|r| r.end - r.start).sum::<u64>()
    {
        return Err(invalid());
    }
    let size_at = |i: usize| match (fixed, field) {
        (n, _) if n > 0 => n,
        (_, 4) => u32::from(if i.is_multiple_of(2) {
            sizes[i / 2] >> 4
        } else {
            sizes[i / 2] & 15
        }),
        (_, 8) => u32::from(sizes[i]),
        (_, 16) => u32::from(u16::from_be_bytes([sizes[i * 2], sizes[i * 2 + 1]])),
        _ => r32(sizes, i * 4),
    };
    let offsets = match optional_child(stbl, b"co64")? {
        Some(b) => entries(b, 8)?,
        None => entries(child(stbl, b"stco")?, 4)?,
    };
    let mut layout = entries(child(stbl, b"stsc")?, 12)?.peekable();
    let mut per_chunk = 0;
    let mut out = Vec::new();
    for (i, raw) in offsets.enumerate() {
        if layout
            .peek()
            .is_some_and(|row| r32(row, 0) as usize == i + 1)
        {
            let row = layout.next().unwrap();
            per_chunk = r32(row, 4) as usize;
            if r32(row, 8) != 1 {
                return err("multiple MP4 sample descriptions");
            }
        }
        if per_chunk == 0 || per_chunk > count - out.len() {
            return Err(invalid());
        }
        let mut offset = if raw.len() == 8 {
            r64(raw, 0)
        } else {
            u64::from(r32(raw, 0))
        };
        let range = media
            .get(media.partition_point(|r| r.end <= offset))
            .filter(|r| r.contains(&offset))
            .ok_or_else(invalid)?;
        for _ in 0..per_chunk {
            let size = size_at(out.len());
            if u64::from(size) > range.end - offset {
                return Err(invalid());
            }
            out.push(super::Sample {
                src: offset,
                file: src,
                size,
                dur: 0,
                cts: 0,
                key: true,
            });
            offset += u64::from(size);
        }
    }
    if out.len() != count || layout.next().is_some() {
        return Err(invalid());
    }
    for name in [b"stts", b"ctts"] {
        let Some(body) = optional_child(stbl, name)? else {
            if name == b"stts" {
                return Err(invalid());
            }
            continue;
        };
        let valid_version =
            body.first() == Some(&0) || (name == b"ctts" && body.first() == Some(&1));
        if !valid_version {
            return Err(invalid());
        }
        let mut remaining = out.as_mut_slice();
        for entry in entries(body, 8)? {
            let (run, rest) = remaining
                .split_at_mut_checked(r32(entry, 0) as usize)
                .ok_or_else(invalid)?;
            let value = r32(entry, 4);
            for s in run {
                if name == b"stts" {
                    s.dur = value;
                } else {
                    s.cts = if body[0] == 1 {
                        i64::from(value as i32)
                    } else {
                        i64::from(value)
                    };
                }
            }
            remaining = rest;
        }
        if !remaining.is_empty() {
            return Err(invalid());
        }
    }
    if let Some(sync) = optional_child(stbl, b"stss")? {
        for s in &mut out {
            s.key = false;
        }
        for row in entries(sync, 4)? {
            let index = r32(row, 0).checked_sub(1).ok_or_else(invalid)? as usize;
            out.get_mut(index).ok_or_else(invalid)?.key = true;
        }
    }
    Ok(out)
}

pub(super) fn tracks(path: &Path, src: usize) -> R<Option<Vec<super::Track>>> {
    let Some(input) = Input::open(path)? else {
        return Ok(None);
    };
    let movie_ts = timescale(child(&input.moov, b"mvhd")?)?;
    let mut tracks = Vec::new();
    for entry in children(&input.moov) {
        let (name, trak) = entry?;
        if name != b"trak" {
            continue;
        }
        let mdia = child(trak, b"mdia")?;
        let handler = child(mdia, b"hdlr")?;
        if !matches!(handler.get(8..12), Some(b"vide" | b"soun")) {
            continue;
        }
        let scale = timescale(child(mdia, b"mdhd")?)?;
        let minf = child(mdia, b"minf")?;
        let stbl = child(minf, b"stbl")?;
        let stsd = child(stbl, b"stsd")?;
        let dref = child(child(minf, b"dinf")?, b"dref")?;
        for reference in children(dref.get(8..).ok_or_else(invalid)?) {
            let (kind, data) = reference?;
            if kind != b"url " || data.get(..4) != Some(&[0, 0, 0, 1]) {
                return err("external MP4 media reference");
            }
        }
        if optional_child(stbl, b"saio")?.is_some() {
            return err("unsupported auxiliary MP4 track data");
        }
        let samples = samples(stbl, src, &input.media)?;
        if samples.is_empty() {
            continue;
        }
        let header = child(trak, b"tkhd")?;
        let id_at = match header.first() {
            Some(0) => 12,
            Some(1) => 20,
            _ => return Err(invalid()),
        };
        let track_id = r32(header.get(id_at..id_at + 4).ok_or_else(invalid)?, 0);
        let mut edits = Vec::new();
        if let Some(edts) = optional_child(trak, b"edts")? {
            let elst = child(edts, b"elst")?;
            let width = match elst.first() {
                Some(0) => 12,
                Some(1) => 20,
                _ => return Err(invalid()),
            };
            let mut elapsed = 0u64;
            for row in entries(elst, width)? {
                let (duration, start) = if width == 12 {
                    (u64::from(r32(row, 0)), i64::from(r32(row, 4) as i32))
                } else {
                    (r64(row, 0), r64(row, 8) as i64)
                };
                if start < -1 || r32(row, width - 4) != 0x10000 {
                    return err("unsupported MP4 edit");
                }
                let end = elapsed.checked_add(duration).ok_or_else(invalid)?;
                let ticks = |n| rescale(n, scale.into(), movie_ts.into());
                edits.push((ticks(end) - ticks(elapsed), start));
                elapsed = end;
            }
        }
        tracks.push(super::Track {
            track_id,
            timescale: scale,
            duration: samples.iter().map(|s| u64::from(s.dur)).sum(),
            wh: Some((r32(header, header.len() - 8), r32(header, header.len() - 4))),
            hdlr: boxed(b"hdlr", handler.to_vec()),
            stsd: boxed(b"stsd", stsd.to_vec()),
            samples,
            src,
            delay: 0,
            edits,
            fragment_decodes: Vec::new(),
        });
    }
    if tracks.is_empty() {
        return err("MP4 has no audio or video samples");
    }
    Ok(Some(tracks))
}

struct Relocation<'a> {
    media: &'a [Range<u64>],
    offsets: &'a [u64],
    track_id: u32,
    input_scale: u32,
    output_scale: u32,
    duration: u64,
    has_chunks: bool,
}

impl Relocation<'_> {
    fn movie_time(&self, original: u64) -> u64 {
        rescale(original, self.output_scale.into(), self.input_scale.into())
    }

    fn track_header(&mut self, body: &[u8]) -> R<Vec<u8>> {
        let (mut b, duration) = match body.first() {
            Some(0) if body.len() >= 24 => {
                let mut b = body[..4].to_vec();
                b[0] = 1;
                for field in [4, 8] {
                    b.extend_from_slice(&u64::from(r32(body, field)).to_be_bytes());
                }
                b.extend_from_slice(&body[12..20]);
                b.extend_from_slice(&[0; 8]);
                b.extend_from_slice(&body[24..]);
                (b, u64::from(r32(body, 20)))
            }
            Some(1) if body.len() >= 36 => (body.to_vec(), r64(body, 28)),
            _ => return Err(invalid()),
        };
        self.duration = self.movie_time(duration);
        b[20..24].copy_from_slice(&self.track_id.to_be_bytes());
        b[28..36].copy_from_slice(&self.duration.to_be_bytes());
        Ok(boxed(b"tkhd", b))
    }

    fn edit_list(&self, body: &[u8]) -> R<Vec<u8>> {
        let width = match body.first() {
            Some(0) => 12,
            Some(1) => 20,
            _ => return Err(invalid()),
        };
        let rows = body.get(8..).ok_or_else(invalid)?;
        if rows.len() % width != 0 || rows.len() / width != r32(body, 4) as usize {
            return Err(invalid());
        }
        let mut table = body[4..8].to_vec();
        let mut elapsed = 0u64;
        for edit in rows.chunks_exact(width) {
            let (duration, media_time) = if width == 20 {
                (r64(edit, 0), r64(edit, 8) as i64)
            } else {
                (u64::from(r32(edit, 0)), i64::from(r32(edit, 4) as i32))
            };
            let end = elapsed.checked_add(duration).ok_or_else(invalid)?;
            table.extend_from_slice(
                &(self.movie_time(end) - self.movie_time(elapsed)).to_be_bytes(),
            );
            table.extend_from_slice(&media_time.to_be_bytes());
            table.extend_from_slice(&edit[width - 4..]);
            elapsed = end;
        }
        Ok(full_box(b"elst", 1, 0, &table))
    }

    fn chunk_offsets(&mut self, name: &[u8; 4], body: &[u8]) -> R<Vec<u8>> {
        let width = if name == b"co64" { 8 } else { 4 };
        let entries = body.get(8..).ok_or_else(invalid)?;
        if entries.len() % width != 0 || entries.len() / width != r32(body, 4) as usize {
            return Err(invalid());
        }
        let mut table = body[4..8].to_vec();
        self.has_chunks |= !entries.is_empty();
        for offset in entries.chunks_exact(width) {
            let old = if width == 8 {
                r64(offset, 0)
            } else {
                u64::from(r32(offset, 0))
            };
            let i = self.media.partition_point(|r| r.end <= old);
            let range = self
                .media
                .get(i)
                .filter(|r| r.contains(&old))
                .ok_or_else(invalid)?;
            let new = self.offsets[i]
                .checked_add(old - range.start)
                .ok_or_else(invalid)?;
            table.extend_from_slice(&new.to_be_bytes());
        }
        Ok(full_box(b"co64", 0, 0, &table))
    }

    fn track(&mut self, parent: &[u8; 4], bytes: &[u8]) -> R<Vec<u8>> {
        let mut out = Vec::new();
        for entry in children(bytes) {
            let (name, body) = entry?;
            let atom = match (parent, name) {
                (b"trak", b"mdia" | b"edts")
                | (b"mdia", b"minf")
                | (b"minf", b"stbl" | b"dinf") => boxed(name, self.track(name, body)?),
                (b"trak", b"tkhd") => self.track_header(body)?,
                (b"edts", b"elst") => self.edit_list(body)?,
                (b"dinf", b"dref") => {
                    for reference in children(body.get(8..).ok_or_else(invalid)?) {
                        let (kind, data) = reference?;
                        if kind != b"url " || data.get(..4) != Some(&[0, 0, 0, 1]) {
                            return err("MP4 track references an external data source");
                        }
                    }
                    boxed(name, body.to_vec())
                }
                (b"stbl", b"stco" | b"co64") => self.chunk_offsets(name, body)?,
                // These boxes refer to track IDs or auxiliary bytes in
                // the original file and cannot be copied verbatim.
                (b"trak", b"tref") | (b"stbl", b"saio") => {
                    return err("unsupported referenced or protected MP4 track")
                }
                _ => boxed(name, body.to_vec()),
            };
            out.extend_from_slice(&atom);
        }
        Ok(out)
    }
}

fn movie(inputs: &[Input], first_byte: u64) -> R<(Vec<u8>, u64)> {
    let scales: Vec<u32> = inputs
        .iter()
        .map(|input| timescale(child(&input.moov, b"mvhd")?))
        .collect::<R<_>>()?;
    let scale = *scales.iter().max().ok_or_else(invalid)?;
    let mut tracks = Vec::new();
    let mut pos = first_byte;
    let mut next_id = 1u32;
    let mut duration = 0;
    for (input, input_scale) in inputs.iter().zip(scales) {
        let mut has_media = false;
        let mut offsets = Vec::new();
        for range in &input.media {
            offsets.push(pos);
            pos = pos
                .checked_add(range.end - range.start)
                .ok_or_else(invalid)?;
        }
        for part in children(&input.moov) {
            let (kind, body) = part?;
            if kind == b"trak" {
                let mut relocation = Relocation {
                    media: &input.media,
                    offsets: &offsets,
                    track_id: next_id,
                    input_scale,
                    output_scale: scale,
                    duration: 0,
                    has_chunks: false,
                };
                tracks.extend(boxed(kind, relocation.track(kind, body)?));
                duration = duration.max(relocation.duration);
                has_media |= relocation.has_chunks;
                next_id = next_id.checked_add(1).ok_or_else(invalid)?;
            }
        }
        if !has_media {
            return err("MP4 input has no media chunks");
        }
    }
    let mut header = mvhd(scale, duration);
    let id = header.len() - 4;
    header[id..].copy_from_slice(&next_id.to_be_bytes());
    header.extend_from_slice(&tracks);
    Ok((boxed(b"moov", header), pos - first_byte))
}

pub(super) fn merge(paths: &[&Path], out: &Path) -> R<Option<u64>> {
    let lanes: Vec<_> = paths.iter().map(|p| Input::open(p)).collect::<R<_>>()?;
    if lanes.iter().all(Option::is_none) {
        return Ok(None);
    }
    let dir = out
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut temps = Vec::new();
    let mut inputs = Vec::new();
    for (lane, path) in lanes.into_iter().zip(paths) {
        inputs.push(match lane {
            Some(input) => input,
            None => {
                let temp = tempfile::NamedTempFile::new_in(dir)?.into_temp_path();
                merge_fragments(&[path], &temp)?;
                let input = Input::open(&temp)?.ok_or_else(invalid)?;
                temps.push(temp);
                input
            }
        });
    }
    let ftyp = boxed(b"ftyp", b"isom\0\0\x02\0isomiso2mp41".to_vec());
    let (probe, size) = movie(&inputs, 0)?;
    let start = u64::try_from(ftyp.len() + probe.len()).map_err(|_| invalid())? + 16;
    drop(probe);
    let (moov, _) = movie(&inputs, start)?;
    let mut file = tempfile::NamedTempFile::new_in(dir)?;
    file.write_all(&ftyp)?;
    file.write_all(&moov)?;
    file.write_all(b"\0\0\0\x01mdat")?;
    file.write_all(&size.checked_add(16).ok_or_else(invalid)?.to_be_bytes())?;
    for input in &mut inputs {
        for range in &input.media {
            input.file.seek(SeekFrom::Start(range.start))?;
            let length = range.end - range.start;
            if io::copy(&mut (&mut input.file).take(length), &mut file)? != length {
                return err("short read on MP4 media data");
            }
        }
    }
    let written = file.stream_position()?;
    file.as_file().sync_data()?;
    file.persist(out).map_err(|e| MuxErr(e.error.to_string()))?;
    Ok(Some(written))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::isom::{tkhd, w32, w64};

    #[test]
    #[allow(clippy::single_range_in_vec_init)] // a one-range request is the case under test
    fn compact_sizes_and_signed_offsets_map_to_their_media_samples() {
        let words = |xs: &[u32]| xs.iter().flat_map(|x| x.to_be_bytes()).collect::<Vec<_>>();
        let mut sizes = words(&[4, 2]); // Four bits per sample, two samples.
        sizes.push(0x23);
        let mut table = full_box(b"stz2", 0, 0, &sizes);
        let mut offsets = words(&[1]);
        w64(&mut offsets, 100);
        table.extend(full_box(b"co64", 0, 0, &offsets));
        table.extend(full_box(b"stsc", 0, 0, &words(&[1, 1, 2, 1])));
        table.extend(full_box(b"stts", 0, 0, &words(&[1, 2, 10])));
        table.extend(full_box(
            b"ctts",
            1,
            0,
            &words(&[2, 1, 2, 1, (-2i32) as u32]),
        ));
        table.extend(full_box(b"stss", 0, 0, &words(&[1, 1])));
        let all: Vec<std::ops::Range<u64>> = vec![100..105];
        let rows = samples(&table, 3, &all).unwrap();
        let values: Vec<_> = rows
            .iter()
            .map(|s| (s.file, s.src, s.size, s.dur, s.cts, s.key))
            .collect();
        assert_eq!(
            values,
            [(3, 100, 2, 10, 2, true), (3, 102, 3, 10, -2, false)]
        );
        let short: Vec<std::ops::Range<u64>> = vec![100..104];
        assert!(samples(&table, 3, &short).is_err());
        assert!(samples(&table[..table.len() - 1], 3, &all).is_err());
    }

    fn movie_lane(payload: &[u8; 2], wide: bool, valid: bool) -> Vec<u8> {
        let mut file = boxed(b"mdat", vec![payload[0]]);
        file.extend(boxed(b"free", vec![0; 2]));
        let second = file.len() as u64 + 8;
        file.extend(boxed(b"mdat", vec![payload[1]]));
        let mut table = 2u32.to_be_bytes().to_vec();
        for off in [if valid { 8 } else { 1 }, second] {
            if wide {
                w64(&mut table, off);
            } else {
                w32(&mut table, off as u32);
            }
        }
        let chunks = full_box(if wide { b"co64" } else { b"stco" }, 0, 0, &table);
        let scale = if wide { 48_000 } else { 1_000 };
        let mut trak = tkhd(1, scale.into(), None, false);
        let mut edit = Vec::new();
        for value in [1, scale, 1024, 0x00010000] {
            w32(&mut edit, value);
        }
        trak.extend(boxed(b"edts", full_box(b"elst", 0, 0, &edit)));
        trak.extend(boxed(b"mdia", boxed(b"minf", boxed(b"stbl", chunks))));
        let mut headers = mvhd(scale, scale.into());
        headers.extend(boxed(b"trak", trak));
        file.extend(boxed(b"moov", headers));
        file
    }

    #[test]
    fn optional_audio_distinguishes_an_init_segment_from_recorded_media() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("audio.m4a");
        let mut bytes = boxed(b"moov", boxed(b"mvex", vec![]));
        bytes.extend(boxed(b"mdat", vec![]));
        std::fs::write(&file, &bytes).unwrap();
        assert!(!has_media_data(&file).unwrap());
        bytes.extend(boxed(b"mdat", vec![1]));
        std::fs::write(&file, bytes).unwrap();
        assert!(has_media_data(&file).unwrap());
        std::fs::write(&file, movie_lane(b"ab", false, true)).unwrap();
        assert!(has_media_data(&file).unwrap());
    }

    #[test]
    fn merge_relocates_both_offset_widths_and_preserves_presentation_edits() {
        let dir = tempfile::tempdir().unwrap();
        let a = dir.path().join("video.mp4");
        let b = dir.path().join("audio.m4a");
        let out = dir.path().join("joined.mp4");
        std::fs::write(&a, movie_lane(b"ab", false, true)).unwrap();
        std::fs::write(&b, movie_lane(b"cd", true, true)).unwrap();
        super::super::merge(&[&a, &b], &out).unwrap();
        let bytes = std::fs::read(&out).unwrap();
        assert_eq!(child(&bytes, b"mdat").unwrap(), b"abcd");
        let moov = child(&bytes, b"moov").unwrap();
        let tracks: Vec<_> = children(moov)
            .map(Result::unwrap)
            .filter(|(name, _)| *name == b"trak")
            .collect();
        assert_eq!(tracks.len(), 2);
        for (i, (_, track)) in tracks.into_iter().enumerate() {
            let tkhd = child(track, b"tkhd").unwrap();
            assert_eq!(r32(tkhd, 20), i as u32 + 1);
            assert_eq!(r64(tkhd, 28), 48_000);
            let edit = child(child(track, b"edts").unwrap(), b"elst").unwrap();
            assert_eq!(r64(edit, 8), 48_000);
            assert_eq!(r64(edit, 16), 1024);
            let mut offsets = track;
            for name in [b"mdia", b"minf", b"stbl", b"co64"] {
                offsets = child(offsets, name).unwrap();
            }
            for (j, offset) in offsets[8..].as_chunks::<8>().0.iter().enumerate() {
                assert_eq!(bytes[r64(offset, 0) as usize], b"abcd"[i * 2 + j]);
            }
        }
        std::fs::write(&a, movie_lane(b"ef", false, false)).unwrap();
        assert!(super::super::merge(&[&a, &b], &out).is_err());
        assert_eq!(std::fs::read(out).unwrap(), bytes);
    }
}
