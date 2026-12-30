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

//! View model: Sel filtering, sort, row texts, find, and the tree, status
//! and tray strings. Selection state and tree expansion stay UI-owned, so
//! every method takes `sel` explicitly.

use crate::model::{DLState, DownloadItem, QueueId};
use crate::util;

use super::AppCore;

/// Find-dialog (D506) scope and match options: which fields to search and
/// how to compare.
#[derive(Clone, Copy, Debug)]
pub struct FindOpts {
    pub name: bool,
    pub desc: bool,
    pub site: bool,
    pub case: bool,
    pub whole: bool,
}

impl Default for FindOpts {
    fn default() -> Self {
        FindOpts {
            name: true,
            desc: true,
            site: true,
            case: false,
            whole: false,
        }
    }
}

/// Tree-side selection: which slice of the items list is showing.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Sel {
    All,
    Unfinished,
    Finished,
    AllCat(usize),
    UnfCat(usize),
    FinCat(usize),
    Queue(QueueId),
    Grabber,
    GrabProject(u64),
}

/// File icon kind by extension. `index()` returns the image-list
/// index the shell feeds to `set_item_image`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum FileKind {
    Other,
    Doc,
    Compressed,
    Program,
    Audio,
    Video,
    Image,
}

impl FileKind {
    pub fn of(it: &DownloadItem) -> FileKind {
        Self::for_filename(it.disp_name())
    }

    pub fn for_filename(name: &str) -> FileKind {
        let ext = util::ext_of(name);
        match ext.as_str() {
            "zip" | "rar" | "7z" | "arj" | "gz" | "z" | "cab" | "iso" | "tar" | "tgz" | "bz2"
            | "uue" | "lzh" | "ace" => FileKind::Compressed,
            "doc" | "docx" | "pdf" | "xls" | "xlsx" | "ppt" | "pptx" | "txt" | "rtf" | "odt"
            | "csv" | "epub" | "mobi" => FileKind::Doc,
            "mp3" | "wav" | "wma" | "ogg" | "flac" | "aac" | "m4a" | "mid" | "midi" => {
                FileKind::Audio
            }
            "exe" | "msi" | "com" | "bat" | "cmd" | "apk" | "dmg" | "pkg" | "deb" | "rpm" => {
                FileKind::Program
            }
            "mp4" | "avi" | "mkv" | "mov" | "wmv" | "flv" | "mpg" | "mpeg" | "webm" | "m4v"
            | "3gp" | "ts" | "vob" => FileKind::Video,
            "jpg" | "jpeg" | "png" | "gif" | "bmp" | "tiff" | "tif" | "webp" | "svg" | "ico" => {
                FileKind::Image
            }
            _ => FileKind::Other,
        }
    }

    /// The FILE_ICONS order.
    pub fn index(self) -> usize {
        match self {
            FileKind::Other => 0,
            FileKind::Doc => 1,
            FileKind::Compressed => 2,
            FileKind::Program => 3,
            FileKind::Audio => 4,
            FileKind::Video => 5,
            FileKind::Image => 6,
        }
    }
}

/// One tree row: label, icon index, the Sel it selects, its item count and
/// children. Expansion state is UI-owned.
#[derive(Clone, Debug)]
pub struct TreeNode {
    pub label: String,
    pub icon: usize,
    pub sel: Option<Sel>,
    pub count: usize,
    pub children: Vec<TreeNode>,
}

/// Seconds until a downloading item finishes; u64::MAX when unknown.
pub fn eta(it: &DownloadItem) -> u64 {
    match (it.total, it.speed, it.state) {
        (Some(t), s, DLState::Downloading) if s > 0 => (t.saturating_sub(it.downloaded)) / s,
        _ => u64::MAX,
    }
}

impl AppCore {
    /// Row visibility for the given tree selection.
    pub fn item_visible(&self, sel: Sel, it: &DownloadItem) -> bool {
        let cat_match = |i: usize| {
            self.settings
                .categories
                .get(i)
                .map(|c| c.name == it.category)
                .unwrap_or(true)
        };
        let done = it.state == DLState::Complete;
        match sel {
            Sel::All => true,
            Sel::Unfinished => !done,
            Sel::Finished => done,
            Sel::AllCat(i) => cat_match(i),
            Sel::UnfCat(i) => cat_match(i) && !done,
            Sel::FinCat(i) => cat_match(i) && done,
            Sel::Queue(q) => it.queue == Some(q),
            Sel::Grabber | Sel::GrabProject(_) => false,
        }
    }

    /// The filtered view under `sel`, ordered per `settings.sort_col` and
    /// `sort_asc` exactly like the ListView.
    pub fn visible_items(&self, sel: Sel) -> Vec<&DownloadItem> {
        let (col, asc) = (self.settings.sort_col, self.settings.sort_asc);
        let mut v: Vec<&DownloadItem> = self
            .items
            .iter()
            .filter(|i| self.item_visible(sel, i))
            .collect();
        v.sort_by(|a, b| {
            let o = match col {
                usize::MAX => a.added.cmp(&b.added),
                // Col 1 is the "Q" column: sort by queue membership, not the
                // name fallback.
                1 => a.queue.cmp(&b.queue),
                2 => a.total.unwrap_or(0).cmp(&b.total.unwrap_or(0)),
                3 => a.status.cmp(&b.status),
                4 => eta(a).cmp(&eta(b)),
                5 => a.speed.cmp(&b.speed),
                6 => a.last_try.unwrap_or(0).cmp(&b.last_try.unwrap_or(0)),
                7 => a.desc.cmp(&b.desc),
                8 => a.added.cmp(&b.added),
                9 => a.save_dir.cmp(&b.save_dir),
                10 => a
                    .referer
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.referer.as_deref().unwrap_or("")),
                11 => a
                    .parent_page
                    .as_deref()
                    .unwrap_or("")
                    .cmp(b.parent_page.as_deref().unwrap_or("")),
                _ => a.disp_name().cmp(b.disp_name()),
            };
            if asc {
                o
            } else {
                o.reverse()
            }
        });
        v
    }

    /// Column header click: the same column toggles direction, a new one
    /// starts ascending.
    pub fn sort_by(&mut self, col: usize) {
        if self.settings.sort_col == col {
            self.settings.sort_asc = !self.settings.sort_asc;
        } else {
            self.settings.sort_col = col;
            self.settings.sort_asc = true;
        }
        self.emit(super::Effect::ListChanged);
    }

    /// The 12 ListView cell strings for an item.
    pub fn row_texts(&self, it: &DownloadItem) -> Vec<String> {
        let size = it.total.map(util::fmt_bytes).unwrap_or_else(|| "".into());
        let status = if it.state == DLState::Downloading {
            let pct = it
                .total
                .filter(|t| *t > 0)
                .map(|t| (it.downloaded * 100 / t) as u32)
                .unwrap_or(0);
            format!(
                "{}% Downloading ({} of {})",
                pct,
                util::fmt_bytes(it.downloaded),
                it.total.map(util::fmt_bytes).unwrap_or_else(|| "?".into())
            )
        } else {
            it.status.clone()
        };
        let time_left = match eta(it) {
            u64::MAX => String::new(),
            s => util::fmt_time_left(s),
        };
        let rate = if it.state == DLState::Downloading {
            util::fmt_speed(it.speed)
        } else {
            String::new()
        };
        vec![
            it.disp_name().to_string(),
            if it.queue.is_some() {
                "Q".into()
            } else {
                String::new()
            },
            size,
            status,
            time_left,
            rate,
            it.last_try.map(|t| self.fmt_dt(t)).unwrap_or_default(),
            it.desc.clone(),
            self.fmt_dt(it.added),
            it.save_dir.to_string_lossy().to_string(),
            it.referer.clone().unwrap_or_default(),
            it.parent_page.clone().unwrap_or_default(),
        ]
    }

    /// "Jan 5 2026 14:32" in LOCAL wall time: schedulers and dates work in
    /// local time, and rendering UTC made every shown timestamp disagree
    /// with what the user picked. Civil-from-days math applied to
    /// `ts + platform offset`, so it works on every OS.
    pub fn fmt_dt(&self, ts: u64) -> String {
        let local = ts as i64 + self.platform.local_offset_secs(ts);
        let days = local.div_euclid(86400);
        let tod = local.rem_euclid(86400) as u64;
        // civil-from-days algorithm (Gregorian)
        let z = days + 719468;
        let era = if z >= 0 { z } else { z - 146096 } / 146097;
        let doe = (z - era * 146097) as u64;
        let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let m = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if m <= 2 { y + 1 } else { y };
        const MON: &[&str] = &[
            "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
        ];
        format!(
            "{} {} {} {:02}:{:02}",
            MON[(m as usize - 1).min(11)],
            d,
            y,
            tod / 3600,
            (tod % 3600) / 60
        )
    }

    // ------------------------------------------------------------ find

    /// One field comparison: case-folded unless `case`, trimmed-equals when
    /// `whole`, substring otherwise.
    fn find_hit(hay: &str, needle: &str, o: &FindOpts) -> bool {
        let (h, n) = if o.case {
            (hay.to_string(), needle.to_string())
        } else {
            (hay.to_lowercase(), needle.to_lowercase())
        };
        if o.whole {
            h.trim() == n.trim()
        } else {
            h.contains(&n)
        }
    }

    /// True when any Find-checked field of `it` matches `needle`.
    fn find_matches(it: &DownloadItem, needle: &str, o: &FindOpts) -> bool {
        if o.name && Self::find_hit(it.disp_name(), needle, o) {
            return true;
        }
        if o.desc && !it.desc.is_empty() && Self::find_hit(&it.desc, needle, o) {
            return true;
        }
        if o.site {
            let url = it.final_url.as_deref().unwrap_or(&it.url);
            if Self::find_hit(url, needle, o) {
                return true;
            }
            for f in [it.referer.as_deref(), it.parent_page.as_deref()]
                .into_iter()
                .flatten()
            {
                if Self::find_hit(f, needle, o) {
                    return true;
                }
            }
        }
        false
    }

    /// First match in the visible (`sel`) row list; the dialog selects it.
    pub fn find_first(&self, sel: Sel, needle: &str, opts: &FindOpts) -> Option<u64> {
        if needle.is_empty() {
            return None;
        }
        self.visible_items(sel)
            .iter()
            .find(|it| Self::find_matches(it, needle, opts))
            .map(|it| it.id)
    }

    /// Match strictly after `after` in the visible (`sel`) row order
    /// ("continue from the selected row").
    pub fn find_next(
        &self,
        sel: Sel,
        after: Option<u64>,
        needle: &str,
        opts: &FindOpts,
    ) -> Option<u64> {
        if needle.is_empty() {
            return None;
        }
        let rows = self.visible_items(sel);
        let start = after
            .and_then(|id| rows.iter().position(|i| i.id == id))
            .map(|p| p + 1)
            .unwrap_or(0);
        rows[start..]
            .iter()
            .find(|it| Self::find_matches(it, needle, opts))
            .map(|it| it.id)
    }

    // ------------------------------------------------------------ tree/status/tray

    /// The tree data: the fixed roots, category children under each
    /// section, queues and the grabber stub. `count` is the number of items
    /// that node's Sel covers.
    pub fn tree_model(&self) -> Vec<TreeNode> {
        let count = |sel: Sel| {
            self.items
                .iter()
                .filter(|i| self.item_visible(sel, i))
                .count()
        };
        let cat_children = |mk: fn(usize) -> Sel| -> Vec<TreeNode> {
            self.settings
                .categories
                .iter()
                .enumerate()
                // The "General" fallback's files show under the roots only.
                .filter(|(_, c)| c.name != "General")
                .map(|(i, c)| TreeNode {
                    label: c.name.clone(),
                    icon: c.icon,
                    sel: Some(mk(i)),
                    count: count(mk(i)),
                    children: vec![],
                })
                .collect()
        };
        let queues: Vec<TreeNode> = self
            .queues
            .iter()
            .map(|q| TreeNode {
                label: if q.running {
                    format!("{} (running)", q.name)
                } else {
                    q.name.clone()
                },
                icon: 6,
                sel: Some(Sel::Queue(q.id)),
                count: count(Sel::Queue(q.id)),
                children: vec![],
            })
            .collect();
        vec![
            TreeNode {
                label: "All Downloads".into(),
                icon: 0,
                sel: Some(Sel::All),
                count: count(Sel::All),
                children: cat_children(Sel::AllCat),
            },
            TreeNode {
                label: "Unfinished".into(),
                icon: 7,
                sel: Some(Sel::Unfinished),
                count: count(Sel::Unfinished),
                children: cat_children(Sel::UnfCat),
            },
            TreeNode {
                label: "Finished".into(),
                icon: 0,
                sel: Some(Sel::Finished),
                count: count(Sel::Finished),
                children: cat_children(Sel::FinCat),
            },
            TreeNode {
                label: "Grabber projects".into(),
                icon: 8,
                sel: Some(Sel::Grabber),
                count: self.grab_project_counts.len(),
                children: if self.grab_project_counts.is_empty() {
                    vec![TreeNode {
                        label: "No grabber projects".into(),
                        icon: 8,
                        sel: None,
                        count: 0,
                        children: vec![],
                    }]
                } else {
                    use std::hash::{DefaultHasher, Hash, Hasher};
                    self.grab_project_counts
                        .iter()
                        .map(|(name, count)| {
                            let mut hash = DefaultHasher::new();
                            name.hash(&mut hash);
                            TreeNode {
                                label: name.clone(),
                                icon: 8,
                                sel: Some(Sel::GrabProject(hash.finish())),
                                count: *count,
                                children: vec![],
                            }
                        })
                        .collect()
                },
            },
            TreeNode {
                label: "Queues".into(),
                icon: 6,
                sel: None,
                count: 0,
                children: queues,
            },
        ]
    }

    /// `update_status_bar` — the four status-bar fields under `sel`.
    pub fn status_text(&self, sel: Sel) -> [String; 4] {
        let total_speed: u64 = self
            .items
            .iter()
            .filter(|i| matches!(i.state, DLState::Downloading | DLState::Resolving))
            .map(|i| i.speed)
            .sum();
        let n = self.items.len();
        let done = self
            .items
            .iter()
            .filter(|i| i.state == DLState::Complete)
            .count();
        let running_q = self.queues.iter().any(|q| q.running);
        let sel_txt = match sel {
            Sel::All => "All Downloads",
            Sel::Unfinished => "Unfinished",
            Sel::Finished => "Finished",
            Sel::AllCat(_) | Sel::UnfCat(_) | Sel::FinCat(_) => "Category",
            Sel::Queue(_) => "Queue",
            Sel::Grabber | Sel::GrabProject(_) => "Grabber",
        };
        // Reflect something real (WDM-025): a running queue, else
        // whether any schedule is armed, else scheduler idle.
        let armed = self
            .queues
            .iter()
            .any(|q| q.at.is_some() || q.stop_at.is_some());
        [
            format!(
                "{} - {} download(s)",
                sel_txt,
                self.items
                    .iter()
                    .filter(|i| self.item_visible(sel, i))
                    .count()
            ),
            if running_q {
                "Queue: running".into()
            } else if armed {
                "Scheduler: armed".into()
            } else {
                "Scheduler: off".into()
            },
            format!("Total: {}", n),
            format!("{} | Done: {}", util::fmt_speed(total_speed), done),
        ]
    }

    /// `tray_caption` — the tray menu's first item reads "Show WDM" or
    /// "Hide WDM" depending on live visibility.
    pub fn tray_caption(&self) -> &'static str {
        if self.window_visible {
            "Hide WDM"
        } else {
            "Show WDM"
        }
    }
}
