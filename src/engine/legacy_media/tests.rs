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

use super::*;
use crate::engine::tests::{download_via_engine, static_server};
use rml_rtmp::sessions::{
    ServerSession, ServerSessionConfig, ServerSessionEvent, ServerSessionResult,
};
use std::io::{BufRead, BufReader};
use std::net::TcpListener;

fn atom(name: &[u8; 4], body: &[u8]) -> Vec<u8> {
    [&((8 + body.len()) as u32).to_be_bytes()[..], name, body].concat()
}

#[test]
fn hds_resolves_manifest_bootstrap_and_fragments() {
    let seg = atom(
        b"asrt",
        &[
            &[0; 5][..],
            &1u32.to_be_bytes(),
            &1u32.to_be_bytes(),
            &1u32.to_be_bytes(),
        ]
        .concat(),
    );
    let frag = atom(
        b"afrt",
        &[
            &[0; 4][..],
            &1000u32.to_be_bytes(),
            &[0],
            &2u32.to_be_bytes(),
            &1u32.to_be_bytes(),
            &0u64.to_be_bytes(),
            &1000u32.to_be_bytes(),
            &3u32.to_be_bytes(),
            &2000u64.to_be_bytes(),
            &0u32.to_be_bytes(),
            &[0],
        ]
        .concat(),
    );
    let boot = atom(
        b"abst",
        &[
            &[0; 9][..],
            &1000u32.to_be_bytes(),
            &2000u64.to_be_bytes(),
            &[0; 13],
            &[1],
            &seg,
            &[1],
            &frag,
        ]
        .concat(),
    );
    let manifest=br#"<manifest xmlns="http://ns.adobe.com/f4m/1.0"><duration>2</duration><bootstrapInfo id="v" url="index.abst"/><media url="movie/" bitrate="900" bootstrapInfoId="v"/></manifest>"#;
    let a = b"\x09\0\0\x01\0\0\0\0\0\0\0\x17\0\0\0\x0c";
    let b = b"\x08\0\0\x01\0\0\x01\0\0\0\0\xaf\0\0\0\x0c";
    let mut corrupt = b.to_vec();
    corrupt.pop();
    let broken = static_server(vec![
        ("/broken.f4m", "application/f4m+xml", manifest.to_vec()),
        ("/index.abst", "application/octet-stream", boot.clone()),
        ("/movie/Seg1-Frag1", "video/f4f", atom(b"mdat", a)),
        ("/movie/Seg2-Frag2", "video/f4f", atom(b"mdat", &corrupt)),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let item = DownloadItem::new(
        7,
        format!("{broken}/broken.f4m"),
        dir.path().to_path_buf(),
        "General".into(),
    );
    assert!(crate::engine::tests::run_item(item).is_err());
    assert!(!dir.path().join("broken.flv").exists());
    let url = static_server(vec![
        ("/main.f4m", "application/f4m+xml", manifest.to_vec()),
        ("/manifest", "application/f4m+xml", manifest.to_vec()),
        ("/opaque", "application/octet-stream", manifest.to_vec()),
        ("/index.abst", "application/octet-stream", boot),
        ("/movie/Seg1-Frag1", "video/f4f", atom(b"mdat", a)),
        ("/movie/Seg2-Frag2", "video/f4f", atom(b"mdat", b)),
    ]);
    let (bytes, _) = download_via_engine(format!("{url}/main.f4m"), 1, "hds_vod");
    let (from_type, _) = download_via_engine(format!("{url}/manifest"), 1, "hds_mime");
    assert_eq!(from_type, bytes);
    let mut selected = DownloadItem::new(
        8,
        format!("{url}/opaque"),
        dir.path().to_path_buf(),
        "Video".into(),
    );
    selected.variant = Some("wdm:hds-flv".into());
    selected.filename = "Lecture.flv".into();
    let saved = crate::engine::tests::run_item(selected).unwrap();
    assert_eq!(saved, dir.path().join("Lecture.flv"));
    assert_eq!(std::fs::read(saved).unwrap(), bytes);
    assert_eq!(
        bytes,
        [&b"FLV\x01\x05\0\0\0\x09\0\0\0\0"[..], a, b].concat()
    );
}

fn live_hds_bootstrap(first: u32, count: u32, ended: bool) -> Vec<u8> {
    let segment = atom(
        b"asrt",
        &[
            &[0; 5][..],
            &1u32.to_be_bytes(),
            &7u32.to_be_bytes(),
            &count.to_be_bytes(),
        ]
        .concat(),
    );
    let mut fragments = [
        &[0; 4][..],
        &1000u32.to_be_bytes(),
        &[0],
        &u32::from(1 + u8::from(ended)).to_be_bytes(),
        &first.to_be_bytes(),
        &(u64::from(first - 40) * 1000).to_be_bytes(),
        &1000u32.to_be_bytes(),
    ]
    .concat();
    if ended {
        fragments.extend_from_slice(&(first + count).to_be_bytes());
        fragments.extend_from_slice(&0u64.to_be_bytes());
        fragments.extend_from_slice(&[0; 5]);
    }
    atom(
        b"abst",
        &[
            &[0; 9][..],
            &1000u32.to_be_bytes(),
            &500u64.to_be_bytes(),
            &[0; 13],
            &[1],
            &segment,
            &[1],
            &atom(b"afrt", &fragments),
        ]
        .concat(),
    )
}

#[test]
fn hds_live_follows_inline_or_external_indexes_without_refetching_fragments() {
    for inline in [true, false] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/watch.f4m", listener.local_addr().unwrap());
        let (send, log) = std::sync::mpsc::channel();
        let server = std::thread::spawn(move || {
            let mut manifests = 0;
            for connection in listener.incoming() {
                let mut connection = connection.unwrap();
                let mut reader = BufReader::new(&connection);
                let mut line = String::new();
                let _ = reader.read_line(&mut line);
                let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
                while !line.trim().is_empty() {
                    line.clear();
                    let _ = reader.read_line(&mut line);
                }
                let make_index = |generation| match generation {
                    1 | 2 => live_hds_bootstrap(40, 1, false),
                    3 => live_hds_bootstrap(40, 2, false),
                    _ => live_hds_bootstrap(41, 2, true),
                };
                let (mime, body) = if path == "/watch.f4m" {
                    manifests += 1;
                    let bootstrap = if inline {
                        format!(">{}</bootstrapInfo>", base64_encode(&make_index(manifests)))
                    } else {
                        format!(r#" url="index?version={manifests}"/>"#)
                    };
                    let text = format!(
                        r#"<manifest version="3.0">
                        <streamType>live</streamType><bootstrapInfo id="index"{bootstrap}
                        <media streamId="fixture" url="movie/?token={manifests}" bootstrapInfoId="index"/>
                        </manifest>"#
                    );
                    ("application/f4m", text.into_bytes())
                } else if let Some(version) = path.strip_prefix("/index?version=") {
                    (
                        "application/octet-stream",
                        make_index(version.parse::<u32>().unwrap()),
                    )
                } else if let Some(number) = path
                    .strip_prefix("/movie/Seg7-Frag")
                    .and_then(|p| p.split('?').next())
                    .and_then(|p| p.parse::<u8>().ok())
                {
                    send.send(number).unwrap();
                    ("video/f4f", atom(b"mdat", &hds_test_tag(number)))
                } else {
                    ("text/plain", Vec::new())
                };
                if write!(connection, "HTTP/1.1 200 OK\r\nContent-Type: {mime}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", body.len()).is_ok() {
                    let _ = connection.write_all(&body);
                }
                if path.starts_with("/movie/Seg7-Frag42?") {
                    break;
                }
            }
        });
        let (bytes, _) = download_via_engine(url, 1, "hds_live");
        server.join().unwrap();
        assert_eq!(log.try_iter().collect::<Vec<_>>(), [40, 41, 42]);
        assert_eq!(
            bytes,
            [
                &b"FLV\x01\x01\0\0\0\x09\0\0\0\0"[..],
                &hds_test_tag(40),
                &hds_test_tag(41),
                &hds_test_tag(42)
            ]
            .concat()
        );
    }
}

fn hds_test_tag(number: u8) -> [u8; 16] {
    [9, 0, 0, 1, 0, 0, number, 0, 0, 0, 0, number, 0, 0, 0, 12]
}

#[test]
fn hds_pairs_separate_audio_and_preserves_explicit_language() {
    let bootstrap = base64_encode(&live_hds_bootstrap(40, 1, true));
    let manifest = format!(
        r#"<manifest version="3.0"><streamType>recorded</streamType><lang>de</lang>
        <bootstrapInfo id="v">{bootstrap}</bootstrapInfo><bootstrapInfo id="a">{bootstrap}</bootstrapInfo>
        <media type="video" url="picture/" bitrate="200" bootstrapInfoId="v"/>
        <media type="audio" alternate="true" lang="es" label="Spanish" url="es/" bitrate="300" bootstrapInfoId="a"/>
        <media type="audio" alternate="true" lang="es" label="Spanish" audioCodec="mp3" url="es-mp3/" bitrate="320" bootstrapInfoId="a"/>
        <media type="audio" alternate="true" lang="es" label="Spanish" audioCodec="Opus" url="es-opus/" bitrate="330" bootstrapInfoId="a"/>
        <media type="audio" alternate="true" lang="de" label="German" url="de/" bitrate="310" bootstrapInfoId="a"/>
        <media type="audio" alternate="true" lang="fr" url="protected/" drmAdditionalHeaderId="drm" bootstrapInfoId="a"/>
        </manifest>"#
    );
    let video = hds_test_tag(40);
    let audio = |number| {
        let mut tag = hds_test_tag(number);
        tag[0] = 8;
        tag
    };
    let audio_only = manifest
        .lines()
        .filter(|line| !line.contains("type=\"video\""))
        .collect::<Vec<_>>()
        .join("\n");
    let url = static_server(vec![
        (
            "/watch.f4m",
            "application/f4m",
            manifest.as_bytes().to_vec(),
        ),
        ("/audio.f4m", "application/f4m", audio_only.into_bytes()),
        (
            "/picture/Seg7-Frag40",
            "video/f4f",
            atom(b"mdat", &[video, audio(47)].concat()),
        ),
        ("/es/Seg7-Frag40", "video/f4f", atom(b"mdat", &audio(43))),
        (
            "/es-mp3/Seg7-Frag40",
            "video/f4f",
            atom(b"mdat", &audio(45)),
        ),
        ("/de/Seg7-Frag40", "video/f4f", atom(b"mdat", &audio(41))),
    ]);
    let reply =
        media_ladder(&serde_json::json!({"url": format!("{url}/watch.f4m"), "body": manifest}));
    let rows = reply["rows"].as_array().unwrap();
    assert!(rows
        .iter()
        .any(|row| row["id"] == "wdm:hds-mp4:audio=es" && row["label"] == "MP4 · Spanish"));
    assert!(rows
        .iter()
        .all(|row| !row["id"].as_str().unwrap().ends_with("=fr")));
    assert!(rows
        .iter()
        .any(|row| row["id"] == "wdm:hds-mp4:audio=es:codec=mp3"));
    assert!(rows
        .iter()
        .any(|row| row["id"] == "wdm:hds-flv:audio=es:codec=opus"));
    assert!(!rows
        .iter()
        .any(|row| row["id"] == "wdm:hds-mp4:audio=es:codec=opus"));
    for (variant, expected) in [
        (None, audio(41)),
        (Some("wdm:hds-flv:audio=es"), audio(43)),
        (Some("wdm:hds-flv:audio=es:codec=mp3"), audio(45)),
    ] {
        let folder = tempfile::tempdir().unwrap();
        let mut item = DownloadItem::new(
            24,
            format!("{url}/watch.f4m"),
            folder.path().into(),
            "Video".into(),
        );
        item.variant = variant.map(str::to_owned);
        let completed = crate::engine::tests::run_item(item).unwrap();
        assert_eq!(
            std::fs::read(completed).unwrap(),
            [&b"FLV\x01\x05\0\0\0\x09\0\0\0\0"[..], &video, &expected].concat()
        );
        assert!(folder.path().read_dir().unwrap().all(|file| {
            file.unwrap()
                .path()
                .extension()
                .is_some_and(|ext| ext == "flv")
        }));
    }
    let folder = tempfile::tempdir().unwrap();
    let mut selected = DownloadItem::new(
        25,
        format!("{url}/audio.f4m"),
        folder.path().into(),
        "Music".into(),
    );
    selected.variant = Some("wdm:hds-flv:audio=es".into());
    let path = crate::engine::tests::run_item(selected).unwrap();
    assert_eq!(
        std::fs::read(path).unwrap(),
        [&b"FLV\x01\x04\0\0\0\x09\0\0\0\0"[..], &audio(43)].concat()
    );
}

#[test]
fn lumberjack_downloads_ordinal_flv_fragments_and_rejects_incomplete_streams() {
    const MIME: &str = "application/vnd.lumberjack.manifest; charset=utf-8";
    let header = b"FLV\x01\x05\0\0\0\x09\0\0\0\0";
    let video = b"\x09\0\0\x01\0\0\0\0\0\0\0\x17\0\0\0\x0c";
    let audio = b"\x08\0\0\x01\0\0\x01\0\0\0\0\xaf\0\0\0\x0c";
    let base = static_server(vec![
        (
            "/movie/index",
            MIME,
            br#"{"template":"stream/frag($fragment$)?ticket=test","fragments":[[2,0.25],[1,1.5]]}"#
                .to_vec(),
        ),
        (
            "/movie/tagless",
            MIME,
            br#"{"template":"stream/empty($fragment$)","fragments":[1,1]}"#.to_vec(),
        ),
        (
            "/movie/stream/frag(1)?ticket=test",
            "video/x-flv",
            [header.as_slice(), video].concat(),
        ),
        (
            "/movie/stream/frag(2)?ticket=test",
            "video/x-flv",
            audio.to_vec(),
        ),
        (
            "/movie/stream/frag(3)?ticket=test",
            "video/x-flv",
            [header.as_slice(), video].concat(),
        ),
        ("/movie/stream/empty(1)", "video/x-flv", header.to_vec()),
    ]);
    let dir = tempfile::tempdir().unwrap();
    let item = |name: &str| {
        DownloadItem::new(
            23,
            format!("{base}/movie/{name}"),
            dir.path().into(),
            "Video".into(),
        )
    };
    let from_manifest = crate::engine::tests::run_item(item("index")).unwrap();
    assert_eq!(from_manifest.extension().unwrap(), "flv");
    assert_eq!(
        std::fs::read(from_manifest).unwrap(),
        [header.as_slice(), video, audio, video].concat()
    );
    assert!(crate::engine::tests::run_item(item("tagless")).is_err());
    assert!(!dir.path().join("tagless.flv").exists());
}

fn asf_guid(first: u8) -> [u8; 16] {
    [
        first, 0x26, 0xb2, 0x75, 0x8e, 0x66, 0xcf, 0x11, 0xa6, 0xd9, 0, 0xaa, 0, 0x62, 0xce, 0x6c,
    ]
}
fn asf_fixture() -> Vec<u8> {
    let mut header = vec![0; 30 + 104 + 78];
    header[..16].copy_from_slice(&asf_guid(0x30));
    header[16..24].copy_from_slice(&212u64.to_le_bytes());
    header[24..30].copy_from_slice(&[2, 0, 0, 0, 1, 2]);
    let file = &mut header[30..134];
    file[..16].copy_from_slice(&[
        0xa1, 0xdc, 0xab, 0x8c, 0x47, 0xa9, 0xcf, 0x11, 0x8e, 0xe4, 0, 0xc0, 0x0c, 0x20, 0x53, 0x65,
    ]);
    file[16..24].copy_from_slice(&104u64.to_le_bytes());
    file[56] = 1;
    file[92] = 8;
    file[96] = 8;
    let stream = &mut header[134..];
    stream[..16].copy_from_slice(&[
        0x91, 0x07, 0xdc, 0xb7, 0xb7, 0xa9, 0xcf, 0x11, 0x8e, 0xe6, 0, 0xc0, 0x0c, 0x20, 0x53, 0x65,
    ]);
    stream[16..24].copy_from_slice(&78u64.to_le_bytes());
    stream[72] = 1;
    header
}

#[test]
fn mmsh_negotiates_asf_and_pads_data_packets() {
    let header = asf_fixture();
    let packet =
        |kind, data: &[u8]| [&[b'$', kind][..], &(data.len() as u16).to_le_bytes(), data].concat();
    let head = packet(b'H', &[&[0, 0, 0, 0, 0, 0x0c, 0, 0][..], &header].concat());
    let mut response = head.clone();
    response.extend(packet(b'D', &[0, 0, 0, 0, 0, 0, 0, 0, 1, 2, 3, 4]));
    response.extend(packet(b'E', &[0; 4]));
    let server = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    let task = thread::spawn(move || {
        for (i, body) in [head, response].into_iter().enumerate() {
            let (mut s, _) = server.accept().unwrap();
            let mut lines = BufReader::new(&s).lines();
            let mut fields = String::new();
            for line in &mut lines {
                let line = line.unwrap();
                if line.is_empty() {
                    break;
                }
                fields += &line;
            }
            assert_eq!(fields.contains("xPlayStrm=1"), i == 1);
            if i == 1 {
                assert!(fields.contains("stream-switch-entry=ffff:1:0"));
                assert!(fields.contains("client-id=276"));
            }
            write!(
                s,
                "HTTP/1.1 200 OK\r\nPragma: client-id=276\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .unwrap();
            s.write_all(&body).unwrap();
        }
    });
    let (bytes, _) = download_via_engine(format!("mms://{addr}/video"), 1, "mmsh_asf");
    task.join().unwrap();
    assert_eq!(&bytes[..212], header);
    assert_eq!(&bytes[212..228], &asf_guid(0x36));
    assert_eq!(&bytes[262..], &[1, 2, 3, 4, 0, 0, 0, 0]);
}

// Construct wire records independently of the client's encoder and decoder.
fn expect_mmst(socket: &mut TcpStream, kind: u16) -> Vec<u8> {
    let mut head = [0; 40];
    socket.read_exact(&mut head).unwrap();
    let field = |i: usize| u32::from_le_bytes(head[i..i + 4].try_into().unwrap());
    assert_eq!(field(0), 1);
    assert_eq!(field(4), 0xb00bface);
    assert_eq!(&head[12..16], b"MMS ");
    assert_eq!(field(36), 0x30000 | u32::from(kind));
    let size = field(8);
    assert!((24..=4096).contains(&size));
    assert_eq!(field(16) * 8, size);
    assert_eq!(field(32) * 8, size - 16);
    let mut body = vec![0; (size - 24) as usize];
    socket.read_exact(&mut body).unwrap();
    body
}
fn reply_mmst(socket: &mut TcpStream, kind: u16, fields: &[u32]) {
    reply_mmst_group(socket, &[(kind, fields)]);
}
fn reply_mmst_group(socket: &mut TcpStream, messages: &[(u16, &[u32])]) {
    let mut msg = vec![0u8; 32];
    for &(kind, fields) in messages {
        let size = (8 + 4 * fields.len()).next_multiple_of(8);
        msg.extend(((size / 8) as u32).to_le_bytes());
        msg.extend((0x40000 | u32::from(kind)).to_le_bytes());
        for field in fields {
            msg.extend(field.to_le_bytes());
        }
        msg.resize(msg.len().next_multiple_of(8), 0);
    }
    let size = msg.len() as u32;
    for (offset, value) in [
        (0, 1),
        (4, 0xb00bface),
        (8, size - 16),
        (12, 0x20534d4d),
        (16, (size - 16) / 8),
    ] {
        msg[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    socket.write_all(&msg).unwrap();
}
fn data_mmst(socket: &mut TcpStream, id: u8, flags: u8, data: &[u8]) {
    socket.write_all(&[0, 0, 0, 0, id, flags]).unwrap();
    socket
        .write_all(&((8 + data.len()) as u16).to_le_bytes())
        .unwrap();
    socket.write_all(data).unwrap();
}
#[test]
fn mmst_direct_and_mms_rollover_require_a_complete_asf_stream() {
    for (scheme, complete) in [("mms", true), ("mmst", true), ("mmst", false)] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = thread::spawn(move || {
            if scheme == "mms" {
                let (mut http, _) = listener.accept().unwrap();
                let first = BufReader::new(&http).lines().next().unwrap().unwrap();
                assert!(first.starts_with("GET "));
                http.write_all(
                    b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            }
            let (mut s, _) = listener.accept().unwrap();
            s.set_read_timeout(Some(Duration::from_secs(8))).unwrap();
            expect_mmst(&mut s, 1);
            reply_mmst(&mut s, 1, &[0, 0]);
            expect_mmst(&mut s, 2);
            reply_mmst_group(&mut s, &[(0x1b, &[9, 2]), (2, &[0, 0])]);
            assert_eq!(&expect_mmst(&mut s, 0x1b)[..8], &[0; 8]);
            let open = expect_mmst(&mut s, 5);
            let path: Vec<_> = "a b.wmv"
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect();
            assert!(open[16..].starts_with(&path));
            reply_mmst(&mut s, 6, &[0, 1, 3]);
            let read = expect_mmst(&mut s, 0x15);
            assert_eq!(&read[..4], &3u32.to_le_bytes());
            assert_eq!(read[40], 2);
            reply_mmst(&mut s, 0x11, &[0, 2, 0]);
            let hdr = asf_fixture();
            data_mmst(&mut s, 2, 4, &hdr[..120]);
            data_mmst(&mut s, 2, 12, &hdr[120..]);
            let switch = expect_mmst(&mut s, 0x33);
            assert_eq!(&switch[..10], &[1, 0, 0, 0, 255, 255, 1, 0, 0, 0]);
            reply_mmst(&mut s, 0x21, &[0]);
            let play = expect_mmst(&mut s, 7);
            assert_eq!(&play[..4], &3u32.to_le_bytes());
            assert_eq!(play[28], 4);
            reply_mmst(&mut s, 5, &[0, 4]);
            data_mmst(&mut s, 4, 0, &[9, 8, 7, 6]);
            if complete {
                reply_mmst(&mut s, 0x1e, &[0, 4]);
                expect_mmst(&mut s, 0x0d);
            }
        });
        let address = format!("{scheme}://{addr}/a%20b.wmv");
        if complete {
            let (bytes, _) = download_via_engine(address, 1, "mmst");
            assert_eq!(&bytes[..212], asf_fixture());
            assert_eq!(&bytes[212..228], &asf_guid(0x36));
            assert_eq!(&bytes[262..], &[9, 8, 7, 6, 0, 0, 0, 0]);
        } else {
            let dir = tempfile::tempdir().unwrap();
            let item = DownloadItem::new(1, address, dir.path().into(), "General".into());
            assert!(crate::engine::tests::run_item(item).is_err());
            assert!(std::fs::read_dir(dir.path())
                .unwrap()
                .flatten()
                .all(|e| e.path().extension().is_none_or(|ext| ext != "asf")));
        }
        server.join().unwrap();
    }
}

struct Playback {
    handshake: Option<Handshake>,
    session: ServerSession,
    initial: Vec<ServerSessionResult>,
    done: bool,
}
impl Playback {
    fn new() -> Self {
        let (session, initial) = ServerSession::new(ServerSessionConfig::new()).unwrap();
        Self {
            handshake: Some(Handshake::new(PeerType::Server)),
            session,
            initial,
            done: false,
        }
    }
    fn receive(&mut self, input: &[u8]) -> Vec<u8> {
        let mut output = vec![];
        let rest = if let Some(h) = &mut self.handshake {
            match h.process_bytes(input).unwrap() {
                HandshakeProcessResult::InProgress { response_bytes } => return response_bytes,
                HandshakeProcessResult::Completed {
                    response_bytes,
                    remaining_bytes,
                } => {
                    output.extend(response_bytes);
                    self.handshake = None;
                    remaining_bytes
                }
            }
        } else {
            input.to_vec()
        };
        let mut replies = VecDeque::from(std::mem::take(&mut self.initial));
        replies.extend(self.session.handle_input(&rest).unwrap());
        while let Some(r) = replies.pop_front() {
            match r {
                ServerSessionResult::OutboundResponse(p) => output.extend(p.bytes),
                ServerSessionResult::RaisedEvent(ServerSessionEvent::ConnectionRequested {
                    request_id,
                    app_name,
                }) => {
                    assert_eq!(app_name, "app");
                    replies.extend(self.session.accept_request(request_id).unwrap());
                }
                ServerSessionResult::RaisedEvent(ServerSessionEvent::PlayStreamRequested {
                    request_id,
                    stream_key,
                    stream_id,
                    ..
                }) => {
                    assert_eq!(stream_key, "video");
                    replies.extend(self.session.accept_request(request_id).unwrap());
                    let data = self
                        .session
                        .send_video_data(
                            stream_id,
                            vec![0x17, 0x22].into(),
                            rml_rtmp::time::RtmpTimestamp::new(34),
                            false,
                        )
                        .unwrap();
                    replies.push_back(ServerSessionResult::OutboundResponse(data));
                    replies.push_back(ServerSessionResult::OutboundResponse(
                        self.session.finish_playing(stream_id).unwrap(),
                    ));
                    self.done = true;
                }
                _ => {}
            }
        }
        output
    }
}

#[test]
fn rtmpe_rejects_downgrade_and_invalid_server_digest() {
    for (reply, message) in [
        (vec![3], "unsupported RTMPE handshake version 3"),
        (vec![6; 3073], "invalid RTMPE server digest"),
    ] {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let peer = thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut client = [0; 1537];
            stream.read_exact(&mut client).unwrap();
            assert_eq!(client[0], 6);
            stream.write_all(&reply).unwrap();
        });
        let dir = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(
            1,
            format!("rtmpe://{addr}/app/video"),
            dir.path().into(),
            "Video".into(),
        );
        let status = crate::engine::tests::run_item(item).unwrap_err();
        peer.join().unwrap();
        assert!(status.contains(message), "{status}");
        assert!(!dir.path().join("video.flv").exists());
    }
}

fn serve_tunnel(listener: TcpListener, mut receive: impl FnMut(&str, &[u8]) -> Vec<u8>) {
    let mut sequence = 0;
    for stream in listener.incoming() {
        let mut stream = stream.unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        let mut reader = BufReader::new(&stream);
        let mut first = String::new();
        reader.read_line(&mut first).unwrap();
        let mut len = 0;
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            if line.trim().is_empty() {
                break;
            }
            if let Some((k, v)) = line.split_once(':') {
                if k.eq_ignore_ascii_case("content-length") {
                    len = v.trim().parse().unwrap();
                }
            }
        }
        let mut body = vec![0; len];
        reader.read_exact(&mut body).unwrap();
        let path = first.split_whitespace().nth(1).unwrap();
        let (verb, rest) = path.strip_prefix('/').unwrap().split_once('/').unwrap();
        let reply = if verb == "open" {
            assert_eq!(rest, "1");
            assert_eq!(body, [0]);
            b"13\n".to_vec()
        } else {
            assert_eq!(rest, format!("13/{sequence}"));
            sequence += 1;
            let mut envelope = vec![1];
            envelope.extend(receive(verb, &body));
            envelope
        };
        write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            reply.len()
        )
        .unwrap();
        stream.write_all(&reply).unwrap();
        if verb == "close" {
            break;
        }
    }
}

#[test]
fn rtmp_and_rtmpt_playback_emit_flv() {
    for tunnel in [false, true] {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = l.local_addr().unwrap();
        let task = thread::spawn(move || {
            let mut server = Playback::new();
            if !tunnel {
                let (mut s, _) = l.accept().unwrap();
                s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
                let mut buf = [0; 8192];
                while !server.done {
                    let n = s.read(&mut buf).unwrap();
                    assert!(n > 0);
                    s.write_all(&server.receive(&buf[..n])).unwrap();
                }
            } else {
                serve_tunnel(l, |verb, body| match verb {
                    "send" => server.receive(body),
                    "idle" | "close" => vec![],
                    _ => panic!("unexpected tunnel verb: {verb}"),
                });
                assert!(server.done);
            }
        });
        let scheme = if tunnel { "rtmpt" } else { "rtmp" };
        let (file, _) = download_via_engine(format!("{scheme}://{addr}/app/video"), 1, scheme);
        task.join().unwrap();
        assert_eq!(
            file,
            b"FLV\x01\x01\0\0\0\x09\0\0\0\0\x09\0\0\x02\0\0\x22\0\0\0\0\x17\x22\0\0\0\x0d"
        );
    }
}

#[test]
fn encrypted_http_tunnel_carries_one_cipher_stream_across_responses() {
    for version in [6, 8, 9] {
        assert_encrypted_http_tunnel(version);
    }
}

fn assert_encrypted_http_tunnel(version: u8) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let peer = thread::spawn(move || {
        let mut server = Playback::new();
        server.handshake = None;
        let mut ciphers = None;
        let mut verify_challenge = None;
        let mut pending = VecDeque::new();
        let mut idles = 0;
        serve_tunnel(listener, |verb, bytes| {
            match verb {
                "send" if ciphers.is_none() => {
                    let (answer, state, verify) = rtmpe::test_server_reply(bytes, version);
                    ciphers = Some(state);
                    verify_challenge = Some(verify);
                    pending.extend(answer);
                }
                "send" => {
                    if let Some(verify) = verify_challenge.take() {
                        verify(bytes);
                    } else {
                        let ciphers = ciphers.as_mut().unwrap();
                        let mut incoming = bytes.to_vec();
                        ciphers.decrypt(&mut incoming);
                        let mut outgoing = server.receive(&incoming);
                        ciphers.encrypt(&mut outgoing);
                        pending.extend(outgoing);
                    }
                }
                "idle" => idles += 1,
                "close" => assert!(pending.is_empty()),
                _ => panic!("unexpected tunnel verb: {verb}"),
            }
            pending.drain(..pending.len().min(59)).collect()
        });
        assert!(server.done);
        assert!(idles > 1);
    });
    let (file, _) = download_via_engine(format!("rtmpte://{addr}/app/video"), 1, "rtmpte");
    peer.join().unwrap();
    assert_eq!(
        file,
        b"FLV\x01\x01\0\0\0\x09\0\0\0\0\x09\0\0\x02\0\0\x22\0\0\0\0\x17\x22\0\0\0\x0d"
    );
}
