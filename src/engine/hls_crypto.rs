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

//! HTTP Live Streaming's identity-format AES-128 segments (RFC 8216 section 5).
use super::{
    agent_for_item, auth_challenge, call_follow, hls_attrs, item_headers, CallErr, DownloadItem,
    EngOpts, RunErr,
};
use aes::cipher::{BlockDecryptMut, KeyIvInit};
use std::io::{self, BufRead, BufReader, Read};
use std::sync::{Arc, Mutex};

struct KeyFile {
    url: String,
    bytes: Mutex<Option<[u8; 16]>>,
}

#[derive(Clone)]
pub(super) struct SegmentKey {
    file: Arc<KeyFile>,
    iv: [u8; 16],
}

#[derive(Default)]
pub(super) struct PlaylistKeys {
    identity: Option<(Arc<KeyFile>, Option<u128>)>,
    unsupported: bool,
}

impl PlaylistKeys {
    pub fn update(&mut self, attrs: &str, base: Option<&url::Url>) {
        let fields = hls_attrs(attrs);
        let get = |k: &str| fields.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
        if get("METHOD") == Some("NONE") {
            *self = Self::default();
            return;
        }
        if get("KEYFORMAT").unwrap_or("identity") != "identity" {
            self.unsupported = true;
            return;
        }
        self.identity = None;
        self.unsupported = true;
        if get("METHOD") != Some("AES-128") {
            return;
        }
        let Some(url) = get("URI")
            .filter(|u| !u.is_empty())
            .and_then(|u| base?.join(u).ok())
        else {
            return;
        };
        if !matches!(url.scheme(), "http" | "https") {
            return;
        }
        let iv = match get("IV") {
            None => None,
            Some(raw) => {
                let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) else {
                    return;
                };
                if hex.is_empty() || hex.len() > 32 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
                    return;
                }
                let Ok(value) = u128::from_str_radix(hex, 16) else {
                    return;
                };
                Some(value)
            }
        };
        self.identity = Some((
            Arc::new(KeyFile {
                url: url.into(),
                bytes: Mutex::default(),
            }),
            iv,
        ));
    }

    pub fn segment(&self, sequence: Option<u64>) -> Result<Option<SegmentKey>, ()> {
        match &self.identity {
            Some((file, explicit_iv)) => {
                // Encrypted EXT-X-MAP requires an explicit IV.
                let iv = explicit_iv
                    .or(sequence.map(u128::from))
                    .ok_or(())?
                    .to_be_bytes();
                Ok(Some(SegmentKey {
                    file: file.clone(),
                    iv,
                }))
            }
            None if self.unsupported => Err(()),
            None => Ok(None),
        }
    }
}

impl SegmentKey {
    fn bytes(&self, item: &DownloadItem, opts: &EngOpts) -> Result<[u8; 16], RunErr> {
        let mut cached = self.file.bytes.lock().unwrap();
        if let Some(key) = *cached {
            return Ok(key);
        }
        let url = &self.file.url;
        let response = call_follow(url, None, |u, _| {
            item_headers(agent_for_item(opts, item, u, false).get(u), item, u, opts)
        })
        .map_err(|err| match err {
            CallErr::Http(e) => auth_challenge(&e, url, opts).unwrap_or_else(|| RunErr::from(e)),
            CallErr::Refused(m) => RunErr::Msg(m),
        })?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .take(17)
            .read_to_end(&mut bytes)
            .map_err(|e| RunErr::Msg(format!("HLS key read: {e}")))?;
        let key = bytes
            .try_into()
            .map_err(|_| RunErr::Msg("HLS identity key must contain 16 bytes".into()))?;
        *cached = Some(key);
        Ok(key)
    }
}

type Cipher = cbc::Decryptor<aes::Aes128>;

pub(super) fn cipher(
    key: Option<&SegmentKey>,
    item: &DownloadItem,
    opts: &EngOpts,
) -> Result<Option<Cipher>, RunErr> {
    key.map(|k| Ok(Cipher::new(&k.bytes(item, opts)?.into(), &k.iv.into())))
        .transpose()
}

pub(super) fn segment_reader(
    response: ureq::Response,
    cipher: Option<Cipher>,
    range: Option<(u64, u64)>,
) -> Result<super::http_body::Body, RunErr> {
    let input = match range {
        Some((start, len)) => super::http_body::exact_range(response, start, len)?,
        None => super::http_body::reader(response, 0, None)?,
    };
    let Some(cipher) = cipher else {
        return Ok(input);
    };
    Ok(Box::new(CbcReader {
        input: BufReader::new(input),
        cipher,
        block: [0; 16],
        pos: 0,
        end: 0,
        finished: false,
    }))
}

// Keep the final block until its padding can be checked. Reads stay bounded
// even for single-file playlists with very large byte ranges.
struct CbcReader<R> {
    input: BufReader<R>,
    cipher: cbc::Decryptor<aes::Aes128>,
    block: [u8; 16],
    pos: usize,
    end: usize,
    finished: bool,
}

impl<R: Read> Read for CbcReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let mut count = 0;
        while count < buf.len() {
            if self.pos == self.end {
                if self.finished {
                    break;
                }
                self.input.read_exact(&mut self.block)?;
                self.cipher.decrypt_block_mut((&mut self.block).into());
                self.pos = 0;
                self.end = self.block.len();
                if self.input.fill_buf()?.is_empty() {
                    self.finished = true;
                    let pad = self.block[15] as usize;
                    if !(1..=16).contains(&pad)
                        || !self.block[16 - pad..]
                            .iter()
                            .all(|&b| usize::from(b) == pad)
                    {
                        return Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "invalid HLS AES-128 padding",
                        ));
                    }
                    self.end -= pad;
                }
            }
            let n = (self.end - self.pos).min(buf.len() - count);
            buf[count..count + n].copy_from_slice(&self.block[self.pos..self.pos + n]);
            self.pos += n;
            count += n;
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_truncated_ciphertext_and_invalid_padding() {
        for bytes in [vec![], vec![0; 15], vec![0; 16], vec![0; 31]] {
            let mut reader = CbcReader {
                input: BufReader::new(bytes.as_slice()),
                cipher: Cipher::new(&[0; 16].into(), &[0; 16].into()),
                block: [0; 16],
                pos: 0,
                end: 0,
                finished: false,
            };
            assert!(reader.read_to_end(&mut Vec::new()).is_err());
        }
    }
}
