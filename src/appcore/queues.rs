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

//! Queue assignment/order/start/stop, the pump, drain ("when queue is
//! done") actions and schedules.

use std::path::PathBuf;

use crate::engine::{EngOpts, AUTH_STATUS, CHANGED_STATUS, RESTART_STATUS};
use crate::model::{DLState, DownloadItem, Queue, SyncFile};
use crate::util;

use super::{AppCore, Effect};

fn requires_sync_queue(item: &DownloadItem) -> bool {
    item.state == DLState::Complete || item.sync_file.is_some()
}

fn prepare_synchronization(item: &mut DownloadItem) {
    item.sync_file = Some(SyncFile {
        bytes: item.total.unwrap_or(item.downloaded),
        etag: item.etag.clone(),
        last_modified: item.last_modified.clone(),
        validator_url: Some(item.final_url.as_deref().unwrap_or(&item.url).to_owned()),
    });
    item.state = DLState::Queued;
    item.status = "Waiting to synchronize".into();
    item.tries = 0;
}

impl AppCore {
    /// Merge only the fields edited while Scheduler was open: the queue can
    /// start, consume its one-time schedule or receive new members meanwhile.
    pub fn apply_queue_schedule(
        &mut self,
        loaded: &crate::model::Queue,
        edited: &crate::model::Queue,
    ) {
        let Some(q) = self.queues.iter_mut().find(|q| q.id == loaded.id) else {
            return;
        };
        let previous_limit = q.concurrent;
        let mut changed = false;
        macro_rules! apply {
            ($($field:ident),*) => { $(if loaded.$field != edited.$field {
                q.$field = edited.$field.clone();
                changed = true;
            })* };
        }
        apply!(
            concurrent,
            periodic,
            start_on_launch,
            wake_for_start,
            at,
            every_hours,
            every_mins,
            days,
            stop_at,
            retries,
            open_file,
            hang_up,
            exit_when_done,
            shutdown_when_done,
            force_shutdown,
            power_action
        );
        if changed {
            if q.running && q.concurrent > previous_limit {
                self.fill_queue_slots();
                self.emit(Effect::ListChanged);
            }
            self.save_state();
            self.refresh_queue_wake_alarm(util::now_ts());
            self.emit(Effect::StatusChanged);
        }
    }

    pub fn assign_queue_from_ui(&mut self, ids: &[u64], qid: u64) {
        let assigned = self.assign_queue(ids, qid);
        if self.queues.iter().any(|q| q.id == qid && !q.periodic) {
            let refused: Vec<_> = ids
                .iter()
                .filter(|id| !assigned.contains(id))
                .filter_map(|id| self.item(*id).filter(|item| requires_sync_queue(item)))
                .map(|it| format!("{} (#{})", it.disp_name(), it.id))
                .collect();
            if !refused.is_empty() {
                self.emit(Effect::Tip(format!(
                    "Completed downloads can only be moved to a synchronization queue.\n{}",
                    refused.join("\n")
                )));
            }
        }
    }

    pub fn assign_queue(&mut self, ids: &[u64], qid: u64) -> Vec<u64> {
        let Some(destination) = self.queues.iter().find(|q| q.id == qid) else {
            return Vec::new();
        };
        let ids: Vec<_> = ids
            .iter()
            .copied()
            .filter(|&id| {
                self.item(id)
                    .is_some_and(|item| destination.periodic || !requires_sync_queue(item))
            })
            .collect();
        if ids.is_empty() {
            return ids;
        }
        // Clear the previous memberships first so a file is never pumped
        // by one queue while its transfer is counted against another.
        let mut refill = self.prune_queue_memberships(&ids, Some(qid));
        if let Some(q) = self.queues.iter_mut().find(|q| q.id == qid) {
            refill |= q.running;
            for id in &ids {
                let added = !q.items.contains(id);
                if added {
                    q.items.push(*id);
                }
                if let Some(it) = self.items.iter_mut().find(|i| i.id == *id) {
                    let joining = added || it.queue != Some(qid);
                    it.queue = Some(qid);
                    if joining && q.running && q.periodic && it.state == DLState::Complete {
                        self.retry_after.remove(id);
                        prepare_synchronization(it);
                    } else if it.state == DLState::Stopped
                        && !matches!(
                            it.status.as_str(),
                            AUTH_STATUS | RESTART_STATUS | CHANGED_STATUS
                        )
                    {
                        it.state = DLState::Queued;
                        it.status = "Queued".into();
                    }
                }
            }
        }
        if refill {
            if self.suspend_saves == 0 {
                self.fill_queue_slots();
            } else {
                self.queue_refill_pending = true;
            }
        }
        self.save_state();
        self.emit(Effect::ListChanged);
        ids
    }

    pub fn move_in_queue(&mut self, ids: &[u64], top: bool) {
        for q in self.queues.iter_mut() {
            q.items.sort_by_key(|id| ids.contains(id) != top);
        }
        self.save_state();
        self.emit(Effect::ListChanged);
    }

    /// Returns whether a running queue lost members; refill slots after
    /// updating the affected download rows as well.
    pub(super) fn prune_queue_memberships(&mut self, ids: &[u64], keep_queue: Option<u64>) -> bool {
        let mut changed = false;
        for q in self.queues.iter_mut().filter(|q| Some(q.id) != keep_queue) {
            let old_len = q.items.len();
            q.items.retain(|id| !ids.contains(id));
            changed |= q.running && q.items.len() != old_len;
        }
        changed
    }

    /// List > "Delete from queue": take the downloads out of every queue.
    /// A queue-less "Queued" item would never pump, so it shows Stopped.
    pub fn remove_from_queue(&mut self, ids: &[u64]) {
        let refill = self.prune_queue_memberships(ids, None);
        for it in self.items.iter_mut().filter(|i| ids.contains(&i.id)) {
            it.queue = None;
            if it.state == DLState::Queued {
                it.state = DLState::Stopped;
                it.status = "Stopped".into();
            }
        }
        if refill {
            self.fill_queue_slots();
        }
        self.save_state();
        self.emit(Effect::ListChanged);
        self.emit(Effect::TreeChanged);
    }

    /// "Create new queue": a stopped queue with the main queue's defaults
    /// under the next free id. Blank names are refused.
    pub fn create_queue(&mut self, name: &str) -> Option<u64> {
        let name = name.trim();
        if name.is_empty() {
            return None;
        }
        let id = self.queues.iter().map(|q| q.id).max().unwrap_or(0) + 1;
        let mut q = crate::model::Queue::main();
        q.id = id;
        q.name = name.to_string();
        self.queues.push(q);
        self.save_state();
        self.emit(Effect::TreeChanged);
        Some(id)
    }

    pub fn synchronization_queue(&self) -> Option<u64> {
        self.queues
            .iter()
            .find(|q| q.name.eq_ignore_ascii_case("Synchronization queue"))
            .map(|q| q.id)
    }

    pub fn ensure_synchronization_queue(&mut self) -> u64 {
        if let Some(id) = self.synchronization_queue() {
            return id;
        }
        let id = self
            .create_queue("Synchronization queue")
            .expect("nonempty queue name");
        if let Some(queue) = self.queues.iter_mut().find(|queue| queue.id == id) {
            queue.concurrent = 1;
            queue.periodic = true;
        }
        self.save_state();
        id
    }

    /// Shift each selected run by one place, preserving download order.
    pub fn shift_queue_items(&mut self, qid: u64, ids: &[u64], down: bool) {
        let Some(q) = self.queues.iter_mut().find(|q| q.id == qid) else {
            return;
        };
        let selected: std::collections::HashSet<_> = ids.iter().copied().collect();
        let mut changed = false;
        for step in 1..q.items.len() {
            let i = if down { q.items.len() - step } else { step };
            if selected.contains(&q.items[i - 1]) == down && selected.contains(&q.items[i]) != down
            {
                q.items.swap(i - 1, i);
                changed = true;
            }
        }
        if changed {
            self.save_state();
            self.emit(Effect::ListChanged);
        }
    }

    pub fn drop_queue_items(&mut self, qid: u64, ids: &[u64], dragged: u64, target: u64) {
        let Some(q) = self.queues.iter_mut().find(|q| q.id == qid) else {
            return;
        };
        let position = |id| q.items.iter().position(|x| *x == id);
        let (Some(from), Some(to)) = (position(dragged), position(target)) else {
            return;
        };
        let selected: std::collections::HashSet<_> = ids.iter().copied().collect();
        if !selected.contains(&dragged) || selected.contains(&target) {
            return;
        }
        let insert = q.items[..to]
            .iter()
            .filter(|x| !selected.contains(x))
            .count()
            + usize::from(from < to);
        let moved: Vec<_> = q
            .items
            .iter()
            .copied()
            .filter(|x| selected.contains(x))
            .collect();
        q.items.retain(|x| !selected.contains(x));
        q.items.splice(insert..insert, moved);
        self.save_state();
        self.emit(Effect::ListChanged);
    }

    pub fn reorder_queue_item(&mut self, qid: u64, from: usize, to: usize) -> bool {
        let Some(queue) = self.queues.iter().find(|q| q.id == qid) else {
            return false;
        };
        let (Some(&dragged), Some(&target)) = (queue.items.get(from), queue.items.get(to)) else {
            return false;
        };
        self.drop_queue_items(qid, &[dragged], dragged, target);
        true
    }

    /// Queue node > "Delete". The main queue (id 1) stays;
    /// members of a deleted queue become queue-less.
    pub fn delete_queue(&mut self, qid: u64) -> bool {
        if qid <= 1 || !self.queues.iter().any(|q| q.id == qid) {
            return false;
        }
        self.queue_stop(qid);
        self.queues.retain(|q| q.id != qid);
        for it in self.items.iter_mut().filter(|i| i.queue == Some(qid)) {
            it.queue = None;
            if it.state == DLState::Queued {
                it.state = DLState::Stopped;
                it.status = "Stopped".into();
            }
        }
        if self.settings.download_later_queue == qid {
            self.settings.download_later_queue = 1;
        }
        self.save_state();
        self.emit(Effect::TreeChanged);
        self.emit(Effect::ListChanged);
        true
    }

    // ------------------------------------------------------------ queues

    pub fn queue_start(&mut self, qid: u64) {
        // "Start queue" processes every unfinished file in it: members left
        // behind by a stop, exit or error are re-armed with a fresh retry
        // budget (while running, a member the user stops stays stopped).
        // One parked for a login waits for its D279 answer.
        let (members, periodic) = match self.queues.iter_mut().find(|q| q.id == qid) {
            Some(q) => {
                if q.running {
                    return;
                }
                q.running = true;
                (q.items.clone(), q.periodic)
            }
            None => return,
        };
        for it in self.items.iter_mut().filter(|i| members.contains(&i.id)) {
            self.retry_after.remove(&it.id);
            if periodic && it.state == DLState::Complete {
                prepare_synchronization(it);
            } else if matches!(
                it.state,
                DLState::Stopped | DLState::Paused | DLState::Error
            ) && it.status != AUTH_STATUS
            {
                it.state = DLState::Queued;
                it.status = "Queued".into();
                it.tries = 0;
            }
        }
        self.drained.remove(&qid);
        self.pump_queues();
        self.request_save();
        self.emit(Effect::TreeChanged);
        self.emit(Effect::StatusChanged);
    }

    pub fn queue_stop(&mut self, qid: u64) {
        self.queue_dials.remove(&qid);
        let members: Vec<u64> = {
            let qs = self.queues.iter_mut().find(|q| q.id == qid);
            if let Some(q) = qs {
                q.running = false;
                q.items.clone()
            } else {
                vec![]
            }
        };
        for id in members {
            self.engine.stop(id);
            if let Some(it) = self.items.iter_mut().find(|i| i.id == id) {
                if matches!(
                    it.state,
                    DLState::Downloading | DLState::Resolving | DLState::Queued
                ) {
                    it.state = DLState::Stopped;
                    if !it.remember_speed_limit {
                        it.speed_limit_kbs = None;
                    }
                    it.status = "Stopped".into();
                    it.speed = 0;
                    self.user_stopped.insert(id);
                }
            }
        }
        self.emit(Effect::TreeChanged);
        self.emit(Effect::ListChanged);
        self.emit(Effect::StatusChanged);
    }

    /// A fresh item, or a failure whose backoff and retry limit allow
    /// another attempt.
    pub(super) fn queue_item_ready(&self, queue: &Queue, item: &DownloadItem) -> bool {
        item.status != AUTH_STATUS
            && (item.state == DLState::Queued
                || (item.state == DLState::Error
                    && queue.retries.is_none_or(|limit| item.tries <= limit)
                    && !self.retry_after.contains_key(&item.id)))
    }

    /// Start queued items up to each running queue's `concurrent` limit.
    pub(super) fn fill_queue_slots(&mut self) {
        if self.shutting {
            return;
        }
        let supports_dialup = self.platform.supports_dialup();
        let mut dials = Vec::new();
        for q in self.queues.iter().filter(|q| q.running) {
            if self.queue_waiting_for_dial(Some(q.id)) {
                continue;
            }
            let active = self
                .items
                .iter()
                .filter(|i| {
                    i.queue == Some(q.id)
                        && matches!(
                            i.state,
                            DLState::Downloading | DLState::Resolving | DLState::Finishing
                        )
                })
                .count();
            let mut room = (q.concurrent as usize).saturating_sub(active);
            if room == 0 {
                continue;
            }
            let needs_dial = supports_dialup
                && !q.dialup_entry.is_empty()
                && !self.queue_dials.contains_key(&q.id);
            // Give every fresh member its first turn before retrying failures.
            let mut candidates = q.items.clone();
            candidates.sort_by_key(|&id| self.item(id).is_some_and(|i| i.state == DLState::Error));
            for id in &candidates {
                if room == 0 {
                    break;
                }
                let Some(index) = self
                    .items
                    .iter()
                    .position(|item| item.id == *id && self.queue_item_ready(q, item))
                else {
                    continue;
                };
                if needs_dial {
                    dials.push((q.id, q.dialup_entry.clone()));
                    break;
                }
                let item = &mut self.items[index];
                item.state = DLState::Resolving;
                item.status = "Connecting".into();
                item.last_try = Some(util::now_ts());
                // Use this item's per-site settings and the queue's retry override.
                let mut opts = EngOpts::for_url(&self.settings, &item.url, &self.engine.proxy);
                if let Some(retries) = q.retries {
                    opts.retries = retries;
                }
                self.user_stopped.remove(&item.id);
                self.engine.start(item.clone(), opts);
                room -= 1;
            }
        }
        for (id, entry) in dials {
            self.start_queue_dial(id, entry);
        }
    }

    pub fn pump_queues(&mut self) {
        self.fill_queue_slots();
        // "When queue is done" panel — fire once when a running queue
        // has no work left; re-arms when a member turns active again.
        let mut fire = vec![];
        {
            let drained = &mut self.drained;
            for q in self.queues.iter_mut() {
                let busy = q.items.iter().any(|id| {
                    self.items
                        .iter()
                        .find(|i| i.id == *id)
                        .map(|i| {
                            (i.state == DLState::Error
                                && q.retries.is_none_or(|limit| i.tries <= limit))
                                || matches!(
                                    i.state,
                                    DLState::Downloading
                                        | DLState::Resolving
                                        | DLState::Finishing
                                        | DLState::Queued
                                )
                        })
                        .unwrap_or(false)
                });
                if busy || !q.running {
                    drained.remove(&q.id);
                    continue;
                }
                if q.items.is_empty() || !drained.insert(q.id) {
                    continue;
                }
                // A drained queue isn't running anymore — this also lets
                // a periodic schedule re-arm it for the next interval.
                q.running = false;
                fire.push(q.clone());
            }
        }
        for q in fire {
            let dial = self.queue_dials.remove(&q.id);
            self.play_sound(&self.settings.sounds.queue_done.clone());
            if !q.open_file.is_empty() {
                self.platform.open_path(&PathBuf::from(&q.open_file));
            }
            if q.hang_up {
                if let Some(dial) = dial {
                    if !self
                        .queue_dials
                        .values()
                        .any(|other| other.entry == dial.entry)
                    {
                        self.platform.disconnect_entry(&dial.entry);
                    }
                } else if q.dialup_entry.is_empty() {
                    self.platform.hang_up();
                }
            }
            // "Force processes to terminate" (1235) is a
            // SUB-OPTION of "Turn off computer" (1228), not an
            // independent switch — force alone must never power the
            // machine off (WDM-002).
            if q.shutdown_when_done {
                // The power action picked in the Schedule tab (D306
                // combo 1443); "force" only applies to shut down/restart.
                // An "exit when done" waits for the power countdown (D150 / D292).
                self.request_power(
                    super::notices::PowerOrigin::Queue,
                    q.power_action,
                    q.force_shutdown,
                    q.exit_when_done,
                );
                continue;
            }
            if q.exit_when_done {
                self.exit();
                break;
            }
        }
        self.emit(Effect::ListChanged);
    }

    // ------------------------------------------------------------ schedules

    /// The next instant whose LOCAL time of day is `tod` (seconds after
    /// local midnight): today's if it is still ahead (or under a minute
    /// past, so the next tick still fires it), else tomorrow's. The
    /// Schedule page's pickers hold only a time — this is what a picked
    /// "Start download at" / "Stop download at" means.
    pub fn next_local_time(&self, tod: u64, now: u64) -> u64 {
        let off = self.platform.local_offset_secs(now);
        let today = (now as i64 + off).div_euclid(86_400);
        let on_day = |day: i64| {
            let local = day * 86_400 + (tod % 86_400) as i64;
            // The offset at the target instant may differ (DST): refine once.
            let guess = (local - off).max(0) as u64;
            (local - self.platform.local_offset_secs(guess)).max(0) as u64
        };
        let t = on_day(today);
        if t + 60 > now {
            t
        } else {
            on_day(today + 1)
        }
    }

    /// `check_schedules` at an explicit instant — `tick` passes
    /// `util::now_ts()`. Local weekday/time-of-day come from
    /// `Platform::local_offset_secs` + pure civil-date math.
    ///
    /// The Schedule page's pickers hold a time of day only, so:
    /// - one-time, no weekday ticked: `at` is the single instant the
    ///   page computed (the next occurrence of the picked time);
    /// - a ticked weekday means "Daily": the picked time on those
    ///   days, at most once per local day, never consumed;
    /// - periodic "Start again every H h M min" repeats on a grid
    ///   anchored at the start time (or from the last run without one);
    /// - "Stop download at" is a daily time of day, once per local day.
    pub fn check_schedules_at(&mut self, now: u64) {
        // Schedules use local wall-clock time:
        // the weekday index and time-of-day come out of the same
        // local-time conversion the date/time pickers use, so a DST
        // transition fires every-day schedules at the right wall hour
        // rather than drifting by the UTC offset.
        let plat = &self.platform;
        let (dow, cur_tod) = util::local_dow_tod_with(plat.local_offset_secs(now), now);
        let local_day = |t: u64| (t as i64 + plat.local_offset_secs(t)).div_euclid(86_400);
        let local_tod = |t: u64| util::local_dow_tod_with(plat.local_offset_secs(t), t).1;
        let today = local_day(now);
        // Inside the minute after a time of day, and not yet done today
        // (a restart within the minute, or the repeated hour of a DST
        // fall-back, must not fire twice).
        let window = |tod: u64, last: Option<u64>| {
            cur_tod >= tod && cur_tod < tod + 60 && last.is_none_or(|l| local_day(l) != today)
        };
        let mut start: Vec<u64> = vec![];
        let mut stop: Vec<u64> = vec![];
        // Persisted state mutated below even when nothing starts —
        // a consumed one-time `at` or a stamped `last_run` must reach
        // disk or a restart fires the schedule again.
        let mut dirty = false;
        for q in self.queues.iter_mut() {
            // No weekday marked = every day.
            let any_day = q.days.iter().any(|d| *d);
            let day_ok = !any_day || q.days.get(dow).copied().unwrap_or(false);
            if !q.running {
                let iv = q.repeat_secs();
                let fire = if q.periodic && iv > 0 {
                    // "Start again every …": on the grid at, at+iv, … when
                    // a start time is set (one catch-up run for slots
                    // missed while closed); else iv after the last run.
                    let due = match q.at {
                        Some(at) => {
                            now >= at && {
                                let slot = at + (now - at) / iv * iv;
                                q.last_run.is_none_or(|l| l < slot)
                            }
                        }
                        None => q.last_run.is_none_or(|t| now >= t + iv),
                    };
                    due && day_ok
                } else if let Some(at) = q.at.filter(|_| q.periodic || any_day) {
                    // Daily at the picked LOCAL time on the marked days —
                    // the stored instant's own local time of day, not
                    // `at % 86400` (a UTC wall time).
                    day_ok && window(local_tod(at), q.last_run)
                } else if let Some(at) = q.at {
                    // One-time: consumed once due. One only just missed
                    // (the tick landed a moment late) still runs; one
                    // that expired while WDM was closed does NOT fire a
                    // surprise queue on launch.
                    if at <= now {
                        q.at = None;
                        dirty = true;
                    }
                    at <= now && now - at <= 60
                } else {
                    false
                };
                if fire {
                    q.last_run = Some(now);
                    dirty = true;
                    start.push(q.id);
                }
            } else if let Some(sa) = q.stop_at {
                if window(local_tod(sa), q.last_stop) {
                    q.last_stop = Some(now);
                    dirty = true;
                    stop.push(q.id);
                }
            }
        }
        for id in &start {
            self.queue_start(*id);
        }
        for id in &stop {
            self.queue_stop(*id);
        }
        if dirty || !stop.is_empty() {
            self.save_state();
        }
    }

    pub(super) fn refresh_queue_wake_alarm(&mut self, now: u64) {
        if self.shutting || !self.platform.supports_wake_alarm() {
            return;
        }
        let next = self
            .queues
            .iter()
            .filter(|q| {
                q.wake_for_start
                    && !q.running
                    && q.items.iter().any(|&id| {
                        self.item(id).is_some_and(|item| {
                            item.status != crate::engine::AUTH_STATUS
                                && (q.periodic || item.state != DLState::Complete)
                        })
                    })
            })
            .filter_map(|q| next_wake_start(q, now, |at| self.platform.local_offset_secs(at)))
            .min();
        if self.wake_deadline == next {
            return;
        }
        self.wake_deadline = next;
        self.wake_alarm = None;
        if let Some(at) = next {
            match self.platform.arm_wake_alarm(at) {
                Ok(alarm) => self.wake_alarm = Some(alarm),
                Err(error) => self.emit(Effect::Tip(format!(
                    "Could not set the scheduled wake timer. {error}"
                ))),
            }
        }
    }
}

pub(super) fn next_wake_start(q: &Queue, now: u64, offset: impl Fn(u64) -> i64) -> Option<u64> {
    let earliest = now.checked_add(1)?;
    let weekdays = q.days.iter().any(|&selected| selected);
    let allowed = |day| !weekdays || q.days.get(day).copied().unwrap_or(false);
    let whole_day = |at| (at as i64 + offset(at)).div_euclid(86_400);
    let repeat = q.repeat_secs();
    if q.periodic && repeat > 0 {
        let due = match (q.at, q.last_run) {
            (Some(at), Some(last)) if last >= at => {
                let next_index = ((last - at) / repeat).checked_add(1)?;
                at.checked_add(next_index.checked_mul(repeat)?)?
            }
            (Some(at), _) => at,
            (None, Some(last)) => last.checked_add(repeat)?,
            _ => earliest,
        }
        .max(earliest);
        if allowed(util::local_dow_tod_with(offset(due), due).0) {
            return Some(due);
        }
        return next_local_slot(due, 0, None, allowed, &offset);
    }
    let at = q.at?;
    if !q.periodic && !weekdays {
        return (at >= earliest).then_some(at);
    }
    let tod = util::local_dow_tod_with(offset(at), at).1;
    next_local_slot(earliest, tod, q.last_run.map(whole_day), allowed, &offset)
}

fn next_local_slot(
    earliest: u64,
    tod: u64,
    last_day: Option<i64>,
    allowed: impl Fn(usize) -> bool,
    offset: &impl Fn(u64) -> i64,
) -> Option<u64> {
    let initial_offset = offset(earliest);
    let first_day = (i64::try_from(earliest).ok()?.checked_add(initial_offset)?).div_euclid(86_400);
    for day in first_day..=first_day + 7 {
        if Some(day) == last_day || !allowed((day + 4).rem_euclid(7) as usize) {
            continue;
        }
        let wall = day.checked_mul(86_400)?.checked_add(tod as i64)?;
        let guess = u64::try_from(wall.checked_sub(initial_offset)?).unwrap_or(0);
        // A clock that moves back can yield two instants for a local time.
        // Check offsets on both sides so we pick the first usable one.
        let candidates = [
            guess.saturating_sub(86_400),
            guess,
            guess.saturating_add(86_400),
        ];
        if let Some(at) = candidates
            .into_iter()
            .filter_map(|sample| {
                let local_offset = offset(sample);
                let at = u64::try_from(wall.checked_sub(local_offset)?).ok()?;
                (at >= earliest && offset(at) == local_offset).then_some(at)
            })
            .min()
        {
            return Some(at);
        }
    }
    None
}
