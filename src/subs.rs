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

//! Subtitles: WebVTT segments (HLS `SUBTITLES` renditions, DASH text
//! tracks) joined into one `.vtt` file.
//!
//! A segmented WebVTT track repeats its `WEBVTT` header (often with an
//! `X-TIMESTAMP-MAP`) in every segment, and a cue spanning a boundary
//! appears in both. The joined file keeps one header, the cues in order,
//! and each cue once.

/// The blocks of a WebVTT document (blank-line separated), line endings
/// normalised and a BOM dropped.
fn blocks(text: &str) -> Vec<String> {
    let t = text
        .trim_start_matches('\u{feff}')
        .replace("\r\n", "\n")
        .replace('\r', "\n");
    t.split("\n\n")
        .map(|b| b.trim_matches('\n').to_string())
        .filter(|b| !b.trim().is_empty())
        .collect()
}

/// A block holding a cue: some line carries the `-->` timing.
fn is_cue(block: &str) -> bool {
    block.lines().any(|l| l.contains("-->"))
}

/// Join WebVTT segment texts into one document.
pub fn merge_webvtt(parts: &[String]) -> String {
    let mut header: Option<Vec<String>> = None;
    let mut extra: Vec<String> = vec![]; // STYLE / REGION blocks, once
    let mut cues: Vec<String> = vec![];
    let mut seen = std::collections::HashSet::new();
    for part in parts {
        let bs = blocks(part);
        for (i, b) in bs.iter().enumerate() {
            if i == 0 && b.starts_with("WEBVTT") {
                if header.is_none() {
                    // Keep the signature and metadata like `Kind:` /
                    // `Language:`; the timestamp map only means something
                    // inside the stream.
                    header = Some(
                        b.lines()
                            .filter(|l| !l.starts_with("X-TIMESTAMP-MAP"))
                            .map(String::from)
                            .collect(),
                    );
                }
                continue;
            }
            if is_cue(b) {
                // A cue repeated by the next segment counts once (an
                // identifier line isn't part of the key).
                let key: String = b
                    .lines()
                    .skip_while(|l| !l.contains("-->"))
                    .collect::<Vec<_>>()
                    .join("\n");
                if seen.insert(key) {
                    cues.push(b.clone());
                }
            } else if (b.starts_with("STYLE") || b.starts_with("REGION")) && !extra.contains(b)
                && cues.is_empty() {
                    extra.push(b.clone());
                }
            // NOTE blocks are comments: dropped.
        }
    }
    let mut out = header
        .map(|h| h.join("\n"))
        .unwrap_or_else(|| "WEBVTT".into());
    for b in extra.iter().chain(cues.iter()) {
        out.push_str("\n\n");
        out.push_str(b);
    }
    out.push('\n');
    out
}

/// Does this look like WebVTT (or a segment of it)?
pub fn is_webvtt(text: &str) -> bool {
    text.trim_start_matches('\u{feff}')
        .trim_start()
        .starts_with("WEBVTT")
}

/// The file extension a subtitle MIME type / codec saves as.
pub fn extension(mime: &str, codecs: &str) -> &'static str {
    let m = mime.to_ascii_lowercase();
    let c = codecs.to_ascii_lowercase();
    if m.contains("ttml") || c.contains("stpp") {
        "ttml"
    } else {
        "vtt"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_join_into_one_document() {
        let parts = vec![
            "\u{feff}WEBVTT\r\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\r\n\r\n1\r\n00:00:01.000 --> 00:00:03.000\r\nHello\r\n\r\n00:00:05.000 --> 00:00:07.500\r\nspans the boundary\r\n".to_string(),
            "WEBVTT\nX-TIMESTAMP-MAP=MPEGTS:900000,LOCAL:00:00:00.000\n\nNOTE a comment\n\n2\n00:00:05.000 --> 00:00:07.500\nspans the boundary\n\n00:00:08.000 --> 00:00:09.000 align:start\n<i>World</i>\n".to_string(),
            "WEBVTT\n\n".to_string(),
        ];
        let out = merge_webvtt(&parts);
        assert_eq!(
            out,
            "WEBVTT\n\n1\n00:00:01.000 --> 00:00:03.000\nHello\n\n00:00:05.000 --> 00:00:07.500\nspans the boundary\n\n00:00:08.000 --> 00:00:09.000 align:start\n<i>World</i>\n"
        );
        assert!(is_webvtt(&out));
    }

    #[test]
    fn header_metadata_and_style_kept_once() {
        let parts = vec![
            "WEBVTT\nKind: captions\nLanguage: en\n\nSTYLE\n::cue { color: yellow }\n\n00:00:00.500 --> 00:00:01.000\nA\n".to_string(),
            "WEBVTT\nKind: captions\nLanguage: en\n\nSTYLE\n::cue { color: yellow }\n\n00:00:02.000 --> 00:00:03.000\nB\n".to_string(),
        ];
        let out = merge_webvtt(&parts);
        assert_eq!(
            out,
            "WEBVTT\nKind: captions\nLanguage: en\n\nSTYLE\n::cue { color: yellow }\n\n00:00:00.500 --> 00:00:01.000\nA\n\n00:00:02.000 --> 00:00:03.000\nB\n"
        );
    }

    #[test]
    fn extensions_follow_the_format() {
        assert_eq!(extension("text/vtt", ""), "vtt");
        assert_eq!(extension("application/ttml+xml", ""), "ttml");
        assert_eq!(extension("application/mp4", "stpp"), "ttml");
        assert!(!is_webvtt("<tt xmlns=\"http://www.w3.org/ns/ttml\">"));
    }
}
