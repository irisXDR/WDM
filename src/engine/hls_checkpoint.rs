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

//! Compact the media identities in an HLS checkpoint. URL-based identities
//! still need exact matches when the playlist supplies no stable timeline.

use std::collections::{BTreeMap, HashSet};

const SEQUENCE_RANGE: &str = "#hls-sq=";
const PROGRAM_RANGE: &str = "#hls-pdt=";

pub(super) fn has_program_dates(seen: &HashSet<String>, lane: &str) -> bool {
    seen.iter().any(|key| {
        key.strip_prefix(lane)
            .is_some_and(|key| key.starts_with("#pdt=") || key.starts_with(PROGRAM_RANGE))
    })
}

#[derive(Default)]
struct RecordedRanges {
    // A common wide type holds unsigned sequence numbers and signed
    // program times without special handling at either endpoint.
    ranges: BTreeMap<i128, i128>,
    prefix: String,
}

impl RecordedRanges {
    fn key(&self, first: i128, last: i128) -> String {
        format!("{}{first}:{last}", self.prefix)
    }

    fn covers(&self, first: i128, last: i128) -> bool {
        self.ranges
            .range(..=first)
            .next_back()
            .is_some_and(|(_, end)| *end >= last)
    }

    fn merge(
        ranges: &mut BTreeMap<i128, i128>,
        mut first: i128,
        mut last: i128,
        mut remove: impl FnMut(i128, i128),
    ) -> Option<(i128, i128)> {
        if let Some((&start, &end)) = ranges.range(..=first).next_back() {
            if end >= last {
                return None;
            }
            if end.saturating_add(1) >= first {
                ranges.remove(&start);
                remove(start, end);
                first = start;
            }
        }
        while let Some((&start, &end)) = ranges.range(first..).next() {
            if start > last.saturating_add(1) {
                break;
            }
            ranges.remove(&start);
            remove(start, end);
            last = last.max(end);
        }
        ranges.insert(first, last);
        Some((first, last))
    }

    fn record(&mut self, seen: &mut HashSet<String>, first: i128, last: i128) {
        let prefix = &self.prefix;
        let removed = |start, end| {
            seen.remove(&format!("{prefix}{start}:{end}"));
        };
        if let Some((first, last)) = Self::merge(&mut self.ranges, first, last, removed) {
            seen.insert(self.key(first, last));
        }
    }
}

#[derive(Default)]
pub(super) struct History<'a> {
    lane: Option<&'a str>,
    sequences: RecordedRanges,
    dates: RecordedRanges,
}

enum Identity {
    Sequence(u64),
    ProgramDate { start: i64, end: i64 },
}

impl<'a> History<'a> {
    pub(super) fn load(seen: &mut HashSet<String>, lane: Option<&'a str>) -> Self {
        let Some(lane) = lane else {
            return Self::default();
        };
        let mut history = Self {
            lane: Some(lane),
            ..Self::default()
        };
        history.sequences.prefix = format!("{lane}{SEQUENCE_RANGE}");
        history.dates.prefix = format!("{lane}{PROGRAM_RANGE}");
        seen.retain(|key| {
            let Some(key) = key.strip_prefix(lane) else {
                return true;
            };
            let sequence = key
                .strip_prefix(SEQUENCE_RANGE)
                .and_then(parse_range::<u64>)
                .or_else(|| {
                    let number = key.strip_prefix("#sq=")?.parse::<u64>().ok()?;
                    Some((number.into(), number.into()))
                });
            if let Some((first, last)) = sequence {
                RecordedRanges::merge(&mut history.sequences.ranges, first, last, |_, _| {});
            } else if let Some((first, last)) =
                key.strip_prefix(PROGRAM_RANGE).and_then(parse_range::<i64>)
            {
                RecordedRanges::merge(&mut history.dates.ranges, first, last, |_, _| {});
            } else {
                return true;
            }
            false
        });
        for index in [&history.sequences, &history.dates] {
            seen.extend(index.ranges.iter().map(|(&first, &last)| index.key(first, last)));
        }
        history
    }

    fn identity(&self, key: &str, duration: Option<i64>) -> Option<Identity> {
        let key = key.strip_prefix(self.lane?)?;
        if let Some(sequence) = key.strip_prefix("#sq=") {
            return sequence.parse().ok().map(Identity::Sequence);
        }
        let start: i64 = key.strip_prefix("#pdt=")?.parse().ok()?;
        let length = duration.unwrap_or(1).max(1);
        Some(Identity::ProgramDate {
            start,
            end: start.saturating_add(length - 1),
        })
    }

    pub(super) fn contains(&self, seen: &HashSet<String>, key: &str, duration: Option<i64>) -> bool {
        if seen.contains(key) {
            return true;
        }
        match self.identity(key, duration) {
            Some(Identity::Sequence(number)) => self.sequences.covers(number.into(), number.into()),
            Some(Identity::ProgramDate { start, end }) => self.dates.covers(start.into(), end.into()),
            None => false,
        }
    }

    pub(super) fn record(
        &mut self,
        seen: &mut HashSet<String>,
        key: String,
        duration: Option<i64>,
    ) {
        match self.identity(&key, duration) {
            Some(Identity::Sequence(number)) => self.sequences.record(seen, number.into(), number.into()),
            Some(Identity::ProgramDate { start, end }) => self.dates.record(seen, start.into(), end.into()),
            None => {
                seen.insert(key);
            }
        }
    }
}

fn parse_range<T: std::str::FromStr + Into<i128>>(pair: &str) -> Option<(i128, i128)> {
    let (first, last) = pair.split_once(':')?;
    let first = first.parse::<T>().ok()?.into();
    let last = last.parse::<T>().ok()?.into();
    (first <= last).then_some((first, last))
}
