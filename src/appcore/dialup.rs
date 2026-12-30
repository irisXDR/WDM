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

use std::time::{Duration, Instant};

use crate::model::DLState;

use super::{AppCore, DialAttempt, Effect};

const RETRY_DELAY: Duration = Duration::from_secs(15);
const POLL_DELAY: Duration = Duration::from_millis(250);
const DIAL_TIMEOUT: Duration = Duration::from_secs(90);

pub(super) struct QueueDial {
    pub(super) entry: String,
    attempts: u32,
    state: State,
}

enum State {
    Waiting(Instant),
    Dialing {
        attempt: Box<dyn DialAttempt>,
        timeout: Instant,
    },
    Connected,
}

impl QueueDial {
    pub(super) fn connected(&self) -> bool {
        matches!(self.state, State::Connected)
    }
}

impl AppCore {
    pub(super) fn queue_waiting_for_dial(&self, queue: Option<u64>) -> bool {
        queue
            .and_then(|id| self.queue_dials.get(&id))
            .is_some_and(|dial| !dial.connected())
    }

    pub fn set_queue_dialup_entry(&mut self, qid: u64, entry: &str) {
        if let Some(queue) = self.queues.iter_mut().find(|q| q.id == qid) {
            if queue.dialup_entry != entry {
                queue.dialup_entry = entry.to_owned();
                self.save_state();
                self.emit(Effect::StatusChanged);
            }
        }
    }

    pub(super) fn start_queue_dial(&mut self, qid: u64, entry: String) {
        self.queue_dials.insert(
            qid,
            QueueDial {
                entry,
                attempts: 0,
                state: State::Waiting(Instant::now()),
            },
        );
        self.set_dial_status(qid, "Waiting to connect");
    }

    pub(super) fn next_dial_delay(&self, now: Instant) -> Duration {
        self.queue_dials
            .values()
            .filter_map(|dial| match dial.state {
                State::Waiting(when) => Some(when.saturating_duration_since(now)),
                State::Dialing { .. } => Some(POLL_DELAY),
                State::Connected => None,
            })
            .min()
            .unwrap_or(Duration::MAX)
    }

    pub(super) fn tick_queue_dials(&mut self, now: Instant) {
        let pending: Vec<_> = self
            .queue_dials
            .iter()
            .filter_map(|(&id, dial)| match dial.state {
                State::Waiting(when) if now >= when => Some(id),
                State::Dialing { .. } => Some(id),
                _ => None,
            })
            .collect();
        let mut pump = false;
        for id in pending {
            let Some(mut dial) = self.queue_dials.remove(&id) else {
                continue;
            };
            let Some(queue) = self.queues.iter().find(|q| q.id == id) else {
                continue;
            };
            if !queue.items.iter().any(|&id| {
                self.item(id)
                    .is_some_and(|item| self.queue_item_ready(queue, item))
            }) {
                pump = true;
                continue;
            }
            let max_retries = queue.retries.unwrap_or(self.settings.retries).min(99);
            let queue_name = queue.name.clone();
            let result = match &mut dial.state {
                State::Waiting(_) => {
                    if self
                        .queue_dials
                        .values()
                        .any(|other| other.entry == dial.entry && other.connected())
                    {
                        dial.state = State::Connected;
                        self.set_dial_status(id, "Queued");
                        self.queue_dials.insert(id, dial);
                        pump = true;
                        continue;
                    }
                    // Wait for a concurrent queue already dialing the same profile.
                    if self.queue_dials.values().any(|other| {
                        other.entry == dial.entry && matches!(other.state, State::Dialing { .. })
                    }) {
                        dial.state = State::Waiting(now + POLL_DELAY);
                        self.queue_dials.insert(id, dial);
                        continue;
                    }
                    dial.attempts += 1;
                    match self.platform.dial(&dial.entry) {
                        Ok(attempt) => {
                            dial.state = State::Dialing {
                                attempt,
                                timeout: now + DIAL_TIMEOUT,
                            };
                            self.set_dial_status(id, "Connecting via Dial-up / VPN");
                            None
                        }
                        Err(err) => Some(Err(err)),
                    }
                }
                State::Dialing { attempt, timeout } => attempt
                    .poll()
                    .or_else(|| (now >= *timeout).then(|| Err("The connection timed out.".into()))),
                State::Connected => None,
            };
            match result {
                Some(Ok(())) => {
                    dial.state = State::Connected;
                    self.set_dial_status(id, "Queued");
                    pump = true;
                }
                Some(Err(error)) if dial.attempts > max_retries => {
                    self.queue_stop(id);
                    self.request_save();
                    self.emit(Effect::Tip(format!(
                        "Queue \"{queue_name}\" could not connect through \"{}\". {error}",
                        dial.entry
                    )));
                    continue;
                }
                Some(Err(_)) => {
                    dial.state = State::Waiting(now + RETRY_DELAY);
                    self.set_dial_status(id, "Waiting to redial");
                }
                None => {}
            }
            self.queue_dials.insert(id, dial);
        }
        if pump {
            self.pump_queues();
        }
    }

    fn set_dial_status(&mut self, qid: u64, status: &str) {
        for item in self
            .items
            .iter_mut()
            .filter(|it| it.queue == Some(qid) && it.state == DLState::Queued)
        {
            item.status = status.into();
        }
        self.emit(Effect::ListChanged);
    }
}
