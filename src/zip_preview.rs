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

//! Remote ZIP central-directory preview, the pure parser side.
//!
//! A `.zip` keeps its file index in the "central directory" at the end of
//! the archive, followed by the End Of Central Directory record. The
//! archive tail locates the directory so Preview can list every member
//! without downloading its contents. The parser works on archive bytes
//! independently of the transport.

/// One central-directory member.
#[derive(Clone, Debug)]
pub struct ZipEntry {
    pub name: String,
    /// Uncompressed size in bytes.
    pub usize: u64,
    /// Stored (compressed) size in bytes.
    pub csize: u64,
    /// PK method: 0 stored, 8 deflate — shown raw for anything else.
    pub method: u16,
    /// `name` ended in '/' or the DOS dir attribute was set.
    pub is_dir: bool,
    /// "YYYY-MM-DD HH:MM" from the DOS timestamp (empty when zero).
    pub modified: String,
}

/// Parsed tail-of-archive locator.
#[derive(Clone, Copy, Debug)]
pub struct Eocd {
    /// Absolute offset of the central directory as recorded (see
    /// `tail_pos` for the SFX correction).
    pub cd_offset: u64,
    /// Central directory size in bytes.
    pub cd_size: u64,
    /// Entries the directory claims to hold.
    pub count: u16,
    /// Index of this record inside the scanned tail buffer; the caller adds
    /// its tail base to learn the record's file position, correcting
    /// `cd_offset` for self-extracting archives whose zip data doesn't
    /// begin at offset 0.
    pub tail_pos: usize,
    disk: u16,
    directory_disk: u16,
    disk_count: u16,
}

const EOCD_SIG: [u8; 4] = [0x50, 0x4b, 0x05, 0x06];
const CDIR_SIG: [u8; 4] = [0x50, 0x4b, 0x01, 0x02];
const ZIP64_EOCD_SIG: [u8; 4] = *b"PK\x06\x06";
const ZIP64_LOCATOR_SIG: [u8; 4] = *b"PK\x06\x07";
pub(crate) const ZIP64_FIXED_LEN: usize = 56;
const MULTI_DISK: &str = "archive preview requires a single-volume ZIP";

pub(crate) struct Directory {
    pub offset: u64,
    pub size: u64,
    pub count: u64,
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}
fn rd64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Scan a file tail for the EOCD record, the LAST thing in a well-formed
/// zip (optionally followed by a <=64 KiB comment): scan backwards and
/// require `record + comment` to land exactly on the tail's end, guarding
/// against the signature appearing inside compressed data or a comment.
pub fn find_eocd(tail: &[u8]) -> Option<Eocd> {
    if tail.len() < 22 {
        return None;
    }
    for i in (0..=tail.len() - 22).rev() {
        if tail[i..i + 4] == EOCD_SIG {
            let comment = rd16(tail, i + 20) as usize;
            if i + 22 + comment != tail.len() {
                continue; // signature inside data, not the record
            }
            return Some(Eocd {
                cd_offset: rd32(tail, i + 16) as u64,
                cd_size: rd32(tail, i + 12) as u64,
                count: rd16(tail, i + 10),
                tail_pos: i,
                disk: rd16(tail, i + 4),
                directory_disk: rd16(tail, i + 6),
                disk_count: rd16(tail, i + 8),
            });
        }
    }
    None
}

impl Eocd {
    pub(crate) fn directory(self, file_pos: u64) -> Result<Directory, &'static str> {
        if self.disk != 0 || self.directory_disk != 0 || self.disk_count != self.count {
            return Err(MULTI_DISK);
        }
        // Self-extracting ZIPs can record offsets relative to the embedded
        // archive, whose directory ends at the physical EOCD position.
        let offset = file_pos
            .checked_sub(self.cd_size)
            .filter(|offset| *offset >= self.cd_offset)
            .ok_or("Invalid zip directory location")?;
        Ok(Directory {
            offset,
            size: self.cd_size,
            count: u64::from(self.count),
        })
    }
}

pub(crate) struct Zip64Locator {
    pub record_offset: u64,
    pub tail_pos: usize,
}

impl Zip64Locator {
    pub(crate) fn find(tail: &[u8], eocd: Eocd) -> Result<Option<Self>, &'static str> {
        let Some(tail_pos) = eocd.tail_pos.checked_sub(20) else {
            return Ok(None);
        };
        let locator = &tail[tail_pos..eocd.tail_pos];
        if locator[..4] != ZIP64_LOCATOR_SIG {
            return Ok(None);
        }
        if rd32(locator, 4) != 0 || rd32(locator, 16) != 1 {
            return Err(MULTI_DISK);
        }
        Ok(Some(Self {
            record_offset: rd64(locator, 8),
            tail_pos,
        }))
    }

    pub(crate) fn read_directory(
        &self,
        record: &[u8],
        record_pos: u64,
        locator_pos: u64,
    ) -> Option<Directory> {
        if record.len() < ZIP64_FIXED_LEN
            || record[..4] != ZIP64_EOCD_SIG
            || rd64(record, 4).checked_add(12)? != locator_pos.checked_sub(record_pos)?
            || rd32(record, 16) != 0
            || rd32(record, 20) != 0
            || rd64(record, 24) != rd64(record, 32)
        {
            return None;
        }
        let archive_start = record_pos.checked_sub(self.record_offset)?;
        let offset = archive_start.checked_add(rd64(record, 48))?;
        let size = rd64(record, 40);
        if offset.checked_add(size)? > record_pos {
            return None;
        }
        Some(Directory {
            offset,
            size,
            count: rd64(record, 32),
        })
    }

    /// Search a byte range ending at the locator; the footer length
    /// distinguishes the real record from a signature in its extension.
    pub(crate) fn directory_before(&self, bytes: &[u8], locator_pos: u64) -> Option<Directory> {
        let start = locator_pos.checked_sub(bytes.len() as u64)?;
        let first = usize::try_from(self.record_offset.saturating_sub(start)).ok()?;
        bytes
            .get(first..)?
            .windows(ZIP64_FIXED_LEN)
            .enumerate()
            .rev()
            .find_map(|(i, header)| {
                self.read_directory(header, start + (first + i) as u64, locator_pos)
            })
    }
}

/// DOS date `(y-1980)<<9|m<<5|d` + time `h<<11|m<<5|s/2`.
fn dos_date(date: u16, time: u16) -> String {
    if date == 0 {
        return String::new();
    }
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        ((date >> 9) & 0x7f) + 1980,
        (date >> 5) & 0x0f,
        date & 0x1f,
        (time >> 11) & 0x1f,
        (time >> 5) & 0x3f,
    )
}

fn extra_field(mut fields: &[u8], tag: u16) -> Option<&[u8]> {
    while fields.len() >= 4 {
        let end = 4 + usize::from(rd16(fields, 2));
        let body = fields.get(4..end)?;
        if rd16(fields, 0) == tag {
            return Some(body);
        }
        fields = &fields[end..];
    }
    None
}

/// The Zip64 block stores only the values whose classic fields overflowed,
/// in order: uncompressed size, compressed size, local header offset, disk.
fn zip64(extra: &[u8], usize32: u32, csize32: u32) -> (u64, u64) {
    let Some(body) = extra_field(extra, 0x0001) else {
        return (usize32 as u64, csize32 as u64);
    };
    let mut values = body.as_chunks::<8>().0.iter().map(|chunk| rd64(chunk, 0));
    let mut size = |classic| {
        if classic == u32::MAX {
            values.next().unwrap_or(0)
        } else {
            u64::from(classic)
        }
    };
    (size(usize32), size(csize32))
}

// IBM Code Page 437 bytes 0x80 through 0xff, in byte order.
const CP437_HIGH: [char; 128] = [
    'Ç', 'ü', 'é', 'â', 'ä', 'à', 'å', 'ç', 'ê', 'ë', 'è', 'ï', 'î', 'ì', 'Ä', 'Å', 'É', 'æ', 'Æ',
    'ô', 'ö', 'ò', 'û', 'ù', 'ÿ', 'Ö', 'Ü', '¢', '£', '¥', '₧', 'ƒ', 'á', 'í', 'ó', 'ú', 'ñ', 'Ñ',
    'ª', 'º', '¿', '⌐', '¬', '½', '¼', '¡', '«', '»', '░', '▒', '▓', '│', '┤', '╡', '╢', '╖', '╕',
    '╣', '║', '╗', '╝', '╜', '╛', '┐', '└', '┴', '┬', '├', '─', '┼', '╞', '╟', '╚', '╔', '╩', '╦',
    '╠', '═', '╬', '╧', '╨', '╤', '╥', '╙', '╘', '╒', '╓', '╫', '╪', '┘', '┌', '█', '▄', '▌', '▐',
    '▀', 'α', 'ß', 'Γ', 'π', 'Σ', 'σ', 'µ', 'τ', 'Φ', 'Θ', 'Ω', 'δ', '∞', 'φ', 'ε', '∩', '≡', '±',
    '≥', '≤', '⌠', '⌡', '÷', '≈', '°', '∙', '·', '√', 'ⁿ', '²', '■', '\u{a0}',
];

fn member_name(raw: &[u8], flags: u16, extra: &[u8]) -> String {
    if flags & (1 << 11) != 0 {
        return String::from_utf8_lossy(raw).into_owned();
    }
    // The Info-ZIP Unicode Path field describes this name only if the
    // stored checksum still matches the raw name in the central header.
    if let Some(path) = extra_field(extra, 0x7075).filter(|path| path.len() > 5 && path[0] == 1) {
        let mut crc = flate2::Crc::new();
        crc.update(raw);
        if rd32(path, 1) == crc.sum() {
            if let Ok(decoded) = std::str::from_utf8(&path[5..]) {
                return decoded.to_owned();
            }
        }
    }
    if raw.is_ascii() {
        return String::from_utf8_lossy(raw).into_owned();
    }
    raw.iter()
        .map(|&byte| {
            if byte.is_ascii() {
                char::from(byte)
            } else {
                CP437_HIGH[usize::from(byte - 0x80)]
            }
        })
        .collect()
}

/// Parse the central directory blob into member entries.
pub fn parse_dir(buf: &[u8]) -> Vec<ZipEntry> {
    let mut out = Vec::new();
    let mut i = 0usize;
    while i + 46 <= buf.len() && buf[i..i + 4] == CDIR_SIG {
        let flags = rd16(buf, i + 8);
        let method = rd16(buf, i + 10);
        let mtime = rd16(buf, i + 12);
        let mdate = rd16(buf, i + 14);
        let csize32 = rd32(buf, i + 20);
        let usize32 = rd32(buf, i + 24);
        let nlen = rd16(buf, i + 28) as usize;
        let elen = rd16(buf, i + 30) as usize;
        let clen = rd16(buf, i + 32) as usize;
        let extattr = rd32(buf, i + 38);
        let end = i + 46 + nlen + elen + clen;
        if end > buf.len() {
            break;
        }
        let raw_name = &buf[i + 46..i + 46 + nlen];
        let extra = &buf[i + 46 + nlen..i + 46 + nlen + elen];
        let name = member_name(raw_name, flags, extra);
        let (usize_, csize) = if usize32 == u32::MAX || csize32 == u32::MAX {
            zip64(extra, usize32, csize32)
        } else {
            (usize32 as u64, csize32 as u64)
        };
        let is_dir = name.ends_with('/') || (extattr & 0x10) != 0;
        out.push(ZipEntry {
            name,
            usize: usize_,
            csize,
            method,
            is_dir,
            modified: dos_date(mdate, mtime),
        });
        i = end;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build a minimal in-memory zip: N stored entries, a central
    /// directory, and the EOCD — byte-accurate so the parser sees the
    /// real thing.
    fn synth_zip(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut file = Vec::new();
        let mut cd = Vec::new();
        for (name, data) in entries {
            let off = file.len() as u32;
            // local header PK\x03\x04
            file.extend_from_slice(&[0x50, 0x4b, 0x03, 0x04]);
            file.extend_from_slice(&20u16.to_le_bytes()); // version
            file.extend_from_slice(&0u16.to_le_bytes()); // flags
            file.extend_from_slice(&0u16.to_le_bytes()); // method stored
            file.extend_from_slice(&0u16.to_le_bytes()); // time
            file.extend_from_slice(&0u16.to_le_bytes()); // date
            file.extend_from_slice(&0u32.to_le_bytes()); // crc
            file.extend_from_slice(&(data.len() as u32).to_le_bytes());
            file.extend_from_slice(&(data.len() as u32).to_le_bytes());
            file.extend_from_slice(&(name.len() as u16).to_le_bytes());
            file.extend_from_slice(&0u16.to_le_bytes()); // extra
            file.extend_from_slice(name.as_bytes());
            file.extend_from_slice(data);
            // central dir record
            cd.extend_from_slice(&CDIR_SIG);
            cd.extend_from_slice(&20u16.to_le_bytes()); // made by
            cd.extend_from_slice(&20u16.to_le_bytes()); // needed
            cd.extend_from_slice(&0u16.to_le_bytes()); // flags
            cd.extend_from_slice(&0u16.to_le_bytes()); // method
            cd.extend_from_slice(&(0x9c21u16).to_le_bytes()); // time 19:33
            cd.extend_from_slice(&(0x5866u16).to_le_bytes()); // date 2024-03-06
            cd.extend_from_slice(&0u32.to_le_bytes()); // crc
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(data.len() as u32).to_le_bytes());
            cd.extend_from_slice(&(name.len() as u16).to_le_bytes());
            cd.extend_from_slice(&0u16.to_le_bytes()); // extra
            cd.extend_from_slice(&0u16.to_le_bytes()); // comment
            cd.extend_from_slice(&0u16.to_le_bytes()); // disk
            cd.extend_from_slice(&0u16.to_le_bytes()); // int attr
            cd.extend_from_slice(&0u32.to_le_bytes()); // ext attr
            cd.extend_from_slice(&off.to_le_bytes());
            cd.extend_from_slice(name.as_bytes());
        }
        let cd_off = file.len() as u32;
        file.extend_from_slice(&cd);
        // EOCD
        file.extend_from_slice(&EOCD_SIG);
        file.extend_from_slice(&0u16.to_le_bytes()); // disk
        file.extend_from_slice(&0u16.to_le_bytes()); // cd disk
        file.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        file.extend_from_slice(&(entries.len() as u16).to_le_bytes());
        file.extend_from_slice(&(cd.len() as u32).to_le_bytes());
        file.extend_from_slice(&cd_off.to_le_bytes());
        file.extend_from_slice(&0u16.to_le_bytes()); // comment
        file
    }

    #[test]
    fn eocd_locates_and_dir_parses() {
        let z = synth_zip(&[("a.txt", b"hello"), ("dir/b.bin", b"0123456789")]);
        let tail = &z[z.len() - 700.min(z.len())..];
        let e = find_eocd(tail).expect("eocd");
        assert_eq!(e.count, 2);
        let cd = &z[e.cd_offset as usize..(e.cd_offset + e.cd_size) as usize];
        let ents = parse_dir(cd);
        assert_eq!(ents.len(), 2);
        assert_eq!(ents[0].name, "a.txt");
        assert_eq!(ents[0].usize, 5);
        assert_eq!(ents[1].name, "dir/b.bin");
        assert_eq!(ents[1].usize, 10);
        assert_eq!(ents[0].modified, "2024-03-06 19:33");
    }

    #[test]
    fn eocd_with_comment() {
        let mut z = synth_zip(&[("x", b"y")]);
        let n = z.len();
        // grow the EOCD comment field to 5 and append the comment
        z[n - 2] = 5;
        z.extend_from_slice(b"hello");
        let e = find_eocd(&z[z.len() - 200.min(z.len())..]).expect("eocd");
        assert_eq!(e.count, 1);
    }

    #[test]
    fn eocd_rejects_garbage() {
        assert!(find_eocd(b"not a zip at all").is_none());
        assert!(find_eocd(&[0u8; 64]).is_none());
    }

    fn encoded_entry(name: &[u8], flags: u16, extra: &[u8]) -> ZipEntry {
        let mut row = vec![0; 46];
        row[..4].copy_from_slice(&CDIR_SIG);
        row[8..10].copy_from_slice(&flags.to_le_bytes());
        row[28..30].copy_from_slice(&(name.len() as u16).to_le_bytes());
        row[30..32].copy_from_slice(&(extra.len() as u16).to_le_bytes());
        row.extend_from_slice(name);
        row.extend_from_slice(extra);
        parse_dir(&row).pop().unwrap()
    }

    #[test]
    fn preview_decodes_zip_names_with_cp437_and_utf8_flags() {
        assert_eq!(encoded_entry(b"caf\x82.txt", 0, &[]).name, "café.txt");
        assert_eq!(
            encoded_entry("資料/".as_bytes(), 1 << 11, &[]).name,
            "資料/"
        );
    }

    #[test]
    fn preview_uses_unicode_path_only_when_it_matches_the_header() {
        let legacy = b"caf\x82.txt";
        let mut field = vec![0x75, 0x70];
        let name = "資料/".as_bytes();
        field.extend_from_slice(&((5 + name.len()) as u16).to_le_bytes());
        field.push(1);
        field.extend_from_slice(&0xa0976e8fu32.to_le_bytes()); // CRC-32 of the original name
        field.extend_from_slice(name);
        let entry = encoded_entry(legacy, 0, &field);
        assert_eq!(entry.name, "資料/");
        assert!(entry.is_dir);

        assert_eq!(encoded_entry(b"new.txt", 0, &field).name, "new.txt");
        assert_eq!(
            encoded_entry("雪.txt".as_bytes(), 1 << 11, &field).name,
            "雪.txt"
        );
        assert_eq!(
            encoded_entry(legacy, 0, &field[..field.len() - 1]).name,
            "café.txt"
        );
        let last = field.len() - 1;
        field[last] = 0xff;
        assert_eq!(encoded_entry(legacy, 0, &field).name, "café.txt");
        field[4] = 2;
        field[last] = b'/';
        assert_eq!(encoded_entry(legacy, 0, &field).name, "café.txt");
    }

    #[test]
    fn zip64_sizes_skip_unrelated_fields_and_preserve_order() {
        let uncompressed = 5_000_000_000u64;
        let compressed = 4_500_000_000u64;
        let mut extra = vec![0x75, 0x70, 1, 0, 0, 1, 0, 16, 0];
        extra.extend_from_slice(&uncompressed.to_le_bytes());
        extra.extend_from_slice(&compressed.to_le_bytes());
        assert_eq!(
            zip64(&extra, u32::MAX, u32::MAX),
            (uncompressed, compressed)
        );
        assert_eq!(zip64(&extra, 45, u32::MAX), (45, uncompressed));
    }

    #[test]
    fn sfx_preamble_shifts_dir_offset() {
        // A fake "executable" preamble before the zip — the recorded
        // cd_offset stays archive-relative, so the caller's delta is
        // exactly the preamble length.
        let sfx = b"MZ-pretend-executable-bytes!";
        let z = synth_zip(&[("f.txt", b"data")]);
        let mut file = sfx.to_vec();
        file.extend_from_slice(&z);
        let tail_base = (file.len() - 200.min(file.len())) as u64;
        let tail = &file[tail_base as usize..];
        let e = find_eocd(tail).expect("eocd");
        let eocd_file_pos = tail_base + e.tail_pos as u64;
        let cd_offset = e.cd_offset + eocd_file_pos.saturating_sub(e.cd_offset + e.cd_size);
        let cd = &file[cd_offset as usize..(cd_offset + e.cd_size) as usize];
        let ents = parse_dir(cd);
        assert_eq!(ents.len(), 1);
        assert_eq!(ents[0].name, "f.txt");
    }

    fn zip64_footer(cd_offset: u64, cd_size: u64, count: u64, extra: &[u8]) -> Vec<u8> {
        let mut footer = Vec::new();
        footer.extend_from_slice(b"PK\x06\x06");
        footer.extend_from_slice(&(44 + extra.len() as u64).to_le_bytes());
        footer.extend_from_slice(&[45, 0, 45, 0]);
        footer.extend_from_slice(&[0; 8]); // disk numbers
        footer.extend_from_slice(&count.to_le_bytes());
        footer.extend_from_slice(&count.to_le_bytes());
        footer.extend_from_slice(&cd_size.to_le_bytes());
        footer.extend_from_slice(&cd_offset.to_le_bytes());
        footer.extend_from_slice(extra);
        footer.extend_from_slice(b"PK\x06\x07");
        footer.extend_from_slice(&[0; 4]); // first disk
        footer.extend_from_slice(&(cd_offset + cd_size).to_le_bytes());
        footer.extend_from_slice(&1u32.to_le_bytes());
        footer.extend_from_slice(&EOCD_SIG);
        footer.extend_from_slice(&[0; 4]); // disk numbers
        footer.extend_from_slice(&[0xff; 12]); // classic count, size and offset
        footer.extend_from_slice(&[0; 2]); // comment length
        footer
    }

    #[test]
    fn zip64_directory_preserves_wide_counts_and_embedded_offsets() {
        let cd_offset = u64::from(u32::MAX) + 200;
        let cd_size = 4 * 1024 * 1024;
        let archive_start = 4096;
        let count = 65_537;
        let mut footer = zip64_footer(cd_offset, cd_size, count, b"\xff\xff\x04\0\0\0PK\x06\x06");
        let record_pos = archive_start + cd_offset + cd_size;
        let eocd = find_eocd(&footer).unwrap();
        let locator = Zip64Locator::find(&footer, eocd).unwrap().unwrap();
        let locator_pos = record_pos + locator.tail_pos as u64;
        let directory = locator
            .directory_before(&footer[..locator.tail_pos], locator_pos)
            .unwrap();
        assert_eq!(directory.offset, archive_start + cd_offset);
        assert_eq!(directory.size, cd_size);
        assert_eq!(directory.count, count);

        // A record that runs into the next footer must never be used.
        footer[4..12].copy_from_slice(&u64::MAX.to_le_bytes());
        assert!(locator
            .directory_before(&footer[..locator.tail_pos], locator_pos)
            .is_none());
    }

    #[test]
    fn remote_zip64_preview_requests_only_the_tail_above_four_gib() {
        use std::io::{BufRead, BufReader, Write};
        use std::net::TcpListener;
        use std::time::Duration;

        let classic = synth_zip(&[("large-archive.bin", b"fixture")]);
        let eocd = find_eocd(&classic).unwrap();
        let cd = &classic[eocd.cd_offset as usize..eocd.tail_pos];
        let cd_offset = u64::from(u32::MAX) + 1234;
        let footer = zip64_footer(cd_offset, cd.len() as u64, 1, &[]);
        let tail_len = 66 * 1024;
        let mut tail = vec![0; tail_len - cd.len() - footer.len()];
        tail.extend_from_slice(cd);
        tail.extend_from_slice(&footer);
        let total = cd_offset + (cd.len() + footer.len()) as u64;
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/archive.zip", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut socket, _) = listener.accept().unwrap();
            socket
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = BufReader::new(&mut socket);
            let mut range = None;
            loop {
                let mut line = String::new();
                assert_ne!(request.read_line(&mut line).unwrap(), 0);
                if line == "\r\n" {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("range:") {
                    range = Some(value.trim().to_owned());
                }
            }
            let start = total - tail_len as u64;
            let end = total - 1;
            assert_eq!(range, Some(format!("bytes={start}-{end}")));
            write!(
                socket,
                "HTTP/1.1 206 Partial Content\r\nContent-Length: {tail_len}\r\nContent-Range: bytes {start}-{end}/{total}\r\nConnection: close\r\n\r\n"
            )
            .unwrap();
            socket.write_all(&tail).unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let mut item = crate::model::DownloadItem::new(1, url, dir.path().into(), "General".into());
        item.total = Some(total);
        let settings = crate::model::Settings::default();
        let proxy = crate::net::shared_proxy(&crate::model::ProxyCfg::default());
        let opts = crate::engine::EngOpts::for_url(&settings, &item.url, &proxy);
        let result = crate::engine::zip_listing(&item, &opts);
        server.join().unwrap();
        let entries = result.unwrap_or_else(|error| match error {
            crate::engine::RunErr::Msg(message) => panic!("{message}"),
            _ => panic!("unexpected archive preview error"),
        });
        assert_eq!(entries.len(), 1);
        assert_eq!(entries[0].name, "large-archive.bin");
        assert_eq!(entries[0].usize, 7);
    }
}
