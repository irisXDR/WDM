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

use super::{
    ac3_at, audio_entry, boxed, esds, h264_dims, hdlr, isom, mpa_at, stsd, visual_entry, Bits,
    Sample, Track, AAC_RATES,
};
use std::fs::File;
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::ops::Range;
use std::path::Path;
use tempfile::NamedTempFile;

mod eac3;

fn invalid(reason: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, reason)
}

#[derive(Default)]
struct Lane {
    config: Vec<u8>,
    description: Vec<u8>,
    dimensions: Option<(u32, u32)>,
    samples: Vec<Sample>,
    first: u32,
    last: u32,
    default_duration: u32,
}

impl Lane {
    fn configure(&mut self, video: bool, data: Vec<u8>) -> io::Result<()> {
        if self.config == data && !self.config.is_empty() {
            return Ok(());
        }
        if !self.samples.is_empty() {
            return Err(invalid("FLV codec configuration changed"));
        }
        self.description = if video {
            if data.len() < 8 || data[0] != 1 || data[5] & 31 == 0 {
                return Err(invalid("Invalid FLV AVC configuration"));
            }
            let n = usize::from(u16::from_be_bytes([data[6], data[7]]));
            let (w, h) = data
                .get(8..8 + n)
                .and_then(h264_dims)
                .ok_or_else(|| invalid("Invalid AVC dimensions"))?;
            if w > 65535 || h > 65535 {
                return Err(invalid("Unsupported AVC dimensions"));
            }
            self.dimensions = Some((w << 16, h << 16));
            self.default_duration = 33;
            stsd(visual_entry(b"avc1", w, h, boxed(b"avcC", data.clone())))
        } else {
            if data.len() < 2 || data.len() > 64 || data[0] >> 3 != 2 {
                return Err(invalid("Unsupported FLV AAC configuration"));
            }
            let rate = AAC_RATES
                .get(usize::from(((data[0] & 7) << 1) | (data[1] >> 7)))
                .copied()
                .ok_or_else(|| invalid("Unsupported AAC frequency"))?;
            let channels = (data[1] >> 3) & 15;
            let channels = match channels {
                1..=6 => channels,
                7 => 8,
                _ => return Err(invalid("Unsupported AAC channel layout")),
            };
            self.default_duration = (1_024_000 + rate / 2) / rate;
            stsd(audio_entry(
                b"mp4a",
                channels.into(),
                rate,
                esds(0x40, &data),
            ))
        };
        self.config = data;
        Ok(())
    }

    fn sample(&mut self, src: u64, size: u32, dts: u32, cts: i64, key: bool) -> io::Result<()> {
        if size == 0 || self.description.is_empty() {
            return Err(invalid("FLV sample missing codec configuration or data"));
        }
        if let Some(prev) = self.samples.last_mut() {
            prev.dur = dts
                .checked_sub(self.last)
                .filter(|d| *d > 0)
                .ok_or_else(|| invalid("Invalid FLV decode timestamps"))?;
            self.default_duration = prev.dur;
        } else {
            self.first = dts;
        }
        self.last = dts;
        self.samples.push(Sample {
            src,
            file: 0,
            size,
            dur: self.default_duration,
            cts,
            key,
        });
        Ok(())
    }

    fn track(self, start: u32, id: u32) -> Track {
        Track {
            track_id: id,
            timescale: 1000,
            duration: 0,
            wh: self.dimensions,
            hdlr: hdlr(self.dimensions.is_some()),
            stsd: self.description,
            samples: self.samples,
            src: 0,
            delay: u64::from(self.first - start),
            edits: Vec::new(),
            fragment_decodes: Vec::new(),
        }
    }
}

fn u24(data: &[u8]) -> u32 {
    u32::from_be_bytes([0, data[0], data[1], data[2]])
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum FramedCodec {
    Mp3,
    Ac3,
    Eac3,
}

#[derive(Eq, PartialEq)]
enum AudioFormat {
    Mp3 {
        rate: u32,
        channels: u16,
        object: u8,
    },
    Ac3 {
        rate: u32,
        channels: u16,
        dac3: [u8; 3],
    },
    Eac3 {
        rate: u32,
        programs: Vec<eac3::Program>,
    },
}

impl AudioFormat {
    fn rate(&self) -> u32 {
        match self {
            Self::Mp3 { rate, .. } | Self::Ac3 { rate, .. } | Self::Eac3 { rate, .. } => *rate,
        }
    }

    fn description(&self, peak_kbps: u16, joc_complexity: Option<u8>) -> Vec<u8> {
        match *self {
            Self::Mp3 {
                rate,
                channels,
                object,
            } => stsd(audio_entry(b"mp4a", channels, rate, esds(object, &[]))),
            Self::Ac3 {
                rate,
                channels,
                dac3,
            } => stsd(audio_entry(
                b"ac-3",
                channels,
                rate,
                boxed(b"dac3", dac3.to_vec()),
            )),
            Self::Eac3 { rate, ref programs } => {
                eac3::description(rate, programs, peak_kbps, joc_complexity)
            }
        }
    }
}

struct AudioFrame {
    len: u32,
    ticks: u32,
    format: AudioFormat,
}

fn framed_audio_header(codec: FramedCodec, head: &[u8; 8]) -> Option<AudioFrame> {
    let (len, ticks, format) = match codec {
        FramedCodec::Mp3 => {
            if (head[1] >> 1) & 3 != 1 {
                return None;
            }
            let (len, ticks, rate, channels) = mpa_at(head)?;
            let object = if (head[1] >> 3) & 3 == 2 { 0x69 } else { 0x6b };
            (
                len,
                ticks,
                AudioFormat::Mp3 {
                    rate,
                    channels,
                    object,
                },
            )
        }
        FramedCodec::Ac3 => {
            if head[5] >> 3 > 10 {
                return None;
            }
            let (len, rate, channels, dac3) = ac3_at(head)?;
            (
                len,
                1536,
                AudioFormat::Ac3 {
                    rate,
                    channels,
                    dac3,
                },
            )
        }
        FramedCodec::Eac3 => return None,
    };
    Some(AudioFrame {
        len: len as u32,
        ticks,
        format,
    })
}

#[derive(Default)]
struct FramedAudio {
    format: Option<AudioFormat>,
    samples: Vec<Sample>,
    first_ms: u32,
    // (presentation start, media start) in audio sample-clock ticks.
    spans: Vec<(u64, u64)>,
    media_ticks: u64,
    peak_kbps: u16,
    joc_complexity: Option<u8>,
    eac3_blocks: u32,
    eac3_pending: Vec<Range<u64>>,
    eac3_payloads: Option<BufWriter<NamedTempFile>>,
}

impl FramedAudio {
    fn read_frames(
        &mut self,
        input: &mut (impl Read + Seek),
        end: u64,
        dts: u32,
        codec: FramedCodec,
        work_dir: &Path,
    ) -> io::Result<()> {
        let start = input.stream_position()?;
        if start == end {
            return Err(invalid("Empty FLV coded audio tag"));
        }
        if codec == FramedCodec::Eac3 {
            return self.read_eac3(input, start, end, dts, work_dir);
        }
        loop {
            let offset = input.stream_position()?;
            if end - offset < 8 {
                return Err(invalid("Truncated audio frame in FLV tag"));
            }
            let mut header = [0; 8];
            input.read_exact(&mut header)?;
            let AudioFrame { len, ticks, format } = framed_audio_header(codec, &header)
                .ok_or_else(|| invalid("Invalid or unsupported FLV audio frame"))?;
            let next = offset + u64::from(len);
            if next > end {
                return Err(invalid("FLV tag cuts an audio frame short"));
            }
            input.seek(SeekFrom::Start(next))?;
            let rate = format.rate();
            self.configure(format)?;
            if offset == start {
                self.anchor(dts, rate)?;
            }
            self.sample(0, offset, next, ticks);
            if next == end {
                return Ok(());
            }
        }
    }

    fn read_eac3(
        &mut self,
        input: &mut (impl Read + Seek),
        start: u64,
        end: u64,
        dts: u32,
        work_dir: &Path,
    ) -> io::Result<()> {
        let mut set = eac3::FrameSet::default();
        let mut set_start = start;
        let mut sample_start = start;
        loop {
            let offset = input.stream_position()?;
            let next = if offset == end {
                None
            } else {
                Some(eac3::Frame::read(input, offset, end)?)
            };
            // A new independent substream 0 ends the previous set of concurrent frames.
            if offset != start && next.as_ref().is_none_or(eac3::Frame::starts_set) {
                let rate = set.rate;
                self.configure(AudioFormat::Eac3 {
                    rate,
                    programs: std::mem::take(&mut set.programs),
                })?;
                if set_start == start {
                    self.anchor(dts, rate)?;
                }
                let ticks = set.blocks * 256;
                let kbps =
                    ((offset - set_start) * 8 * u64::from(rate)).div_ceil(u64::from(ticks) * 1000);
                self.peak_kbps = self.peak_kbps.max(kbps.min(8191) as u16);
                self.joc_complexity = self.joc_complexity.max(set.joc_complexity);
                set_start = offset;
                self.eac3_blocks += set.blocks;
                if self.eac3_blocks > 6 {
                    return Err(invalid("Invalid Enhanced AC-3 sample duration"));
                }
                if self.eac3_blocks == 6 {
                    self.eac3_sample(input, sample_start..offset, work_dir)?;
                    sample_start = offset;
                    self.eac3_blocks = 0;
                }
            }
            let Some(frame) = next else {
                if sample_start < end {
                    self.eac3_pending.push(sample_start..end);
                }
                return Ok(());
            };
            set.push(frame)?;
        }
    }

    fn eac3_sample(
        &mut self,
        input: &mut (impl Read + Seek),
        range: Range<u64>,
        work_dir: &Path,
    ) -> io::Result<()> {
        if self.eac3_pending.is_empty() {
            self.sample(0, range.start, range.end, 1536);
            return Ok(());
        }
        // An MP4 sample needs one contiguous payload, even when FLV split it across tags.
        self.eac3_pending.push(range);
        if self.eac3_payloads.is_none() {
            self.eac3_payloads = Some(BufWriter::new(NamedTempFile::new_in(work_dir)?));
        }
        let out = self.eac3_payloads.as_mut().unwrap();
        let resume_at = input.stream_position()?;
        let start = out.stream_position()?;
        let mut end = start;
        for range in self.eac3_pending.drain(..) {
            input.seek(SeekFrom::Start(range.start))?;
            let size = range.end - range.start;
            if io::copy(&mut (&mut *input).take(size), out)? != size {
                return Err(invalid("Truncated Enhanced AC-3 sample payload"));
            }
            end += size;
        }
        input.seek(SeekFrom::Start(resume_at))?;
        self.sample(1, start, end, 1536);
        Ok(())
    }

    fn configure(&mut self, format: AudioFormat) -> io::Result<()> {
        match &self.format {
            Some(saved) if *saved != format => Err(invalid("FLV audio configuration changed")),
            Some(_) => Ok(()),
            None => {
                self.format = Some(format);
                Ok(())
            }
        }
    }

    fn sample(&mut self, file: usize, start: u64, end: u64, ticks: u32) {
        self.samples.push(Sample {
            src: start,
            file,
            size: (end - start) as u32,
            dur: ticks,
            cts: 0,
            key: true,
        });
        self.media_ticks += u64::from(ticks);
    }

    fn anchor(&mut self, dts: u32, rate: u32) -> io::Result<()> {
        if let Some(&(start, media)) = self.spans.last() {
            let ticks = u64::from(
                dts.checked_sub(self.first_ms)
                    .ok_or_else(|| invalid("Invalid FLV decode timestamps"))?,
            ) * u64::from(rate)
                / 1000;
            let expected = start + self.media_ticks - media + u64::from(self.eac3_blocks) * 256;
            let rounding = u64::from(rate.div_ceil(1000));
            if ticks + rounding < expected {
                return Err(invalid("Overlapping FLV audio frames"));
            }
            if ticks > expected + rounding {
                if self.eac3_blocks != 0 {
                    return Err(invalid("Gap inside an Enhanced AC-3 sample"));
                }
                self.spans.push((ticks, self.media_ticks));
            }
        } else {
            self.first_ms = dts;
            self.spans.push((0, 0));
        }
        Ok(())
    }

    fn track(self, origin_ms: u32, id: u32) -> Option<Track> {
        let fmt = self.format?;
        let delay = u64::from(self.first_ms - origin_ms) * u64::from(fmt.rate()) / 1000;
        let mut edits = Vec::new();
        if self.spans.len() > 1 {
            let mut cursor = 0;
            for (index, &(time, media)) in self.spans.iter().enumerate() {
                let time = time + delay;
                let next = self
                    .spans
                    .get(index + 1)
                    .map_or(self.media_ticks, |span| span.1);
                if time > cursor {
                    edits.push((time - cursor, -1));
                }
                edits.push((next - media, media as i64));
                cursor = time + next - media;
            }
        }
        Some(Track {
            track_id: id,
            timescale: fmt.rate(),
            duration: self.media_ticks,
            wh: None,
            hdlr: hdlr(false),
            stsd: fmt.description(self.peak_kbps, self.joc_complexity),
            samples: self.samples,
            src: 0,
            delay,
            edits,
            fragment_decodes: Vec::new(),
        })
    }
}

fn open_tags(input: &Path) -> io::Result<BufReader<File>> {
    let mut r = BufReader::new(File::open(input)?);
    let mut header = [0; 9];
    r.read_exact(&mut header)?;
    let offset = u32::from_be_bytes(header[5..9].try_into().unwrap());
    if &header[..4] != b"FLV\x01" || offset < 9 {
        return Err(invalid("Invalid FLV header"));
    }
    r.seek(SeekFrom::Start(offset.into()))?;
    let mut prev = [0; 4];
    r.read_exact(&mut prev)?;
    if prev != [0; 4] {
        return Err(invalid("Invalid initial FLV tag size"));
    }
    Ok(r)
}

struct Tag {
    header: [u8; 11],
    len: u32,
    time: u32,
}

impl Tag {
    fn previous_size(&self, input: &mut impl Read) -> io::Result<[u8; 4]> {
        let mut previous = [0; 4];
        input.read_exact(&mut previous)?;
        if u32::from_be_bytes(previous) != self.len + 11 {
            return Err(invalid("Invalid FLV tag length"));
        }
        Ok(previous)
    }
}

fn next_track_tag(input: &mut BufReader<File>, kind: u8) -> io::Result<Option<Tag>> {
    while !input.fill_buf()?.is_empty() {
        let mut header = [0; 11];
        input.read_exact(&mut header)?;
        let len = u24(&header[1..4]);
        let time = u24(&header[4..7]) | u32::from(header[7]) << 24;
        let tag = Tag { header, len, time };
        if header[0] == kind {
            return Ok(Some(tag));
        }
        input.seek(SeekFrom::Current(i64::from(len)))?;
        tag.previous_size(input)?;
    }
    Ok(None)
}

/// Interleave existing FLV video and audio tags using their shared decode clock.
/// The original script metadata belongs to each separate input.
pub(crate) fn join_tracks(
    video: &Path,
    audio: &Path,
    output: &Path,
    cancelled: impl Fn() -> bool,
) -> io::Result<u64> {
    let mut video = open_tags(video)?;
    let mut audio = open_tags(audio)?;
    let mut out = BufWriter::new(File::create(output)?);
    let header = b"FLV\x01\x05\0\0\0\x09\0\0\0\0";
    out.write_all(header)?;
    let mut pending_video = next_track_tag(&mut video, 9)?;
    let mut pending_audio = next_track_tag(&mut audio, 8)?;
    if pending_video.is_none() || pending_audio.is_none() {
        return Err(invalid("Missing selected FLV track"));
    }
    let mut bytes = header.len() as u64;
    while pending_video.is_some() || pending_audio.is_some() {
        if cancelled() {
            return Err(io::Error::new(
                io::ErrorKind::Interrupted,
                "FLV assembly cancelled",
            ));
        }
        let video_first = pending_video.as_ref().is_some_and(|tag| {
            pending_audio
                .as_ref()
                .is_none_or(|audio| tag.time <= audio.time)
        });
        let (pending, source, kind) = if video_first {
            (&mut pending_video, &mut video, 9)
        } else {
            (&mut pending_audio, &mut audio, 8)
        };
        let tag = pending.take().unwrap();
        out.write_all(&tag.header)?;
        if io::copy(&mut source.by_ref().take(u64::from(tag.len)), &mut out)? != u64::from(tag.len)
        {
            return Err(invalid("Truncated FLV tag"));
        }
        out.write_all(&tag.previous_size(source)?)?;
        bytes += u64::from(tag.len) + 15;
        *pending = next_track_tag(source, kind)?;
    }
    out.flush()?;
    Ok(bytes)
}

enum AudioTag {
    Aac(u8),
    Framed(FramedCodec),
    Marker,
}

fn audio_tag(input: &mut impl Read) -> io::Result<AudioTag> {
    let mut flags = [0];
    input.read_exact(&mut flags)?;
    Ok(match flags[0] >> 4 {
        2 | 14 => AudioTag::Framed(FramedCodec::Mp3),
        10 => {
            let mut packet = [0];
            input.read_exact(&mut packet)?;
            AudioTag::Aac(packet[0])
        }
        9 => {
            let mut fourcc = [0; 4];
            input.read_exact(&mut fourcc)?;
            let packet = flags[0] & 15;
            let codec = match &fourcc {
                b".mp3" => FramedCodec::Mp3,
                b"ac-3" => FramedCodec::Ac3,
                b"ec-3" => FramedCodec::Eac3,
                b"mp4a" if packet <= 1 => return Ok(AudioTag::Aac(packet)),
                b"mp4a" if matches!(packet, 2 | 4) => return Ok(AudioTag::Marker),
                _ => return Err(invalid("Unsupported enhanced FLV audio codec")),
            };
            match packet {
                1 => AudioTag::Framed(codec),
                0 | 2 | 4 => AudioTag::Marker,
                _ => return Err(invalid("Unsupported enhanced FLV audio packet")),
            }
        }
        _ => return Err(invalid("Unsupported FLV audio codec for MP4")),
    })
}

fn configure_packet(
    input: &mut impl Read,
    lane: &mut Lane,
    video: bool,
    len: u32,
) -> io::Result<()> {
    if len > 1024 * 1024 {
        return Err(invalid("FLV codec configuration is too large"));
    }
    let mut config = vec![0; len as usize];
    input.read_exact(&mut config)?;
    lane.configure(video, config)
}

/// Copy supported FLV access units into an indexed MP4 without decoding them.
pub(crate) fn convert(input: &Path, output: &Path, live_recording: bool) -> io::Result<u64> {
    let mut r = open_tags(input)?;
    let work_dir = input
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let (mut video, mut audio) = (Lane::default(), Lane::default());
    let mut framed = FramedAudio::default();
    while !r.fill_buf()?.is_empty() {
        let mut tag = [0; 11];
        r.read_exact(&mut tag)?;
        let len = u24(&tag[1..4]);
        let dts = u24(&tag[4..7]) | u32::from(tag[7]) << 24;
        let data_start = r.stream_position()?;
        let end = data_start + u64::from(len);
        match tag[0] {
            9 if len >= 5 => {
                let mut info = [0; 5];
                r.read_exact(&mut info)?;
                if info[0] & 15 != 7 {
                    return Err(invalid("FLV conversion supports AVC video"));
                }
                match info[1] {
                    0 => configure_packet(&mut r, &mut video, true, len - 5)?,
                    1 => {
                        let cts = (u24(&info[2..]) << 8) as i32 >> 8;
                        video.sample(
                            data_start + 5,
                            len - 5,
                            dts,
                            cts.into(),
                            info[0] >> 4 == 1,
                        )?;
                    }
                    2 => {}
                    _ => return Err(invalid("Unknown FLV video packet type")),
                }
            }
            8 => {
                let kind = audio_tag(&mut r.by_ref().take(u64::from(len)))?;
                let current = r.stream_position()?;
                match kind {
                    AudioTag::Aac(packet) if framed.format.is_none() => {
                        let size = (end - current) as u32;
                        match packet {
                            0 => configure_packet(&mut r, &mut audio, false, size)?,
                            1 => audio.sample(current, size, dts, 0, true)?,
                            _ => return Err(invalid("Unknown FLV AAC packet type")),
                        }
                    }
                    AudioTag::Framed(codec) if audio.description.is_empty() => {
                        framed.read_frames(&mut r, end, dts, codec, work_dir)?;
                    }
                    AudioTag::Marker => {}
                    _ => return Err(invalid("FLV audio codec changed")),
                }
            }
            18 => {}
            _ => return Err(invalid("Unsupported FLV tag")),
        }
        r.seek(SeekFrom::Start(end))?;
        Tag {
            header: tag,
            len,
            time: dts,
        }
        .previous_size(&mut r)?;
    }
    if framed.eac3_blocks != 0 {
        if !live_recording || framed.samples.is_empty() {
            return Err(invalid("Incomplete Enhanced AC-3 sample"));
        }
        // A live fragment boundary can leave fewer than six blocks in the final MP4 sample.
        framed
            .spans
            .retain(|&(_, media)| media < framed.media_ticks);
    }
    let mut extra = framed.eac3_payloads.take();
    let mut inputs = vec![input];
    if let Some(payloads) = &mut extra {
        payloads.flush()?;
        inputs.push(payloads.get_ref().path());
    }
    let lanes = [video, audio];
    let start = lanes
        .iter()
        .filter(|l| !l.samples.is_empty())
        .map(|l| l.first)
        .chain(framed.format.as_ref().map(|_| framed.first_ms))
        .min()
        .ok_or_else(|| invalid("No media samples in FLV"))?;
    let mut tracks: Vec<_> = lanes
        .into_iter()
        .filter(|l| !l.samples.is_empty())
        .enumerate()
        .map(|(i, l)| l.track(start, i as u32 + 1))
        .collect();
    if let Some(track) = framed.track(start, tracks.len() as u32 + 1) {
        tracks.push(track);
    }
    isom::write(&tracks, &inputs, output).map_err(|e| io::Error::other(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn convert(input: &Path, output: &Path) -> io::Result<u64> {
        super::convert(input, output, false)
    }

    fn tagged_audio(tags: &[(u32, &[u8])]) -> Vec<u8> {
        let mut bytes = b"FLV\x01\x04\0\0\0\x09\0\0\0\0".to_vec();
        for &(dts, tag) in tags {
            let len = tag.len() as u32;
            let timestamp = dts.to_be_bytes();
            bytes.push(8);
            bytes.extend(&len.to_be_bytes()[1..]);
            bytes.extend(&timestamp[1..]);
            bytes.extend([timestamp[0], 0, 0, 0]);
            bytes.extend(tag);
            bytes.extend((len + 11).to_be_bytes());
        }
        bytes
    }

    #[test]
    fn indexes_each_mp3_frame_and_retains_audio_gaps() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.flv");
        let output = folder.path().join("output.mp4");
        let mut frame = vec![0; 417];
        frame[..4].copy_from_slice(&[0xff, 0xfb, 0x90, 0x64]);
        let first = [&[0x2f][..], &frame, &frame].concat();
        let second = [&b"\x91.mp3"[..], &frame].concat();
        std::fs::write(&source, tagged_audio(&[(0, &first), (100, &second)])).unwrap();
        convert(&source, &output).unwrap();
        let parsed = isom::parse(&output, 0).unwrap();
        let track = &parsed[0];
        assert_eq!(track.timescale, 44100);
        assert_eq!(track.samples.len(), 3);
        assert!(track
            .samples
            .iter()
            .all(|sample| sample.dur == 1152 && sample.size == 417));
        assert_eq!(track.edits, [(2304, 0), (2106, -1), (1152, 2304)]);
    }

    #[test]
    fn groups_enhanced_ac3_blocks_and_rejects_an_incomplete_sample() {
        let folder = tempfile::tempdir().unwrap();
        let source = folder.path().join("source.flv");
        let output = folder.path().join("output.mp4");
        let mut frame = vec![0; 256];
        // 48 kHz, three blocks, mode 7 plus LFE, bitstream ID 16.
        frame[..6].copy_from_slice(&[0x0b, 0x77, 0, 127, 0x2f, 0x80]);
        let full = [&b"\x91ec-3"[..], &frame, &frame].concat();
        std::fs::write(&source, tagged_audio(&[(0, &full)])).unwrap();
        convert(&source, &output).unwrap();
        let tracks = isom::parse(&output, 0).unwrap();
        assert_eq!(
            (tracks[0].samples[0].size, tracks[0].samples[0].dur),
            (512, 1536)
        );
        assert!(tracks[0].stsd.windows(4).any(|window| window == b"dec3"));
        let prefix = &full[..full.len() - frame.len()];
        std::fs::write(&source, tagged_audio(&[(0, prefix), (16, prefix)])).unwrap();
        convert(&source, &output).unwrap();
        let track = &isom::parse(&output, 0).unwrap()[0];
        let entry = &track.samples[0];
        assert_eq!((entry.dur, entry.size), (1536, 512));
        let mp4 = std::fs::read(&output).unwrap();
        assert_eq!(
            &mp4[entry.src as usize..entry.src as usize + 512],
            &frame.repeat(2)
        );
        assert_eq!(std::fs::read_dir(folder.path()).unwrap().count(), 2);
        std::fs::write(&source, tagged_audio(&[(0, prefix), (30, prefix)])).unwrap();
        assert!(convert(&source, &output)
            .unwrap_err()
            .to_string()
            .contains("Gap inside"));
        std::fs::write(&source, tagged_audio(&[(0, prefix)])).unwrap();
        assert!(convert(&source, &folder.path().join("incomplete.mp4")).is_err());
    }

    #[test]
    fn keeps_eac3_substreams_in_each_mp4_sample_and_describes_their_services() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.flv");
        let output = dir.path().join("output.mp4");
        let mut main = vec![0; 256];
        let mut rear = vec![0; 128];
        let mut commentary = vec![0; 128];
        // Three-block I0 (5.1), D0 (rear surrounds), and I1 (mono visual description).
        main[..8].copy_from_slice(&[0x0b, 0x77, 0, 127, 0x2f, 0x80, 0, 0]);
        rear[..9].copy_from_slice(&[0x0b, 0x77, 0x40, 63, 0x2c, 0x80, 0x11, 0xa0, 0]);
        commentary[..8].copy_from_slice(&[0x0b, 0x77, 8, 63, 0x22, 0x80, 0x0b, 0]);
        let sample = [&main[..], &rear, &commentary].repeat(2).concat();
        let tag = [&b"\x91ec-3"[..], &sample, &sample].concat();
        std::fs::write(&source, tagged_audio(&[(0, &tag)])).unwrap();
        convert(&source, &output).unwrap();
        let tracks = isom::parse(&output, 0).unwrap();
        let track = &tracks[0];
        assert_eq!(track.timescale, 48000);
        assert_eq!(track.samples.len(), 2);
        let mp4 = std::fs::read(&output).unwrap();
        for entry in &track.samples {
            assert_eq!(entry.dur, 1536);
            assert_eq!(entry.size as usize, sample.len());
            let position = entry.src as usize;
            assert_eq!(&mp4[position..position + entry.size as usize], &sample);
        }
        let dec3 = track
            .stsd
            .windows(4)
            .position(|bytes| bytes == b"dec3")
            .unwrap();
        assert_eq!(
            &track.stsd[dec3 + 4..],
            &[0x08, 0x01, 0x20, 0x0f, 0x02, 0x02, 0x20, 0xb2, 0x00]
        );

        let missing = [&b"\x91ec-3"[..], &main, &commentary, &main, &commentary].concat();
        let mut mismatched = rear;
        mismatched[4] |= 0x10; // Six blocks in D0, three in I0.
        let bad_timing = [&b"\x91ec-3"[..], &main, &mismatched, &commentary].concat();
        std::fs::write(&source, tagged_audio(&[(0, &tag), (64, &missing)])).unwrap();
        assert!(convert(&source, &output)
            .unwrap_err()
            .to_string()
            .contains("configuration changed"));
        std::fs::write(&source, tagged_audio(&[(0, &bad_timing)])).unwrap();
        assert!(convert(&source, &output)
            .unwrap_err()
            .to_string()
            .contains("substream timing"));
    }

    #[test]
    fn finishes_a_live_eac3_recording_at_the_last_complete_sample() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("live.flv");
        let output = dir.path().join("recording.mp4");
        let mut frame = vec![0; 256];
        frame[..6].copy_from_slice(&[0x0b, 0x77, 0, 127, 0x2f, 0x80]);
        let full = [&b"\x91ec-3"[..], &frame, &frame].concat();
        let partial = [&b"\x91ec-3"[..], &frame].concat();
        std::fs::write(&source, tagged_audio(&[(0, &full), (100, &partial)])).unwrap();
        assert!(convert(&source, &output).is_err());
        super::convert(&source, &output, true).unwrap();
        let track = &isom::parse(&output, 0).unwrap()[0];
        assert_eq!(track.samples.len(), 1);
        assert_eq!(track.samples[0].dur, 1536);
        assert!(track.edits.is_empty());

        std::fs::write(&source, tagged_audio(&[(0, &partial)])).unwrap();
        assert!(super::convert(&source, &output, true).is_err());
    }

    #[test]
    fn signals_atmos_when_enhanced_ac3_declares_joint_object_coding() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source.flv");
        let output = dir.path().join("output.mp4");
        let mut plain = vec![0; 256];
        plain[..6].copy_from_slice(&[0x0b, 0x77, 0, 127, 0x3f, 0x80]);
        let mut joc = plain.clone();
        // Extension type A carries a complexity index of 16.
        joc[6..10].copy_from_slice(&[0x04, 0x10, 0x11, 0x00]);
        let first = [&b"\x91ec-3"[..], &plain].concat();
        let second = [&b"\x91ec-3"[..], &joc].concat();
        std::fs::write(&source, tagged_audio(&[(0, &first), (32, &second)])).unwrap();
        convert(&source, &output).unwrap();
        let tracks = isom::parse(&output, 0).unwrap();
        let stsd = &tracks[0].stsd;
        let dec3 = stsd.windows(4).position(|bytes| bytes == b"dec3").unwrap();
        assert_eq!(&stsd[dec3 + 4..], &[0x02, 0x00, 0x20, 0x0f, 0x00, 1, 16]);
        let mp4 = std::fs::read(&output).unwrap();
        let ftyp_size = u32::from_be_bytes(mp4[..4].try_into().unwrap()) as usize;
        assert!(mp4[16..ftyp_size]
            .as_chunks::<4>().0.iter()
            .any(|brand| brand == b"dby1"));
    }

    #[test]
    fn indexes_aac_payload_and_rejects_truncated_tags() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("audio.flv");
        let out = dir.path().join("audio.mp4");
        let mut bytes = b"FLV\x01\x04\x00\x00\x00\x09\x00\x00\x00\x00".to_vec();
        for (dts, tag) in [(0, &[0xaf, 0, 0x12, 0x10][..]), (23, &[0xaf, 1, 1, 2, 3])] {
            bytes.extend([8, 0, 0, tag.len() as u8, 0, 0, dts, 0, 0, 0, 0]);
            bytes.extend(tag);
            bytes.extend((tag.len() as u32 + 11).to_be_bytes());
        }
        std::fs::write(&src, &bytes).unwrap();
        convert(&src, &out).unwrap();
        let tracks = isom::parse(&out, 0).unwrap();
        assert_eq!((tracks.len(), tracks[0].samples.len()), (1, 1));
        let sample = &tracks[0].samples[0];
        let output = std::fs::read(&out).unwrap();
        assert_eq!(
            &output[sample.src as usize..(sample.src + u64::from(sample.size)) as usize],
            &[1, 2, 3]
        );
        bytes.pop();
        std::fs::write(&src, bytes).unwrap();
        let bad = dir.path().join("bad.mp4");
        assert!(convert(&src, &bad).is_err());
        assert!(!bad.exists());
    }
}
