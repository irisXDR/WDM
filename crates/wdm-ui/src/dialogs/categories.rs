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

//! "WDM categories" editor (D204) — dlg.rs `categories_wc`
//! (4953-5098) + `categories` (4935-4950). Two arms like the other
//! child editors:
//! - `new_wc` — Options Save-to page: shared `Vec<Category>` copy +
//!   dirty flag the page's tick syncs + refreshes the combo from.
//! - `new_direct` — the add-download "+" button: commits
//!   `settings.categories` on OK/Delete, then save + tree refresh.
//!
//! Options edits stay in its working copy until the parent applies them.

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{AppCore, Effect};
use wdm::model::Category;

pub const TEMPLATE: u32 = 204;
pub const WIRED: &[i32] = &[1075, 1038, 1790, 1792, 1047, 1239, 1174, 1836, 1, 2];

/// Folder-picker callback (win::browse_folder_hwnd), injectable for tests.
#[allow(clippy::type_complexity)] // naming the shape is the point of the alias
pub type PickFolder = Rc<dyn Fn(&str) -> Option<PathBuf>>;

pub struct CategoriesDlg {
    /// The category list being edited — Options wc or a settings clone.
    shared: Rc<RefCell<Vec<Category>>>,
    /// Row being edited; `usize::MAX` = New.
    edit: usize,
    /// Options arm commit flag.
    dirty: Option<Rc<Cell<bool>>>,
    renames: Option<Rc<RefCell<Vec<(String, String)>>>>,
    /// `categories()` arm: write `settings.categories` on commit.
    direct: bool,
    /// win::browse_folder_hwnd — injectable for tests.
    pick_folder: PickFolder,
}

impl CategoriesDlg {
    /// Options Save-to-page arm.
    pub fn new_wc(
        shared: Rc<RefCell<Vec<Category>>>,
        edit: usize,
        dirty: Rc<Cell<bool>>,
        renames: Rc<RefCell<Vec<(String, String)>>>,
        pick_folder: PickFolder,
    ) -> Self {
        CategoriesDlg {
            shared,
            edit,
            dirty: Some(dirty),
            renames: Some(renames),
            direct: false,
            pick_folder,
        }
    }

    /// Immediate-commit arm (add-download "+").
    pub fn new_direct(edit: usize, pick_folder: PickFolder) -> Self {
        CategoriesDlg {
            shared: Rc::new(RefCell::new(Vec::new())),
            edit,
            dirty: None,
            renames: None,
            direct: true,
            pick_folder,
        }
    }

    /// dlg.rs: `settings.categories = wc` for the direct arm; dirty
    /// flag for the wc arm.
    fn commit(&self, core: &mut AppCore, rename: Option<(String, String)>) {
        if self.direct {
            core.replace_categories(self.shared.borrow().clone(), rename.as_slice());
            core.save_state();
        } else if let (Some(renames), Some(rename)) = (&self.renames, rename) {
            renames.borrow_mut().push(rename);
        }
        if let Some(f) = &self.dirty {
            f.set(true);
        }
    }
}

impl DialogLogic for CategoriesDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.shared.borrow_mut() = core.settings.categories.clone();
        }
        let cat = (self.edit != usize::MAX)
            .then(|| self.shared.borrow().get(self.edit).cloned())
            .flatten();
        if let Some(c) = &cat {
            d.set_txt(1075, &c.name);
            d.enable(1075, !c.name.eq_ignore_ascii_case("General"));
            d.set_txt(1038, &c.exts.join(" "));
            d.set_txt(
                1047,
                &c.dir_or(&core.settings.download_dir).to_string_lossy(),
            );
            d.set_chk(1239, c.remember_dir);
            d.set_chk(1790, c.sites.is_some());
            d.set_txt(1792, c.sites.as_deref().unwrap_or(""));
        } else {
            d.set_chk(1239, true);
        }
        // Delete only makes sense editing a real non-"General" entry —
        // the built-in fallback never is.
        let deletable = self.edit != usize::MAX
            && self
                .shared
                .borrow()
                .get(self.edit)
                .map(|c| !c.name.eq_ignore_ascii_case("General"))
                .unwrap_or(false);
        d.show(1836, deletable);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                2 => return Act::Close,
                1174 => {
                    if let Some(dir) = (self.pick_folder)("Choose folder") {
                        d.set_txt(1047, &dir.to_string_lossy());
                    }
                }
                1836 => {
                    // Drop the category and retag every item that used
                    // it so no orphan category strings survive.
                    // "General" is the catch-all and stays, however the
                    // command arrived (a mnemonic can reach a hidden button).
                    let is_general = self
                        .shared
                        .borrow()
                        .get(self.edit)
                        .is_none_or(|c| c.name.eq_ignore_ascii_case("General"));
                    if is_general {
                        return Act::None;
                    }
                    self.shared.borrow_mut().remove(self.edit);
                    self.commit(core, None);
                    return Act::Close;
                }
                1 => {
                    let name = d.txt(1075).trim().to_string();
                    if name.is_empty() {
                        return Act::None;
                    }
                    let mut cats = self.shared.borrow_mut();
                    if cats
                        .iter()
                        .enumerate()
                        .any(|(i, c)| i != self.edit && c.name.eq_ignore_ascii_case(&name))
                    {
                        core.emit(Effect::Tip(
                            "A category with that name already exists.".into(),
                        ));
                        return Act::None;
                    }
                    let dir_txt = d.txt(1047);
                    let ext_txt = d.txt(1038);
                    let mk = |cats: &Vec<Category>| Category {
                        name: name.clone(),
                        exts: ext_txt
                            .split_whitespace()
                            .map(|s| s.to_lowercase())
                            .collect(),
                        dir: (!dir_txt.is_empty()).then(|| PathBuf::from(&dir_txt)),
                        sites: if d.chk(1790) { Some(d.txt(1792)) } else { None },
                        icon: cats.last().map(|c| c.icon).unwrap_or(0),
                        remember_dir: d.chk(1239),
                    };
                    let rename = if self.edit < cats.len() {
                        let icon = cats[self.edit].icon;
                        let mut c = mk(&cats);
                        let previous = &cats[self.edit];
                        let old = &previous.name;
                        // An unchanged edit in the buffered arm keeps the
                        // stored inheritance and spelling; direct mode and
                        // actual renames rewrite them.
                        if !self.direct && *old == c.name {
                            if previous
                                .dir_or(&core.settings.download_dir)
                                .to_string_lossy()
                                == dir_txt
                            {
                                c.dir.clone_from(&previous.dir);
                            }
                            if previous.exts.join(" ") == ext_txt {
                                c.exts.clone_from(&previous.exts);
                            }
                        }
                        let rename = (!old.eq_ignore_ascii_case("General") && *old != c.name)
                            .then(|| (old.clone(), c.name.clone()));
                        if old.eq_ignore_ascii_case("General") {
                            c.name.clone_from(old);
                        }
                        c.icon = icon;
                        cats[self.edit] = c;
                        rename
                    } else {
                        // New categories go before "General", which stays
                        // the last row.
                        let c = mk(&cats);
                        let at = cats
                            .iter()
                            .position(|c| c.name.eq_ignore_ascii_case("General"))
                            .unwrap_or(cats.len());
                        cats.insert(at, c);
                        None
                    };
                    drop(cats);
                    self.commit(core, rename);
                    return Act::Close;
                }
                _ => {}
            }
        }
        Act::None
    }
}
