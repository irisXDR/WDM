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

//! MS-MMSP over TCP. The control channel and ASF data share the connection.
use super::*;

const SESSION: u32 = 0xb00bface;
const SEAL: u32 = 0x20534d4d;
const HEADER_ID: u8 = 2;
const PLAY_ID: u8 = 4;

fn invalid(msg: &str) -> RunErr {
    RunErr::Msg(format!("MMST: {msg}"))
}
fn words(values: &[u32]) -> Vec<u8> {
    values.iter().flat_map(|v| v.to_le_bytes()).collect()
}
fn wide(text: &str) -> Vec<u8> {
    text.encode_utf16()
        .chain(std::iter::once(0))
        .flat_map(|v| v.to_le_bytes())
        .collect()
}
fn word(bytes: &[u8], at: usize) -> Result<u32, RunErr> {
    let data = bytes
        .get(at..at + 4)
        .ok_or_else(|| invalid("truncated control message"))?;
    Ok(u32::from_le_bytes(data.try_into().unwrap()))
}

struct Connection<'a> {
    socket: TcpStream,
    sequence: u16,
    commands: std::io::Cursor<Vec<u8>>,
    ctl: &'a Arc<TaskCtl>,
}
enum Packet {
    Command { kind: u16, body: Vec<u8> },
    Data { id: u8, flags: u8, body: Vec<u8> },
}
impl Connection<'_> {
    fn send(&mut self, kind: u16, body: &[u8]) -> Result<(), RunErr> {
        check_ctl(self.ctl)?;
        let length = (body.len() + 8).next_multiple_of(8);
        let mut bytes = words(&[
            1,
            SESSION,
            (length + 16) as u32,
            SEAL,
            ((length + 16) / 8) as u32,
            u32::from(self.sequence),
            0,
            0,
            (length / 8) as u32,
            0x30000 | u32::from(kind),
        ]);
        self.sequence = self.sequence.wrapping_add(1);
        bytes.extend(body);
        bytes.resize(32 + length, 0);
        self.socket.write_all(&bytes).map_err(io_err)
    }
    fn read(&mut self, mut bytes: &mut [u8]) -> Result<(), RunErr> {
        let mut active = Instant::now();
        while !bytes.is_empty() {
            check_ctl(self.ctl)?;
            match self.socket.read(bytes) {
                Ok(0) => {
                    return Err(invalid(
                        "connection closed before the end of the presentation",
                    ))
                }
                Ok(n) => {
                    bytes = &mut bytes[n..];
                    active = Instant::now();
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) && active.elapsed() < Duration::from_secs(20) => {}
                Err(e) => return Err(io_err(e)),
            }
        }
        Ok(())
    }
    fn packet(&mut self) -> Result<Packet, RunErr> {
        loop {
            check_ctl(self.ctl)?;
            if self.commands.position() == self.commands.get_ref().len() as u64 {
                let mut head = [0; 8];
                self.read(&mut head)?;
                if word(&head, 4)? != SESSION {
                    let len = u16::from_le_bytes([head[6], head[7]]) as usize;
                    if len < 8 {
                        return Err(invalid("invalid ASF packet size"));
                    }
                    let mut body = vec![0; len - 8];
                    self.read(&mut body)?;
                    return Ok(Packet::Data {
                        id: head[4],
                        flags: head[5],
                        body,
                    });
                }
                let mut header = [0; 24];
                self.read(&mut header)?;
                let size = word(&header, 0)? as usize;
                if word(&head, 0)? != 1
                    || word(&header, 4)? != SEAL
                    || !(16..=4 << 20).contains(&size)
                    || !size.is_multiple_of(8)
                {
                    return Err(invalid("invalid control header"));
                }
                let mut messages = vec![0; size - 16];
                self.read(&mut messages)?;
                self.commands = std::io::Cursor::new(messages);
                continue;
            }
            let remaining = &self.commands.get_ref()[self.commands.position() as usize..];
            let len = u64::from(word(remaining, 0)?) * 8;
            if len < 8 || len > remaining.len() as u64 {
                return Err(invalid("invalid control message size"));
            }
            let mid = word(remaining, 4)?;
            if mid >> 16 != 4 {
                return Err(invalid("unexpected control message class"));
            }
            let kind = mid as u16;
            let body = remaining[8..len as usize].to_vec();
            self.commands.set_position(self.commands.position() + len);
            if kind == 0x1b {
                self.send(0x1b, &[0; 8])?;
                continue;
            }
            if kind == 0x1a {
                return Err(invalid("the server requires authentication"));
            }
            return Ok(Packet::Command { kind, body });
        }
    }
    fn expect(&mut self, expected: u16) -> Result<Vec<u8>, RunErr> {
        match self.packet()? {
            Packet::Command { kind, body } if kind == expected => {
                if word(&body, 0)? != 0 {
                    return Err(invalid("server refused the request"));
                }
                Ok(body)
            }
            _ => Err(invalid("unexpected server reply")),
        }
    }
}

pub(super) fn download(
    item: &DownloadItem,
    opts: &EngOpts,
    ctl: &Arc<TaskCtl>,
    write: &mut dyn FnMut(&[u8]) -> Result<(), RunErr>,
) -> Result<(), RunErr> {
    let url = url::Url::parse(&item.url).map_err(|_| invalid("invalid address"))?;
    let host = url
        .host()
        .ok_or_else(|| invalid("missing server name"))?
        .to_string();
    let raw = url.path().trim_start_matches('/');
    let path = crate::util::percent_decode(raw).ok_or_else(|| invalid("invalid filename"))?;
    if path.is_empty() || path.contains('\0') || path.len() > 32768 {
        return Err(invalid("invalid filename"));
    }
    let socket = media_connection(opts, &host, url.port().unwrap_or(1755), ctl)?;
    let local = socket.local_addr().map_err(io_err)?;
    let mut conn = Connection {
        socket,
        sequence: 0,
        commands: Default::default(),
        ctl,
    };
    let name = format!(
        "NSPlayer/10.0.0.0; {{{}}}; Host: {host}:{}",
        uuid::Uuid::new_v4(),
        url.port().unwrap_or(1755)
    );
    conn.send(
        1,
        &[words(&[0xf0f0f0ef, 0x4000b, 0x3001c]), wide(&name)].concat(),
    )?;
    conn.expect(1)?;
    let funnel = format!(r"\\{}\TCP\{}", local.ip(), local.port());
    conn.send(
        2,
        &[words(&[0, u32::MAX, 0, 10_000_000, 2]), wide(&funnel)].concat(),
    )?;
    conn.expect(2)?;
    conn.send(5, &[words(&[1, 0, 0, 0]), wide(&path)].concat())?;
    let opened = conn.expect(6)?;
    let file = word(&opened, 8)?;
    let mut block = words(&[file, 0, 0, 32768, u32::MAX, 0]);
    block.extend(0f64.to_le_bytes());
    block.extend(3600f64.to_le_bytes());
    block.extend(words(&[u32::from(HEADER_ID), 0]));
    conn.send(0x15, &block)?;
    let mut header = Vec::new();
    loop {
        match conn.packet()? {
            Packet::Command { kind: 0x11, body } if word(&body, 0)? == 0 => {}
            Packet::Data {
                id: HEADER_ID,
                flags,
                body,
            } => {
                if header.len() + body.len() > 4 << 20 {
                    return Err(invalid("ASF header too large"));
                }
                header.extend(body);
                if flags & 8 != 0 {
                    break;
                }
            }
            _ => return Err(invalid("missing ASF header")),
        }
    }
    let asf = mmsh::parse_asf_header(header)?;
    if !asf.streams.is_empty() {
        let mut switch = words(&[asf.streams.len() as u32]);
        for id in &asf.streams {
            switch.extend(u16::MAX.to_le_bytes());
            switch.extend(id.to_le_bytes());
            switch.extend(0u16.to_le_bytes());
        }
        conn.send(0x33, &switch)?;
        conn.expect(0x21)?;
    }
    conn.send(
        7,
        &words(&[file, 0, 0, 0, u32::MAX, u32::MAX, 0, u32::from(PLAY_ID)]),
    )?;
    conn.expect(5)?;
    write(&asf.header)?;
    let mut received = false;
    loop {
        match conn.packet()? {
            Packet::Data {
                id: PLAY_ID,
                mut body,
                ..
            } if !body.is_empty() && body.len() <= asf.packet => {
                body.resize(asf.packet, 0);
                write(&body)?;
                received = true;
            }
            Packet::Command { kind: 0x1e, body }
                if received && word(&body, 0)? == 0 && word(&body, 4)? == u32::from(PLAY_ID) =>
            {
                let _ = conn.send(0x0d, &words(&[0, file]));
                return Ok(());
            }
            _ => {
                return Err(invalid(
                    "incomplete presentation or unsupported stream change",
                ))
            }
        }
    }
}
