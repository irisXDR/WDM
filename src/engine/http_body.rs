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

//! Content codings and multipart byte ranges used by file and media downloads.
use super::{DeflateBody, RunErr};
use std::io::{self, BufRead, BufReader, Read};

pub(super) type Body = Box<dyn Read + Send + Sync>;

pub(super) fn encoded(response: &ureq::Response) -> Result<bool, RunErr> {
    match response
        .header("Content-Encoding")
        .unwrap_or("identity")
        .trim()
    {
        v if v.eq_ignore_ascii_case("identity") => Ok(false),
        v if ["br", "brotli", "deflate"]
            .iter()
            .any(|c| c.eq_ignore_ascii_case(v)) =>
        {
            Ok(true)
        }
        v => Err(RunErr::Msg(format!(
            "Unsupported HTTP content encoding: {v}"
        ))),
    }
}

pub(super) fn single_only(r: &ureq::Response) -> bool {
    r.header("Accept-Ranges")
        .is_some_and(|v| v.trim().eq_ignore_ascii_case("none"))
        || r.header("Server").is_some_and(|v| {
            ["BestHop 2.4.4", "MediaFire-HTTP-lrbd"]
                .iter()
                .any(|s| s.eq_ignore_ascii_case(v.trim()))
        })
}

pub(super) fn content_range(value: &str) -> Option<(u64, u64, Option<u64>)> {
    let (unit, spec) = value.trim().split_once(' ')?;
    let (bounds, size) = spec.split_once('/')?;
    let (start, end) = bounds.split_once('-')?;
    let (start, end) = (start.parse().ok()?, end.parse().ok()?);
    let total = if size == "*" {
        None
    } else {
        Some(size.parse().ok()?)
    };
    (unit.eq_ignore_ascii_case("bytes") && start <= end && total.is_none_or(|n| end < n))
        .then_some((start, end, total))
}

/// Whether a probe GET already delivered the entire resource. A server can
/// legally cap an open-ended Range at an earlier offset.
pub(super) fn whole_response(response: &ureq::Response) -> bool {
    response.status() == 200
        || (response.status() == 206
            && matches!(response.header("Content-Range").and_then(content_range),
            Some((0, end, Some(total))) if end + 1 == total))
}

/// Media subranges and ZIP directory slices have an exact byte count; a
/// valid short HTTP response would otherwise look like a whole segment.
pub(super) fn exact_range(response: ureq::Response, start: u64, len: u64) -> Result<Body, RunErr> {
    let end = len
        .checked_sub(1)
        .and_then(|n| start.checked_add(n))
        .ok_or_else(|| RunErr::Msg("Invalid byte range".into()))?;
    if response.status() != 206
        || response.header("Content-Range").is_some_and(
            |v| !matches!(content_range(v), Some((from, to, _)) if from == start && to == end),
        )
    {
        return Err(RunErr::Msg(
            "Server did not return the requested byte range".into(),
        ));
    }
    Ok(Box::new(ExactRange {
        inner: reader(response, start, Some(end))?,
        remaining: len,
    }))
}

struct ExactRange {
    inner: Body,
    remaining: u64,
}

impl Read for ExactRange {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            return match self.inner.read(&mut [0])? {
                0 => Ok(0),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "Oversized byte range",
                )),
            };
        }
        let limit = self.remaining.min(buf.len() as u64) as usize;
        let n = self.inner.read(&mut buf[..limit])?;
        if n == 0 {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "Incomplete byte range",
            ));
        }
        self.remaining -= n as u64;
        Ok(n)
    }
}

pub(super) fn reader(r: ureq::Response, start: u64, end: Option<u64>) -> Result<Body, RunErr> {
    let ct = r.header("Content-Type").unwrap_or("");
    let mut params = ct.split(';');
    let multipart = params
        .next()
        .unwrap_or("")
        .trim()
        .eq_ignore_ascii_case("multipart/byteranges");
    if encoded(&r)? {
        if r.status() != 200 || multipart || start != 0 {
            return Err(RunErr::Msg(
                "Server returned compressed data for a partial transfer".into(),
            ));
        }
        return Ok(
            if r.header("Content-Encoding")
                .unwrap()
                .trim()
                .eq_ignore_ascii_case("deflate")
            {
                Box::new(DeflateBody::new(r.into_reader()))
            } else {
                Box::new(brotli_decompressor::Decompressor::new(
                    r.into_reader(),
                    8192,
                ))
            },
        );
    }
    if multipart {
        let boundary = params
            .filter_map(|p| p.split_once('='))
            .find(|(k, _)| k.trim().eq_ignore_ascii_case("boundary"))
            .map(|(_, v)| v.trim().trim_matches('"'))
            .filter(|v| {
                !v.is_empty()
                    && v.len() <= 70
                    && v.bytes().all(|b| b.is_ascii_graphic() || b == b' ')
            })
            .ok_or_else(|| RunErr::Msg("Invalid multipart byte-range boundary".into()))?;
        if r.status() != 206 {
            return Err(RunErr::Msg(
                "Unexpected multipart body for a full download".into(),
            ));
        }
        let marker = format!("--{boundary}");
        return Ok(Box::new(Parts {
            input: BufReader::new(r.into_reader()),
            marker,
            next: start,
            wanted_end: end,
            total: None,
            remaining: 0,
            first: true,
            done: false,
        }));
    }
    if r.status() == 206
        && !matches!(r.header("Content-Range").and_then(content_range), Some((from, _, _)) if from == start)
        {
            return Err(RunErr::NoResume);
        }
    Ok(r.into_reader())
}

struct Parts<R> {
    input: BufReader<R>,
    marker: String,
    next: u64,
    wanted_end: Option<u64>,
    total: Option<u64>,
    remaining: u64,
    first: bool,
    done: bool,
}

fn invalid() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidData,
        "Invalid or incomplete multipart byte ranges",
    )
}

impl<R: Read> Parts<R> {
    fn line(&mut self, budget: &mut usize) -> io::Result<String> {
        let mut line = String::new();
        let n = (&mut self.input)
            .take(*budget as u64)
            .read_line(&mut line)?;
        if !line.ends_with('\n') {
            return Err(invalid());
        }
        *budget -= n;
        Ok(line.trim_end().to_string())
    }

    fn next_part(&mut self) -> io::Result<()> {
        let mut budget = 16 * 1024;
        let mut line = self.line(&mut budget)?;
        if self.first {
            while line != self.marker {
                line = self.line(&mut budget)?;
            }
            self.first = false;
        } else {
            if !line.is_empty() {
                return Err(invalid());
            }
            line = self.line(&mut budget)?;
            if line.strip_suffix("--") == Some(self.marker.as_str()) {
                let last = match (self.wanted_end, self.total) {
                    (Some(end), Some(total)) => end.min(total - 1),
                    (Some(end), None) => end,
                    (None, Some(total)) => total - 1,
                    (None, None) => return Err(invalid()),
                };
                if self.next.checked_sub(1) != Some(last) {
                    return Err(invalid());
                }
                self.done = true;
                return Ok(());
            }
            if line != self.marker {
                return Err(invalid());
            }
        }
        let mut range = None;
        loop {
            let line = self.line(&mut budget)?;
            if line.is_empty() {
                break;
            }
            let (name, value) = line.split_once(':').ok_or_else(invalid)?;
            if name.eq_ignore_ascii_case("Content-Range") {
                if range.is_some() {
                    return Err(invalid());
                }
                range = Some(content_range(value).ok_or_else(invalid)?);
            }
        }
        let (from, to, total) = range.ok_or_else(invalid)?;
        if from != self.next
            || to < from
            || to == u64::MAX
            || total.is_some_and(|n| to >= n)
            || self.wanted_end.is_some_and(|end| to > end)
            || self.total.zip(total).is_some_and(|(a, b)| a != b)
        {
            return Err(invalid());
        }
        self.total = self.total.or(total);
        self.remaining = to + 1 - from;
        Ok(())
    }
}

impl<R: Read> Read for Parts<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.done || buf.is_empty() {
            return Ok(0);
        }
        if self.remaining == 0 {
            self.next_part()?;
        }
        if self.done {
            return Ok(0);
        }
        let len = self.remaining.min(buf.len() as u64) as usize;
        let n = self.input.read(&mut buf[..len])?;
        if n == 0 {
            return Err(invalid());
        }
        self.remaining -= n as u64;
        self.next += n as u64;
        Ok(n)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_range_requires_the_named_bytes_and_a_complete_body() {
        for (bounds, data, valid) in [
            ("4-6/9", "abc", true),
            ("4-5/9", "ab", false),
            ("3-5/9", "abc", false),
            ("4-6/9", "ab", false),
            ("4-6/9", "abcd", false),
        ] {
            let message = format!(
                "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {bounds}\r\n\r\n{data}"
            );
            let success = exact_range(message.parse().unwrap(), 4, 3)
                .ok()
                .is_some_and(|mut body| body.read_to_end(&mut Vec::new()).is_ok());
            assert_eq!(success, valid);
        }
    }

    #[test]
    fn multipart_rejects_gaps_overlaps_short_bodies_and_inconsistent_lengths() {
        let first = "--b\r\nContent-Range: bytes 0-1/5\r\n\r\nab\r\n";
        for tail in [
            "--b--\r\n",
            "--b\r\nContent-Range: bytes 3-4/5\r\n\r\nde\r\n--b--\r\n",
            "--b\r\nContent-Range: bytes 1-4/5\r\n\r\nbcde\r\n--b--\r\n",
            "--b\r\nContent-Range: bytes 2-4/6\r\n\r\ncde\r\n--b--\r\n",
            "--b\r\nContent-Range: bytes 2-4/5\r\n\r\nc",
        ] {
            let message = format!("HTTP/1.1 206 Partial Content\r\nContent-Type: multipart/byteranges; boundary=\"b\"\r\n\r\n{first}{tail}");
            let mut body = reader(message.parse().unwrap(), 0, None).ok().unwrap();
            assert!(body.read_to_end(&mut Vec::new()).is_err());
        }
    }
}
