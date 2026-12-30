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

//! MPEG-TS -> MP4, natively, with no external tools.
//!
//! The demuxer reads the transport stream (PAT/PMT, PES), turns each
//! elementary stream into MP4 samples (H.264 and HEVC from Annex B to
//! length-prefixed NAL units with an `avcC`/`hvcC` from the parameter sets,
//! AAC with ADTS headers stripped and an `esds` built from them, MP3 and
//! AC-3 frame by frame) and hands the tracks to the MP4 writer in
//! `crate::isom`. Apple's packed-audio renditions (raw ADTS with ID3
//! timestamps) and fragmented-MP4 lanes mix in too, so an HLS video lane and
//! its separate audio lane become one file.

pub(crate) mod flv;
pub(crate) mod pack;

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Write};
use std::path::{Path, PathBuf};

use crate::isom::{self, boxed, full_box, w16, w32, MuxErr, Sample, Track};

type R<T> = Result<T, MuxErr>;
fn err<T>(m: impl Into<String>) -> R<T> {
    Err(MuxErr(m.into()))
}

const TS: usize = 188;
const PTS_WRAP: i64 = 1 << 33;

// ---------------------------------------------------------- detection

/// What a downloaded lane holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Mp4,
    Ts,
    /// Raw ADTS AAC, optionally with ID3 tags (HLS packed audio).
    Adts,
    Unknown,
}

pub fn kind_of(path: &Path) -> Kind {
    let mut b = vec![0u8; 2 * TS + 16];
    let n = File::open(path)
        .and_then(|mut f| f.read(&mut b))
        .unwrap_or(0);
    let b = &b[..n];
    if n >= 8 && &b[4..8] == b"ftyp" {
        return Kind::Mp4;
    }
    if n > TS && b[0] == 0x47 && b[TS] == 0x47 {
        return Kind::Ts;
    }
    if n >= 3 && &b[..3] == b"ID3" {
        return Kind::Adts;
    }
    if n >= 2 && b[0] == 0xFF && b[1] & 0xF6 == 0xF0 {
        return Kind::Adts;
    }
    Kind::Unknown
}

// ------------------------------------------------------------ bits

struct Bits<'a> {
    b: &'a [u8],
    pos: usize,
}

impl<'a> Bits<'a> {
    fn new(b: &'a [u8]) -> Self {
        Bits { b, pos: 0 }
    }
    fn u(&mut self, n: u32) -> u32 {
        let mut v = 0u32;
        for _ in 0..n {
            let byte = self.b.get(self.pos / 8).copied().unwrap_or(0);
            v = (v << 1) | ((byte >> (7 - self.pos % 8)) & 1) as u32;
            self.pos += 1;
        }
        v
    }
    fn skip(&mut self, n: usize) {
        self.pos += n;
    }
    fn ue(&mut self) -> u32 {
        let mut zeros = 0;
        while self.u(1) == 0 && zeros < 32 {
            zeros += 1;
        }
        if zeros == 0 {
            0
        } else {
            ((1u64 << zeros) - 1 + self.u(zeros) as u64) as u32
        }
    }
    fn se(&mut self) -> i32 {
        let k = self.ue() as i64;
        if k % 2 == 1 {
            ((k + 1) / 2) as i32
        } else {
            -(k / 2) as i32
        }
    }
}

/// NAL payload without emulation-prevention bytes (00 00 03).
fn rbsp(nal: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(nal.len());
    let mut zeros = 0;
    for &c in nal {
        if zeros >= 2 && c == 3 {
            zeros = 0;
            continue;
        }
        zeros = if c == 0 { zeros + 1 } else { 0 };
        out.push(c);
    }
    out
}

/// Annex B start-code split.
fn nal_units(es: &[u8]) -> Vec<&[u8]> {
    let mut out = vec![];
    let mut i = 0;
    let mut start: Option<usize> = None;
    while i + 3 <= es.len() {
        if es[i] == 0 && es[i + 1] == 0 && es[i + 2] == 1 {
            if let Some(s) = start {
                let mut e = i;
                while e > s && es[e - 1] == 0 {
                    e -= 1;
                }
                if e > s {
                    out.push(&es[s..e]);
                }
            }
            i += 3;
            start = Some(i);
        } else {
            i += 1;
        }
    }
    if let Some(s) = start {
        if s < es.len() {
            out.push(&es[s..]);
        }
    }
    out
}

// --------------------------------------------------------- H.264 / HEVC

/// Width/height (after cropping) from an H.264 SPS NAL.
pub fn h264_dims(sps: &[u8]) -> Option<(u32, u32)> {
    let r = rbsp(sps.get(1..)?);
    let mut b = Bits::new(&r);
    let profile = b.u(8);
    b.skip(16); // constraint flags + level
    b.ue(); // sps id
    let mut chroma = 1;
    if [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135].contains(&profile) {
        chroma = b.ue();
        if chroma == 3 {
            b.skip(1);
        }
        b.ue();
        b.ue();
        b.skip(1);
        if b.u(1) == 1 {
            for i in 0..(if chroma == 3 { 12 } else { 8 }) {
                if b.u(1) == 1 {
                    let size = if i < 6 { 16 } else { 64 };
                    let (mut last, mut next) = (8i32, 8i32);
                    for _ in 0..size {
                        if next != 0 {
                            next = (last + b.se() + 256) % 256;
                        }
                        last = if next == 0 { last } else { next };
                    }
                }
            }
        }
    }
    b.ue(); // log2_max_frame_num
    match b.ue() {
        0 => {
            b.ue();
        }
        1 => {
            b.skip(1);
            b.se();
            b.se();
            for _ in 0..b.ue() {
                b.se();
            }
        }
        _ => {}
    }
    b.ue(); // max_num_ref_frames
    b.skip(1);
    let w_mbs = b.ue() + 1;
    let h_units = b.ue() + 1;
    let frame_mbs_only = b.u(1);
    if frame_mbs_only == 0 {
        b.skip(1);
    }
    b.skip(1);
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if b.u(1) == 1 {
        cl = b.ue();
        cr = b.ue();
        ct = b.ue();
        cb = b.ue();
    }
    let (sub_w, sub_h) = match chroma {
        0 | 3 => (1, 1),
        2 => (2, 1),
        _ => (2, 2),
    };
    let crop_y_mul = sub_h * (2 - frame_mbs_only);
    let w = (w_mbs * 16).checked_sub((cl + cr) * sub_w)?;
    let h = (h_units * 16 * (2 - frame_mbs_only)).checked_sub((ct + cb) * crop_y_mul)?;
    (w > 0 && h > 0).then_some((w, h))
}

struct HevcInfo {
    ptl: [u8; 12],
    chroma: u32,
    depth_luma: u32,
    depth_chroma: u32,
    sub_layers: u32,
    nesting: u32,
    dims: (u32, u32),
}

fn hevc_sps(sps: &[u8]) -> Option<HevcInfo> {
    let r = rbsp(sps.get(2..)?);
    let mut b = Bits::new(&r);
    b.skip(4); // vps id
    let max_sub = b.u(3);
    let nesting = b.u(1);
    let mut ptl = [0u8; 12];
    for p in ptl.iter_mut() {
        *p = b.u(8) as u8;
    }
    let mut sub_profile = vec![];
    let mut sub_level = vec![];
    for _ in 0..max_sub {
        sub_profile.push(b.u(1));
        sub_level.push(b.u(1));
    }
    if max_sub > 0 {
        for _ in max_sub..8 {
            b.skip(2);
        }
    }
    for i in 0..max_sub as usize {
        if sub_profile[i] == 1 {
            b.skip(88);
        }
        if sub_level[i] == 1 {
            b.skip(8);
        }
    }
    b.ue(); // sps id
    let chroma = b.ue();
    if chroma == 3 {
        b.skip(1);
    }
    let w = b.ue();
    let h = b.ue();
    let (mut cl, mut cr, mut ct, mut cb) = (0, 0, 0, 0);
    if b.u(1) == 1 {
        cl = b.ue();
        cr = b.ue();
        ct = b.ue();
        cb = b.ue();
    }
    let (sw, sh) = match chroma {
        1 => (2, 2),
        2 => (2, 1),
        _ => (1, 1),
    };
    let depth_luma = b.ue();
    let depth_chroma = b.ue();
    Some(HevcInfo {
        ptl,
        chroma,
        depth_luma,
        depth_chroma,
        sub_layers: max_sub + 1,
        nesting,
        dims: (
            w.saturating_sub((cl + cr) * sw),
            h.saturating_sub((ct + cb) * sh),
        ),
    })
}

fn visual_entry(fourcc: &[u8; 4], w: u32, h: u32, config: Vec<u8>) -> Vec<u8> {
    let mut p = Vec::with_capacity(86 + config.len());
    p.extend_from_slice(&[0; 6]);
    w16(&mut p, 1); // data reference index
    p.extend_from_slice(&[0; 16]);
    w16(&mut p, w as u16);
    w16(&mut p, h as u16);
    w32(&mut p, 0x0048_0000);
    w32(&mut p, 0x0048_0000);
    w32(&mut p, 0);
    w16(&mut p, 1);
    p.extend_from_slice(&[0; 32]);
    w16(&mut p, 0x0018);
    w16(&mut p, 0xFFFF);
    p.extend_from_slice(&config);
    boxed(fourcc, p)
}

fn stsd(entry: Vec<u8>) -> Vec<u8> {
    let mut p = Vec::with_capacity(4 + entry.len());
    w32(&mut p, 1);
    p.extend_from_slice(&entry);
    full_box(b"stsd", 0, 0, &p)
}

fn hdlr(video: bool) -> Vec<u8> {
    let mut p = Vec::with_capacity(32);
    w32(&mut p, 0);
    p.extend_from_slice(if video { b"vide" } else { b"soun" });
    p.extend_from_slice(&[0; 12]);
    p.extend_from_slice(if video {
        b"VideoHandler\0"
    } else {
        b"SoundHandler\0"
    });
    full_box(b"hdlr", 0, 0, &p)
}

fn avc_stsd(sps: &[u8], pps: &[u8]) -> Option<(Vec<u8>, (u32, u32))> {
    let dims = h264_dims(sps)?;
    let mut c = vec![1, sps[1], sps[2], sps[3], 0xFF, 0xE1];
    w16(&mut c, sps.len() as u16);
    c.extend_from_slice(sps);
    c.push(1);
    w16(&mut c, pps.len() as u16);
    c.extend_from_slice(pps);
    Some((
        stsd(visual_entry(b"avc1", dims.0, dims.1, boxed(b"avcC", c))),
        dims,
    ))
}

fn hevc_stsd(vps: &[u8], sps: &[u8], pps: &[u8]) -> Option<(Vec<u8>, (u32, u32))> {
    let i = hevc_sps(sps)?;
    let mut c = vec![1];
    c.extend_from_slice(&i.ptl[..11]);
    c.push(i.ptl[11]); // level
    w16(&mut c, 0xF000);
    c.push(0xFC);
    c.push(0xFC | (i.chroma as u8 & 3));
    c.push(0xF8 | (i.depth_luma as u8 & 7));
    c.push(0xF8 | (i.depth_chroma as u8 & 7));
    w16(&mut c, 0);
    c.push(((i.sub_layers as u8 & 7) << 3) | ((i.nesting as u8 & 1) << 2) | 3);
    c.push(3);
    for (t, n) in [(32u8, vps), (33, sps), (34, pps)] {
        c.push(0x80 | t);
        w16(&mut c, 1);
        w16(&mut c, n.len() as u16);
        c.extend_from_slice(n);
    }
    Some((
        stsd(visual_entry(b"hvc1", i.dims.0, i.dims.1, boxed(b"hvcC", c))),
        i.dims,
    ))
}

// ------------------------------------------------------------ audio

const AAC_RATES: [u32; 13] = [
    96000, 88200, 64000, 48000, 44100, 32000, 24000, 22050, 16000, 12000, 11025, 8000, 7350,
];

struct Adts {
    aot: u8,
    sfi: u8,
    ch: u8,
    header: usize,
    len: usize,
}

fn adts_at(b: &[u8]) -> Option<Adts> {
    if b.len() < 7 || b[0] != 0xFF || b[1] & 0xF6 != 0xF0 {
        return None;
    }
    let protection_absent = b[1] & 1 == 1;
    let aot = (b[2] >> 6) + 1;
    let sfi = (b[2] >> 2) & 0xF;
    let ch = ((b[2] & 1) << 2) | (b[3] >> 6);
    let len = (((b[3] & 3) as usize) << 11) | ((b[4] as usize) << 3) | ((b[5] as usize) >> 5);
    let header = if protection_absent { 7 } else { 9 };
    (sfi < 13 && len > header).then_some(Adts {
        aot,
        sfi,
        ch,
        header,
        len,
    })
}

fn esds(object_type: u8, dsi: &[u8]) -> Vec<u8> {
    let desc = |tag: u8, body: &[u8]| -> Vec<u8> {
        let mut v = vec![tag, 0x80, 0x80, 0x80, body.len() as u8];
        v.extend_from_slice(body);
        v
    };
    let mut dcd = vec![object_type, 0x15, 0, 0, 0];
    w32(&mut dcd, 0);
    w32(&mut dcd, 0);
    if !dsi.is_empty() {
        dcd.extend_from_slice(&desc(0x05, dsi));
    }
    let mut es = vec![0, 0, 0];
    es.extend_from_slice(&desc(0x04, &dcd));
    es.extend_from_slice(&desc(0x06, &[0x02]));
    full_box(b"esds", 0, 0, &desc(0x03, &es))
}

fn audio_entry(fourcc: &[u8; 4], channels: u16, rate: u32, config: Vec<u8>) -> Vec<u8> {
    let mut p = Vec::with_capacity(28 + config.len());
    p.extend_from_slice(&[0; 6]);
    w16(&mut p, 1);
    p.extend_from_slice(&[0; 8]);
    w16(&mut p, channels);
    w16(&mut p, 16);
    w16(&mut p, 0);
    w16(&mut p, 0);
    w32(&mut p, (rate.min(65535)) << 16);
    p.extend_from_slice(&config);
    boxed(fourcc, p)
}

fn aac_stsd(a: &Adts) -> Vec<u8> {
    let asc = ((a.aot as u16) << 11) | ((a.sfi as u16) << 7) | ((a.ch as u16) << 3);
    let ch = if a.ch == 0 { 2 } else { a.ch as u16 };
    stsd(audio_entry(
        b"mp4a",
        ch,
        AAC_RATES[a.sfi as usize],
        esds(0x40, &asc.to_be_bytes()),
    ))
}

/// MPEG audio frame header: (frame bytes, samples per frame, rate, channels).
fn mpa_at(b: &[u8]) -> Option<(usize, u32, u32, u16)> {
    if b.len() < 4 || b[0] != 0xFF || b[1] & 0xE0 != 0xE0 {
        return None;
    }
    let ver = (b[1] >> 3) & 3; // 3 = MPEG1, 2 = MPEG2, 0 = MPEG2.5
    let layer = (b[1] >> 1) & 3; // 3 = I, 2 = II, 1 = III
    let br_i = (b[2] >> 4) as usize;
    let sr_i = ((b[2] >> 2) & 3) as usize;
    let pad = ((b[2] >> 1) & 1) as usize;
    if ver == 1 || layer == 0 || br_i == 0 || br_i == 15 || sr_i == 3 {
        return None;
    }
    let rate = [
        [11025, 12000, 8000],
        [0, 0, 0],
        [22050, 24000, 16000],
        [44100, 48000, 32000],
    ][ver as usize][sr_i];
    let br: [u32; 15] = match (ver == 3, layer) {
        (true, 3) => [
            0, 32, 64, 96, 128, 160, 192, 224, 256, 288, 320, 352, 384, 416, 448,
        ],
        (true, 2) => [
            0, 32, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384,
        ],
        (true, _) => [
            0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320,
        ],
        (false, 3) => [
            0, 32, 48, 56, 64, 80, 96, 112, 128, 144, 160, 176, 192, 224, 256,
        ],
        (false, _) => [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160],
    };
    let kbps = br[br_i] as usize;
    let (spf, len) = match layer {
        3 => (384, (12 * kbps * 1000 / rate as usize + pad) * 4),
        2 => (1152, 144 * kbps * 1000 / rate as usize + pad),
        _ => {
            let spf = if ver == 3 { 1152 } else { 576 };
            (spf, (spf / 8) * kbps * 1000 / rate as usize + pad)
        }
    };
    let ch = if (b[3] >> 6) == 3 { 1 } else { 2 };
    (len > 4).then_some((len, spf as u32, rate, ch))
}

/// AC-3 syncframe: (bytes, rate, channels, dac3 payload).
fn ac3_at(b: &[u8]) -> Option<(usize, u32, u16, [u8; 3])> {
    if b.len() < 8 || b[0] != 0x0B || b[1] != 0x77 {
        return None;
    }
    let fscod = b[4] >> 6;
    let frmsizecod = (b[4] & 0x3F) as usize;
    if fscod == 3 || frmsizecod > 37 {
        return None;
    }
    const KBPS: [u32; 19] = [
        32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 384, 448, 512, 576, 640,
    ];
    let kbps = KBPS[frmsizecod / 2];
    let rate = [48000u32, 44100, 32000][fscod as usize];
    let words = match fscod {
        0 => kbps * 2,
        1 => kbps * 1536 * 1000 / (44100 * 16) + (frmsizecod as u32 & 1),
        _ => kbps * 3,
    };
    let mut bits = Bits::new(&b[5..]);
    let bsid = bits.u(5);
    let bsmod = bits.u(3);
    let acmod = bits.u(3);
    if acmod & 1 == 1 && acmod != 1 {
        bits.skip(2);
    }
    if acmod & 4 != 0 {
        bits.skip(2);
    }
    if acmod == 2 {
        bits.skip(2);
    }
    let lfe = bits.u(1);
    let ch = [2u16, 1, 2, 3, 3, 4, 4, 5][acmod as usize] + lfe as u16;
    let v: u32 = ((fscod as u32) << 22)
        | (bsid << 17)
        | (bsmod << 14)
        | (acmod << 11)
        | (lfe << 10)
        | (((frmsizecod / 2) as u32) << 5);
    let dac3 = [(v >> 16) as u8, (v >> 8) as u8, v as u8];
    Some(((words * 2) as usize, rate, ch, dac3))
}

// --------------------------------------------------------- track build

/// One elementary stream being turned into MP4 samples. Payloads go to
/// the shared sample file; the track keeps offsets.
struct Builder {
    codec: Codec,
    timescale: u32,
    stsd: Vec<u8>,
    dims: Option<(u32, u32)>,
    samples: Vec<Sample>,
    /// Decode / presentation time of each sample, track timescale.
    dts: Vec<i64>,
    pts: Vec<i64>,
    // video parameter sets
    vps: Option<Vec<u8>>,
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
    // audio framing: bytes carried into the next PES
    carry: Vec<u8>,
    next_ts: Option<i64>,
    frame_dur: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Codec {
    H264,
    Hevc,
    Aac,
    Mpa,
    Ac3,
}

impl Builder {
    fn new(codec: Codec) -> Self {
        Builder {
            codec,
            timescale: 90_000,
            stsd: vec![],
            dims: None,
            samples: vec![],
            dts: vec![],
            pts: vec![],
            vps: None,
            sps: None,
            pps: None,
            carry: vec![],
            next_ts: None,
            frame_dur: 0,
        }
    }
    fn video(&self) -> bool {
        matches!(self.codec, Codec::H264 | Codec::Hevc)
    }
}

struct Sink {
    w: BufWriter<File>,
    off: u64,
    file: usize,
}

impl Sink {
    fn put(&mut self, parts: &[&[u8]]) -> R<(u64, u32)> {
        let start = self.off;
        let mut n = 0u64;
        for p in parts {
            self.w.write_all(p).map_err(|e| MuxErr(e.to_string()))?;
            n += p.len() as u64;
        }
        self.off += n;
        Ok((start, n.min(u32::MAX as u64) as u32))
    }
}

/// Feed one access unit (video) into its builder.
fn push_video(b: &mut Builder, sink: &mut Sink, es: &[u8], pts: i64, dts: i64) -> R<()> {
    let mut parts: Vec<Vec<u8>> = vec![];
    let mut key = false;
    for nal in nal_units(es) {
        if nal.is_empty() {
            continue;
        }
        let (t, drop) = match b.codec {
            Codec::H264 => {
                let t = nal[0] & 0x1F;
                match t {
                    7 => {
                        b.sps.get_or_insert_with(|| nal.to_vec());
                    }
                    8 => {
                        b.pps.get_or_insert_with(|| nal.to_vec());
                    }
                    5 => key = true,
                    _ => {}
                }
                (t, t == 9 || t == 7 || t == 8 || t == 12)
            }
            _ => {
                let t = (nal[0] >> 1) & 0x3F;
                match t {
                    32 => {
                        b.vps.get_or_insert_with(|| nal.to_vec());
                    }
                    33 => {
                        b.sps.get_or_insert_with(|| nal.to_vec());
                    }
                    34 => {
                        b.pps.get_or_insert_with(|| nal.to_vec());
                    }
                    16..=21 => key = true,
                    _ => {}
                }
                (t, matches!(t, 32..=35 | 38))
            }
        };
        let _ = t;
        if drop {
            continue;
        }
        let mut v = Vec::with_capacity(nal.len() + 4);
        w32(&mut v, nal.len() as u32);
        v.extend_from_slice(nal);
        parts.push(v);
    }
    if parts.is_empty() {
        return Ok(());
    }
    if b.stsd.is_empty() {
        let made = match b.codec {
            Codec::H264 => match (&b.sps, &b.pps) {
                (Some(s), Some(p)) => avc_stsd(s, p),
                _ => None,
            },
            _ => match (&b.vps, &b.sps, &b.pps) {
                (Some(v), Some(s), Some(p)) => hevc_stsd(v, s, p),
                _ => None,
            },
        };
        match made {
            Some((st, dims)) => {
                b.stsd = st;
                b.dims = Some(dims);
            }
            // Nothing decodable before the first parameter sets.
            None => return Ok(()),
        }
    }
    let refs: Vec<&[u8]> = parts.iter().map(|p| p.as_slice()).collect();
    let (src, size) = sink.put(&refs)?;
    b.samples.push(Sample {
        src,
        file: sink.file,
        size,
        dur: 0,
        cts: 0,
        key,
    });
    b.dts.push(dts);
    b.pts.push(pts);
    Ok(())
}

/// Feed one PES payload of framed audio into its builder.
fn push_audio(b: &mut Builder, sink: &mut Sink, data: &[u8], pts: Option<i64>) -> R<()> {
    let mut buf = std::mem::take(&mut b.carry);
    buf.extend_from_slice(data);
    let mut i = 0;
    // A PES timestamp re-anchors the running clock when it drifts by
    // more than two frames (discontinuities).
    let mut anchor = pts;
    while i < buf.len() {
        let rest = &buf[i..];
        let frame = match b.codec {
            Codec::Aac => adts_at(rest).map(|a| {
                let ts = AAC_RATES[a.sfi as usize];
                (a.len, a.header, 1024u32, ts, Some(a))
            }),
            Codec::Mpa => mpa_at(rest).map(|(len, spf, rate, _)| (len, 0, spf, rate, None)),
            _ => ac3_at(rest).map(|(len, rate, _, _)| (len, 0, 1536, rate, None)),
        };
        let Some((len, header, spf, rate, adts)) = frame else {
            i += 1;
            continue;
        };
        if rest.len() < len {
            break;
        }
        if b.stsd.is_empty() {
            b.timescale = rate;
            b.frame_dur = spf;
            b.stsd = match b.codec {
                Codec::Aac => aac_stsd(adts.as_ref().unwrap()),
                Codec::Mpa => {
                    let (_, _, rate, ch) = mpa_at(rest).unwrap();
                    stsd(audio_entry(b"mp4a", ch, rate, esds(0x6B, &[])))
                }
                _ => {
                    let (_, rate, ch, dac3) = ac3_at(rest).unwrap();
                    stsd(audio_entry(
                        b"ac-3",
                        ch,
                        rate,
                        boxed(b"dac3", dac3.to_vec()),
                    ))
                }
            };
        }
        if let Some(p) = anchor.take() {
            let at = p * b.timescale as i64 / 90_000;
            let drift = b.next_ts.map(|n| (n - at).abs()).unwrap_or(i64::MAX);
            if drift > 2 * b.frame_dur as i64 {
                b.next_ts = Some(at);
            }
        }
        let ts = b.next_ts.unwrap_or(0);
        let (src, size) = sink.put(&[&rest[header..len]])?;
        b.samples.push(Sample {
            src,
            file: sink.file,
            size,
            dur: spf,
            cts: 0,
            key: true,
        });
        b.dts.push(ts);
        b.pts.push(ts);
        b.next_ts = Some(ts + spf as i64);
        i += len;
    }
    b.carry = buf[i..].to_vec();
    Ok(())
}

/// Close a builder into an isom track. `start` is the earliest time of
/// all tracks (90 kHz) — the gap to this track's first sample becomes
/// its edit-list delay.
fn finish(mut b: Builder, start90: i64, track_id: u32) -> Option<Track> {
    if b.samples.is_empty() || b.stsd.is_empty() {
        return None;
    }
    let n = b.samples.len();
    if b.video() {
        // Durations from decode-time steps; a jump (discontinuity) or a
        // non-increasing step reuses the previous duration.
        let mut last = 3000i64;
        for k in 0..n {
            let d = if k + 1 < n {
                b.dts[k + 1] - b.dts[k]
            } else {
                last
            };
            let d = if d <= 0 || d > 10 * 90_000 { last } else { d };
            last = d;
            b.samples[k].dur = d as u32;
            b.samples[k].cts = (b.pts[k] - b.dts[k]).clamp(0, u32::MAX as i64);
        }
    }
    let first90 = if b.video() {
        b.dts[0]
    } else {
        b.dts[0] * 90_000 / b.timescale as i64
    };
    let delay = ((first90 - start90).max(0) * b.timescale as i64 / 90_000) as u64;
    let (w, h) = b.dims.unwrap_or((0, 0));
    Some(Track {
        track_id,
        timescale: b.timescale,
        duration: 0,
        wh: b.video().then_some((w << 16, h << 16)),
        hdlr: hdlr(b.video()),
        stsd: b.stsd,
        samples: b.samples,
        src: 0,
        delay,
        edits: Vec::new(),
        fragment_decodes: Vec::new(),
    })
}

// ------------------------------------------------------------ demux

fn pes_ts(b: &[u8]) -> i64 {
    (((b[0] as i64 >> 1) & 7) << 30)
        | ((b[1] as i64) << 22)
        | ((b[2] as i64 >> 1) << 15)
        | ((b[3] as i64) << 7)
        | (b[4] as i64 >> 1)
}

/// Unwrap 33-bit timestamps into one increasing timeline.
#[derive(Default)]
struct Unwrap {
    base: i64,
    last: Option<i64>,
}
impl Unwrap {
    fn at(&mut self, t: i64) -> i64 {
        if let Some(l) = self.last {
            if t + self.base < l - PTS_WRAP / 2 {
                self.base += PTS_WRAP;
            }
        }
        let v = t + self.base;
        self.last = Some(v);
        v
    }
}

struct Pes {
    builder: Builder,
    buf: Vec<u8>,
    clock: Unwrap,
}

fn flush_pes(p: &mut Pes, sink: &mut Sink) -> R<()> {
    let b = std::mem::take(&mut p.buf);
    if b.len() < 9 || b[0] != 0 || b[1] != 0 || b[2] != 1 {
        return Ok(());
    }
    let flags = b[7] >> 6;
    let hl = b[8] as usize;
    if b.len() < 9 + hl {
        return Ok(());
    }
    let pts = (flags & 2 != 0 && hl >= 5).then(|| p.clock.at(pes_ts(&b[9..14])));
    let dts = (flags == 3 && hl >= 10).then(|| p.clock.at(pes_ts(&b[14..19])));
    let payload = &b[9 + hl..];
    if p.builder.video() {
        let Some(pts) = pts else {
            return Ok(());
        };
        push_video(&mut p.builder, sink, payload, pts, dts.unwrap_or(pts))
    } else {
        push_audio(&mut p.builder, sink, payload, pts)
    }
}

/// Demux one transport stream into tracks whose payloads land in
/// `sink`. `want_audio` false skips audio (a separate rendition
/// supplies it). Returns the tracks and the earliest timestamp (90 kHz).
fn demux_ts(path: &Path, sink: &mut Sink, want_audio: bool) -> R<(Vec<Builder>, i64)> {
    let mut r = BufReader::with_capacity(
        1 << 20,
        File::open(path).map_err(|e| MuxErr(e.to_string()))?,
    );
    let mut data = Vec::new();
    let mut pmt_pids: Vec<u16> = vec![];
    let mut streams: Vec<(u16, Pes)> = vec![];
    let mut have_video = false;
    let mut have_audio = false;
    let mut pkt = [0u8; TS];
    let mut leftover: Vec<u8> = vec![];
    loop {
        // Fill a window and walk packets, resyncing on lost sync bytes.
        data.clear();
        data.extend_from_slice(&leftover);
        let mut chunk = vec![0u8; 1 << 20];
        let n = r.read(&mut chunk).map_err(|e| MuxErr(e.to_string()))?;
        data.extend_from_slice(&chunk[..n]);
        if data.len() < TS {
            break;
        }
        let mut i = 0;
        while i + TS <= data.len() {
            if data[i] != 0x47 {
                i += 1;
                continue;
            }
            pkt.copy_from_slice(&data[i..i + TS]);
            i += TS;
            if pkt[1] & 0x80 != 0 {
                continue; // transport error
            }
            let pusi = pkt[1] & 0x40 != 0;
            let pid = (((pkt[1] & 0x1F) as u16) << 8) | pkt[2] as u16;
            let afc = (pkt[3] >> 4) & 3;
            if afc & 1 == 0 {
                continue;
            }
            let mut off = 4;
            if afc & 2 != 0 {
                off += 1 + pkt[4] as usize;
            }
            if off >= TS {
                continue;
            }
            let payload = &pkt[off..];
            if pid == 0 && pusi {
                // PAT
                let Some(p) = payload.get(1 + usize::from(payload[0])..) else {
                    continue;
                };
                if p.len() >= 8 && p[0] == 0 {
                    let len = ((((p[1] & 0x0F) as usize) << 8) | p[2] as usize).min(p.len() - 3);
                    let mut k = 8;
                    while k + 4 <= 3 + len.saturating_sub(4) {
                        let prog = ((p[k] as u16) << 8) | p[k + 1] as u16;
                        let ppid = (((p[k + 2] & 0x1F) as u16) << 8) | p[k + 3] as u16;
                        if prog != 0 && !pmt_pids.contains(&ppid) {
                            pmt_pids.push(ppid);
                        }
                        k += 4;
                    }
                }
                continue;
            }
            if pusi && pmt_pids.contains(&pid) {
                let Some(p) = payload.get(1 + usize::from(payload[0])..) else {
                    continue;
                };
                if p.len() >= 12 && p[0] == 2 {
                    let len = ((((p[1] & 0x0F) as usize) << 8) | p[2] as usize).min(p.len() - 3);
                    let info = (((p[10] & 0x0F) as usize) << 8) | p[11] as usize;
                    let mut k = 12 + info;
                    let end = 3 + len.saturating_sub(4);
                    while k + 5 <= end {
                        let st = p[k];
                        let epid = (((p[k + 1] & 0x1F) as u16) << 8) | p[k + 2] as u16;
                        let il = (((p[k + 3] & 0x0F) as usize) << 8) | p[k + 4] as usize;
                        let desc = &p[(k + 5).min(end)..(k + 5 + il).min(end)];
                        let ac3_desc = desc.windows(1).any(|d| d[0] == 0x6A)
                            || desc.windows(4).any(|d| d == b"AC-3");
                        let codec = match st {
                            0x1B => Some(Codec::H264),
                            0x24 => Some(Codec::Hevc),
                            0x0F => Some(Codec::Aac),
                            0x03 | 0x04 => Some(Codec::Mpa),
                            0x81 => Some(Codec::Ac3),
                            0x06 if ac3_desc => Some(Codec::Ac3),
                            _ => None,
                        };
                        if let Some(c) = codec {
                            let is_video = matches!(c, Codec::H264 | Codec::Hevc);
                            let take = if is_video {
                                !have_video
                            } else {
                                want_audio && !have_audio
                            };
                            if take && !streams.iter().any(|(p, _)| *p == epid) {
                                if is_video {
                                    have_video = true;
                                } else {
                                    have_audio = true;
                                }
                                streams.push((
                                    epid,
                                    Pes {
                                        builder: Builder::new(c),
                                        buf: vec![],
                                        clock: Unwrap::default(),
                                    },
                                ));
                            }
                        }
                        k += 5 + il;
                    }
                }
                continue;
            }
            if let Some((_, pes)) = streams.iter_mut().find(|(p, _)| *p == pid) {
                if pusi {
                    flush_pes(pes, sink)?;
                }
                if pusi || !pes.buf.is_empty() {
                    pes.buf.extend_from_slice(payload);
                }
            }
        }
        leftover = data[i..].to_vec();
        if n == 0 {
            break;
        }
    }
    for (_, pes) in streams.iter_mut() {
        flush_pes(pes, sink)?;
    }
    let mut start = i64::MAX;
    for (_, pes) in &streams {
        let b = &pes.builder;
        if let Some(&d) = b.dts.first() {
            let t90 = if b.video() {
                d
            } else {
                d * 90_000 / b.timescale as i64
            };
            start = start.min(t90);
        }
    }
    Ok((streams.into_iter().map(|(_, p)| p.builder).collect(), start))
}

/// Raw ADTS AAC with ID3 tags (HLS packed audio): the Apple
/// `transportStreamTimestamp` PRIV frame gives the 90 kHz start.
/// A real ID3v2 header: "ID3", version bytes below 0xFF and a syncsafe
/// size (every byte's top bit clear) — not just the three letters.
fn id3_at(d: &[u8]) -> bool {
    d.len() >= 10
        && d.starts_with(b"ID3")
        && d[3] < 0xFF
        && d[4] < 0xFF
        && d[6..10].iter().all(|b| b & 0x80 == 0)
}

fn demux_adts(path: &Path, sink: &mut Sink) -> R<(Vec<Builder>, i64)> {
    let data = std::fs::read(path).map_err(|e| MuxErr(e.to_string()))?;
    let mut b = Builder::new(Codec::Aac);
    let mut start = i64::MAX;
    let mut i = 0;
    let mut clock = Unwrap::default();
    while i < data.len() {
        if id3_at(&data[i..]) {
            let size = ((data[i + 6] as usize & 0x7F) << 21)
                | ((data[i + 7] as usize & 0x7F) << 14)
                | ((data[i + 8] as usize & 0x7F) << 7)
                | (data[i + 9] as usize & 0x7F);
            let footer = if data[i + 5] & 0x10 != 0 { 10 } else { 0 };
            let tag = &data[i..(i + 10 + size).min(data.len())];
            let key = b"com.apple.streaming.transportStreamTimestamp\0";
            if let Some(k) = tag.windows(key.len()).position(|w| w == key) {
                let t = &tag[k + key.len()..];
                if t.len() >= 8 {
                    let v = u64::from_be_bytes(t[..8].try_into().unwrap()) & ((1 << 33) - 1);
                    let v = clock.at(v as i64);
                    start = start.min(v);
                    // Anchor the frames that follow at this time.
                    let ts = if b.timescale == 90_000 {
                        None
                    } else {
                        Some(b.timescale)
                    };
                    let at = match ts {
                        Some(r) => v * r as i64 / 90_000,
                        None => v,
                    };
                    let drift = b.next_ts.map(|n| (n - at).abs()).unwrap_or(i64::MAX);
                    if b.stsd.is_empty() || drift > 2 * b.frame_dur.max(1) as i64 {
                        b.next_ts = (!b.stsd.is_empty()).then_some(at);
                        if b.stsd.is_empty() {
                            // rate unknown until the first frame: keep 90k
                            b.carry.clear();
                            push_audio(&mut b, sink, &[], Some(v))?;
                        }
                    }
                }
            }
            i += 10 + size + footer;
            continue;
        }
        // The audio runs up to the next ID3 tag that starts at a frame
        // boundary: walking whole ADTS frames means "ID3" bytes inside a
        // frame's payload are never taken for a tag, and every pass moves
        // forward (a short "ID3" tail used to spin here forever).
        let mut end = i;
        while end < data.len() && (end == i || !id3_at(&data[end..])) {
            end += match adts_at(&data[end..]) {
                Some(a) if end + a.len <= data.len() => a.len,
                _ => 1,
            };
        }
        let anchor = if b.samples.is_empty() && start != i64::MAX {
            Some(start)
        } else {
            None
        };
        push_audio(&mut b, sink, &data[i..end], anchor)?;
        i = end;
    }
    if start == i64::MAX {
        start = 0;
    }
    Ok((vec![b], start))
}

// ------------------------------------------------------------ public

/// Remux a downloaded HLS lane — MPEG-TS, packed AAC or fragmented MP4
/// — plus an optional separate audio lane into one progressive MP4.
/// Returns the output size.
pub fn remux(video: &Path, audio: Option<&Path>, out: &Path) -> R<u64> {
    remux_into(video, audio, out, false)
}

pub(crate) fn remux_into(video: &Path, audio: Option<&Path>, out: &Path, matroska: bool) -> R<u64> {
    let tmp = |n: usize| -> PathBuf { out.with_extension(format!("wdmes{n}")) };
    let mut files: Vec<PathBuf> = vec![];
    let mut temps: Vec<PathBuf> = vec![];
    let mut tracks: Vec<Track> = vec![];
    let mut ts_builders: Vec<(Vec<Builder>, i64)> = vec![];
    let res = (|| -> R<u64> {
        let lanes: Vec<(&Path, bool)> = match audio {
            Some(a) => vec![(video, false), (a, true)],
            None => vec![(video, true)],
        };
        for (path, audio_ok) in lanes {
            let idx = files.len();
            match kind_of(path) {
                Kind::Mp4 => {
                    let mut t = isom::parse(path, idx)?;
                    if !audio_ok && audio.is_some() {
                        t.retain(|tr| !tr.hdlr.windows(4).any(|w| w == b"soun"));
                    }
                    files.push(path.to_path_buf());
                    tracks.extend(t);
                }
                k @ (Kind::Ts | Kind::Adts) => {
                    let es = tmp(idx);
                    let f = File::create(&es).map_err(|e| MuxErr(e.to_string()))?;
                    temps.push(es.clone());
                    let mut sink = Sink {
                        w: BufWriter::with_capacity(1 << 20, f),
                        off: 0,
                        file: idx,
                    };
                    let got = if k == Kind::Ts {
                        demux_ts(path, &mut sink, audio_ok || audio.is_none())?
                    } else {
                        demux_adts(path, &mut sink)?
                    };
                    sink.w.flush().map_err(|e| MuxErr(e.to_string()))?;
                    files.push(es);
                    ts_builders.push(got);
                }
                Kind::Unknown => return err(format!("{}: not a media stream", path.display())),
            }
        }
        // One timeline for every TS/ADTS track: the earliest start.
        let start = ts_builders
            .iter()
            .map(|(_, s)| *s)
            .filter(|s| *s != i64::MAX)
            .min()
            .unwrap_or(0);
        let mut next_id = tracks.len() as u32 + 1;
        for (builders, _) in ts_builders.drain(..) {
            for b in builders {
                if let Some(t) = finish(b, start, next_id) {
                    tracks.push(t);
                    next_id += 1;
                }
            }
        }
        if tracks.is_empty() {
            return err("no audio or video to remux");
        }
        let refs: Vec<&Path> = files.iter().map(|p| p.as_path()).collect();
        if matroska {
            crate::mkv::write_demuxed(tracks, &refs, out)
        } else {
            isom::write(&tracks, &refs, out)
        }
    })();
    for t in temps {
        let _ = std::fs::remove_file(t);
    }
    res
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// Minimal bit writer for building test parameter sets.
    struct BW {
        out: Vec<u8>,
        acc: u32,
        n: u32,
    }
    impl BW {
        fn new() -> Self {
            BW {
                out: vec![],
                acc: 0,
                n: 0,
            }
        }
        fn u(&mut self, bits: u32, v: u32) {
            for k in (0..bits).rev() {
                self.acc = (self.acc << 1) | ((v >> k) & 1);
                self.n += 1;
                if self.n == 8 {
                    self.out.push(self.acc as u8);
                    self.acc = 0;
                    self.n = 0;
                }
            }
        }
        fn ue(&mut self, v: u32) {
            let x = v + 1;
            let len = 32 - x.leading_zeros();
            self.u(len - 1, 0);
            self.u(len, x);
        }
        fn done(mut self) -> Vec<u8> {
            self.u(1, 1);
            while self.n != 0 {
                self.u(1, 0);
            }
            self.out
        }
    }

    /// Baseline SPS for `w`x`h` (multiples of 16 except a bottom crop).
    fn sps(w: u32, h: u32) -> Vec<u8> {
        let mut b = BW::new();
        b.u(8, 66);
        b.u(8, 0);
        b.u(8, 30);
        b.ue(0);
        b.ue(0);
        b.ue(2);
        b.ue(1);
        b.u(1, 0);
        let hm = h.div_ceil(16);
        b.ue(w / 16 - 1);
        b.ue(hm - 1);
        b.u(1, 1);
        b.u(1, 1);
        let crop = hm * 16 - h;
        if crop > 0 {
            b.u(1, 1);
            b.ue(0);
            b.ue(0);
            b.ue(0);
            b.ue(crop / 2);
        } else {
            b.u(1, 0);
        }
        b.u(1, 0);
        let mut v = vec![0x67];
        v.extend(b.done());
        v
    }

    fn adts_frame(payload: usize) -> Vec<u8> {
        let len = payload + 7;
        // AAC LC, 44.1 kHz (sfi 4), stereo
        let mut f = vec![
            0xFF,
            0xF1,
            (1 << 6) | (4 << 2),
            (2 << 6) | ((len >> 11) as u8 & 3),
            (len >> 3) as u8,
            ((len & 7) << 5) as u8 | 0x1F,
            0xFC,
        ];
        f.extend((0..payload).map(|k| k as u8));
        f
    }

    fn pes(stream_id: u8, pts: u64, dts: Option<u64>, es: &[u8]) -> Vec<u8> {
        let enc = |marker: u8, t: u64| -> [u8; 5] {
            [
                (marker << 4) | (((t >> 30) as u8 & 7) << 1) | 1,
                (t >> 22) as u8,
                (((t >> 15) as u8) << 1) | 1,
                (t >> 7) as u8,
                ((t as u8) << 1) | 1,
            ]
        };
        let mut h = vec![0, 0, 1, stream_id, 0, 0, 0x80];
        match dts {
            Some(d) => {
                h.push(0xC0);
                h.push(10);
                h.extend(enc(3, pts));
                h.extend(enc(1, d));
            }
            None => {
                h.push(0x80);
                h.push(5);
                h.extend(enc(2, pts));
            }
        }
        h.extend_from_slice(es);
        h
    }

    /// Split a PES (or section) into TS packets with stuffing.
    fn packets(pid: u16, data: &[u8], cc: &mut u8, psi: bool) -> Vec<u8> {
        let mut out = vec![];
        let mut first = true;
        let mut body = if psi {
            let mut v = vec![0];
            v.extend_from_slice(data);
            v
        } else {
            data.to_vec()
        };
        while !body.is_empty() || first {
            let take = body.len().min(184);
            let mut p = vec![0x47, ((first as u8) << 6) | (pid >> 8) as u8, pid as u8];
            if take < 184 {
                let pad = 184 - take;
                p.push(0x30 | (*cc & 0xF));
                p.push((pad - 1) as u8);
                if pad > 1 {
                    p.push(0);
                    p.extend(std::iter::repeat_n(0xFF, pad - 2));
                }
            } else {
                p.push(0x10 | (*cc & 0xF));
            }
            *cc = cc.wrapping_add(1);
            p.extend_from_slice(&body[..take]);
            body.drain(..take);
            out.extend(p);
            first = false;
        }
        out
    }

    fn section(table: u8, body: &[u8]) -> Vec<u8> {
        let len = body.len() + 4 + 5;
        let mut s = vec![
            table,
            0xB0 | ((len >> 8) as u8 & 0x0F),
            len as u8,
            0,
            1,
            0xC1,
            0,
            0,
        ];
        s.extend_from_slice(body);
        s.extend(pack::crc32(&s).to_be_bytes());
        s
    }

    #[test]
    fn remux_ignores_cut_off_program_table_payloads() {
        let dir = tempfile::tempdir().unwrap();
        let (mut media, _) = sample_ts(true);
        // A short table can precede a valid retransmission of that table.
        for table in [0, TS].into_iter().rev() {
            let mut incomplete = [0xff; TS];
            incomplete[..4].copy_from_slice(&media[table..table + 4]);
            media.splice(table..table, incomplete);
        }
        let src = dir.path().join("source.ts");
        let out = dir.path().join("out.mp4");
        std::fs::write(&src, media).unwrap();
        remux_into(&src, None, &out, false).unwrap();
        assert_eq!(isom::parse(&out, 0).unwrap().len(), 2);
    }

    /// A small H.264 + AAC transport stream: PAT -> PMT on PID 0x1000,
    /// video on 0x100, audio on 0x101. Three video access units (an IDR,
    /// then two frames sent in decode order with reordered PTS) and six
    /// AAC frames starting 0.1 s after the video.
    fn sample_ts(with_audio: bool) -> (Vec<u8>, Vec<u8>) {
        let sps = sps(1280, 720);
        let pps = vec![0x68, 0xCE, 0x38, 0x80];
        let mut out = vec![];
        let (mut c0, mut c1, mut cv, mut ca) = (0u8, 0u8, 0u8, 0u8);
        out.extend(packets(0, &section(0, &[0, 1, 0xF0, 0x00]), &mut c0, true));
        let pmt = [
            0xE1, 0x00, 0xF0, 0x00, // PCR PID, no program descriptors
            0x1B, 0xE1, 0x00, 0xF0, 0x00, // H.264 on 0x100
            0x0F, 0xE1, 0x01, 0xF0, 0x00, // AAC on 0x101
        ];
        let pmt = if with_audio { &pmt[..] } else { &pmt[..9] };
        out.extend(packets(0x1000, &section(2, pmt), &mut c1, true));
        let start = 900_000u64;
        let au = |nals: &[&[u8]]| -> Vec<u8> {
            let mut v = vec![];
            for n in nals {
                v.extend([0, 0, 0, 1]);
                v.extend_from_slice(n);
            }
            v
        };
        let aud = [0x09u8, 0xF0];
        let idr: Vec<u8> = std::iter::once(0x65)
            .chain((0..300).map(|k| k as u8))
            .collect();
        let p1: Vec<u8> = std::iter::once(0x41)
            .chain((0..200).map(|k| k as u8))
            .collect();
        let p2: Vec<u8> = std::iter::once(0x01)
            .chain((0..150).map(|k| k as u8))
            .collect();
        let v1 = au(&[&aud, &sps, &pps, &idr]);
        let v2 = au(&[&aud, &p1]);
        let v3 = au(&[&aud, &p2]);
        out.extend(packets(
            0x100,
            &pes(0xE0, start + 6006, Some(start), &v1),
            &mut cv,
            false,
        ));
        out.extend(packets(
            0x100,
            &pes(0xE0, start + 12012, Some(start + 3003), &v3),
            &mut cv,
            false,
        ));
        out.extend(packets(
            0x100,
            &pes(0xE0, start + 9009, Some(start + 6006), &v2),
            &mut cv,
            false,
        ));
        if with_audio {
            let audio = adts_frame(50).repeat(6);
            out.extend(packets(
                0x101,
                &pes(0xC0, start + 9000, None, &audio),
                &mut ca,
                false,
            ));
        }
        (out, sps)
    }

    pub(crate) fn transport_pair() -> (Vec<u8>, Vec<u8>) {
        (sample_ts(false).0, adts_frame(50).repeat(6))
    }

    #[test]
    fn sps_dimensions() {
        assert_eq!(h264_dims(&sps(1280, 720)), Some((1280, 720)));
        assert_eq!(h264_dims(&sps(1920, 1080)), Some((1920, 1080)));
        assert_eq!(h264_dims(&sps(640, 360)), Some((640, 360)));
    }

    #[test]
    fn nal_split_and_emulation_prevention() {
        let es = [
            0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9,
        ];
        let n = nal_units(&es);
        assert_eq!(n, vec![&[0x67, 1, 2][..], &[0x68, 3][..], &[0x65, 9][..]]);
        assert_eq!(rbsp(&[1, 0, 0, 3, 1, 0, 0, 3]), vec![1, 0, 0, 1, 0, 0]);
    }

    /// MED-3: "ID3" inside an AAC frame's payload is audio, not a tag
    /// (it used to cut the stream there), and a file ending in a short
    /// "ID3" tail finishes instead of spinning forever.
    #[test]
    fn adts_id3_bytes_in_payload_and_short_tail() {
        let dir = std::env::temp_dir().join(format!("wdm_adts_id3_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // A leading ID3 tag (empty body), then 5 frames; frame 2's payload
        // carries "ID3" plus bytes that would parse as a huge tag size.
        let mut data = b"ID3\x04\x00\x00\x00\x00\x00\x00".to_vec();
        for k in 0..5 {
            let mut f = adts_frame(64);
            if k == 2 {
                f[20..30].copy_from_slice(b"ID3\x04\x00\x00\x10\x00\x00\x00");
            }
            data.extend(f);
        }
        data.extend(b"ID3\x04\x00"); // truncated trailing tag
        let src = dir.join("a.aac");
        std::fs::write(&src, &data).unwrap();
        let es = dir.join("a.es");
        let mut sink = Sink {
            w: BufWriter::new(File::create(&es).unwrap()),
            off: 0,
            file: 0,
        };
        let (b, _) = demux_adts(&src, &mut sink).unwrap();
        assert_eq!(b[0].samples.len(), 5, "every frame kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adts_and_ac3_headers() {
        let f = adts_frame(100);
        let a = adts_at(&f).unwrap();
        assert_eq!((a.aot, a.sfi, a.ch, a.header, a.len), (2, 4, 2, 7, 107));
        // AC-3, 48 kHz, 192 kbps (frmsizecod 20), 5.1 (acmod 7 + LFE)
        let mut ac3 = vec![0x0B, 0x77, 0, 0, 20, 8 << 3, 0b1110_1000, 0];
        ac3[6] = 0b1110_0000; // acmod 7
        let (len, rate, _, _) = ac3_at(&ac3).unwrap();
        assert_eq!((len, rate), (768, 48000));
    }

    /// The whole path: TS packets → tracks → progressive MP4 with an
    /// avc1/avcC video track (reordered frames as ctts) and an mp4a/esds
    /// audio track delayed by 0.1 s.
    #[test]
    fn ts_to_mp4_end_to_end() {
        let dir = std::env::temp_dir().join(format!("wdm_ts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (ts, sps) = sample_ts(true);
        let src = dir.join("in.ts");
        std::fs::write(&src, &ts).unwrap();
        assert_eq!(kind_of(&src), Kind::Ts);
        let out = dir.join("out.mp4");
        let n = remux(&src, None, &out).expect("remux");
        assert!(n > 0);
        let b = std::fs::read(&out).unwrap();
        assert_eq!(&b[4..8], b"ftyp");
        let has = |tag: &[u8]| b.windows(tag.len()).any(|w| w == tag);
        assert!(has(b"avc1") && has(b"avcC") && has(b"mp4a") && has(b"esds"));
        assert!(has(b"ctts"), "reordered frames keep composition offsets");
        assert!(has(b"elst"), "audio starts 0.1 s after video");
        // The avcC carries the stream's SPS verbatim.
        assert!(b.windows(sps.len()).any(|w| w == sps.as_slice()));
        // Samples: the IDR access unit without AUD/SPS/PPS, length-prefixed.
        let idr_len = 301u32.to_be_bytes();
        assert!(b.windows(5).any(|w| w[..4] == idr_len && w[4] == 0x65));
        // The video track is 1280x720.
        assert!(b
            .windows(8)
            .any(|w| w == [0x05, 0x00, 0x00, 0x00, 0x02, 0xD0, 0x00, 0x00]));
        let mkv = dir.join("out.mkv");
        remux_into(&src, None, &mkv, true).unwrap();
        let bytes = std::fs::read(mkv).unwrap();
        assert!(bytes.starts_with(&[0x1a, 0x45, 0xdf, 0xa3]));
        for codec in [&b"V_MPEG4/ISO/AVC"[..], b"A_AAC"] {
            assert!(bytes.windows(codec.len()).any(|w| w == codec));
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ordinary_aac_samples_can_be_muxed_with_webm_and_joined_across_periods() {
        let root = tempfile::tempdir().unwrap();
        let aac = root.path().join("source.aac");
        let flat = root.path().join("audio.m4a");
        let video = root.path().join("video.webm");
        let pair = root.path().join("pair.mkv");
        let joined = root.path().join("periods.mp4");
        std::fs::write(&aac, [adts_frame(48), adts_frame(96)].concat()).unwrap();
        remux(&aac, None, &flat).unwrap();
        std::fs::write(
            &video,
            crate::mkv::tests::synth_webm("V_VP9", true, &[(0, true), (24, false)]),
        )
        .unwrap();
        crate::mkv::merge(&[&video, &flat], &pair).unwrap();
        let bytes = std::fs::read(pair).unwrap();
        assert!(bytes.windows(5).any(|s| s == b"A_AAC"));
        assert!(bytes.windows(5).any(|s| s == b"V_VP9"));
        let mut periods: Vec<_> = (0..2)
            .map(|i| crate::isom::parse(&flat, i).unwrap())
            .collect();
        // The second encoder run reports a different average bitrate.
        let description = &mut periods[1][0].stsd;
        let decoder = description
            .windows(2)
            .position(|b| b == [0x40, 0x15])
            .unwrap();
        description[decoder + 12] ^= 17;
        let tracks = crate::isom::concat_periods(periods).unwrap();
        crate::isom::write(&tracks, &[&flat, &flat], &joined).unwrap();
        let t = crate::isom::parse(&joined, 0).unwrap().pop().unwrap();
        let bytes = std::fs::read(joined).unwrap();
        assert_eq!(t.samples.len(), 4);
        for (s, size) in t.samples.iter().zip([48, 96, 48, 96]) {
            assert_eq!((s.size, s.dur), (size, 1024));
            let range = s.src as usize..s.src as usize + size as usize;
            assert!(bytes[range].iter().copied().eq(0..size as u8));
        }
    }

    /// Packed audio (ID3 + raw ADTS) remuxes on its own.
    #[test]
    fn packed_aac_to_mp4() {
        let dir = std::env::temp_dir().join(format!("wdm_adts_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let key = b"com.apple.streaming.transportStreamTimestamp\0";
        let mut frame = b"PRIV".to_vec();
        let body_len = key.len() + 8;
        frame.extend((body_len as u32).to_be_bytes());
        frame.extend([0, 0]);
        frame.extend_from_slice(key);
        frame.extend(900_000u64.to_be_bytes());
        let mut tag = b"ID3\x04\x00\x00".to_vec();
        let sz = frame.len();
        tag.extend([
            (sz >> 21) as u8 & 0x7F,
            (sz >> 14) as u8 & 0x7F,
            (sz >> 7) as u8 & 0x7F,
            sz as u8 & 0x7F,
        ]);
        tag.extend(frame);
        let mut data = tag;
        for _ in 0..10 {
            data.extend(adts_frame(64));
        }
        let src = dir.join("a.aac");
        std::fs::write(&src, &data).unwrap();
        assert_eq!(kind_of(&src), Kind::Adts);
        let out = dir.join("a.mp4");
        remux(&src, None, &out).expect("remux");
        let b = std::fs::read(&out).unwrap();
        assert!(b.windows(4).any(|w| w == b"mp4a"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
