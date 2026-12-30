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

use super::{audio_entry, boxed, invalid, stsd, Bits};
use std::io::{self, Read, Seek, SeekFrom};

pub(super) struct Frame {
    kind: u32,
    id: usize,
    rate: u32,
    blocks: u32,
    fields: u16,
    channels: u16,
    joc_complexity: Option<u8>,
}

impl Frame {
    pub(super) fn read(input: &mut (impl Read + Seek), offset: u64, end: u64) -> io::Result<Self> {
        if end - offset < 8 {
            return Err(invalid("Truncated Enhanced AC-3 frame"));
        }
        // The fields needed from the BSI fit even with the longest mixing metadata.
        let mut header = [0; 128];
        input.read_exact(&mut header[..4])?;
        let size = ((usize::from(header[2] & 7) << 8 | usize::from(header[3])) + 1) * 2;
        let next = offset + size as u64;
        if size < 8 || next > end {
            return Err(invalid("Invalid Enhanced AC-3 frame size"));
        }
        let count = size.min(header.len());
        input.read_exact(&mut header[4..count])?;
        let frame = Self::parse(&header[..count])
            .ok_or_else(|| invalid("Invalid Enhanced AC-3 bitstream information"))?;
        input.seek(SeekFrom::Start(next))?;
        Ok(frame)
    }

    fn parse(header: &[u8]) -> Option<Self> {
        if header[..2] != [0x0b, 0x77] {
            return None;
        }
        let mut bits = Bits::new(&header[2..]);
        let kind = bits.u(2);
        let id = bits.u(3) as usize;
        bits.skip(11); // Frame size was checked before reading the header.
        let fscod = bits.u(2);
        let code = bits.u(2) as usize;
        let (rate, blocks) = if fscod == 3 {
            (*[24000, 22050, 16000].get(code)?, 6)
        } else {
            ([48000, 44100, 32000][fscod as usize], [1, 2, 3, 6][code])
        };
        let acmod = bits.u(3);
        let lfe = bits.u(1);
        let bsid = bits.u(5);
        if kind == 3 || !(11..=16).contains(&bsid) {
            return None;
        }
        bits.skip(5); // dialnorm
        optional(&mut bits, 8);
        if acmod == 0 {
            bits.skip(5); // dialnorm2
            optional(&mut bits, 8);
        }
        let (fields, channels, joc_complexity) = if kind == 1 {
            let map = if bits.u(1) == 1 { bits.u(16) as u16 } else { 0 };
            // ETSI tables E.1.4 and F.6.1 use opposite bit order and omit the top-surround pair.
            let channels = ((map & 0x07f8).reverse_bits() >> 5) | ((map & 2) << 7);
            (0, channels, None)
        } else {
            let information = service_mode(&mut bits, kind, acmod, lfe, blocks);
            let mode = information.unwrap_or(0);
            let associated = u32::from((2..7).contains(&mode) || (mode == 7 && acmod == 1));
            let fields =
                (fscod << 14) | (bsid << 9) | (associated << 7) | (mode << 4) | (acmod << 1) | lfe;
            let joc_complexity = if kind == 0 && id == 0 && acmod == 7 && lfe == 1 {
                if information.is_some() {
                    bits.skip(4); // copyrightb, origbs, dsurexmod
                    optional(&mut bits, 8); // audio production information
                    if fscod != 3 {
                        bits.skip(1); // sourcefscod
                    }
                }
                if blocks != 6 {
                    bits.skip(1); // convsync
                }
                read_joc_complexity(&mut bits)
            } else {
                None
            };
            (fields as u16, 0, joc_complexity)
        };
        (bits.pos <= (header.len() - 2) * 8).then_some(Self {
            kind,
            id,
            rate,
            blocks,
            fields,
            channels,
            joc_complexity,
        })
    }

    pub(super) fn starts_set(&self) -> bool {
        self.kind != 1 && self.id == 0
    }
}

fn optional(bits: &mut Bits<'_>, len: usize) {
    if bits.u(1) == 1 {
        bits.skip(len);
    }
}

// Skip the mixing metadata in ETSI E.1.2.2 to reach the optional service mode.
fn service_mode(bits: &mut Bits<'_>, kind: u32, acmod: u32, lfe: u32, blocks: u32) -> Option<u32> {
    if bits.u(1) == 1 {
        if acmod > 2 {
            bits.skip(2 + if acmod & 1 != 0 { 6 } else { 0 });
        }
        if acmod & 4 != 0 {
            bits.skip(6);
        }
        if lfe != 0 {
            optional(bits, 5);
        }
        if kind == 0 {
            optional(bits, 6); // pgmscl
            if acmod == 0 {
                optional(bits, 6); // pgmscl2
            }
            optional(bits, 6); // extpgmscl
            let mix_len = match bits.u(2) {
                1 => 5,
                2 => 12,
                3 => (bits.u(5) as usize + 2) * 8,
                _ => 0,
            };
            bits.skip(mix_len);
            if acmod < 2 {
                optional(bits, 14); // paninfo
                if acmod == 0 {
                    optional(bits, 14); // paninfo2
                }
            }
            if bits.u(1) == 1 {
                if blocks == 1 {
                    bits.skip(5);
                } else {
                    for _ in 0..blocks {
                        optional(bits, 5); // blkmixcfginfo
                    }
                }
            }
        }
    }
    (bits.u(1) == 1).then(|| bits.u(3))
}

fn read_joc_complexity(bits: &mut Bits<'_>) -> Option<u8> {
    if bits.u(1) == 0 {
        return None;
    }
    let size = bits.u(6) as usize + 1;
    // Dolby Digital Plus extension type A is the least significant bit of addbsi.
    if size == 1 {
        bits.skip(8);
        return None;
    }
    let flags = bits.u(8);
    let complexity = bits.u(8) as u8;
    bits.skip((size - 2) * 8);
    (flags & 1 != 0 && (1..=16).contains(&complexity)).then_some(complexity)
}

#[derive(Eq, PartialEq)]
pub(super) struct Program {
    fields: u16,
    dependents: usize,
    channels: u16,
    converted: bool,
}

#[derive(Default)]
pub(super) struct FrameSet {
    pub(super) rate: u32,
    pub(super) blocks: u32,
    pub(super) programs: Vec<Program>,
    pub(super) joc_complexity: Option<u8>,
}

impl FrameSet {
    pub(super) fn push(&mut self, frame: Frame) -> io::Result<()> {
        let bad_order = || invalid("Invalid Enhanced AC-3 substream order");
        if self.programs.is_empty() {
            if !frame.starts_set() {
                return Err(bad_order());
            }
            self.rate = frame.rate;
            self.blocks = frame.blocks;
            self.joc_complexity = frame.joc_complexity;
        } else if frame.rate != self.rate || frame.blocks != self.blocks {
            return Err(invalid("Inconsistent Enhanced AC-3 substream timing"));
        }
        if frame.kind == 1 {
            let program = self.programs.last_mut().ok_or_else(bad_order)?;
            if program.converted || frame.id != program.dependents {
                return Err(bad_order());
            }
            program.dependents += 1;
            program.channels |= frame.channels;
        } else {
            if frame.id != self.programs.len() {
                return Err(bad_order());
            }
            self.programs.push(Program {
                fields: frame.fields,
                dependents: 0,
                channels: 0,
                converted: frame.kind == 2,
            });
        }
        Ok(())
    }
}

pub(super) fn description(
    rate: u32,
    programs: &[Program],
    peak_kbps: u16,
    joc_complexity: Option<u8>,
) -> Vec<u8> {
    let header = (peak_kbps << 3) | (programs.len() - 1) as u16;
    let mut specific = header.to_be_bytes().to_vec();
    for program in programs {
        specific.extend(program.fields.to_be_bytes());
        let channels = ((program.dependents as u16) << 9) | program.channels;
        specific.push((channels >> 8) as u8);
        if program.dependents != 0 {
            specific.push(channels as u8);
        }
    }
    if let Some(complexity) = joc_complexity {
        specific.extend([1, complexity]);
    }
    stsd(audio_entry(b"ec-3", 2, rate, boxed(b"dec3", specific)))
}
