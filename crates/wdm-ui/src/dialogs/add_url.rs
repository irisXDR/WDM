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

//! Download File Info (D130), the central add dialog: URL -> filename and
//! category, category/dir/Save-As interplay, Remember-path, Start vs
//! Download Later, and the async ZIP preview into D130Z.
//!
//! Runtime notes vs the Win32 wire closure:
//! - `dirty` but no `suppress`: the egui runtime only emits EN_CHANGE /
//!   CBN_EDITCHANGE on USER edits, so programmatic `set_txt` can't fire a
//!   notify.
//! - The preview worker posts through an mpsc channel drained in `tick`,
//!   the portable twin of Win32's `PostMessageW(4242)` wake.
//! - The URL edit opens focused (`DlgCtx::set_focus`), like Win32.

use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::mpsc::{channel, Receiver, Sender};

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{self, AppCore, DupAdd, NewDownload};
use wdm::engine::{EngOpts, RunErr};
use wdm::layouts;
use wdm::model::{DesktopLanguage, DownloadItem};
use wdm::util;
use wdm::zip_preview::ZipEntry;

use super::pick_queue::PickQueue;

pub const TEMPLATE: u32 = 130;
/// Every control the logic reads or writes.
pub const WIRED: &[i32] = &[
    1006, 1004, 2, 1007, 1209, 1697, 1008, 1608, 1609, 1815, 1009, 1173, 1299, 1094,
];

/// What the Preview worker hands back. The fetch is injected so tests
/// never touch the network (`engine::zip_listing` in the real build).
pub type ZipFetch =
    std::sync::Arc<dyn Fn(&DownloadItem, &EngOpts) -> Result<Vec<ZipEntry>, RunErr> + Send + Sync>;

type ZipMsg = (String, Result<Vec<ZipEntry>, String>);

/// "dir + name" for the Save-As field with the OS separator (Win32
/// hard-coded '\' because its combos only held '\' paths).
fn join_dir_name(dir: &str, name: &str) -> String {
    std::path::Path::new(dir)
        .join(name)
        .to_string_lossy()
        .to_string()
}

/// The filename half of a Save-As string: the last component after either
/// separator.
fn name_part(path: &str) -> String {
    path.rsplit(['\\', '/']).next().unwrap_or(path).to_string()
}

fn remember_folder(language: DesktopLanguage, category: &str) -> String {
    crate::language::text(language, "Remember this path for \"{category}\" category")
        .replace("{category}", &category.replace('&', "&&"))
}

/// One pending `Act::Open`; tick returns at most one per frame.
struct PendingOpen {
    tpl: &'static layouts::Dlg,
    title: String,
    logic: Box<dyn DialogLogic>,
}

pub struct AddUrl {
    preset: Option<NewDownload>,
    prefill_url: String,
    /// Category names and directories in combo order.
    cat_names: Vec<String>,
    cat_dirs: Vec<String>,
    caption_language: DesktopLanguage,
    /// The preset/browser-supplied filename `apply_cat` prefers.
    def_name: String,
    /// "Save As" was hand-edited, so the filename stops tracking the URL.
    dirty: bool,
    category_pinned: bool,
    zbusy: bool,
    prepared: Option<(String, wdm::engine::PreparedGet)>,
    edited_url: Option<(String, std::time::Instant)>,
    ztx: Sender<ZipMsg>,
    zrx: Receiver<ZipMsg>,
    zip_fetch: ZipFetch,
    /// Result dialogs waiting to open (D130Z per finished fetch).
    opens: VecDeque<PendingOpen>,
}

impl AddUrl {
    pub fn new(preset: Option<NewDownload>) -> Self {
        Self::with_fetch(preset, std::sync::Arc::new(wdm::engine::zip_listing))
    }

    pub(super) fn with_prefill_url(mut self, url: &str) -> Self {
        self.prefill_url = url.to_owned();
        self
    }

    /// Test seam: a preview fetch that never reaches the network.
    pub fn with_fetch(preset: Option<NewDownload>, fetch: ZipFetch) -> Self {
        let (ztx, zrx) = channel();
        AddUrl {
            preset,
            prefill_url: String::new(),
            cat_names: vec![],
            cat_dirs: vec![],
            caption_language: DesktopLanguage::default(),
            def_name: String::new(),
            dirty: false,
            category_pinned: false,
            zbusy: false,
            prepared: None,
            edited_url: None,
            ztx,
            zrx,
            zip_fetch: fetch,
            opens: VecDeque::new(),
        }
    }

    /// `apply_cat`: dir, remember caption, unchecked/disabled state and
    /// the Save-As folder, unless hand-edited.
    fn apply_cat(&self, d: &mut DlgCtx, i: usize) {
        let (Some(dir), Some(name)) = (self.cat_dirs.get(i), self.cat_names.get(i)) else {
            return;
        };
        d.set_txt(1815, dir);
        d.set_txt(1609, &remember_folder(self.caption_language, name));
        d.set_chk(1609, false);
        d.enable(1815, false);
        if !self.dirty {
            // Keep the preset/browser-supplied name when there is one:
            // deriving from the URL degrades titled media adds to the CDN
            // basename ("videoplayback").
            let name = if !self.def_name.is_empty() {
                self.def_name.clone()
            } else {
                let u = d.txt(1007);
                if u.trim().is_empty() {
                    String::new()
                } else {
                    util::filename_from_url(u.trim())
                }
            };
            d.set_txt(1008, &join_dir_name(dir, &name));
        }
    }

    /// Start/Download Later (the 1006|1004 arm).
    fn commit(&mut self, d: &mut DlgCtx, core: &mut AppCore, later: bool) -> Act {
        crate::guitrace::cp("addurl: commit enter");
        let u = d.txt(1007).trim().to_string();
        if u.is_empty() {
            return Act::None; // Win32 `return` — no close
        }
        let (dir, fname) = appcore::add::split_save_path(&d.txt(1008));
        let fname = fname
            .filter(|f| !f.is_empty())
            .unwrap_or_else(|| util::filename_from_url(&u));
        // Remember-path checked: the (now editable) dir field wins.
        let dir = if d.chk(1609) {
            Some(d.txt(1815))
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .or(dir)
        } else {
            dir
        };
        let preset_queue = self.preset.as_ref().and_then(|p| p.queue);
        let queue_only = later
            || core.settings.add_only_queue
            || self
                .preset
                .as_ref()
                .is_some_and(|p| p.queue.is_some() && !p.start);
        let queue_it = queue_only || preset_queue.is_some();
        let category = self.cat_names.get(d.combo_cur(1209) as usize).cloned();
        let inferred = &core
            .settings
            .category_for_url(&u, &util::ext_of(&fname))
            .name;
        let pinned = category
            .as_ref()
            .filter(|name| self.category_pinned || *name != inferred)
            .cloned();
        let captured = self.preset.as_ref().and_then(|p| p.captured_for(&u));
        let mut add = DupAdd {
            prepared: self
                .prepared
                .take()
                .filter(|(url, _)| !queue_it && url == &u)
                .map(|(_, p)| p),
            url: u,
            referer: captured.and_then(|p| p.referer.clone()),
            start: !queue_only,
            filename: Some(fname),
            save_dir: dir,
            desc: Some(d.txt(1009)),
            checksum: captured.and_then(|p| p.checksum.clone()),
            meta: captured
                .map(|p| p.meta.clone())
                .unwrap_or_else(|| appcore::AddMeta {
                    hang_up: self.preset.as_ref().is_some_and(|p| p.meta.hang_up),
                    ..Default::default()
                }),
            category: pinned,
            ..Default::default()
        };
        let remember = d.chk(1609).then(|| (category, d.txt(1815)));
        let submit = move |core: &mut AppCore, add| {
            if let Some((Some(category), dir)) = &remember {
                core.remember_category_dir(category, dir);
            }
            crate::guitrace::cp("addurl: submit_download(closure) enter");
            core.submit_download(add);
            crate::guitrace::cp("addurl: submit_download(closure) done");
        };
        if queue_it && preset_queue.is_none() && core.settings.queue_panel_later {
            return Act::CloseThenOpen {
                tpl: &layouts::D345,
                title: "Add to queue".into(),
                modal: false,
                logic: Box::new(PickQueue::new(move |app, qid, go| {
                    let mut confirmed = add.clone();
                    confirmed.queue = Some((qid, go));
                    submit(app, confirmed);
                })),
            };
        }
        if queue_it {
            add.queue = Some((
                preset_queue.unwrap_or(core.settings.download_later_queue),
                false,
            ));
        }
        crate::guitrace::cp("addurl: submit enter");
        submit(core, add);
        crate::guitrace::cp("addurl: submit done, closing");
        Act::Close
    }

    fn reload_categories(&mut self, d: &mut DlgCtx, core: &AppCore) {
        let (names, dirs, suggested) =
            appcore::add::add_cat_snapshot(&core.settings, &d.txt(1007), &name_part(&d.txt(1008)));
        if self.cat_names == names && self.cat_dirs == dirs {
            return;
        }
        let current = self.cat_names.get(d.combo_cur(1209) as usize);
        let retained = current.and_then(|n| names.iter().position(|name| name == n));
        self.category_pinned &= retained.is_some();
        let selected = retained.unwrap_or(suggested);
        self.cat_names = names;
        self.cat_dirs = dirs;
        let save_as = d.txt(1008);
        let fname = name_part(&save_as);
        d.combo_clear(1209);
        d.combo_clear(1008);
        for (name, dir) in self.cat_names.iter().zip(&self.cat_dirs) {
            d.combo_add(1209, name);
            d.combo_add(1008, &join_dir_name(dir, &fname));
        }
        d.combo_sel(1209, selected as i32);
        d.set_txt(1008, &save_as);
        if retained.is_none() {
            self.apply_cat(d, selected);
        }
    }

    /// Drain finished preview fetches: restore the button and queue a
    /// D130Z per result.
    fn drain_zip(&mut self, d: &mut DlgCtx) {
        while let Ok((u, res)) = self.zrx.try_recv() {
            self.zbusy = false;
            d.enable(1173, true);
            d.set_txt(1173, "&Preview");
            self.opens.push_back(PendingOpen {
                tpl: &layouts::D130Z,
                title: "Archive contents".into(),
                logic: Box::new(ZipList::new(u, res)),
            });
        }
    }
}

impl DialogLogic for AddUrl {
    fn add_url(&self) -> Option<&str> {
        self.preset.as_ref().map(|p| p.url.as_str())
    }

    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        // A preset means this dialog was born outside the app — a browser
        // capture, a kernel intercept, a CLI add. The user is looking at
        // their browser, not at WDM: the first render raises and flashes
        // or the interception product is invisible.
        if self.preset.is_some() {
            d.raise = true;
        }

        self.caption_language = core.settings.desktop_language;
        d.set_focus(1007);
        let url = self
            .preset
            .as_ref()
            .map(|p| p.url.clone())
            .unwrap_or_else(|| self.prefill_url.clone());
        d.set_txt(1007, &url);
        if let Some(req) = &self.preset {
            self.prepared = core
                .prepare_dialog_download(req)
                .map(|p| (req.url.clone(), p));
        }
        // No filename guess while the URL box is empty, or it shows a
        // phantom "index.html" before anything is entered.
        let def_name = self
            .preset
            .as_ref()
            .and_then(|p| p.filename.clone())
            .filter(|f| !f.is_empty())
            .map(|f| util::download_filename(&f))
            .or_else(|| (!url.is_empty()).then(|| util::filename_from_url(&url)))
            .unwrap_or_default();
        if self.preset.is_some() {
            self.def_name.clone_from(&def_name);
        }

        let (names, dirs, sel) =
            appcore::add::add_cat_snapshot(&core.settings, &url, &def_name);
        self.cat_names = names;
        self.cat_dirs = dirs;
        for n in &self.cat_names {
            d.combo_add(1209, n);
        }
        d.combo_sel(1209, sel as i32);
        d.set_txt(
            1609,
            &remember_folder(
                self.caption_language,
                self.cat_names.get(sel).map(String::as_str).unwrap_or(""),
            ),
        );
        // Save-As combo: dir for each category plus the default name.
        for dir in &self.cat_dirs {
            d.combo_add(1008, &join_dir_name(dir, &def_name));
        }
        d.combo_sel(1008, sel as i32);
        d.set_txt(1815, &self.cat_dirs.get(sel).cloned().unwrap_or_default());
        if let Some(preset) = &self.preset {
            if let Some(dir) = &preset.save_dir {
                let dir = dir.to_string_lossy();
                d.set_txt(1008, &join_dir_name(&dir, &def_name));
                d.set_txt(1815, &dir);
                self.dirty = true;
            }
            if let Some(description) = &preset.description {
                d.set_txt(1009, description);
            }
        }
        // The browser-reported Content-Length under the file-type icon.
        if let Some(sz) = self.preset.as_ref().and_then(|p| p.meta.size) {
            d.set_txt(1299, &util::fmt_bytes(sz));
        }
        // The file's shell type icon top-right; platforms without a shell
        // icon service keep the template picture. The static is squared to
        // its smaller side and the icon copied to that size.
        let side = d.template().ctls.iter().find(|c| c.id == 1094).map(|c| {
            crate::dlgrt::du_px_x(c.w)
                .min(crate::dlgrt::du_px_y(c.h))
                .max(1) as u32
        });
        if let Some((w, h, rgba)) = wdm::platform::sys::file_type_icon(&def_name, side) {
            d.set_icon_image(1094, w, h, rgba);
        }
        // Remember unchecked: the dir field previews the category's folder
        // (greyed), it is not a second editable location.
        d.set_chk(1609, false);
        d.enable(1815, false);
        // "Only add to queue": Start's text must match what it does.
        if core.settings.add_only_queue
            || self
                .preset
                .as_ref()
                .is_some_and(|p| p.queue.is_some() && !p.start)
        {
            d.set_txt(1006, "Add to &queue");
        }
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id, .. } => match id {
                2 => {
                    // A second cancel of a browser-captured download offers
                    // the exception lists (D302).
                    if let Some(p) = &self.preset {
                        if let Some((site, address)) = core.capture_cancelled(&p.url) {
                            return Act::CloseThenOpen {
                                tpl: &wdm::layouts::D302,
                                title: "Cancelling an automatically started download".into(),
                                modal: false,
                                logic: Box::new(crate::dialogs::notices::CaptureCancel::new(
                                    site, address,
                                )),
                            };
                        }
                    }
                    return Act::Close;
                }
                1173 => {
                    let u = d.txt(1007).trim().to_string();
                    if u.is_empty() || self.zbusy {
                        return Act::None;
                    }
                    self.zbusy = true;
                    d.enable(1173, false);
                    d.set_txt(1173, "…");
                    // A throwaway item carries the browser's request context
                    // (cookies, UA, referer) into the range fetches.
                    let mut it = DownloadItem::new(0, u.clone(), PathBuf::new(), "General".into());
                    if let Some(p) = self.preset.as_ref().and_then(|p| p.captured_for(&u)) {
                        it.referer = p.referer.clone();
                        it.cookies = p.meta.cookies.clone();
                        it.cookie_host = p.meta.cookie_host.clone();
                        it.user_agent = p.meta.user_agent.clone();
                        it.browser_proxy = p.meta.browser_proxy.clone();
                    }
                    let opts = EngOpts::for_url(&core.settings, &u, &core.engine.proxy);
                    let tx = self.ztx.clone();
                    let fetch = self.zip_fetch.clone();
                    std::thread::spawn(move || {
                        let r = fetch(&it, &opts).map_err(|e| wdm::engine::run_err_text(&e));
                        let _ = tx.send((u, r));
                    });
                }
                1608 => {
                    // Browse folder: update Save-As and the dir edit
                    if let Some(p) = rfd::FileDialog::new()
                        .set_title("Choose download folder")
                        .pick_folder()
                    {
                        let ds = p.to_string_lossy().to_string();
                        let cur = d.txt(1008);
                        let fname = name_part(&cur);
                        d.set_txt(1815, &ds);
                        d.set_txt(1008, &join_dir_name(&ds, &fname));
                        self.dirty = true;
                    }
                }
                1697 => {
                    return Act::Open {
                        tpl: &layouts::D204,
                        title: "WDM categories".into(),
                        modal: false,
                        logic: Box::new(crate::dialogs::CategoriesDlg::new_direct(
                            usize::MAX,
                            std::rc::Rc::new(|t| rfd::FileDialog::new().set_title(t).pick_folder()),
                        )),
                    };
                }
                1609 => {
                    let on = d.chk(1609);
                    d.enable(1815, on);
                    if on {
                        // The editable field starts from the folder the file
                        // actually goes to.
                        let cur = d.txt(1008);
                        if let Some(pos) = cur.rfind(['\\', '/']) {
                            d.set_txt(1815, &cur[..pos]);
                        }
                    }
                }
                1209 => {} // selection handled via Notify
                1006 => return self.commit(d, core, false),
                1004 => return self.commit(d, core, true),
                _ => {}
            },
            DEvent::Notify { id, code, .. } => {
                if id == 1209 && code == crate::dlgrt::CBN_SELCHANGE {
                    let i = d.combo_cur(1209);
                    if i >= 0 {
                        self.category_pinned = true;
                        self.apply_cat(d, i as usize);
                    }
                }
                // Manual edits to "Save As" stop the filename tracking the
                // URL.
                if id == 1008 && code == crate::dlgrt::CBN_EDITCHANGE {
                    self.dirty = true;
                }
                // The dir field is the folder portion of Save As: edits
                // there rewrite the Save As path.
                if id == 1815 && code == crate::dlgrt::EN_CHANGE {
                    let dir = d.txt(1815);
                    let cur = d.txt(1008);
                    let fname = name_part(&cur);
                    if !dir.is_empty() && !fname.is_empty() {
                        self.dirty = true;
                        d.set_txt(
                            1008,
                            &join_dir_name(dir.trim_end_matches(['\\', '/']), &fname),
                        );
                    }
                }
                // Typing a URL fills the filename and picks the category
                // matching its extension.
                if id == 1007 && code == crate::dlgrt::EN_CHANGE {
                    let u = d.txt(1007);
                    let name = if u.trim().is_empty() {
                        String::new()
                    } else {
                        util::filename_from_url(u.trim())
                    };
                    if self.category_pinned {
                        if !self.dirty {
                            if let Some(dir) = self.cat_dirs.get(d.combo_cur(1209) as usize) {
                                d.set_txt(1008, &join_dir_name(dir, &name));
                            }
                        }
                        return Act::None;
                    }
                    let want = self
                        .cat_names
                        .iter()
                        .position(|n| *n == core.settings.category_for(&util::ext_of(&name)).name);
                    if let Some(i) = want {
                        if i as i32 != d.combo_cur(1209) {
                            d.combo_sel(1209, i as i32);
                            self.apply_cat(d, i);
                        } else if !self.dirty {
                            d.set_txt(1008, &join_dir_name(&self.cat_dirs[i], &name));
                        }
                    }
                }
            }
        }
        // A result that landed during a click still surfaces now: the
        // Win32 wire drained after every event too.
        self.drain_zip(d);
        if let Some(p) = self.opens.pop_front() {
            return Act::Open {
                tpl: p.tpl,
                title: p.title,
                modal: false,
                logic: p.logic,
            };
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        if self.caption_language != core.settings.desktop_language {
            self.caption_language = core.settings.desktop_language;
            let name = d.combo_item_text(1209, d.combo_cur(1209));
            d.set_txt(1609, &remember_folder(self.caption_language, &name));
        }
        self.reload_categories(d, core);
        if core.settings.start_while_choosing {
            let url = d.txt(1007).trim().to_owned();
            if self.prepared.as_ref().is_some_and(|(old, _)| old != &url) {
                self.prepared = None;
            }
            // Clipboard text is only a suggestion; don't prefetch it before an edit.
            if self.prepared.is_none() && self.preset.is_none() && url != self.prefill_url {
                match &self.edited_url {
                    Some((old, since)) if old == &url => {
                        if since.elapsed() >= std::time::Duration::from_millis(650) {
                            let req = NewDownload {
                                url: url.clone(),
                                ..Default::default()
                            };
                            self.prepared = core.prepare_dialog_download(&req).map(|p| (url, p));
                        }
                    }
                    _ => self.edited_url = Some((url, std::time::Instant::now())),
                }
            }
        }
        self.drain_zip(d);
        if let Some(p) = self.opens.pop_front() {
            return Act::Open {
                tpl: p.tpl,
                title: p.title,
                modal: false,
                logic: p.logic,
            };
        }
        Act::None
    }
}

// --------------------------------------------------------- archive contents

/// D130Z: the remote zip's central directory as a read-only listing;
/// fetch errors land as a single explanatory row.
pub struct ZipList {
    url: String,
    res: Result<Vec<ZipEntry>, String>,
}

pub const ZIP_WIRED: &[i32] = &[1394, 1393, 1395, 1];

impl ZipList {
    pub fn new(url: String, res: Result<Vec<ZipEntry>, String>) -> Self {
        ZipList { url, res }
    }
}

impl DialogLogic for ZipList {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        d.set_txt(
            1394,
            &format!("Contents of {}", util::filename_from_url(&self.url)),
        );
        d.lv_col(1393, 0, "Name", 200);
        d.lv_col(1393, 1, "Size", 70);
        d.lv_col(1393, 2, "Packed", 70);
        d.lv_col(1393, 3, "Date", 110);
        match &self.res {
            Ok(ents) => {
                for (i, e) in ents.iter().enumerate() {
                    d.lv_row(
                        1393,
                        i as i32,
                        &[
                            e.name.as_str(),
                            util::fmt_bytes(e.usize).as_str(),
                            util::fmt_bytes(e.csize).as_str(),
                            e.modified.as_str(),
                        ],
                    );
                }
                let (files, bytes) = appcore::add::zip_totals(ents);
                let summary = match bytes {
                    Some(bytes) => format!("{files} files, {} uncompressed", util::fmt_bytes(bytes)),
                    None => format!("{files} files, total uncompressed size is 16 EiB or more"),
                };
                d.set_txt(1395, &summary);
            }
            Err(e) => {
                d.lv_row(1393, 0, &[e.as_str(), "", "", ""]);
            }
        }
    }

    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            if id == 1 || id == 2 {
                return Act::Close;
            }
        }
        Act::None
    }
}
