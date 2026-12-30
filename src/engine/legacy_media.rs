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

//! Standalone playback clients. Media runs through the same quota, limiter,
//! cancellation and final-file handling as an ordinary transfer.
use super::*;
pub(super) mod hds;
mod lumberjack;
mod mmsh;
mod mmst;
mod rtmpe;
mod rtmpe_challenge;
#[cfg(test)]
mod tests;
use rml_rtmp::handshake::{Handshake, HandshakeProcessResult, PeerType};
use rml_rtmp::sessions::{
    ClientSession, ClientSessionConfig, ClientSessionEvent as Event, ClientSessionResult as Reply,
};
use std::{collections::VecDeque, net::TcpStream};

#[derive(Clone, Copy, Eq, PartialEq)]
pub(super) enum Kind {
    Rtmp,
    Rtmpt,
    Rtmpe,
    Rtmpte,
    Hds,
    Lumberjack,
    Mmsh,
    Mmst,
    Mms,
}

impl Kind {
    pub(super) fn http_manifest(mime: &str, variant: Option<&str>, url: &str) -> Option<Self> {
        if hds::is_selection(variant) {
            return Some(Self::Hds);
        }
        let mime = mime
            .split(';')
            .next()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        match (variant, mime.as_str()) {
            (Some("wdm:lumberjack-flv" | "wdm:lumberjack-mp4"), _)
            | (_, "application/vnd.lumberjack.manifest") => Some(Self::Lumberjack),
            (
                _,
                "application/f4m"
                | "application/f4m+xml"
                | "application/vnd.adobe.f4m"
                | "application/vnd.adobe.f4m+xml",
            ) => Some(Self::Hds),
            _ => Self::from_url(url).filter(|kind| matches!(kind, Self::Hds)),
        }
    }

    pub(super) fn from_url(address: &str) -> Option<Self> {
        let (scheme, _) = address.split_once(':')?;
        match scheme.to_ascii_lowercase().as_str() {
            "mms" => Some(Self::Mms),
            "mmsh" => Some(Self::Mmsh),
            "mmst" => Some(Self::Mmst),
            "rtmp" => Some(Self::Rtmp),
            "rtmpt" => Some(Self::Rtmpt),
            "rtmpe" => Some(Self::Rtmpe),
            "rtmpte" => Some(Self::Rtmpte),
            "http" | "https"
                if url::Url::parse(address)
                    .is_ok_and(|u| u.path().to_ascii_lowercase().ends_with(".f4m")) =>
            {
                Some(Self::Hds)
            }
            _ => None,
        }
    }
    pub(super) fn extension(self) -> &'static str {
        match self {
            Self::Mms | Self::Mmsh | Self::Mmst => "asf",
            _ => "flv",
        }
    }
}

pub(super) fn output_name(name: &str, kind: Kind) -> String {
    let stem = std::path::Path::new(name)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.is_empty())
        .unwrap_or("stream");
    format!("{stem}.{}", kind.extension())
}

pub(super) fn hds_checkpoint(item: &DownloadItem) -> bool {
    let mut download = item.clone();
    download.filename = hds_work_name(item);
    hds::Checkpoint::load(&download).is_some()
}

pub(super) fn hds_work_name(item: &DownloadItem) -> String {
    let flv = output_name(&item.filename, Kind::Hds);
    if !hds::mp4_selection(item.variant.as_deref()) {
        return flv;
    }
    let mp4 = std::path::Path::new(&flv)
        .with_extension("mp4")
        .to_string_lossy()
        .into_owned();
    if item.downloaded > 0 && item.variant.as_deref() == Some("wdm:hds-mp4") {
        let mut old = item.clone();
        old.filename.clone_from(&mp4);
        if hds::Checkpoint::load(&old).is_none() {
            old.filename.clone_from(&flv);
            if hds::Checkpoint::load(&old).is_some() {
                return flv;
            }
        }
    }
    mp4
}

struct MediaOutput<'a> {
    engine: &'a Engine,
    item: &'a DownloadItem,
    ctl: &'a Arc<TaskCtl>,
    opts: &'a EngOpts,
    file: std::io::BufWriter<File>,
    received: u64,
    other_bytes: u64,
    last: Instant,
    last_bytes: u64,
}

impl<'a> MediaOutput<'a> {
    fn open(
        engine: &'a Engine,
        item: &'a DownloadItem,
        ctl: &'a Arc<TaskCtl>,
        opts: &'a EngOpts,
        path: &std::path::Path,
        resume: Option<u64>,
    ) -> Result<Self, RunErr> {
        let file = match resume {
            Some(bytes) => {
                let file = OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(path)
                    .map_err(io_err)?;
                if file.metadata().map_err(io_err)?.len() < bytes {
                    return Err(RunErr::Restart { changed: false });
                }
                file
            }
            None => File::create(path).map_err(io_err)?,
        };
        let mut output = Self {
            engine,
            item,
            ctl,
            opts,
            file: std::io::BufWriter::new(file),
            received: 0,
            other_bytes: 0,
            last: Instant::now(),
            last_bytes: 0,
        };
        if let Some(bytes) = resume {
            output.rewind(bytes)?;
        }
        Ok(output)
    }

    fn write(&mut self, mut data: &[u8]) -> Result<(), RunErr> {
        while !data.is_empty() {
            check_ctl(self.ctl)?;
            self.opts.quota.wait(|| check_ctl(self.ctl))?;
            // Already-received bytes only need pacing, never a re-read.
            let n = self
                .engine
                .limiter
                .read_size(data.len().min(CHUNK), self.ctl);
            self.engine.limiter.pace(n, self.ctl);
            self.file.write_all(&data[..n]).map_err(io_err)?;
            data = &data[n..];
            self.received += n as u64;
            let total = self.received.saturating_add(self.other_bytes);
            self.ctl.downloaded.store(total, Ordering::Relaxed);
            self.opts.quota.record(n as u64);
            if self.last.elapsed() >= Duration::from_millis(500) {
                let speed = (self.received.saturating_sub(self.last_bytes) as f64
                    / self.last.elapsed().as_secs_f64()) as u64;
                self.engine.ev(EngineEvent::Progress {
                    id: self.item.id,
                    downloaded: total,
                    speed,
                    status: "Downloading".into(),
                    segs: vec![],
                });
                self.last_bytes = self.received;
                self.last = Instant::now();
            }
        }
        Ok(())
    }

    fn rewind(&mut self, offset: u64) -> Result<(), RunErr> {
        self.file.seek(SeekFrom::Start(offset)).map_err(io_err)?;
        self.file.get_mut().set_len(offset).map_err(io_err)?;
        self.received = offset;
        self.last_bytes = self.last_bytes.min(offset);
        self.ctl
            .downloaded
            .store(offset.saturating_add(self.other_bytes), Ordering::Relaxed);
        Ok(())
    }
}

impl Engine {
    pub(super) fn run_legacy_media(
        &self,
        kind: Kind,
        initial: Option<ureq::Response>,
        item: &DownloadItem,
        ctl: &Arc<TaskCtl>,
        opts: &EngOpts,
    ) -> Result<u64, RunErr> {
        std::fs::create_dir_all(item.work_dir()).map_err(io_err)?;
        if kind == Kind::Hds {
            return hds::download(self, item, ctl, opts, initial);
        }
        let mut output = MediaOutput::open(self, item, ctl, opts, &item.part_path(), None)?;
        let mut write = |data: &[u8]| output.write(data);
        let flags = match kind {
            Kind::Rtmp | Kind::Rtmpt | Kind::Rtmpe | Kind::Rtmpte => {
                Some(rtmp(kind, item, opts, ctl, &mut write)?)
            }
            Kind::Mmst => {
                mmst::download(item, opts, ctl, &mut write)?;
                None
            }
            Kind::Mms => {
                let mut started = false;
                let rollover = mmsh::download(item, opts, ctl, &mut |data| {
                    started = true;
                    write(data)
                });
                match rollover {
                    Err(RunErr::Msg(_)) if !started => {
                        check_ctl(ctl)?;
                        mmst::download(item, opts, ctl, &mut write)?;
                    }
                    other => other?,
                }
                None
            }
            Kind::Mmsh => {
                mmsh::download(item, opts, ctl, &mut write)?;
                None
            }
            Kind::Hds => unreachable!(),
            Kind::Lumberjack => Some(lumberjack::download(item, opts, ctl, initial, &mut write)?),
        };
        check_ctl(ctl)?;
        if let Some(flags) = flags {
            output.file.seek(SeekFrom::Start(4)).map_err(io_err)?;
            output.file.write_all(&[flags]).map_err(io_err)?;
        }
        output.file.flush().map_err(io_err)?;
        Ok(output.received)
    }
}

/// Copy complete FLV tags from a fragment body.
/// Read one transfer chunk at a time so the user's limits apply while data arrives.
fn copy_flv_tags(
    mut input: impl Read,
    ctl: &Arc<TaskCtl>,
    write: &mut dyn FnMut(&[u8]) -> Result<(), RunErr>,
) -> Result<u8, RunErr> {
    use std::io::BufRead;
    let mut flags = 0;
    let mut buf = [0; 32768];
    let mut stream = std::io::BufReader::new(&mut input);
    while !stream.fill_buf().map_err(io_err)?.is_empty() {
        check_ctl(ctl)?;
        let mut h = [0; 11];
        stream.read_exact(&mut h).map_err(io_err)?;
        flags |= match h[0] {
            8 => 4,
            9 => 1,
            18 => 0,
            _ => return Err(RunErr::Msg("Unsupported FLV tag".into())),
        };
        let size = u32::from_be_bytes([0, h[1], h[2], h[3]]);
        write(&h)?;
        let mut left = size as usize;
        while left != 0 {
            let n = left.min(buf.len());
            stream.read_exact(&mut buf[..n]).map_err(io_err)?;
            write(&buf[..n])?;
            left -= n;
        }
        let mut previous = [0; 4];
        stream.read_exact(&mut previous).map_err(io_err)?;
        if u32::from_be_bytes(previous) != size + 11 {
            return Err(RunErr::Msg("Invalid FLV tag size".into()));
        }
        write(&previous)?;
    }
    Ok(flags)
}

fn protocol_err(error: impl std::fmt::Display) -> RunErr {
    RunErr::Msg(format!("RTMP: {error}"))
}

struct Tunnel {
    agent: ureq::Agent,
    endpoint: String,
    session: String,
    sequence: u64,
    pending: VecDeque<u8>,
}

impl Tunnel {
    fn command(&mut self, verb: &str, data: &[u8]) -> Result<(), RunErr> {
        let url = format!(
            "{}/{}/{}/{}",
            self.endpoint, verb, self.session, self.sequence
        );
        self.sequence += 1;
        let response = self
            .agent
            .post(&url)
            .set("Content-Type", "application/x-fcs")
            .send_bytes(data)
            .map_err(protocol_err)?;
        let mut body = vec![];
        response
            .into_reader()
            .take(16 * 1024 * 1024 + 1)
            .read_to_end(&mut body)
            .map_err(io_err)?;
        if body.is_empty()
            || body.len() > 16 * 1024 * 1024
            || self.pending.len() + body.len() > 32 * 1024 * 1024
        {
            return Err(protocol_err("invalid tunnel reply"));
        }
        // The first byte is the server's polling interval hint.
        self.pending.extend(&body[1..]);
        Ok(())
    }
}
impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self
            .agent
            .post(&format!(
                "{}/close/{}/{}",
                self.endpoint, self.session, self.sequence
            ))
            .timeout(Duration::from_secs(2))
            .set("Content-Type", "application/x-fcs")
            .send_bytes(&[0]);
    }
}
enum Carrier {
    Tcp(TcpStream),
    Http(Tunnel),
}

struct Transport {
    carrier: Carrier,
    ciphers: Option<Box<rtmpe::Ciphers>>,
}

impl Transport {
    fn send(&mut self, bytes: &[u8]) -> Result<(), RunErr> {
        if bytes.is_empty() {
            return Ok(());
        }
        let mut encrypted;
        let payload = if let Some(ciphers) = &mut self.ciphers {
            encrypted = bytes.to_vec();
            ciphers.encrypt(&mut encrypted);
            &encrypted
        } else {
            bytes
        };
        match &mut self.carrier {
            Carrier::Tcp(s) => s.write_all(payload).map_err(io_err),
            Carrier::Http(t) => t.command("send", payload),
        }
    }
    fn receive(&mut self, buf: &mut [u8], ctl: &Arc<TaskCtl>) -> Result<usize, RunErr> {
        self.receive_since(buf, ctl, Instant::now())
    }

    fn receive_since(
        &mut self,
        buf: &mut [u8],
        ctl: &Arc<TaskCtl>,
        started: Instant,
    ) -> Result<usize, RunErr> {
        loop {
            check_ctl(ctl)?;
            if started.elapsed() > Duration::from_secs(30) {
                return Err(protocol_err("server timed out"));
            }
            let n = match &mut self.carrier {
                Carrier::Tcp(s) => match s.read(buf) {
                    Ok(0) => return Err(protocol_err("connection closed before end of stream")),
                    Ok(n) => n,
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::TimedOut | std::io::ErrorKind::WouldBlock
                        ) =>
                    {
                        continue
                    }
                    Err(e) => return Err(io_err(e)),
                },
                Carrier::Http(t) => {
                    if t.pending.is_empty() {
                        t.command("idle", &[0])?;
                        if t.pending.is_empty() {
                            thread::sleep(Duration::from_millis(100));
                            continue;
                        }
                    }
                    t.pending.read(buf).map_err(io_err)?
                }
            };
            if let Some(ciphers) = &mut self.ciphers {
                ciphers.decrypt(&mut buf[..n]);
            }
            return Ok(n);
        }
    }
}

fn media_connection(
    opts: &EngOpts,
    host: &str,
    port: u16,
    ctl: &Arc<TaskCtl>,
) -> Result<TcpStream, RunErr> {
    let endpoint = format!("http://{host}:{port}");
    let socket = match net::resolve_routed(&opts.proxy, &endpoint) {
        Some(route) => {
            let address;
            let host = host.trim_matches(['[', ']']);
            let (version, host) = match route.proto {
                net::ProxyProto::Http => {
                    return Err(RunErr::Msg("This stream needs a TCP connection. Select its HTTP transport to use this HTTP proxy.".into()));
                }
                net::ProxyProto::Socks4 => (4, host),
                net::ProxyProto::Socks4Local => {
                    address = net::socks4_ipv4(host, port).map_err(io_err)?;
                    (4, address.as_str())
                }
                net::ProxyProto::Socks5 => (5, host),
            };
            net::socks_connect(
                &crate::model::SocksCfg {
                    ep: route.ep,
                    version,
                },
                host,
                port,
            )
            .map_err(io_err)?
        }
        None => {
            let mut result = Err(std::io::Error::other("No address for the media server"));
            for addr in net::resolve_v4_first(&format!("{host}:{port}")).map_err(io_err)? {
                check_ctl(ctl)?;
                result = TcpStream::connect_timeout(&addr, Duration::from_secs(5));
                if result.is_ok() {
                    break;
                }
            }
            result.map_err(io_err)?
        }
    };
    socket
        .set_read_timeout(Some(Duration::from_millis(500)))
        .map_err(io_err)?;
    socket
        .set_write_timeout(Some(Duration::from_secs(10)))
        .map_err(io_err)?;
    Ok(socket)
}

fn rtmp(
    kind: Kind,
    item: &DownloadItem,
    opts: &EngOpts,
    ctl: &Arc<TaskCtl>,
    write: &mut dyn FnMut(&[u8]) -> Result<(), RunErr>,
) -> Result<u8, RunErr> {
    let url = url::Url::parse(&item.url).map_err(protocol_err)?;
    let host = url
        .host()
        .ok_or_else(|| protocol_err("missing host"))?
        .to_string();
    let (app, key) = url
        .path()
        .trim_start_matches('/')
        .split_once('/')
        .filter(|(a, k)| !a.is_empty() && !k.is_empty())
        .ok_or_else(|| protocol_err("expected an application and stream name"))?;
    let key = url
        .query()
        .map_or_else(|| key.to_string(), |query| format!("{key}?{query}"));
    let port = url.port().unwrap_or(match kind {
        Kind::Rtmp | Kind::Rtmpe => 1935,
        Kind::Rtmpt | Kind::Rtmpte => 80,
        _ => unreachable!(),
    });
    let endpoint = format!("http://{host}:{port}");
    let carrier = match kind {
        Kind::Rtmp | Kind::Rtmpe => {
            let s = media_connection(opts, &host, port, ctl)?;
            Carrier::Tcp(s)
        }
        Kind::Rtmpt | Kind::Rtmpte => {
            let agent = net::agent(
                &opts.proxy,
                &endpoint,
                ureq::AgentBuilder::new()
                    .timeout(Duration::from_secs(15))
                    .redirects(0),
            );
            let mut session = String::new();
            agent
                .post(&format!("{endpoint}/open/1"))
                .set("Content-Type", "application/x-fcs")
                .send_bytes(&[0])
                .map_err(protocol_err)?
                .into_reader()
                .take(129)
                .read_to_string(&mut session)
                .map_err(io_err)?;
            let session = session.trim();
            if session.is_empty()
                || session.len() > 127
                || !session
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_'))
            {
                return Err(protocol_err("invalid tunnel session"));
            }
            Carrier::Http(Tunnel {
                agent,
                endpoint,
                session: session.into(),
                sequence: 0,
                pending: VecDeque::new(),
            })
        }
        _ => unreachable!(),
    };
    let mut conn = Transport {
        carrier,
        ciphers: None,
    };
    let mut buf = [0u8; 32768];
    let remainder = if matches!(kind, Kind::Rtmpe | Kind::Rtmpte) {
        let ciphers = rtmpe::connect(&mut conn, ctl)?;
        conn.ciphers = Some(Box::new(ciphers));
        Vec::new()
    } else {
        let mut hs = Handshake::new(PeerType::Client);
        conn.send(&hs.generate_outbound_p0_and_p1().map_err(protocol_err)?)?;
        let started = Instant::now();
        loop {
            let n = conn.receive_since(&mut buf, ctl, started)?;
            match hs.process_bytes(&buf[..n]).map_err(protocol_err)? {
                HandshakeProcessResult::InProgress { response_bytes } => {
                    conn.send(&response_bytes)?
                }
                HandshakeProcessResult::Completed {
                    response_bytes,
                    remaining_bytes,
                } => {
                    conn.send(&response_bytes)?;
                    break remaining_bytes;
                }
            }
        }
    };
    let mut config = ClientSessionConfig::new();
    config.tc_url = Some(format!("{}://{host}:{port}/{app}", url.scheme()));
    let (mut client, initial) = ClientSession::new(config).map_err(protocol_err)?;
    let mut replies = VecDeque::from(initial);
    replies.push_back(
        client
            .request_connection(app.into())
            .map_err(protocol_err)?,
    );
    replies.extend(client.handle_input(&remainder).map_err(protocol_err)?);
    let mut flags = 0;
    loop {
        check_ctl(ctl)?;
        while let Some(r) = replies.pop_front() {
            match r {
                Reply::OutboundResponse(p) => conn.send(&p.bytes)?,
                Reply::RaisedEvent(Event::ConnectionRequestAccepted) => {
                    replies.push_back(client.request_playback(key.clone()).map_err(protocol_err)?)
                }
                Reply::RaisedEvent(Event::ConnectionRequestRejected { description }) => {
                    return Err(protocol_err(description))
                }
                Reply::RaisedEvent(Event::UnhandleableOnStatusCode { code })
                    if matches!(
                        code.as_str(),
                        "NetStream.Play.Stop"
                            | "NetStream.Play.Complete"
                            | "NetStream.Play.UnpublishNotify"
                    ) =>
                {
                    return if flags != 0 {
                        Ok(flags)
                    } else {
                        Err(protocol_err("stream ended without media"))
                    }
                }
                Reply::RaisedEvent(Event::UnhandleableOnStatusCode { code })
                    if code.contains("Failed")
                        || code.contains("StreamNotFound")
                        || code.contains("Denied") =>
                {
                    return Err(protocol_err(code))
                }
                Reply::RaisedEvent(event) => {
                    let (tag, ts, data) = match event {
                        Event::AudioDataReceived { timestamp, data } => (8, timestamp.value, data),
                        Event::VideoDataReceived { timestamp, data } => (9, timestamp.value, data),
                        _ => continue,
                    };
                    if flags == 0 {
                        write(b"FLV\x01\x05\0\0\0\x09\0\0\0\0")?;
                    }
                    flags |= if tag == 8 { 4 } else { 1 };
                    let len = data.len() as u32;
                    if len > 0xffffff {
                        return Err(protocol_err("media tag is too large"));
                    }
                    let mut header = [0u8; 11];
                    header[0] = tag;
                    header[1..4].copy_from_slice(&len.to_be_bytes()[1..]);
                    header[4..7].copy_from_slice(&ts.to_be_bytes()[1..]);
                    header[7] = (ts >> 24) as u8;
                    write(&header)?;
                    write(&data)?;
                    write(&(len + 11).to_be_bytes())?;
                }
                _ => {}
            }
        }
        let n = conn.receive(&mut buf, ctl)?;
        replies.extend(client.handle_input(&buf[..n]).map_err(protocol_err)?);
    }
}
