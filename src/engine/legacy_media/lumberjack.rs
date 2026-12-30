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

//! Lumberjack groups describe consecutive, one-based FLV fragments.
use super::*;
use std::io::BufRead;
use url::Url;

#[derive(serde::Deserialize)]
struct Manifest {
    template: String,
    fragments: Groups,
}

#[derive(serde::Deserialize)]
#[serde(untagged)]
enum Groups {
    One((u32, f64)),
    Many(Vec<(u32, f64)>),
}

fn invalid(message: &str) -> RunErr {
    RunErr::Msg(format!("Lumberjack: {message}"))
}

fn request(item: &DownloadItem, opts: &EngOpts, url: &str) -> Result<ureq::Response, RunErr> {
    call_follow(url, None, |u, _| {
        item_headers(agent_for_item(opts, item, u, false).get(u), item, u, opts)
    })
    .map_err(|error| match error {
        CallErr::Http(error) => RunErr::from(error),
        CallErr::Refused(message) => RunErr::Msg(message),
    })
}

fn segment_urls(
    json: &str,
    base: &Url,
) -> Result<impl Iterator<Item = Result<Url, RunErr>>, RunErr> {
    const PLACEHOLDER: &str = "$fragment$";
    let manifest: Manifest = serde_json::from_str(json.trim_start_matches('\u{feff}'))
        .map_err(|_| invalid("invalid manifest JSON"))?;
    if !manifest.template.contains(PLACEHOLDER) {
        return Err(invalid("missing fragment placeholder"));
    }
    let groups = match &manifest.fragments {
        Groups::One(group) => std::slice::from_ref(group),
        Groups::Many(groups) => groups,
    };
    let count = groups.iter().try_fold(0, |sum: u32, &(count, seconds)| {
        if seconds <= 0.0 || !seconds.is_finite() {
            return None;
        }
        sum.checked_add(count).filter(|&n| n <= 100_000)
    });
    let count = count
        .filter(|&n| n > 0)
        .ok_or_else(|| invalid("invalid fragment groups"))?;
    let base = base.clone();
    Ok((1..=count).map(move |number| {
        let path = manifest.template.replace(PLACEHOLDER, &number.to_string());
        let url = base
            .join(&path)
            .map_err(|_| invalid("invalid fragment URL"))?;
        if !matches!(url.scheme(), "http" | "https")
            || (base.scheme() == "https" && url.scheme() != "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid("unsupported fragment URL"));
        }
        Ok(url)
    }))
}

fn strip_flv_header(input: &mut impl BufRead) -> Result<(), RunErr> {
    if input.fill_buf().map_err(io_err)?.first() != Some(&b'F') {
        return Ok(());
    }
    let mut header = [0; 9];
    input.read_exact(&mut header).map_err(io_err)?;
    let offset = u32::from_be_bytes(header[5..].try_into().unwrap());
    if &header[..4] != b"FLV\x01" || !(9..=65536).contains(&offset) {
        return Err(invalid("invalid FLV header"));
    }
    let skipped = std::io::copy(
        &mut Read::by_ref(input).take(u64::from(offset - 9)),
        &mut std::io::sink(),
    )
    .map_err(io_err)?;
    let mut previous = [0; 4];
    input.read_exact(&mut previous).map_err(io_err)?;
    if skipped != u64::from(offset - 9) || previous != [0; 4] {
        return Err(invalid("invalid FLV header size"));
    }
    Ok(())
}

pub(super) fn download(
    item: &DownloadItem,
    opts: &EngOpts,
    ctl: &Arc<TaskCtl>,
    initial: Option<ureq::Response>,
    write: &mut dyn FnMut(&[u8]) -> Result<(), RunErr>,
) -> Result<u8, RunErr> {
    check_ctl(ctl)?;
    let response = match initial {
        Some(response) => response,
        None => request(item, opts, item.final_url.as_deref().unwrap_or(&item.url))?,
    };
    let (text, url) = read_manifest(response)?;
    let base = Url::parse(&url).map_err(|_| invalid("invalid manifest URL"))?;
    let urls = segment_urls(&text, &base)?;
    write(b"FLV\x01\x05\0\0\0\x09\0\0\0\0")?;
    let mut flags = 0;
    for url in urls {
        check_ctl(ctl)?;
        let response = request(item, opts, url?.as_str())?;
        let mut body = std::io::BufReader::new(http_body::reader(response, 0, None)?);
        strip_flv_header(&mut body)?;
        if body.fill_buf().map_err(io_err)?.is_empty() {
            return Err(invalid("empty fragment"));
        }
        flags |= copy_flv_tags(body, ctl, write)?;
    }
    if flags == 0 {
        return Err(invalid("no audio or video tags"));
    }
    Ok(flags)
}
