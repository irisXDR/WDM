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

//! Microsoft Windows Media HTTP Streaming Protocol (MS-WMSP).
use super::*;
use std::io::{BufRead, BufReader};
const HEADER: [u8; 16] = [
    0x30, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0, 0xaa, 0, 0x62, 0xce, 0x6c,
];
const FILE: [u8; 16] = [
    0xa1, 0xdc, 0xab, 0x8c, 0x47, 0xa9, 0xcf, 0x11, 0x8e, 0xe4, 0, 0xc0, 0x0c, 0x20, 0x53, 0x65,
];
const STREAM: [u8; 16] = [
    0x91, 0x07, 0xdc, 0xb7, 0xb7, 0xa9, 0xcf, 0x11, 0x8e, 0xe6, 0, 0xc0, 0x0c, 0x20, 0x53, 0x65,
];
const DATA: [u8; 16] = [
    0x36, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0, 0xaa, 0, 0x62, 0xce, 0x6c,
];
const MAX_HEADER: usize = 4 << 20;
fn err(msg: &str) -> RunErr {
    RunErr::Msg(format!("MMS: {msg}"))
}
fn le64(b: &[u8]) -> u64 {
    u64::from_le_bytes(b[..8].try_into().unwrap())
}
fn le32(b: &[u8]) -> u32 {
    u32::from_le_bytes(b[..4].try_into().unwrap())
}

fn packet(r: &mut impl Read) -> Result<(u8, Vec<u8>), RunErr> {
    let mut h = [0; 4];
    r.read_exact(&mut h).map_err(io_err)?;
    if h[0] & 127 != b'$' {
        return Err(err("invalid packet marker"));
    }
    let mut body = vec![0; u16::from_le_bytes([h[2], h[3]]) as usize];
    r.read_exact(&mut body).map_err(io_err)?;
    Ok((h[1], body))
}
pub(super) struct Presentation {
    pub(super) packet: usize,
    pub(super) streams: Vec<u16>,
    pub(super) header: Vec<u8>,
}
fn header(
    r: &mut impl Read,
    ctl: &Arc<TaskCtl>,
    mut first: Option<(u8, Vec<u8>)>,
) -> Result<Presentation, RunErr> {
    let mut buf = vec![];
    loop {
        check_ctl(ctl)?;
        let (kind, p) = match first.take() {
            Some(p) => p,
            None => packet(r)?,
        };
        if kind != b'H' || p.len() < 8 {
            return Err(err("expected ASF header packet"));
        }
        buf.extend_from_slice(&p[8..]);
        if buf.len() > MAX_HEADER {
            return Err(err("header too large"));
        }
        if p[5] & 8 != 0 || (p[5] == 0 && buf.len() >= 30 && le64(&buf[16..]) <= buf.len() as u64) {
            break;
        }
    }
    parse_asf_header(buf)
}

pub(super) fn parse_asf_header(mut buf: Vec<u8>) -> Result<Presentation, RunErr> {
    if buf.len() < 30 || buf[..16] != HEADER {
        return Err(err("invalid ASF header"));
    }
    let size = usize::try_from(le64(&buf[16..])).map_err(|_| err("ASF header size"))?;
    if !(30..=buf.len()).contains(&size) {
        return Err(err("incomplete ASF header"));
    }
    let mut at = 30;
    let mut streams = vec![];
    let mut file = None;
    while at < size {
        let left = &buf[at..size];
        if left.len() < 24 {
            return Err(err("truncated ASF object"));
        }
        let n = usize::try_from(le64(&left[16..])).map_err(|_| err("invalid ASF object size"))?;
        if !(24..=left.len()).contains(&n) {
            return Err(err("invalid ASF object length"));
        }
        if left[..16] == FILE && n >= 104 {
            let max = le32(&left[96..]) as usize;
            if !(1..=(1 << 20)).contains(&max) {
                return Err(err("invalid ASF packet size"));
            }
            file = Some((max, left[24..40].to_vec(), le64(&left[56..])));
        }
        if left[..16] == STREAM && n >= 78 {
            streams.push(u16::from_le_bytes([left[72], left[73]]) & 127);
        }
        at += n;
    }
    let (packet, id, count) = file.ok_or_else(|| err("missing file properties"))?;
    if buf.len() == size {
        buf.extend_from_slice(&DATA);
        buf.extend_from_slice(
            &count
                .saturating_mul(packet as u64)
                .saturating_add(50)
                .to_le_bytes(),
        );
        buf.extend_from_slice(&id);
        buf.extend_from_slice(&count.to_le_bytes());
        buf.extend_from_slice(&[1, 1]);
    } else if buf.len() != size + 50 || buf[size..size + 16] != DATA {
        return Err(err("invalid ASF data object"));
    }
    Ok(Presentation {
        packet,
        streams,
        header: buf,
    })
}
pub(super) fn download(
    item: &DownloadItem,
    opts: &EngOpts,
    ctl: &Arc<TaskCtl>,
    write: &mut dyn FnMut(&[u8]) -> Result<(), RunErr>,
) -> Result<(), RunErr> {
    let (_, location) = item
        .url
        .split_once(':')
        .ok_or_else(|| err("invalid address"))?;
    let url = format!("http:{location}");
    let request = |address: &str, pragma: &str, session: Option<(&str, u64)>| {
        call_follow(address, None, |target, _| {
            let same_origin = session.filter(|(origin, _)| {
                url::Url::parse(origin)
                    .ok()
                    .zip(url::Url::parse(target).ok())
                    .is_some_and(|(a, b)| a.origin() == b.origin())
            });
            let fields = match same_origin {
                Some((_, id)) => format!("{pragma},client-id={id}"),
                None => pragma.to_string(),
            };
            item_headers(
                agent_for_item(opts, item, target, false).get(target),
                item,
                target,
                opts,
            )
            .set("User-Agent", "NSPlayer/12.0.0.0")
            .set("Accept", "*/*")
            .set("Pragma", &fields)
        })
        .map_err(|e| match e {
            CallErr::Http(e) => RunErr::from(e),
            CallErr::Refused(s) => RunErr::Msg(s),
        })
    };
    let response = request(
        &url,
        "no-cache,request-context=1,rate=1.000000,stream-time=0,stream-offset=0:0,max-duration=0",
        None,
    )?;
    let server = response.get_url().to_string();
    let session = response
        .all("Pragma")
        .into_iter()
        .flat_map(|f| f.split(','))
        .filter_map(|f| f.trim().split_once('='))
        .find_map(|(k, v)| {
            k.eq_ignore_ascii_case("client-id")
                .then(|| v.trim().parse::<u64>().ok())
                .flatten()
        });
    let mut desc = BufReader::new(response.into_reader());
    // Some servers roll the address over to an ordinary ASF file.
    if desc.fill_buf().map_err(io_err)?.first() == Some(&HEADER[0]) {
        let mut guid = [0; 16];
        desc.read_exact(&mut guid).map_err(io_err)?;
        if guid != HEADER {
            return Err(err("response is not ASF"));
        }
        write(&guid)?;
        let mut buf = [0; 32768];
        loop {
            check_ctl(ctl)?;
            let n = desc.read(&mut buf).map_err(io_err)?;
            if n == 0 {
                break;
            }
            write(&buf[..n])?;
        }
        return Ok(());
    }
    let description = header(&mut desc, ctl, None)?;
    drop(desc);
    let selection = description
        .streams
        .iter()
        .map(|id| format!("ffff:{id}:0"))
        .collect::<Vec<_>>()
        .join(" ");
    let fields=format!("no-cache,request-context=2,rate=1.000000,stream-time=0,stream-offset=0:0,max-duration=0,xPlayStrm=1,stream-switch-count={},stream-switch-entry={selection}",description.streams.len());
    let mut playback = BufReader::new(
        request(&server, &fields, session.map(|id| (server.as_str(), id)))?.into_reader(),
    );
    let mut first = Some(packet(&mut playback)?);
    let active = if first.as_ref().is_some_and(|(k, _)| *k == b'H') {
        header(&mut playback, ctl, first.take())?
    } else {
        description
    };
    write(&active.header)?;
    let mut count = 0u64;
    loop {
        check_ctl(ctl)?;
        let (kind, mut p) = match first.take() {
            Some(p) => p,
            None => packet(&mut playback)?,
        };
        match kind {
            b'D' if p.len() > 8 && p.len() - 8 <= active.packet => {
                p.resize(8 + active.packet, 0);
                write(&p[8..])?;
                count += 1;
            }
            b'E' if p.len() >= 4 && le32(&p) == 0 && count > 0 => return Ok(()),
            b'M' | b'T' => {}
            b'C' => return Err(err("presentation changed during transfer")),
            _ => return Err(err("incomplete or invalid media packet")),
        }
    }
}
