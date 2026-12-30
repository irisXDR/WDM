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

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, Write};
use std::path::Path;

use super::{adts_at, err, id3_at, pes_ts, MuxErr, Unwrap, AAC_RATES, PTS_WRAP, R, TS};

fn io_error(error: std::io::Error) -> MuxErr {
    MuxErr(error.to_string())
}

type Packet = [u8; TS];

fn next_packet(reader: &mut impl Read) -> R<Option<Packet>> {
    let mut packet = [0; TS];
    if reader.read(&mut packet[..1]).map_err(io_error)? == 0 {
        return Ok(None);
    }
    reader.read_exact(&mut packet[1..]).map_err(io_error)?;
    if packet[0] != 0x47 || packet[1] & 0x80 != 0 {
        return err("Invalid MPEG-TS packet");
    }
    Ok(Some(packet))
}

fn pid(packet: &Packet) -> u16 {
    u16::from_be_bytes([packet[1], packet[2]]) & 0x1fff
}

fn starts_payload(packet: &Packet) -> bool {
    packet[1] & 0x40 != 0 && packet[3] & 0x10 != 0
}

fn payload(packet: &Packet) -> Option<&[u8]> {
    let offset = if packet[3] & 0x20 != 0 {
        5 + usize::from(packet[4])
    } else {
        4
    };
    (offset < TS).then(|| &packet[offset..])
}

pub(super) fn crc32(section: &[u8]) -> u32 {
    let mut crc = u32::MAX;
    for byte in section {
        crc ^= u32::from(*byte) << 24;
        for _ in 0..8 {
            crc = (crc << 1) ^ if crc & (1 << 31) != 0 { 0x04c11db7 } else { 0 };
        }
    }
    crc
}

fn section(packet: &Packet, kind: u8) -> Option<&[u8]> {
    if !starts_payload(packet) {
        return None;
    }
    let p = payload(packet)?;
    let section = p.get(1 + usize::from(p[0])..)?;
    if section.len() < 12 || section[0] != kind || section[6..8] != [0, 0] {
        return None;
    }
    let length = usize::from(u16::from_be_bytes([section[1], section[2]]) & 0x0fff);
    let section = section.get(..(3 + length))?;
    (section.len() >= 12 && crc32(section) == 0).then_some(section)
}

fn program_map_pid(packet: &Packet) -> R<u16> {
    let pat =
        section(packet, 0).ok_or_else(|| MuxErr("Unsupported MPEG-TS association table".into()))?;
    let mut programs = pat[8..pat.len() - 4]
        .as_chunks::<4>().0.iter()
        .filter(|entry| entry[0..2] != [0, 0]);
    let entry = programs
        .next()
        .ok_or_else(|| MuxErr("MPEG-TS has no program".into()))?;
    if programs.next().is_some() {
        return err("MPEG-TS audio assembly requires a single program");
    }
    Ok(u16::from_be_bytes([entry[2], entry[3]]) & 0x1fff)
}

fn video_pid(pmt: &[u8]) -> R<u16> {
    if pmt.len() < 16 {
        return err("Invalid MPEG-TS program map");
    }
    let end = pmt.len() - 4;
    let descriptors = usize::from(u16::from_be_bytes([pmt[10], pmt[11]]) & 0x0fff);
    let mut entries = pmt
        .get(12 + descriptors..end)
        .ok_or_else(|| MuxErr("Invalid MPEG-TS program descriptors".into()))?;
    let mut video = None;
    while !entries.is_empty() {
        if entries.len() < 5 {
            return err("Invalid MPEG-TS stream entry");
        }
        match entries[0] {
            0x02 | 0x1b | 0x24 => {
                if video
                    .replace(u16::from_be_bytes([entries[1], entries[2]]) & 0x1fff)
                    .is_some()
                {
                    return err("MPEG-TS audio assembly requires one video stream");
                }
            }
            0x03 | 0x04 | 0x0f | 0x11 | 0x81 | 0x87 => {
                return err("The source transport stream already contains audio");
            }
            _ => {}
        }
        let length = usize::from(u16::from_be_bytes([entries[3], entries[4]]) & 0x0fff);
        entries = entries
            .get(5 + length..)
            .ok_or_else(|| MuxErr("Invalid MPEG-TS stream descriptors".into()))?;
    }
    video.ok_or_else(|| MuxErr("MPEG-TS has no supported video stream".into()))
}

fn packet_times(packet: &Packet) -> Option<(i64, i64)> {
    if !starts_payload(packet) {
        return None;
    }
    let pes = payload(packet)?;
    if !pes.starts_with(&[0, 0, 1]) || pes.len() < 14 || pes[7] & 0x80 == 0 || pes[8] < 5 {
        return None;
    }
    let pts = pes_ts(&pes[9..14]);
    let dts = if pes[7] & 0x40 != 0 && pes[8] >= 10 {
        pes.get(14..19).map(pes_ts)?
    } else {
        pts
    };
    Some((pts, dts))
}

struct Program {
    map: u16,
    video: u16,
    audio: u16,
    start_pts: i64,
}

fn scan(reader: &mut impl Read, mut stopped: impl FnMut() -> bool) -> R<Program> {
    let mut occupied = [false; 8192];
    let mut map = None;
    let mut video = None;
    let mut pts = None;
    let mut count = 0usize;
    while let Some(packet) = next_packet(reader)? {
        count += 1;
        if count.is_multiple_of(1024) && stopped() {
            return err("MPEG-TS assembly interrupted");
        }
        let pid = pid(&packet);
        occupied[pid as usize] = true;
        if pid == 0 && starts_payload(&packet) {
            let entry = program_map_pid(&packet)?;
            if map.replace(entry).is_some_and(|old| old != entry) {
                return err("MPEG-TS program changed during the download");
            }
        }
        if Some(pid) == map && starts_payload(&packet) {
            let pmt = section(&packet, 2)
                .ok_or_else(|| MuxErr("Unsupported MPEG-TS program map".into()))?;
            let entry = video_pid(pmt)?;
            if video.replace(entry).is_some_and(|old| old != entry) {
                return err("MPEG-TS video track changed during the download");
            }
        }
        if Some(pid) == video && pts.is_none() {
            pts = packet_times(&packet).map(|times| times.0);
        }
    }
    let audio = (0x20..0x1fff)
        .rev()
        .find(|&id| !occupied[id as usize])
        .ok_or_else(|| MuxErr("No free MPEG-TS packet identifier for audio".into()))?;
    let Some(((map, video), start_pts)) = map.zip(video).zip(pts) else {
        return err("MPEG-TS has no usable video timeline");
    };
    Ok(Program {
        map,
        video,
        audio,
        start_pts,
    })
}

fn write_packets(
    out: &mut impl Write,
    pid: u16,
    counter: &mut u8,
    bytes: &[u8],
    psi: bool,
) -> R<()> {
    for (index, chunk) in bytes.chunks(TS - 4).enumerate() {
        let mut packet = [0xff; TS];
        packet[0] = 0x47;
        packet[1] = ((pid >> 8) as u8) | if index == 0 { 0x40 } else { 0 };
        packet[2] = pid as u8;
        let spare = TS - 4 - chunk.len();
        packet[3] = (if spare == 0 || psi { 0x10 } else { 0x30 }) | *counter;
        *counter = (*counter + 1) & 15;
        let offset = if spare > 0 && !psi {
            packet[4] = (spare - 1) as u8;
            if spare > 1 {
                packet[5] = 0;
            }
            4 + spare
        } else {
            4
        };
        packet[offset..offset + chunk.len()].copy_from_slice(chunk);
        out.write_all(&packet).map_err(io_error)?;
    }
    Ok(())
}

fn write_map(out: &mut impl Write, program: &Program, counter: &mut u8, packet: &Packet) -> R<()> {
    let pmt = section(packet, 2).ok_or_else(|| MuxErr("Unsupported MPEG-TS program map".into()))?;
    let mut body = pmt[..pmt.len() - 4].to_vec();
    body.extend_from_slice(&[
        0x0f,
        0xe0 | (program.audio >> 8) as u8,
        program.audio as u8,
        0xf0,
        0,
    ]);
    let length = (body.len() + 1) as u16;
    body[1] = (body[1] & 0xf0) | (length >> 8) as u8;
    body[2] = length as u8;
    body[5] = (body[5] & 0xc1) | ((body[5].wrapping_add(2)) & 0x3e);
    body.extend_from_slice(&crc32(&body).to_be_bytes());
    body.insert(0, 0);
    write_packets(out, program.map, counter, &body, true)
}

struct Audio {
    input: BufReader<File>,
    origin: i64,
    anchor: i64,
    samples: i64,
    rate: Option<u32>,
}

impl Audio {
    fn next(&mut self) -> R<Option<(i64, Vec<u8>)>> {
        let mut header = [0; 10];
        loop {
            if self.input.read(&mut header[..1]).map_err(io_error)? == 0 {
                return Ok(None);
            }
            self.input.read_exact(&mut header[1..7]).map_err(io_error)?;
            if let Some(frame) = adts_at(&header[..7]) {
                let rate = AAC_RATES[frame.sfi as usize];
                if self.rate.replace(rate).is_some_and(|old| old != rate) {
                    return err("The AAC sampling rate changed during the download");
                }
                let pts = self.anchor + self.samples * 90_000 / i64::from(rate);
                self.samples += (i64::from(header[6] & 3) + 1) * 1024;
                let mut data = vec![0; frame.len];
                data[..7].copy_from_slice(&header[..7]);
                self.input.read_exact(&mut data[7..]).map_err(io_error)?;
                return Ok(Some((pts, data)));
            }
            self.input.read_exact(&mut header[7..]).map_err(io_error)?;
            if !id3_at(&header) {
                return err("The separate audio rendition is not packed AAC");
            }
            let length = header[6..]
                .iter()
                .fold(0usize, |length, &byte| (length << 7) | byte as usize);
            if length > 1024 * 1024 {
                return err("The packed audio ID3 tag is too large");
            }
            let mut tag = vec![0; length];
            self.input.read_exact(&mut tag).map_err(io_error)?;
            let id = b"com.apple.streaming.transportStreamTimestamp\0";
            if let Some(pts) = tag
                .windows(id.len())
                .position(|bytes| bytes == id)
                .and_then(|index| tag.get(index + id.len()..index + id.len() + 8))
            {
                let pts = i64::from_be_bytes(pts.try_into().unwrap()) & (PTS_WRAP - 1);
                self.anchor = self.origin + (pts - self.origin + PTS_WRAP / 2).rem_euclid(PTS_WRAP)
                    - PTS_WRAP / 2;
                self.samples = 0;
            }
            // A footer exists only in ID3v2.4+; honoring the flag bit on
            // older or malformed tags would eat 10 bytes of audio.
            if header[3] >= 4 && header[5] & 0x10 != 0 {
                self.input.read_exact(&mut header).map_err(io_error)?;
            }
        }
    }
}

fn write_audio(out: &mut impl Write, pid: u16, counter: &mut u8, pts: i64, frame: &[u8]) -> R<()> {
    let pts = pts.rem_euclid(PTS_WRAP);
    let mut pes = Vec::with_capacity(14 + frame.len());
    pes.extend_from_slice(&[0, 0, 1, 0xc0]);
    pes.extend_from_slice(&((8 + frame.len()) as u16).to_be_bytes());
    pes.extend_from_slice(&[
        0x84,
        0x80,
        5,
        0x21 | (((pts >> 30) as u8) << 1),
        (pts >> 22) as u8,
        ((pts >> 14) as u8) | 1,
        (pts >> 7) as u8,
        ((pts << 1) as u8) | 1,
    ]);
    pes.extend_from_slice(frame);
    write_packets(out, pid, counter, &pes, false)
}

/// Combine one single-program MPEG-TS video with packed AAC without transcoding.
pub(crate) fn mux_aac(
    video: &Path,
    audio: &Path,
    output: &Path,
    mut stopped: impl FnMut() -> bool,
) -> R<u64> {
    let mut video = BufReader::with_capacity(128 * 1024, File::open(video).map_err(io_error)?);
    let program = scan(&mut video, &mut stopped)?;
    video.rewind().map_err(io_error)?;
    let mut audio = Audio {
        input: BufReader::new(File::open(audio).map_err(io_error)?),
        origin: program.start_pts,
        anchor: program.start_pts,
        samples: 0,
        rate: None,
    };
    let mut next = audio.next()?;
    if next.is_none() {
        return err("No packed AAC audio frames");
    }
    let mut out = BufWriter::with_capacity(128 * 1024, File::create(output).map_err(io_error)?);
    let (mut maps, mut frames) = (0, 0);
    let mut clock = Unwrap::default();
    while let Some(packet) = next_packet(&mut video)? {
        match pid(&packet) {
            id if id == program.map => {
                if starts_payload(&packet) {
                    write_map(&mut out, &program, &mut maps, &packet)?;
                }
                continue;
            }
            id if id == program.video => {
                if let Some((_, dts)) = packet_times(&packet) {
                    if stopped() {
                        return err("MPEG-TS assembly interrupted");
                    }
                    let dts = clock.at(dts);
                    while next.as_ref().is_some_and(|(pts, _)| *pts <= dts) {
                        let (pts, frame) = next.take().unwrap();
                        write_audio(&mut out, program.audio, &mut frames, pts, &frame)?;
                        next = audio.next()?;
                    }
                }
            }
            _ => {}
        }
        out.write_all(&packet).map_err(io_error)?;
    }
    while let Some((pts, frame)) = next {
        if stopped() {
            return err("MPEG-TS assembly interrupted");
        }
        write_audio(&mut out, program.audio, &mut frames, pts, &frame)?;
        next = audio.next()?;
    }
    out.flush().map_err(io_error)?;
    let file = out.get_ref();
    file.sync_data().map_err(io_error)?;
    Ok(file.metadata().map_err(io_error)?.len())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transport_uses_mpeg_crc_and_preserves_audio_pts_at_wrap() {
        assert_eq!(crc32(b"123456789"), 0x0376_e6e7);
        let frame = vec![2; 300];
        let mut out = Vec::new();
        write_audio(&mut out, 0x1ffe, &mut 15, PTS_WRAP + 9009, &frame).unwrap();
        let first: &Packet = out[..TS].try_into().unwrap();
        let second: &Packet = out[TS..].try_into().unwrap();
        assert_eq!(pid(first), 0x1ffe);
        assert_eq!(pid(second), 0x1ffe);
        assert!(starts_payload(first));
        assert!(!starts_payload(second));
        assert_eq!(first[3] & 15, 15);
        assert_eq!(second[3] & 15, 0);
        assert_eq!(packet_times(first), Some((9009, 9009)));
        assert_eq!(
            [&payload(first).unwrap()[14..], payload(second).unwrap()].concat(),
            frame
        );
    }
}
