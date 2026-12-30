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

//! Download All Links (D228): the checked candidate list the extension
//! collected on a page. Scheme filter, dedup, 5000 cap and sort live in
//! `appcore::add::grab_links`. Rows are keyed by the immutable original
//! capture address, so checks survive refills. The desktop template
//! exposes all three destination modes.

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, LVN_ITEMCHANGED};
use std::{
    cell::RefCell,
    collections::{HashMap, HashSet},
    path::PathBuf,
    rc::Rc,
};
use wdm::appcore::{self, add::{GrabLinkEdit, GrabLinkScan, LinkDetails}, AddMeta, AppCore};
use wdm::layouts::{Ctl, Dlg, K};
use wdm::util;

pub static LAYOUT: Dlg = Dlg {
    id: 228,
    cap: "Download All Links with WDM",
    w: 532,
    h: 335,
    font: "Tahoma",
    ctls: &[
        Ctl { k: K::Text, id: 1355, x: 11, y: 3, w: 514, h: 10, t: "Check the links you want to download, then choose where to save them.", st: 0x50020000 },
        Ctl { k: K::LvReport, id: 1392, x: 7, y: 23, w: 518, h: 222, t: "List1", st: 0x50810049 },
        Ctl { k: K::Group, id: 1356, x: 7, y: 248, w: 273, h: 81, t: "Save to", st: 0x50000007 },
        Ctl { k: K::AutoRadio, id: 1357, x: 12, y: 258, w: 257, h: 10, t: "Use each file's category folder", st: 0x50030009 },
        Ctl { k: K::AutoRadio, id: 1358, x: 12, y: 269, w: 257, h: 10, t: "Use one category for all files", st: 0x50010009 },
        Ctl { k: K::ComboList, id: 1204, x: 23, y: 281, w: 126, h: 54, t: "", st: 0x50210003 },
        Ctl { k: K::AutoRadio, id: 1359, x: 12, y: 297, w: 257, h: 10, t: "Use one folder for all files", st: 0x50010009 },
        Ctl { k: K::Edit, id: 1031, x: 23, y: 308, w: 193, h: 14, t: "", st: 0x50810080 },
        Ctl { k: K::Push, id: 1360, x: 220, y: 308, w: 55, h: 14, t: "Browse...", st: 0x50010000 },
        Ctl { k: K::Push, id: 1353, x: 311, y: 250, w: 60, h: 14, t: "Check All", st: 0x50010000 },
        Ctl { k: K::Push, id: 1354, x: 387, y: 250, w: 60, h: 14, t: "Uncheck All", st: 0x50010000 },
        Ctl { k: K::Push, id: 1352, x: 465, y: 250, w: 60, h: 14, t: "Edit...", st: 0x50010000 },
        Ctl { k: K::AutoCheck, id: 1234, x: 312, y: 268, w: 209, h: 10, t: "Use link texts as download descriptions", st: 0x50010003 },
        Ctl { k: K::AutoCheck, id: 1055, x: 312, y: 279, w: 169, h: 10, t: "Hide HTML files", st: 0x50010003 },
        Ctl { k: K::AutoCheck, id: 1385, x: 312, y: 289, w: 213, h: 10, t: "Hide images located on this web page", st: 0x50010003 },
        Ctl { k: K::Text, id: 1860, x: 312, y: 302, w: 80, h: 10, t: "Start downloading:", st: 0x50020000 },
        Ctl { k: K::ComboList, id: 1213, x: 395, y: 300, w: 130, h: 60, t: "", st: 0x50210003 },
        Ctl { k: K::Text, id: SCAN_STATUS, x: 11, y: 14, w: 514, h: 9, t: "", st: 0x50020000 },
        Ctl { k: K::Push, id: SCAN_BTN, x: 312, y: 315, w: 93, h: 14, t: "Check file details", st: 0x50010000 },
        Ctl { k: K::DefPush, id: 1, x: 412, y: 315, w: 50, h: 14, t: "OK", st: 0x50010001 },
        Ctl { k: K::Push, id: 2, x: 475, y: 315, w: 50, h: 14, t: "Cancel", st: 0x50010000 },
    ],
};

pub const TEMPLATE: u32 = 228;
/// Every control the logic reads or writes.
pub const WIRED: &[i32] = &[
    1392, 1213, 1353, 1354, 1055, 1385, 1357, 1358, 1359, 1360, 1352, 1234, 1204, 1031, SCAN_BTN, SCAN_STATUS, 1, 2,
];

// ---- Edit link: per-link address/name/folder/description.
pub const LINK_URL: i32 = 2001;
pub const LINK_NAME: i32 = 2002;
pub const LINK_FOLDER: i32 = 2003;
pub const LINK_BROWSE: i32 = 2004;
pub const LINK_DEFAULT_DESC: i32 = 2005;
pub const LINK_DESC: i32 = 2006;
pub const LINK_ERROR: i32 = 2007;
/// "Check file details" button and its status line (metadata-only probe).
pub const SCAN_BTN: i32 = 2010;
pub const SCAN_STATUS: i32 = 2011;

/// The Edit link modal: a local dialog with no template counterpart
/// (labels use the stock id -1 like other static texts).
static EDIT_LAYOUT: Dlg = Dlg {
    id: 0x9526,
    cap: "Edit link",
    w: 312,
    h: 150,
    font: "Tahoma",
    ctls: &[
        Ctl { k: K::Text, id: -1, x: 8, y: 8, w: 66, h: 10, t: "Address", st: 0x50020000 },
        Ctl { k: K::Edit, id: LINK_URL, x: 79, y: 6, w: 225, h: 14, t: "", st: 0x50810080 },
        Ctl { k: K::Text, id: -1, x: 8, y: 28, w: 66, h: 10, t: "File name", st: 0x50020000 },
        Ctl { k: K::Edit, id: LINK_NAME, x: 79, y: 26, w: 225, h: 14, t: "", st: 0x50810080 },
        Ctl { k: K::Text, id: -1, x: 8, y: 48, w: 66, h: 10, t: "Save to", st: 0x50020000 },
        Ctl { k: K::Edit, id: LINK_FOLDER, x: 79, y: 46, w: 167, h: 14, t: "", st: 0x50810080 },
        Ctl { k: K::Push, id: LINK_BROWSE, x: 252, y: 46, w: 52, h: 14, t: "Browse...", st: 0x50010000 },
        Ctl { k: K::AutoCheck, id: LINK_DEFAULT_DESC, x: 79, y: 65, w: 225, h: 10, t: "Use batch description", st: 0x50010003 },
        Ctl { k: K::Text, id: -1, x: 8, y: 82, w: 66, h: 10, t: "Description", st: 0x50020000 },
        Ctl { k: K::Edit, id: LINK_DESC, x: 79, y: 80, w: 225, h: 14, t: "", st: 0x50810080 },
        Ctl { k: K::Text, id: LINK_ERROR, x: 8, y: 100, w: 296, h: 12, t: "", st: 0x50020000 },
        Ctl { k: K::Text, id: -1, x: 8, y: 115, w: 296, h: 10, t: "Blank file name and folder use batch defaults.", st: 0x50020000 },
        Ctl { k: K::DefPush, id: 1, x: 196, y: 130, w: 50, h: 14, t: "OK", st: 0x50010001 },
        Ctl { k: K::Push, id: 2, x: 254, y: 130, w: 50, h: 14, t: "Cancel", st: 0x50010000 },
    ],
};

/// Edit-one-link modal: validates through `GrabLinkEdit::parse` and hands
/// the result back through the shared slot, which the parent's tick applies.
struct LinkEditor {
    original: String,
    current: GrabLinkEdit,
    result: Rc<RefCell<Option<(String, GrabLinkEdit)>>>,
}

impl DialogLogic for LinkEditor {
    fn init(&mut self, d: &mut DlgCtx, _: &mut AppCore) {
        d.set_txt(LINK_URL, &self.current.url);
        if let Some(name) = &self.current.filename {
            d.set_txt(LINK_NAME, name);
        }
        if let Some(folder) = &self.current.folder {
            d.set_txt(LINK_FOLDER, &folder.to_string_lossy());
        }
        if let Some(desc) = &self.current.desc {
            d.set_txt(LINK_DESC, desc);
        }
        let batch = self.current.desc.is_none();
        d.set_chk(LINK_DEFAULT_DESC, batch);
        d.enable(LINK_DESC, !batch);
        d.set_focus(LINK_URL);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                LINK_DEFAULT_DESC => {
                    d.enable(LINK_DESC, !d.chk(LINK_DEFAULT_DESC));
                }
                LINK_BROWSE => {
                    let mut fd = rfd::FileDialog::new();
                    let cur = PathBuf::from(d.txt(LINK_FOLDER).trim());
                    if cur.is_absolute() && cur.is_dir() {
                        fd = fd.set_directory(&cur);
                    }
                    if let Some(path) = fd.pick_folder() {
                        d.set_txt(LINK_FOLDER, &path.to_string_lossy());
                    }
                }
                1 => {
                    let desc = d.txt(LINK_DESC);
                    match GrabLinkEdit::parse(
                        &d.txt(LINK_URL),
                        &d.txt(LINK_NAME),
                        &d.txt(LINK_FOLDER),
                        (!d.chk(LINK_DEFAULT_DESC)).then_some(desc.as_str()),
                    ) {
                        Ok(edit) => {
                            *self.result.borrow_mut() = Some((self.original.clone(), edit));
                            return Act::Close;
                        }
                        Err(error) => d.set_txt(
                            LINK_ERROR,
                            crate::language::text(core.settings.desktop_language, error),
                        ),
                    }
                }
                _ => {}
            }
        }
        Act::None
    }
}

pub struct GrabList {
    /// Scheme-filtered, deduped, capped, sorted candidates.
    links: Vec<String>,
    descriptions: HashMap<String, String>,
    unchecked: HashSet<String>,
    /// Per-link edits keyed by the ORIGINAL capture URL, so an edited
    /// address never rekeys a row.
    edits: HashMap<String, GrabLinkEdit>,
    pending_edit: Rc<RefCell<Option<(String, GrabLinkEdit)>>>,
    /// Row → original URL, in display order (visible rows only).
    visible: Vec<String>,
    /// In-flight details scan — dropped (cancelled) with the dialog.
    scan: Option<GrabLinkScan>,
    /// Probe results keyed by exact effective address: `None` = nothing
    /// usable, absent = never checked.
    details: HashMap<String, Option<LinkDetails>>,
    /// Final drain landed after the frame painted; poll one more tick so
    /// the closing state becomes visible.
    scan_paint_pending: bool,
    /// Queue ids in combo order after "Immediately" (`qids[mode-1]`).
    qids: Vec<u64>,
    referer: Option<String>,
    page: Option<String>,
    meta: AddMeta,
}

impl GrabList {
    pub fn new(
        urls: Vec<String>,
        referer: Option<String>,
        page: Option<String>,
        meta: AddMeta,
    ) -> Self {
        GrabList {
            links: appcore::add::grab_links(urls),
            descriptions: HashMap::new(),
            unchecked: HashSet::new(),
            edits: HashMap::new(),
            pending_edit: Default::default(),
            visible: vec![],
            scan: None,
            details: HashMap::new(),
            scan_paint_pending: false,
            qids: vec![],
            referer,
            page,
            meta,
        }
    }

    pub fn with_descriptions(mut self, descriptions: HashMap<String, String>) -> Self {
        self.descriptions = descriptions;
        self
    }

    fn destination(d: &mut DlgCtx) {
        let category = d.chk(1358) && d.combo_cur(1204) >= 0;
        let folder = d.chk(1359);
        d.enable(1204, category);
        d.enable(1031, folder);
        d.enable(1360, folder);
    }

    /// Advisory size/type cells for one address. A checked but unknown
    /// link shows "-" for the type; an unchecked one stays blank.
    fn row_details(&self, address: &str) -> (String, String) {
        match self.details.get(address) {
            Some(Some(det)) => (
                det.size.map(util::fmt_bytes).unwrap_or_default(),
                det.content_type.clone().unwrap_or_else(|| "-".into()),
            ),
            Some(None) => (String::new(), "-".into()),
            None => (String::new(), String::new()),
        }
    }

    /// Row fill honoring the two hide filters. Checks and selection
    /// survive a rebuild because rows are keyed by the original capture
    /// URL (`visible`), never the edited text; the filters look at the
    /// edited address. The first fill checks everything.
    fn refill(&mut self, d: &mut DlgCtx) {
        let hide_h = d.chk(1055);
        let hide_i = d.chk(1385);
        let mut sel_key = None;
        for i in 0..d.lv_count(1392) {
            let Some(u) = self.visible.get(i as usize).cloned() else {
                continue;
            };
            if d.lv_sel(1392) == i {
                sel_key = Some(u.clone());
            }
            if d.lv_checked(1392, i) {
                self.unchecked.remove(&u);
            } else {
                self.unchecked.insert(u);
            }
        }
        d.lv_clear(1392);
        self.visible.clear();
        for u in &self.links {
            let edited = self.edits.get(u);
            let address = edited.map_or(u.as_str(), |edit| edit.url.as_str());
            if !appcore::add::grab_row_visible(address, hide_h, hide_i) {
                continue;
            }
            let name = edited
                .and_then(|edit| edit.filename.clone())
                .unwrap_or_else(|| util::filename_from_url(address));
            let ext = util::ext_of(&name).to_lowercase();
            let row = self.visible.len() as i32;
            self.visible.push(u.clone());
            let (size, kind) = self.row_details(address);
            d.lv_row(1392, row, &[&name, &ext, address, &size, &kind]);
            d.lv_check(1392, row, !self.unchecked.contains(u));
            if sel_key.as_deref() == Some(u.as_str()) {
                d.lv_set_sel(1392, row);
            }
        }
        d.enable(1352, d.lv_sel(1392) >= 0);
    }

    fn apply_pending_edit(&mut self, d: &mut DlgCtx) {
        let edit = self.pending_edit.borrow_mut().take();
        if let Some((url, edit)) = edit {
            self.edits.insert(url, edit);
            self.refill(d);
        }
    }

    /// Drain probe results: one batched walk rewrites only rows whose
    /// CURRENT address matches, so scroll, checks and selection survive.
    /// An edited-away address keeps its cache but never paints elsewhere.
    fn drain_scan(&mut self, d: &mut DlgCtx, core: &AppCore) {
        let Some(scan) = &self.scan else { return };
        let mut changed: HashSet<String> = HashSet::new();
        let mut disconnected = false;
        for _ in 0..128 {
            match scan.try_recv() {
                Ok((address, result)) => {
                    self.details.insert(address.clone(), result);
                    changed.insert(address);
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => break,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    disconnected = true;
                    break;
                }
            }
        }
        if !changed.is_empty() {
            for row in 0..d.lv_count(1392) {
                let address = d.lv_text(1392, row, 2);
                if !changed.contains(&address) {
                    continue;
                }
                let file = d.lv_text(1392, row, 0);
                let ext = d.lv_text(1392, row, 1);
                let (size, kind) = self.row_details(&address);
                d.lv_set_row(1392, row, &[&file, &ext, &address, &size, &kind]);
            }
        }
        if disconnected {
            // The manager ticks after painting; show the results next
            // frame.
            self.scan_paint_pending = true;
            self.scan = None;
            d.set_txt(SCAN_BTN, "Check file details");
            d.set_txt(
                SCAN_STATUS,
                crate::language::text(
                    core.settings.desktop_language,
                    "File details checked",
                ),
            );
        }
    }
}

impl DialogLogic for GrabList {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.lv_col(1392, 0, "File", 140);
        d.lv_col(1392, 1, "Ext", 45);
        d.lv_col(1392, 2, "URL", 215);
        d.lv_col(1392, 3, "Size", 80);
        d.lv_col(1392, 4, "Content type", -2);
        d.lv_checkboxes(1392, true);

        // Start mode: "Immediately" or into a named queue.
        d.combo_add(1213, "Immediately");
        for q in core.queues.iter() {
            self.qids.push(q.id);
            d.combo_add(1213, &format!("Add to queue: {}", q.name));
        }
        d.combo_sel(1213, 0);

        d.set_chk(1357, true);
        for c in &core.settings.categories {
            d.combo_add(1204, &c.name);
        }
        if !core.settings.categories.is_empty() {
            d.combo_sel(1204, 0);
        }
        d.enable(1358, !core.settings.categories.is_empty());
        d.set_txt(1031, &core.settings.download_dir.to_string_lossy());
        d.enable(1352, false);
        Self::destination(d);
        self.refill(d);
    }

    fn polls_while_idle(&self) -> bool {
        self.scan.is_some() || self.scan_paint_pending
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        self.scan_paint_pending = false;
        self.drain_scan(d, core);
        self.apply_pending_edit(d);
        Act::None
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        self.apply_pending_edit(d);
        if matches!(ev, DEvent::Notify { id: 1392, code, .. } if code == LVN_ITEMCHANGED) {
            d.enable(1352, d.lv_sel(1392) >= 0);
        }
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1357..=1359 => Self::destination(d),
                1360 => {
                    if let Some(path) = rfd::FileDialog::new().pick_folder() {
                        d.set_txt(1031, &path.to_string_lossy());
                    }
                }
                1352 => {
                    let Some(original) =
                        self.visible.get(d.lv_sel(1392) as usize).cloned()
                    else {
                        return Act::None;
                    };
                    let current = self.edits.get(&original).cloned().unwrap_or(GrabLinkEdit {
                        url: original.clone(),
                        filename: None,
                        folder: None,
                        desc: None,
                    });
                    let result = self.pending_edit.clone();
                    return Act::Open {
                        tpl: &EDIT_LAYOUT,
                        title: "Edit link".into(),
                        modal: true,
                        logic: Box::new(LinkEditor {
                            original,
                            current,
                            result,
                        }),
                    };
                }
                SCAN_BTN => {
                    if self.scan.take().is_some() {
                        d.set_txt(SCAN_BTN, "Check file details");
                        d.set_txt(
                            SCAN_STATUS,
                            crate::language::text(
                                core.settings.desktop_language,
                                "File check stopped",
                            ),
                        );
                    } else {
                        // Explicit re-check of checked rows at their
                        // current addresses; cached values stay until the
                        // fresh answer lands.
                        let urls: Vec<String> = (0..d.lv_count(1392))
                            .filter(|&i| d.lv_checked(1392, i))
                            .map(|i| d.lv_text(1392, i, 2))
                            .collect();
                        if let Some(scan) = core.scan_grab_links(urls) {
                            self.scan = Some(scan);
                            d.set_txt(SCAN_BTN, "Stop checking");
                            d.set_txt(
                                SCAN_STATUS,
                                crate::language::text(
                                    core.settings.desktop_language,
                                    "Checking file details...",
                                ),
                            );
                        } else {
                            d.set_txt(
                                SCAN_STATUS,
                                crate::language::text(
                                    core.settings.desktop_language,
                                    "No file details available",
                                ),
                            );
                        }
                    }
                }
                1353 => {
                    for i in 0..d.lv_count(1392) {
                        d.lv_check(1392, i, true);
                    }
                }
                1354 => {
                    for i in 0..d.lv_count(1392) {
                        d.lv_check(1392, i, false);
                    }
                }
                1055 | 1385 => self.refill(d),
                1 => {
                    // Hidden rows aren't in the list; the original capture
                    // key is the truth.
                    let picks: Vec<String> = (0..d.lv_count(1392))
                        .filter(|&i| d.lv_checked(1392, i))
                        .filter_map(|i| self.visible.get(i as usize).cloned())
                        .collect();
                    if picks.is_empty() {
                        return Act::Close;
                    }
                    let mode = d.combo_cur(1213);
                    let category = d
                        .chk(1358)
                        .then(|| d.combo_item_text(1204, d.combo_cur(1204)));
                    if let Some(name) = category.as_ref() {
                        if !core.settings.categories.iter().any(|c| &c.name == name) {
                            core.emit(appcore::Effect::Tip(
                                "Choose an available download category.".into(),
                            ));
                            return Act::None;
                        }
                    }
                    let folder = if d.chk(1359) {
                        let path = PathBuf::from(d.txt(1031).trim());
                        if !path.is_absolute() {
                            core.emit(appcore::Effect::Tip(
                                "Choose an absolute destination folder.".into(),
                            ));
                            return Act::None;
                        }
                        Some(path)
                    } else {
                        None
                    };
                    let queue = (mode > 0).then(|| {
                        (
                            self.qids.get(mode as usize - 1).copied().unwrap_or(1),
                            false,
                        )
                    });
                    core.batch_saves(|core| {
                        for u in picks {
                            let mut add = appcore::DupAdd {
                                desc: self.descriptions.get(&u).filter(|_| d.chk(1234)).cloned(),
                                auto_name: true,
                                filename: None,
                                url: u.clone(),
                                referer: self.referer.clone(),
                                parent_page: self.page.clone(),
                                meta: self.meta.clone(),
                                save_dir: folder.clone(),
                                category: category.clone(),
                                queue,
                                start: queue.is_none(),
                                ..Default::default()
                            };
                            if let Some(edit) = self.edits.get(&u) {
                                edit.apply_to(&mut add);
                            }
                            core.submit_download(add);
                        }
                    });
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
