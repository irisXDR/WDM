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

//! Checkpoints for a live DASH recording that has changed formats.
use super::{
    hash_file, io_err, lane_resume_pos, live_webm_checkpoint, save_sidecar_hls_checked, to_hex,
    write_motw, RunErr, LIVE_WEBM_EPOCH, LIVE_WEBM_WRITTEN,
};
use crate::{model::DownloadItem, util};
use std::{
    collections::HashSet,
    fs::{self, File},
    io::{Read, Seek, SeekFrom},
    ops::Range,
    path::{Path, PathBuf},
};

const PARTS: &str = "#live-dash-parts=";
const STAGE_PREFIX: &str = ".wdm-dash-";
const RETIRED_PREFIX: &str = ".wdm-retired-";
pub(super) const FORMAT: &str = "#live-dash-format=";
pub(super) const AUDIO_START: &str = "#live-dash-audio-start=";
pub(super) const AUDIO_RESOURCE: &str = "a:#live-dash-resource=";
const AUDIO_INIT: &str = "a:#live-dash-init=";
const AUDIO_MEDIA: &str = "a:#dash-audio-payload=";
const AUDIO_PACKETS: &str = "a:#dash-audio-packets=";
const AUDIO_LIVE_EDGE: &str = "a:#dash-audio-live-edge=";
const AUDIO_PACKET_EPOCH: &str = "a:#dash-audio-packet-epoch=";
const AUDIO_PACKET_TAIL: &str = "a:#dash-audio-packet-tail=";
const AUDIO_PACKET_OVERLAP: &str = "a:#dash-audio-packet-overlap=";
pub(super) const VIDEO_SHIFT: &str = "#live-dash-video-shift=";
pub(super) const PERIOD_START: &str = "#live-dash-period-start=";
pub(super) const SEQUENCE_BASE: &str = "#live-dash-sequence-base=";

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct AudioCarry {
    pub(super) boundary_ms: i64,
    pub(super) namespace: Option<String>,
    pub(super) sequence: u64,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct AudioInitialization {
    pub source: crate::dash::Segment,
    pub observed: crate::dash::Segment,
    pub bytes: u64,
    pub sha256: String,
}

impl AudioInitialization {
    pub(super) fn load(seen: &HashSet<String>, position: u64) -> Option<Self> {
        let init: Self = serde_json::from_str(live_webm_checkpoint(seen, AUDIO_INIT)?).ok()?;
        (init.bytes > 0 && init.bytes <= position).then_some(init)
    }

    pub(super) fn checkpoint(&self, seen: &mut HashSet<String>) -> Result<(), RunErr> {
        let entry = serde_json::to_string(self).map_err(|err| RunErr::Msg(err.to_string()))?;
        seen.retain(|key| !key.starts_with(AUDIO_INIT));
        seen.insert(format!("{AUDIO_INIT}{entry}"));
        Ok(())
    }
}

/// Use the audio packets themselves when a manifest cannot identify a segment.
#[derive(Clone)]
pub(super) struct AudioMedia {
    source: String,
    webm: bool,
    live_edge_at: Option<u64>,
    earliest: Option<i128>,
    legacy_payloads: bool,
    active_epoch: Option<AudioPacketEpoch>,
}

#[derive(Clone)]
struct AudioPacketEpoch {
    start: u64,
    latest: i128,
    source: String,
}

impl AudioPacketEpoch {
    fn load(seen: &HashSet<String>) -> Option<Self> {
        let value = live_webm_checkpoint(seen, AUDIO_PACKET_TAIL)?;
        let (start, value) = value.split_once('/')?;
        let (latest, source) = value.split_once('/')?;
        Some(Self {
            start: start.parse().ok()?,
            latest: latest.parse().ok()?,
            source: source.into(),
        })
    }

    fn tail_key(&self) -> String {
        format!(
            "{AUDIO_PACKET_TAIL}{}/{}/{}",
            self.start, self.latest, self.source
        )
    }
}

pub(super) enum AudioMediaDecision {
    Keep,
    Identified {
        key: String,
        edge: Option<i128>,
        packet_times: Option<(i128, i128)>,
    },
    Discard,
}

impl AudioMedia {
    pub(super) fn new(
        source: &str,
        webm: bool,
        live_edge_at: Option<u64>,
        seen: &HashSet<String>,
    ) -> Self {
        let earliest = live_webm_checkpoint(seen, &format!("{AUDIO_LIVE_EDGE}{source}/"))
            .and_then(|time| time.parse().ok());
        let payload_prefix = format!("{AUDIO_MEDIA}{source}/");
        Self {
            source: source.into(),
            webm,
            live_edge_at,
            earliest,
            legacy_payloads: seen.iter().any(|key| key.starts_with(&payload_prefix)),
            active_epoch: AudioPacketEpoch::load(seen),
        }
    }

    pub(super) fn inspect(
        &self,
        input: &mut (impl Read + Seek),
        segment: Range<u64>,
        position: u64,
        seen: &HashSet<String>,
        mut check: impl FnMut() -> Result<(), RunErr>,
    ) -> Result<AudioMediaDecision, RunErr> {
        use sha2::Digest;

        check()?;
        let packets = if self.webm {
            crate::mkv::cluster_audio_packets(input, segment.clone())
        } else {
            crate::isom::fragment_audio_packets(input, segment.clone())
        };
        let legacy_timestamp = if packets.is_none() || self.legacy_payloads {
            if self.webm {
                crate::mkv::first_cluster_time(input, segment.clone())
            } else {
                crate::isom::fragment_decode_time(input, segment.clone())
            }
        } else {
            None
        };
        let packet_times = packets.as_ref().and_then(|packets| {
            let mut times = packets.iter().map(|packet| packet.timestamp);
            let first = times.next()?;
            Some(times.fold((first, first), |(min, max), time| {
                (min.min(time), max.max(time))
            }))
        });
        let timestamp = packet_times
            .map(|(start, _)| start)
            .or_else(|| legacy_timestamp.map(i128::from));
        let Some(timestamp) = timestamp else {
            return Ok(AudioMediaDecision::Keep);
        };
        let last = packet_times.map_or(timestamp, |(_, end)| end);
        if self.earliest.is_some_and(|earliest| last < earliest) {
            return Ok(AudioMediaDecision::Discard);
        }
        let mut buffer = vec![0u8; super::CHUNK];
        let mut hash_position = None;
        let mut hash_region =
            |digest: &mut sha2::Sha256, range: Range<u64>| -> Result<(), RunErr> {
                if hash_position != Some(range.start) {
                    input.seek(SeekFrom::Start(range.start)).map_err(io_err)?;
                }
                let mut remaining = range.end - range.start;
                while remaining > 0 {
                    check()?;
                    let count = remaining.min(buffer.len() as u64) as usize;
                    input.read_exact(&mut buffer[..count]).map_err(io_err)?;
                    digest.update(&buffer[..count]);
                    remaining -= count as u64;
                }
                hash_position = Some(range.end);
                Ok(())
            };
        let packet_key = if let Some(packets) = packets {
            let mut digest = sha2::Sha256::new();
            for packet in packets {
                digest.update(packet.metadata);
                hash_region(&mut digest, packet.bytes)?;
            }
            let hash = to_hex(&digest.finalize());
            Some(format!("{AUDIO_PACKETS}{}/{hash}", self.source))
        } else {
            None
        };
        if packet_key.as_ref().is_some_and(|key| seen.contains(key)) {
            return Ok(AudioMediaDecision::Discard);
        }
        let mut raw_key = None;
        if let Some(legacy_time) = legacy_timestamp {
            let mut digest = sha2::Sha256::new();
            hash_region(&mut digest, segment)?;
            let hash = to_hex(&digest.finalize());
            let key = format!("{AUDIO_MEDIA}{}/{legacy_time}/{hash}", self.source);
            if seen.contains(&key) {
                return Ok(AudioMediaDecision::Discard);
            }
            raw_key = Some(key);
        }
        let Some(key) = packet_key.or(raw_key) else {
            return Ok(AudioMediaDecision::Keep);
        };
        Ok(AudioMediaDecision::Identified {
            key,
            edge: (self.live_edge_at == Some(position)).then_some(timestamp),
            packet_times,
        })
    }

    pub(super) fn commit(
        &mut self,
        seen: &mut HashSet<String>,
        decision: AudioMediaDecision,
        position: u64,
    ) {
        let times = match decision {
            AudioMediaDecision::Discard => return,
            AudioMediaDecision::Keep => None,
            AudioMediaDecision::Identified {
                key,
                edge,
                packet_times,
            } => {
                seen.insert(key);
                if let Some(time) = edge {
                    self.earliest = Some(time);
                    self.live_edge_at = None;
                    seen.insert(format!("{AUDIO_LIVE_EDGE}{}/{time}", self.source));
                }
                packet_times
            }
        };
        let previous = self.active_epoch.take();
        if let Some(epoch) = &previous {
            seen.remove(&epoch.tail_key());
        }
        if let Some((first, last)) = times {
            let mut overlap = self.earliest.is_some_and(|earliest| first < earliest);
            let epoch =
                if let Some(mut epoch) = previous.filter(|epoch| epoch.source == self.source) {
                    overlap |= first <= epoch.latest;
                    epoch.latest = epoch.latest.max(last);
                    epoch
                } else {
                    seen.insert(format!("{AUDIO_PACKET_EPOCH}{position}/{}", self.source));
                    AudioPacketEpoch {
                        start: position,
                        latest: last,
                        source: self.source.clone(),
                    }
                };
            if overlap {
                seen.insert(format!("{AUDIO_PACKET_OVERLAP}{}", epoch.start));
            }
            seen.insert(epoch.tail_key());
            self.active_epoch = Some(epoch);
        } else if previous.is_some() {
            seen.insert(format!("{AUDIO_PACKET_EPOCH}{position}"));
        }
    }
}

/// Inspect only epochs that accepted overlapping timestamps during capture.
/// Whole segments remain untouched on disk, so a reopened recording needs
/// only the epoch boundaries to repeat the edit at publication.
pub(super) fn packet_edits(
    path: &Path,
    webm: bool,
    seen: &HashSet<String>,
) -> Result<Option<crate::isom::AudioEdits>, RunErr> {
    use sha2::Digest;

    if !seen.iter().any(|key| key.starts_with(AUDIO_PACKET_OVERLAP)) {
        return Ok(None);
    }
    let mut file = File::open(path).map_err(io_err)?;
    let end = file.metadata().map_err(io_err)?.len();
    let end = lane_resume_pos(seen, "a:").map_or(end, |position| position.min(end));
    let mut epochs: Vec<_> = seen
        .iter()
        .filter_map(|key| {
            let value = key.strip_prefix(AUDIO_PACKET_EPOCH)?;
            let (offset, source) = value.split_once('/').unwrap_or((value, ""));
            let offset: u64 = offset.parse().ok()?;
            (offset < end).then_some((offset, source))
        })
        .collect();
    epochs.sort_unstable();
    epochs.push((end, ""));

    let mut edits = crate::isom::AudioEdits::default();
    let mut buffer = vec![0u8; super::CHUNK];
    for pair in epochs.windows(2) {
        let (start, source) = pair[0];
        if source.is_empty() || !seen.contains(&format!("{AUDIO_PACKET_OVERLAP}{start}")) {
            continue;
        }
        let range = start..pair[1].0;
        let packets = if webm {
            crate::mkv::cluster_audio_packets(&mut file, range)
        } else {
            crate::isom::fragment_audio_packets(&mut file, range)
        };
        let Some(mut packets) = packets else {
            continue;
        };
        // The muxers select samples by file offset. A shared offset cannot
        // identify which of several samples to omit.
        let mut offsets = HashSet::with_capacity(packets.len());
        if !packets
            .iter()
            .all(|packet| offsets.insert(packet.bytes.start))
        {
            continue;
        }
        drop(offsets);
        if let Some(earliest) = live_webm_checkpoint(seen, &format!("{AUDIO_LIVE_EDGE}{source}/"))
            .and_then(|value| value.parse::<i128>().ok())
        {
            packets.retain(|packet| {
                if packet.timestamp < earliest {
                    edits.omit.insert(packet.bytes.start);
                    return false;
                }
                true
            });
        }
        let out_of_order = packets
            .windows(2)
            .any(|pair| pair[0].timestamp > pair[1].timestamp);
        packets
            .sort_unstable_by_key(|packet| (packet.timestamp, packet.metadata, packet.bytes.start));
        for group in packets.chunk_by(|a, b| a.timestamp == b.timestamp && a.metadata == b.metadata)
        {
            if group.len() < 2 {
                continue;
            }
            let mut unique = HashSet::new();
            for packet in group {
                file.seek(SeekFrom::Start(packet.bytes.start))
                    .map_err(io_err)?;
                let mut remaining = packet.bytes.end - packet.bytes.start;
                let mut digest = sha2::Sha256::new();
                while remaining > 0 {
                    let count = remaining.min(buffer.len() as u64) as usize;
                    file.read_exact(&mut buffer[..count]).map_err(io_err)?;
                    digest.update(&buffer[..count]);
                    remaining -= count as u64;
                }
                let digest: [u8; 32] = digest.finalize().into();
                if !unique.insert(digest) {
                    edits.omit.insert(packet.bytes.start);
                }
            }
        }
        if out_of_order {
            edits.order.push(
                packets
                    .into_iter()
                    .filter(|packet| !edits.omit.contains(&packet.bytes.start))
                    .map(|packet| (packet.bytes.start, packet.timestamp))
                    .collect(),
            );
        }
    }
    Ok((!edits.is_empty()).then_some(edits))
}

#[derive(Default, serde::Deserialize, serde::Serialize)]
pub(super) struct RecordingParts {
    pub(super) saved: Vec<RecordedPart>,
    pending: Option<PendingPart>,
    #[serde(default)]
    pub(super) retired: Vec<RetiredPart>,
    #[serde(default)]
    revision: Option<PendingRevision>,
}

#[derive(serde::Deserialize, serde::Serialize)]
pub(super) struct RecordedPart {
    pub(super) name: String,
    pub(super) bytes: u64,
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PendingPart {
    output: RecordedPart,
    staged_name: String,
    sha256: String,
    #[serde(default)]
    audio: Option<AudioCarry>,
    #[serde(default)]
    retired: Option<RetiredPart>,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct RetiredLane {
    pub resource: String,
    pub audio: bool,
    pub namespace: Option<String>,
    pub period_start: Option<i64>,
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct RetiredMedia {
    pub lanes: Vec<RetiredLane>,
    pub cut: Option<crate::mkv::RecordingCut>,
    pub positions: [u64; 2],
}

#[derive(Clone, serde::Deserialize, serde::Serialize)]
pub(super) struct RetiredPart {
    pub index: usize,
    directory: String,
    sha256: String,
    pub media: RetiredMedia,
}

impl RetiredPart {
    pub(super) fn item(&self, parent: &DownloadItem) -> DownloadItem {
        let mut item = parent.clone();
        item.part_dir = Some(parent.work_dir().join(&self.directory));
        item
    }

    fn folder(&self, parent: &DownloadItem) -> PathBuf {
        parent.work_dir().join(&self.directory)
    }

    fn preserve_lanes(
        &self,
        parent: &DownloadItem,
        seen: &HashSet<String>,
        keep_audio: bool,
    ) -> Result<(), RunErr> {
        let item = self.item(parent);
        if !fs::symlink_metadata(item.work_dir()).is_ok_and(|info| info.file_type().is_dir()) {
            return Err(RunErr::Msg("Missing DASH recording work directory".into()));
        }
        let parent_part = parent.part_path();
        let part = item.part_path();
        for (source, target, bytes, copy) in [
            (
                parent_part.clone(),
                part.clone(),
                self.media.positions[0],
                false,
            ),
            (
                parent_part.with_extension("wdmha"),
                part.with_extension("wdmha"),
                self.media.positions[1],
                keep_audio,
            ),
        ] {
            if bytes == 0
                || target
                    .metadata()
                    .is_ok_and(|meta| meta.is_file() && meta.len() == bytes)
            {
                continue;
            }
            if copy {
                let mut source = File::open(source).map_err(io_err)?.take(bytes);
                let mut staged =
                    tempfile::NamedTempFile::new_in(item.work_dir()).map_err(io_err)?;
                if std::io::copy(&mut source, staged.as_file_mut()).map_err(io_err)? != bytes {
                    return Err(RunErr::Msg("Incomplete DASH recording lane".into()));
                }
                staged.as_file().sync_all().map_err(io_err)?;
                staged
                    .persist(target)
                    .map_err(|error| io_err(error.error))?;
            } else {
                fs::rename(source, target).map_err(io_err)?;
            }
        }
        let checkpoint = seen
            .iter()
            .filter(|key| !key.starts_with(PARTS))
            .cloned()
            .collect();
        save_sidecar_hls_checked(&item, &checkpoint)
    }
}

#[derive(serde::Deserialize, serde::Serialize)]
struct PendingRevision {
    index: usize,
    staged_name: String,
    sha256: String,
    bytes: u64,
    positions: [u64; 2],
}

fn child_name(name: &str) -> bool {
    !name.contains(['\\', ':'])
        && Path::new(name)
            .file_name()
            .is_some_and(|child| child == name)
}

impl RecordingParts {
    pub(super) fn load(seen: &HashSet<String>) -> Result<Self, RunErr> {
        let Some(value) = live_webm_checkpoint(seen, PARTS) else {
            return Ok(Self::default());
        };
        let parts: Self = serde_json::from_str(value).map_err(|e| {
            RunErr::Msg(format!("Could not read the DASH recording checkpoint: {e}"))
        })?;
        if !parts.saved.iter().all(|part| child_name(&part.name))
            || !parts.retired.iter().all(|part| {
                part.index < parts.saved.len()
                    && child_name(&part.directory)
                    && part.directory.starts_with(RETIRED_PREFIX)
            })
            || parts.pending.as_ref().is_some_and(|part| {
                !child_name(&part.output.name)
                    || !child_name(&part.staged_name)
                    || !part.staged_name.starts_with(STAGE_PREFIX)
                    || part.retired.as_ref().is_some_and(|part| {
                        part.index != parts.saved.len()
                            || !child_name(&part.directory)
                            || !part.directory.starts_with(RETIRED_PREFIX)
                    })
            })
            || parts.revision.as_ref().is_some_and(|revision| {
                !child_name(&revision.staged_name)
                    || !revision.staged_name.starts_with(STAGE_PREFIX)
                    || !parts
                        .retired
                        .iter()
                        .any(|part| part.index == revision.index)
            })
        {
            return Err(RunErr::Msg("Invalid DASH recording part name".into()));
        }
        Ok(parts)
    }

    fn checkpoint(&self, item: &DownloadItem, seen: &mut HashSet<String>) -> Result<(), RunErr> {
        let entry = serde_json::to_string(self).map_err(|e| {
            RunErr::Msg(format!(
                "Could not write the DASH recording checkpoint: {e}"
            ))
        })?;
        let mut next = seen.clone();
        next.retain(|key| !key.starts_with(PARTS));
        next.insert(format!("{PARTS}{entry}"));
        save_sidecar_hls_checked(item, &next)?;
        *seen = next;
        Ok(())
    }

    pub(super) fn archive(
        &mut self,
        item: &DownloadItem,
        seen: &mut HashSet<String>,
        audio_carry: Option<AudioCarry>,
        retired: Option<RetiredMedia>,
        render: impl FnOnce(&Path) -> Result<&'static str, RunErr>,
    ) -> Result<(), RunErr> {
        fs::create_dir_all(&item.save_dir).map_err(io_err)?;
        let staged = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempfile_in(&item.save_dir)
            .map_err(io_err)?;
        let ext = render(staged.path())?;
        let bytes = staged.as_file().metadata().map_err(io_err)?.len();
        if bytes == 0 {
            return Err(RunErr::Msg(
                "The DASH recording part contains no media".into(),
            ));
        }
        staged.as_file().sync_all().map_err(io_err)?;
        let sha256 = hash_file(staged.path(), "sha256").map_err(io_err)?;
        let target = numbered_path(item, self.saved.len() + 1, ext);
        let name = target.file_name().unwrap().to_string_lossy();
        let name = util::unique_path(&item.save_dir, &name);
        let folder = retired.as_ref().and_then(|_| {
            tempfile::Builder::new()
                .prefix(RETIRED_PREFIX)
                .tempdir_in(item.work_dir())
                .ok()
        });
        let retained = folder
            .as_ref()
            .zip(retired)
            .map(|(folder, media)| RetiredPart {
                index: self.saved.len(),
                directory: folder
                    .path()
                    .file_name()
                    .unwrap()
                    .to_string_lossy()
                    .into_owned(),
                sha256: sha256.clone(),
                media,
            });
        let stage = staged
            .into_temp_path()
            .keep()
            .map_err(|e| io_err(e.error))?;
        self.pending = Some(PendingPart {
            output: RecordedPart {
                name: name.file_name().unwrap().to_string_lossy().into_owned(),
                bytes,
            },
            staged_name: stage.file_name().unwrap().to_string_lossy().into_owned(),
            sha256,
            audio: audio_carry,
            retired: retained,
        });
        if let Err(err) = self.checkpoint(item, seen) {
            let _ = fs::remove_file(&stage);
            return Err(err);
        }
        if let Some(folder) = folder {
            let _ = folder.keep();
        }
        self.finish_pending(item, seen)
    }

    /// Publish the staged file before discarding the old lane's offsets.
    /// A restart can resume on either side of the atomic publication.
    pub(super) fn finish_pending(
        &mut self,
        item: &DownloadItem,
        seen: &mut HashSet<String>,
    ) -> Result<(), RunErr> {
        let Some(pending) = &mut self.pending else {
            return Ok(());
        };
        let source = item.save_dir.join(&pending.staged_name);
        let mut dest = item.save_dir.join(&pending.output.name);
        let published =
            dest.is_file() && hash_file(&dest, "sha256").ok().as_deref() == Some(&pending.sha256);
        if published {
            if source.exists() {
                fs::remove_file(&source).map_err(io_err)?;
            }
        } else if source
            .metadata()
            .is_ok_and(|file| file.is_file() && file.len() == pending.output.bytes)
        {
            if dest.exists() {
                dest = util::unique_path(&item.save_dir, &pending.output.name);
                pending.output.name = dest.file_name().unwrap().to_string_lossy().into_owned();
                self.checkpoint(item, seen)?;
            }
            let tempfile = tempfile::TempPath::try_from_path(&source).map_err(io_err)?;
            if let Err(error) = tempfile.persist_noclobber(&dest) {
                let _ = error.path.keep();
                return Err(io_err(error.error));
            }
        } else {
            return Err(RunErr::Msg(
                "Could not recover the published DASH recording part".into(),
            ));
        }
        write_motw(&dest, item.final_url.as_deref().unwrap_or(&item.url));
        let pending = self.pending.take().unwrap();
        if let Some(retired) = pending.retired {
            retired.preserve_lanes(item, seen, pending.audio.is_some())?;
            self.retired.push(retired);
        }
        self.saved.push(pending.output);
        // The raw lane files are reused. A persisted zero position keeps
        // a restart from treating the preceding part's bytes as new media.
        self.reset_lanes_with_audio(item, seen, pending.audio)
    }

    pub(super) fn revise(
        &mut self,
        item: &DownloadItem,
        seen: &mut HashSet<String>,
        index: usize,
        positions: [u64; 2],
        render: impl FnOnce(&Path) -> Result<(), RunErr>,
    ) -> Result<Option<usize>, RunErr> {
        let staged = tempfile::Builder::new()
            .prefix(STAGE_PREFIX)
            .tempfile_in(&item.save_dir)
            .map_err(io_err)?;
        render(staged.path())?;
        staged.as_file().sync_all().map_err(io_err)?;
        let bytes = staged.as_file().metadata().map_err(io_err)?.len();
        let sha256 = hash_file(staged.path(), "sha256").map_err(io_err)?;
        let stage = staged
            .into_temp_path()
            .keep()
            .map_err(|error| io_err(error.error))?;
        self.revision = Some(PendingRevision {
            index,
            staged_name: stage.file_name().unwrap().to_string_lossy().into_owned(),
            sha256,
            bytes,
            positions,
        });
        if let Err(err) = self.checkpoint(item, seen) {
            self.revision = None;
            let _ = fs::remove_file(stage);
            return Err(err);
        }
        self.finish_revision(item, seen)
    }

    pub(super) fn finish_revision(
        &mut self,
        item: &DownloadItem,
        seen: &mut HashSet<String>,
    ) -> Result<Option<usize>, RunErr> {
        let Some(revision) = &self.revision else {
            return Ok(None);
        };
        let index = revision.index;
        let state = self
            .retired
            .iter()
            .position(|part| part.index == index)
            .unwrap();
        let path = item.save_dir.join(&self.saved[index].name);
        let staged = item.save_dir.join(&revision.staged_name);
        let current = match hash_file(&path, "sha256") {
            Ok(hash) => Some(hash),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => None,
            Err(err) => return Err(io_err(err)),
        };
        let unchanged = current.as_deref() == Some(&self.retired[state].sha256);
        let published = current.as_deref() == Some(&revision.sha256);
        if !published && unchanged {
            if !staged
                .metadata()
                .is_ok_and(|info| info.is_file() && info.len() == revision.bytes)
            {
                self.revision = None;
                self.checkpoint(item, seen)?;
                let _ = fs::remove_file(staged);
                return Ok(None);
            }
            let stage = tempfile::TempPath::try_from_path(&staged).map_err(io_err)?;
            if let Err(error) = stage.persist(&path) {
                let _ = error.path.keep();
                return Err(io_err(error.error));
            }
        }
        let revision = self.revision.take().unwrap();
        if published || unchanged {
            write_motw(&path, item.final_url.as_deref().unwrap_or(&item.url));
            self.saved[index].bytes = revision.bytes;
            self.retired[state].sha256 = revision.sha256;
            self.retired[state].media.positions = revision.positions;
        } else {
            let retired = self.retired.remove(state);
            let _ = fs::remove_dir_all(retired.folder(item));
        }
        self.checkpoint(item, seen)?;
        let _ = fs::remove_file(staged);
        Ok((published || unchanged).then_some(index))
    }

    pub(super) fn retire_finished_parts(&self, item: &DownloadItem) {
        for part in &self.retired {
            let _ = fs::remove_dir_all(part.folder(item));
        }
        if let Some(revision) = &self.revision {
            let _ = fs::remove_file(item.save_dir.join(&revision.staged_name));
        }
    }

    pub(super) fn discard(&self, item: &DownloadItem) {
        self.retire_finished_parts(item);
        if let Some(pending) = &self.pending {
            if let Some(retired) = &pending.retired {
                let _ = fs::remove_dir_all(retired.folder(item));
            }
            let _ = fs::remove_file(item.save_dir.join(&pending.staged_name));
        }
    }

    pub(super) fn reset_lanes(
        &self,
        item: &DownloadItem,
        seen: &mut HashSet<String>,
    ) -> Result<(), RunErr> {
        self.reset_lanes_with_audio(item, seen, None)
    }

    fn reset_lanes_with_audio(
        &self,
        item: &DownloadItem,
        seen: &mut HashSet<String>,
        audio: Option<AudioCarry>,
    ) -> Result<(), RunErr> {
        let mut fresh = HashSet::from(["#pos=0".into()]);
        if let Some(audio) = audio {
            fresh.insert(format!("{AUDIO_START}{}", audio.boundary_ms));
            fresh.insert(format!("{SEQUENCE_BASE}{}", audio.sequence));
            let epochs = format!("a:{LIVE_WEBM_EPOCH}");
            let written = format!("a:{LIVE_WEBM_WRITTEN}");
            let namespace = audio
                .namespace
                .map(|name| format!("a:#webm-source={name}/"));
            for key in seen.iter().filter(|key| key.starts_with("a:")) {
                if !key.starts_with("a:#")
                    || key.starts_with("a:#pos=")
                    || key == "a:#live-dash-index"
                    || key.starts_with("a:#dash-audio-init=")
                    || key.starts_with("a:#dash-audio-start=")
                    || key.starts_with("a:#dash-audio-time=")
                    || key.starts_with(AUDIO_INIT)
                    || key.starts_with(AUDIO_MEDIA)
                    || key.starts_with(AUDIO_PACKETS)
                    || key.starts_with(AUDIO_LIVE_EDGE)
                    || key.starts_with(AUDIO_PACKET_EPOCH)
                    || key.starts_with(AUDIO_PACKET_TAIL)
                    || key.starts_with(AUDIO_PACKET_OVERLAP)
                    || key.starts_with(&epochs)
                    || key.starts_with(&written)
                    || key.starts_with(AUDIO_RESOURCE)
                {
                    fresh.insert(key.clone());
                }
                if let Some(prefix) = namespace.as_deref() {
                    if let Some(start) = key.strip_prefix(prefix) {
                        fresh.insert(format!("a:#webm-start={start}"));
                    }
                } else if key.starts_with("a:#webm-start=") {
                    fresh.insert(key.clone());
                }
            }
        } else {
            fresh.insert("a:#pos=0".into());
        }
        if self.saved.is_empty() {
            save_sidecar_hls_checked(item, &fresh)?;
        } else {
            self.checkpoint(item, &mut fresh)?;
        }
        *seen = fresh;
        Ok(())
    }
}

pub(super) fn has_parts(seen: &HashSet<String>) -> bool {
    live_webm_checkpoint(seen, PARTS).is_some()
}

pub(super) fn numbered_path(item: &DownloadItem, number: usize, extension: &str) -> PathBuf {
    let stem = Path::new(&item.filename)
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("Recording");
    item.save_dir
        .join(crate::util::download_filename(&format!(
            "{stem} (part {number}).{extension}"
        )))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::{lane_resume_pos, load_sidecar_hls};

    fn mp4(time: u64, sequence: u32, payload: &[u8], padding: bool) -> Vec<u8> {
        use crate::isom::{boxed, full_box};
        let build_moof = |offset: u32| {
            let defaults = [1u32, 1024, 3];
            let mut track = full_box(
                b"tfhd",
                0,
                0x02_0018,
                &defaults.map(u32::to_be_bytes).concat(),
            );
            track.extend(full_box(b"tfdt", 1, 0, &time.to_be_bytes()));
            let run = [(payload.len() / 3) as u32, offset];
            track.extend(full_box(b"trun", 0, 1, &run.map(u32::to_be_bytes).concat()));
            let mut moof = full_box(b"mfhd", 0, 0, &sequence.to_be_bytes());
            moof.extend(boxed(b"traf", track));
            boxed(b"moof", moof)
        };
        let gap = if padding {
            boxed(b"free", vec![0; 10])
        } else {
            Vec::new()
        };
        let mut segment = build_moof((build_moof(0).len() + gap.len() + 8) as u32);
        segment.extend(gap);
        segment.extend(boxed(b"mdat", payload.to_vec()));
        segment
    }

    #[test]
    fn repackaged_audio_uses_packet_timing_and_bytes() -> Result<(), String> {
        use crate::isom::boxed;
        use crate::mkv::tests::LiveWebm;
        use sha2::Digest;
        use std::io::Cursor;

        let mp4_original = mp4(2000, 10, b"abcXYZ", false);
        let mut mp4_repacked = boxed(b"free", vec![1, 2, 3]);
        mp4_repacked.extend(mp4(2000, 20, b"abc", true));
        mp4_repacked.extend(mp4(3024, 21, b"XYZ", true));

        let webm = LiveWebm::lane(false);
        let webm_original = webm.media[webm.cluster_starts[2]..webm.cluster_starts[3]].to_vec();
        let mut webm_repacked = webm_original.clone();
        let timestamp = webm_repacked
            .windows(4)
            .position(|b| b == [0xe7, 0x82, 0x07, 0xd0])
            .unwrap();
        webm_repacked[timestamp + 2..timestamp + 4].copy_from_slice(&1900u16.to_be_bytes());
        let block = webm_repacked.iter().position(|&b| b == 0xa3).unwrap();
        webm_repacked[block + 3..block + 5].copy_from_slice(&100i16.to_be_bytes());
        webm_repacked.extend_from_slice(&[0xec, 0x81, 0]);

        for (webm, original, repacked) in [
            (false, mp4_original, mp4_repacked),
            (true, webm_original, webm_repacked),
        ] {
            let inspect = |media: &AudioMedia, data: &[u8], seen: &HashSet<String>| {
                media
                    .inspect(
                        &mut Cursor::new(data),
                        0..data.len() as u64,
                        123,
                        seen,
                        || Ok(()),
                    )
                    .map_err(|err| crate::engine::run_err_text(&err))
            };
            let mut seen = HashSet::new();
            let mut media = AudioMedia::new("source/0", webm, Some(123), &seen);
            let first = inspect(&media, &original, &seen)?;
            assert!(
                matches!(&first, AudioMediaDecision::Identified { key, edge: Some(2000), .. } if key.starts_with(AUDIO_PACKETS))
            );
            media.commit(&mut seen, first, 123);
            let resumed = AudioMedia::new("source/0", webm, None, &seen);
            assert_ne!(original, repacked);
            assert!(matches!(
                inspect(&resumed, &repacked, &seen)?,
                AudioMediaDecision::Discard
            ));
            let mut different_packet = original.clone();
            *different_packet.last_mut().unwrap() ^= 1;
            assert!(matches!(
                inspect(&resumed, &different_packet, &seen)?,
                AudioMediaDecision::Identified { .. }
            ));

            let old_hash = to_hex(&sha2::Sha256::digest(&original));
            let legacy = HashSet::from([format!("{AUDIO_MEDIA}source/0/2000/{old_hash}")]);
            let media = AudioMedia::new("source/0", webm, None, &legacy);
            assert!(matches!(
                inspect(&media, &original, &legacy)?,
                AudioMediaDecision::Discard
            ));
        }
        Ok(())
    }

    #[test]
    fn partial_packet_overlap_keeps_distinct_audio_and_respects_epoch_boundaries(
    ) -> Result<(), String> {
        use std::io::Cursor;

        let first = mp4(2000, 1, b"abcDEF", false);
        let mut overlap = mp4(1900, 2, b"OLD", true);
        overlap.extend(mp4(3024, 3, b"DEFGHI", true));
        overlap.extend(mp4(3024, 4, b"MNO", true));
        let late = mp4(2512, 5, b"JKL", false);
        let next_epoch = mp4(2000, 6, b"abc", true);

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("audio.wdmha");
        let mut seen = HashSet::new();
        let mut bytes = Vec::new();
        let text = |error| crate::engine::run_err_text(&error);
        for (source, segment) in [
            ("first/0", first),
            ("first/0", overlap),
            ("first/0", late),
            ("next/8000", next_epoch),
        ] {
            let offset = bytes.len() as u64;
            let mut media = AudioMedia::new(source, false, (offset == 0).then_some(0), &seen);
            let decision = media
                .inspect(
                    &mut Cursor::new(&segment),
                    0..segment.len() as u64,
                    offset,
                    &seen,
                    || Ok(()),
                )
                .map_err(text)?;
            assert!(matches!(
                &decision,
                AudioMediaDecision::Identified {
                    packet_times: Some(_),
                    ..
                }
            ));
            media.commit(&mut seen, decision, offset);
            bytes.extend(segment);
        }
        fs::write(&path, &bytes).unwrap();
        let edits = packet_edits(&path, false, &seen)
            .map_err(text)?
            .expect("overlapping packets");
        assert_eq!(edits.omit.len(), 2);

        let mut packets =
            crate::isom::fragment_audio_packets(&mut Cursor::new(&bytes), 0..bytes.len() as u64)
                .unwrap();
        packets.retain(|packet| !edits.omit.contains(&packet.bytes.start));
        edits.reorder(&mut packets, |packet| packet.bytes.start);
        let payloads: Vec<_> = packets
            .iter()
            .map(|packet| &bytes[packet.bytes.start as usize..packet.bytes.end as usize])
            .collect();
        assert_eq!(payloads, [b"abc", b"JKL", b"DEF", b"MNO", b"GHI", b"abc"]);
        Ok(())
    }

    #[test]
    fn renewed_audio_addresses_respect_the_live_edge_and_saved_payloads() -> Result<(), String> {
        use crate::isom::{boxed, full_box};
        use crate::mkv::tests::LiveWebm;
        use std::io::Cursor;

        let mp4 = |time: u64| {
            let mut bytes = boxed(
                b"moof",
                boxed(b"traf", full_box(b"tfdt", 1, 0, &time.to_be_bytes())),
            );
            bytes.extend(boxed(b"mdat", vec![1, 2, 3]));
            bytes
        };
        let webm = LiveWebm::lane(false);
        let cluster = |i| webm.media[webm.cluster_starts[i]..webm.cluster_starts[i + 1]].to_vec();
        for (is_webm, before, first, after) in [
            (false, mp4(1000), mp4(2000), mp4(3000)),
            (true, cluster(1), cluster(2), cluster(3)),
        ] {
            let inspect = |media: &AudioMedia, bytes: &[u8], pos, seen: &HashSet<String>| {
                media
                    .inspect(
                        &mut Cursor::new(bytes),
                        0..bytes.len() as u64,
                        pos,
                        seen,
                        || Ok(()),
                    )
                    .map_err(|err| crate::engine::run_err_text(&err))
            };
            let mut seen = HashSet::new();
            let mut media = AudioMedia::new("source/0", is_webm, Some(123), &seen);
            let first_payload = inspect(&media, &first, 123, &seen)?;
            assert!(matches!(
                first_payload,
                AudioMediaDecision::Identified {
                    edge: Some(2000),
                    ..
                }
            ));
            media.commit(&mut seen, first_payload, 123);

            let resumed = AudioMedia::new("source/0", is_webm, None, &seen);
            assert!(matches!(
                inspect(&resumed, &before, 200, &seen)?,
                AudioMediaDecision::Discard
            ));
            assert!(matches!(
                inspect(&resumed, &first, 200, &seen)?,
                AudioMediaDecision::Discard
            ));
            assert!(matches!(
                inspect(&resumed, &after, 200, &seen)?,
                AudioMediaDecision::Identified { edge: None, .. }
            ));
            let mut different_payload = first.clone();
            *different_payload.last_mut().unwrap() ^= 1;
            assert!(matches!(
                inspect(&resumed, &different_payload, 200, &seen)?,
                AudioMediaDecision::Identified { .. }
            ));
        }
        Ok(())
    }

    #[test]
    fn resumes_on_either_side_of_recording_part_publication() -> Result<(), String> {
        let text = |e: RunErr| crate::engine::run_err_text(&e);
        for (already_published, keep_stage) in [(false, true), (true, false), (true, true)] {
            let folder = tempfile::tempdir().unwrap();
            let item = DownloadItem::new(
                1,
                "http://127.0.0.1/stream.mpd".into(),
                folder.path().into(),
                "Video".into(),
            );
            let stage_name = format!("{STAGE_PREFIX}test");
            let name = "stream (part 1).mp4";
            let bytes = b"recorded media";
            let stage = folder.path().join(&stage_name);
            let dest = folder.path().join(name);
            fs::write(&stage, bytes).unwrap();
            let mut seen = HashSet::from(["#pos=32768".into(), "a:#pos=2048".into()]);
            let history = RecordingParts {
                saved: Vec::new(),
                pending: Some(PendingPart {
                    output: RecordedPart {
                        name: name.into(),
                        bytes: bytes.len() as u64,
                    },
                    staged_name: stage_name,
                    sha256: hash_file(&stage, "sha256").unwrap(),
                    audio: None,
                    retired: None,
                }),
                ..Default::default()
            };
            history.checkpoint(&item, &mut seen).map_err(text)?;
            if already_published && keep_stage {
                fs::copy(&stage, &dest).unwrap();
            } else if already_published {
                fs::rename(&stage, &dest).unwrap();
            }
            let mut seen = load_sidecar_hls(&item).unwrap();
            let mut history = RecordingParts::load(&seen).map_err(text)?;
            history.finish_pending(&item, &mut seen).map_err(text)?;
            assert_eq!(fs::read(&dest).unwrap(), bytes);
            assert!(!stage.exists());
            let seen = load_sidecar_hls(&item).unwrap();
            assert_eq!(lane_resume_pos(&seen, ""), Some(0));
            assert_eq!(lane_resume_pos(&seen, "a:"), Some(0));
            let history = RecordingParts::load(&seen).map_err(text)?;
            assert_eq!(history.saved[0].name, name);
            assert!(history.pending.is_none());
        }
        Ok(())
    }

    #[test]
    fn recovers_revisions_without_replacing_a_user_edited_recording() -> Result<(), String> {
        let text = |error: RunErr| crate::engine::run_err_text(&error);
        for (current, expected, publish) in [
            (b"first".as_slice(), b"extended".as_slice(), true),
            (b"extended".as_slice(), b"extended".as_slice(), true),
            (b"edited".as_slice(), b"edited".as_slice(), false),
        ] {
            let folder = tempfile::tempdir().unwrap();
            let item = DownloadItem::new(
                1,
                "http://127.0.0.1/record.mpd".into(),
                folder.path().into(),
                "Video".into(),
            );
            let name = "record (part 1).mkv";
            let path = folder.path().join(name);
            let stage_name = format!("{STAGE_PREFIX}update");
            let stage = folder.path().join(&stage_name);
            let raw = folder.path().join(format!("{RETIRED_PREFIX}capture"));
            fs::create_dir(&raw).unwrap();
            fs::write(&path, b"first").unwrap();
            fs::write(&stage, b"extended").unwrap();
            let history = RecordingParts {
                saved: vec![RecordedPart {
                    name: name.into(),
                    bytes: 5,
                }],
                retired: vec![RetiredPart {
                    index: 0,
                    directory: raw.file_name().unwrap().to_string_lossy().into_owned(),
                    sha256: hash_file(&path, "sha256").unwrap(),
                    media: RetiredMedia {
                        lanes: Vec::new(),
                        cut: None,
                        positions: [8, 0],
                    },
                }],
                revision: Some(PendingRevision {
                    index: 0,
                    staged_name: stage_name,
                    sha256: hash_file(&stage, "sha256").unwrap(),
                    bytes: 8,
                    positions: [16, 0],
                }),
                ..Default::default()
            };
            history
                .checkpoint(&item, &mut HashSet::new())
                .map_err(text)?;
            fs::write(&path, current).unwrap();
            if current == b"extended" {
                fs::remove_file(&stage).unwrap();
            }
            let mut seen = load_sidecar_hls(&item).unwrap();
            let mut history = RecordingParts::load(&seen).map_err(text)?;
            assert_eq!(
                history.finish_revision(&item, &mut seen).map_err(text)?,
                publish.then_some(0)
            );
            assert_eq!(fs::read(&path).unwrap(), expected);
            assert!(!stage.exists());
            let history = RecordingParts::load(&load_sidecar_hls(&item).unwrap()).map_err(text)?;
            assert!(history.revision.is_none());
            if publish {
                assert_eq!(history.retired[0].media.positions, [16, 0]);
                assert_eq!(history.saved[0].bytes, 8);
                history.discard(&item);
            } else {
                assert!(history.retired.is_empty());
                assert_eq!(history.saved[0].bytes, 5);
            }
            assert!(!raw.exists());
            assert_eq!(fs::read(&path).unwrap(), expected);
        }
        Ok(())
    }

    #[test]
    fn recovering_a_part_keeps_the_continuing_audio_bytes_and_range_namespace() -> Result<(), String>
    {
        let text = |e: RunErr| crate::engine::run_err_text(&e);
        let folder = tempfile::tempdir().unwrap();
        let item = DownloadItem::new(
            1,
            "http://127.0.0.1/stream.mpd".into(),
            folder.path().into(),
            "Video".into(),
        );
        let mut seen = HashSet::from([
            "#pos=32768".into(),
            "https://media.test/video.mp4".into(),
            "a:#pos=2048".into(),
            "a:https://media.test/audio?number=7#br=0-128".into(),
            "a:#dash-audio-time=source/0/48000/12000/6000".into(),
            "a:#live-dash-index".into(),
            "a:#webm-start=0".into(),
            "a:#webm-source=ongoing/0".into(),
            "a:#webm-source=ongoing/510".into(),
        ]);
        let name = "stream (part 1).mkv";
        let target = folder.path().join(name);
        let payload = b"part already published";
        fs::write(&target, payload).unwrap();
        RecordingParts {
            saved: Vec::new(),
            pending: Some(PendingPart {
                output: RecordedPart {
                    name: name.into(),
                    bytes: payload.len() as u64,
                },
                staged_name: format!("{STAGE_PREFIX}published"),
                sha256: hash_file(&target, "sha256").unwrap(),
                audio: Some(AudioCarry {
                    boundary_ms: 9000,
                    namespace: Some("ongoing".into()),
                    sequence: 3,
                }),
                retired: None,
            }),
            ..Default::default()
        }
        .checkpoint(&item, &mut seen)
        .map_err(text)?;
        let mut seen = load_sidecar_hls(&item).unwrap();
        RecordingParts::load(&seen)
            .map_err(text)?
            .finish_pending(&item, &mut seen)
            .map_err(text)?;
        let seen = load_sidecar_hls(&item).unwrap();
        assert_eq!(lane_resume_pos(&seen, ""), Some(0));
        assert_eq!(lane_resume_pos(&seen, "a:"), Some(2048));
        assert_eq!(live_webm_checkpoint(&seen, AUDIO_START), Some("9000"));
        assert_eq!(live_webm_checkpoint(&seen, SEQUENCE_BASE), Some("3"));
        assert!(!seen.contains("https://media.test/video.mp4"));
        assert!(seen.contains("a:https://media.test/audio?number=7#br=0-128"));
        assert!(seen.contains("a:#dash-audio-time=source/0/48000/12000/6000"));
        assert!(seen.contains("a:#webm-start=0"));
        assert!(seen.contains("a:#webm-start=510"));
        assert!(!seen.contains("a:#webm-source=ongoing/510"));
        Ok(())
    }
}
