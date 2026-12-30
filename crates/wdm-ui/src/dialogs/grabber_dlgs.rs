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

//! The Site Grabber's helper dialogs: Filters (D244), Filter (D245),
//! Settings (D262), Template Name (D268), Save project (D269), Load
//! project (D270, with its Open / Rename / Delete / Schedule menu),
//! Statistics (D271) and Schedule (D284).

use std::cell::Cell;
use std::rc::{Rc, Weak};

use wdm::appcore::AppCore;
use wdm::grabber::{GrabAction, GrabFilter, GrabSchedule};
use wdm::layouts;

use super::grabber::Session;
use super::scheduler::{ldt_from_secs, secs_from_ldt};
use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use crate::winmenu::Entry;

pub const FILTERS_WIRED: &[i32] = &[1023, 1423, 1424, 1425, 1];
pub const FILTER_WIRED: &[i32] = &[1428, 1040, 1568, 1, 2];
pub const SETTINGS_WIRED: &[i32] = &[1465, 1040, 1573, 1518, 1813, 1, 2];
pub const TEMPLATE_WIRED: &[i32] = &[1495, 1, 2];
pub const SAVE_WIRED: &[i32] = &[1505, 1513, 1, 2];
pub const LOAD_WIRED: &[i32] = &[1023, 1, 2];
pub const STATS_WIRED: &[i32] = &[1453, 1520, 1522, 1519, 1524, 1521, 1523];
pub const SCHEDULE_WIRED: &[i32] = &[
    1594, 1583, 1584, 1585, 1586, 1587, 1218, 1216, 1595, 1596, 1040, 1062, 1057, 1066, 1069, 1222,
    1223, 1224, 1225, 1226, 1227, 1271, 1228, 1235, 1443, 1590, 1591, 1592, 1, 2,
];

fn tip(msg: impl Into<String>) -> Act {
    Act::Open {
        tpl: &layouts::D147,
        title: "WDM".into(),
        modal: true,
        logic: Box::new(super::Tip::new(msg)),
    }
}

fn question(text: impl Into<String>, f: impl FnOnce(&mut AppCore, bool) + 'static) -> Act {
    Act::Open {
        tpl: &layouts::D391,
        title: "WDM Grabber".into(),
        modal: true,
        logic: Box::new(super::Question::new(text, f)),
    }
}

// ------------------------------------------------------------- filters

/// D244: the include or exclude filter list.
pub struct FiltersDlg {
    include: bool,
    s: Option<Session>,
    changed: Rc<Cell<bool>>,
}

impl FiltersDlg {
    pub fn new(include: bool, s: Session) -> Self {
        FiltersDlg {
            include,
            s: Some(s),
            changed: Rc::new(Cell::new(false)),
        }
    }

    /// Without a wizard (dev opener, gallery).
    pub fn new_direct(include: bool) -> Self {
        FiltersDlg {
            include,
            s: None,
            changed: Rc::new(Cell::new(false)),
        }
    }

    fn list(&self, core: &AppCore) -> Vec<GrabFilter> {
        let g = &core.settings.grabber;
        if self.include {
            g.include_filters.clone()
        } else {
            g.exclude_filters.clone()
        }
    }

    fn fill(&self, d: &mut DlgCtx, core: &AppCore) {
        let sel = d.lv_sel(1023);
        d.lv_clear(1023);
        for (i, f) in self.list(core).iter().enumerate() {
            d.lv_row(1023, i as i32, &[&f.name, &f.mask]);
        }
        d.lv_set_sel(1023, sel);
        self.gates(d);
    }

    fn gates(&self, d: &mut DlgCtx) {
        let on = d.lv_sel(1023) >= 0;
        d.enable(1424, on);
        d.enable(1425, on);
    }

    fn open_filter(&self, edit: Option<usize>) -> Act {
        Act::Open {
            tpl: &layouts::D245,
            title: "Filter".into(),
            modal: true,
            logic: Box::new(FilterDlg {
                include: self.include,
                edit,
                done: self.changed.clone(),
            }),
        }
    }
}

impl DialogLogic for FiltersDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.lv_col(1023, 0, "Filter name", 130);
        d.lv_col(1023, 1, "Mask", -2);
        self.fill(d, core);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Notify { id: 1023, code, .. } if code == crate::dlgrt::LVN_ITEMCHANGED => {
                self.gates(d)
            }
            DEvent::Notify { id: 1023, code, .. } if code == crate::dlgrt::NM_DBLCLK => {
                let i = d.lv_sel(1023);
                if i >= 0 {
                    return self.open_filter(Some(i as usize));
                }
            }
            DEvent::Cmd { id: 1423, .. } => return self.open_filter(None),
            DEvent::Cmd { id: 1424, .. } => {
                let i = d.lv_sel(1023);
                if i >= 0 {
                    return self.open_filter(Some(i as usize));
                }
            }
            DEvent::Cmd { id: 1425, .. } => {
                let i = d.lv_sel(1023);
                let g = &mut core.settings.grabber;
                let l = if self.include {
                    &mut g.include_filters
                } else {
                    &mut g.exclude_filters
                };
                if i >= 0
                    && (i as usize) < l.len()
                    && !(self.include && l[i as usize].name == wdm::grabber::ALL_FILES)
                {
                    l.remove(i as usize);
                    core.save_state();
                    d.lv_set_sel(1023, -1);
                    self.fill(d, core);
                }
            }
            DEvent::Cmd { id: 1 | 2, .. } => {
                if let Some(s) = &self.s {
                    s.borrow_mut().reloaded = true;
                }
                return Act::Close;
            }
            _ => {}
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        if self.changed.replace(false) {
            self.fill(d, core);
        }
        Act::None
    }
}

/// D245: one filter's name and mask.
pub struct FilterDlg {
    include: bool,
    edit: Option<usize>,
    done: Rc<Cell<bool>>,
}

impl FilterDlg {
    pub fn new_direct() -> Self {
        FilterDlg {
            include: true,
            edit: None,
            done: Rc::new(Cell::new(false)),
        }
    }
}

impl DialogLogic for FilterDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let g = &core.settings.grabber;
        let l = if self.include {
            &g.include_filters
        } else {
            &g.exclude_filters
        };
        if let Some(f) = self.edit.and_then(|i| l.get(i)) {
            d.set_txt(1428, &f.name);
            d.set_txt(1040, &f.mask);
        }
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                let name = d.txt(1428).trim().to_string();
                let mask = d.txt(1040).trim().to_string();
                if name.is_empty() {
                    return tip("Please fill the filter name");
                }
                if mask.is_empty() {
                    return tip("Please fill the mask");
                }
                let g = &mut core.settings.grabber;
                let l = if self.include {
                    &mut g.include_filters
                } else {
                    &mut g.exclude_filters
                };
                let clash = l
                    .iter()
                    .enumerate()
                    .any(|(i, f)| f.name.eq_ignore_ascii_case(&name) && Some(i) != self.edit);
                if clash {
                    return tip(format!("The filter with \"{name}\" name already exists. Please choose another name."));
                }
                match self.edit.and_then(|i| l.get_mut(i)) {
                    Some(f) => *f = GrabFilter::new(&name, &mask),
                    None => l.push(GrabFilter::new(&name, &mask)),
                }
                core.save_state();
                self.done.set(true);
                Act::Close
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}

// ------------------------------------------------------------- settings

/// D262: Settings of WDM Grabber.
pub struct GrabSettings;

impl DialogLogic for GrabSettings {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let g = &core.settings.grabber;
        d.set_txt(1465, &g.explore_n.to_string());
        d.set_txt(1040, &g.download_n.to_string());
        d.set_chk(1573, g.ie_cache);
        // WDM has no Internet Explorer cache to look in.
        d.enable(1573, false);
        d.set_chk(1518, g.link_text_desc);
        d.set_chk(1813, g.advanced);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                let ok = |t: String| {
                    t.trim()
                        .parse::<u32>()
                        .ok()
                        .filter(|n| (1..=10).contains(n))
                };
                let Some(ex) = ok(d.txt(1465)) else {
                    return tip("Invalid number of files explored at the same time. Please set a correct number.");
                };
                let Some(dl) = ok(d.txt(1040)) else {
                    return tip("Invalid number of files downloaded at the same time. Please set a correct number.");
                };
                let g = &mut core.settings.grabber;
                g.explore_n = ex;
                g.download_n = dl;
                g.link_text_desc = d.chk(1518);
                g.advanced = d.chk(1813);
                core.save_state();
                Act::Close
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}

// ------------------------------------------------------------- template

/// D268: "Save current settings as a template".
pub struct TemplateName {
    s: Option<Session>,
}

impl TemplateName {
    pub fn new(s: Session) -> Self {
        TemplateName { s: Some(s) }
    }

    pub fn new_direct() -> Self {
        TemplateName { s: None }
    }
}

impl DialogLogic for TemplateName {
    fn init(&mut self, _d: &mut DlgCtx, _core: &mut AppCore) {}

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                let name = d.txt(1495).trim().to_string();
                let p = self
                    .s
                    .as_ref()
                    .map(|s| s.borrow().project.clone())
                    .unwrap_or_default();
                if wdm::grabber::template_reserved(&name) {
                    return tip(
                        "This name is reserved. Please select another name for your template.",
                    );
                }
                if core.grab_template_exists(&name) {
                    let sess = self.s.clone();
                    return Act::CloseThenOpen {
                        tpl: &layouts::D391,
                        title: "WDM Grabber".into(),
                        modal: true,
                        logic: Box::new(super::Question::new(
                            "The template with such name already exists. Do you want to replace the template?",
                            move |core, yes| {
                                if yes {
                                    let _ = core.grab_save_template(&name, &p);
                                    if let Some(s) = sess {
                                        s.borrow_mut().reloaded = true;
                                    }
                                }
                            },
                        )),
                    };
                }
                match core.grab_save_template(&name, &p) {
                    Ok(()) => {
                        if let Some(s) = &self.s {
                            s.borrow_mut().reloaded = true;
                        }
                        Act::Close
                    }
                    Err(e) => tip(e),
                }
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}

// ------------------------------------------------------------- save

/// D269: Saving the project of WDM Grabber.
pub struct SaveProject {
    s: Option<Session>,
}

impl SaveProject {
    pub fn new(s: Session) -> Self {
        SaveProject { s: Some(s) }
    }

    pub fn new_direct() -> Self {
        SaveProject { s: None }
    }
}

impl DialogLogic for SaveProject {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let name = self
            .s
            .as_ref()
            .map(|s| s.borrow().project.name.clone())
            .unwrap_or_default();
        d.set_txt(1505, &name);
        d.set_chk(1513, core.settings.grabber.skip_name_prompt);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                let name = d.txt(1505).trim().to_string();
                if name.is_empty() {
                    return tip("Please select the project name!");
                }
                let Some(s) = self.s.clone() else {
                    return Act::Close;
                };
                let current = s.borrow().project.name.clone();
                let saved_as_current = core
                    .grab_projects()
                    .iter()
                    .any(|p| p.name.eq_ignore_ascii_case(&current))
                    && current.eq_ignore_ascii_case(&name);
                if !saved_as_current && core.grab_name_taken(&name) {
                    return tip(format!("The project with \"{name}\" name already exists. Please select another name."));
                }
                core.settings.grabber.skip_name_prompt = d.chk(1513);
                let mut p = s.borrow().full_project();
                p.name = name.clone();
                match core.grab_save_project(&mut p) {
                    Ok(()) => {
                        let mut ss = s.borrow_mut();
                        ss.project.name = name;
                        ss.project.saved_at = p.saved_at;
                        ss.dirty = false;
                        Act::Close
                    }
                    Err(e) => tip(e),
                }
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}

// ------------------------------------------------------------- load

const POP_OPEN: i32 = 1;
const POP_RENAME: i32 = 40001;
const POP_DELETE: i32 = 40002;
const POP_SCHEDULE: i32 = 40003;

/// D270: Load project.
pub struct LoadProject {
    s: Option<Session>,
    names: Vec<String>,
    changed: Rc<Cell<bool>>,
    checked_empty: bool,
}

impl LoadProject {
    pub fn new(s: Session) -> Self {
        LoadProject {
            s: Some(s),
            names: vec![],
            changed: Rc::new(Cell::new(false)),
            checked_empty: false,
        }
    }

    pub fn new_direct() -> Self {
        LoadProject {
            s: None,
            names: vec![],
            changed: Rc::new(Cell::new(false)),
            checked_empty: true,
        }
    }

    fn fill(&mut self, d: &mut DlgCtx, core: &AppCore) {
        d.lv_clear(1023);
        self.names.clear();
        for (i, p) in core.grab_projects().iter().enumerate() {
            d.lv_row(1023, i as i32, &[&p.name, &p.start]);
            self.names.push(p.name.clone());
        }
    }

    fn selected(&self, d: &DlgCtx) -> Option<String> {
        let i = d.lv_sel(1023);
        (i >= 0)
            .then(|| self.names.get(i as usize).cloned())
            .flatten()
    }

    fn open(&mut self, d: &DlgCtx, core: &mut AppCore) -> Act {
        let Some(name) = self.selected(d) else {
            return tip("Please select the project name!");
        };
        match (core.grab_load_project(&name), &self.s) {
            (Some(p), Some(s)) => {
                s.borrow_mut().load(core, p);
                Act::Close
            }
            (Some(_), None) => Act::Close,
            (None, _) => tip(
                "Cannot open the project. Some of project files have been corrupted or deleted.",
            ),
        }
    }
}

impl DialogLogic for LoadProject {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.lv_col(1023, 0, "Project name", 120);
        d.lv_col(1023, 1, "Start page/address", -2);
        self.fill(d, core);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Notify { id: 1023, code, .. } if code == crate::dlgrt::NM_DBLCLK => {
                return self.open(d, core)
            }
            DEvent::Notify { id: 1023, code, .. } if code == crate::dlgrt::NM_RCLICK => {
                let item = |text: &str, id: i32| Entry::Item {
                    text: text.into(),
                    accel: String::new(),
                    enabled: true,
                    checked: false,
                    id: id as usize,
                };
                d.open_popup(vec![
                    item("Open project", POP_OPEN),
                    item("Rename project", POP_RENAME),
                    item("Delete project", POP_DELETE),
                    Entry::Sep,
                    item("Schedule project", POP_SCHEDULE),
                ]);
            }
            DEvent::Cmd { id: POP_OPEN, .. } => return self.open(d, core),
            DEvent::Cmd { id: POP_RENAME, .. } => {
                let Some(old) = self.selected(d) else {
                    return tip("Please select the project name!");
                };
                let changed = self.changed.clone();
                let o = old.clone();
                return Act::Open {
                    tpl: &layouts::D310,
                    title: "Rename project".into(),
                    modal: true,
                    logic: Box::new(super::Prompt::new("Project name", &old, move |core, v| {
                        if core.grab_rename_project(&o, &v).is_ok() {
                            changed.set(true);
                        }
                    })),
                };
            }
            DEvent::Cmd { id: POP_DELETE, .. } => {
                let Some(name) = self.selected(d) else {
                    return tip("Please select the project name!");
                };
                let changed = self.changed.clone();
                return question(
                    format!("Do you want to delete the \"{name}\" grabber project?"),
                    move |core, yes| {
                        if yes && core.grab_delete_project(&name).is_ok() {
                            changed.set(true);
                        }
                    },
                );
            }
            DEvent::Cmd {
                id: POP_SCHEDULE, ..
            } => {
                let Some(name) = self.selected(d) else {
                    return tip("Please select the project name!");
                };
                let running = core.grab_bg_running();
                if running.iter().any(|r| r.eq_ignore_ascii_case(&name)) {
                    return tip("Please close the running grabber project at first.");
                }
                return Act::Open {
                    tpl: &layouts::D284,
                    title: "Schedule the grabber project".into(),
                    modal: true,
                    logic: Box::new(ScheduleDlg::new(name, None)),
                };
            }
            DEvent::Cmd { id: 2, .. } => return Act::Close,
            _ => {}
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        if !self.checked_empty {
            self.checked_empty = true;
            if self.names.is_empty() {
                return Act::CloseThenOpen {
                    tpl: &layouts::D147,
                    title: "WDM".into(),
                    modal: true,
                    logic: Box::new(super::Tip::new(
                        "There are no saved projects of WDM grabber",
                    )),
                };
            }
        }
        if self.changed.replace(false) {
            self.fill(d, core);
        }
        Act::None
    }
}

// ------------------------------------------------------------- stats

/// D271: WDM Grabber Statistics (modeless, live).
pub struct Stats {
    owner: Option<(Weak<Cell<bool>>, Session)>,
    version: Option<(u64, u64)>,
}

impl Stats {
    pub(super) fn new(s: Session, owner: Weak<Cell<bool>>) -> Self {
        Stats {
            owner: Some((owner, s)),
            version: None,
        }
    }

    pub fn new_direct() -> Self {
        Stats {
            owner: None,
            version: None,
        }
    }
}

impl DialogLogic for Stats {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.set_txt(1453, "Stopped");
        self.tick(d, core);
    }

    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, _core: &mut AppCore) -> Act {
        let Some((owner, session)) = &self.owner else {
            return Act::None;
        };
        let Some(raise) = owner.upgrade() else {
            return Act::Close;
        };
        if raise.replace(false) {
            d.raise = true;
        }
        let session = session.borrow();
        let Some(run) = &session.run else {
            return Act::None;
        };
        let version = (session.project_generation, run.version());
        if self.version == Some(version) {
            return Act::None;
        }
        self.version = Some(version);
        let st = run.snapshot();
        let n = &st.stats;
        d.set_txt(1453, st.status.label());
        for (id, val) in [
            (1520, n.simple),
            (1522, n.advanced),
            (1519, n.total),
            (1524, n.explored),
            (1521, n.matched),
            (1523, n.downloaded),
        ] {
            d.set_txt(id, &val.to_string());
        }
        Act::None
    }
}

// ------------------------------------------------------------- schedule

const DAYS: [i32; 7] = [1062, 1057, 1066, 1069, 1222, 1223, 1224];

/// D284: Schedule a saved grabber project by name.
pub struct ScheduleDlg {
    name: String,
    s: Option<Session>,
}

impl ScheduleDlg {
    pub fn new(name: String, s: Option<Session>) -> Self {
        ScheduleDlg { name, s }
    }

    fn gates(d: &mut DlgCtx) {
        let periodic = d.chk(1584);
        let start = d.chk(1218);
        d.enable(1216, start);
        d.enable(1595, periodic);
        let every = periodic && d.chk(1595);
        d.enable(1596, every);
        d.enable(1040, every);
        for id in DAYS {
            d.enable(id, periodic);
        }
        let stop = d.chk(1225);
        d.enable(1226, stop);
        let off = d.chk(1228);
        d.enable(1235, off);
        d.enable(1443, off);
        let open = d.chk(1590);
        d.enable(1591, open);
        d.enable(1592, open);
    }
}

impl DialogLogic for ScheduleDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let sc = core
            .grab_projects()
            .into_iter()
            .find(|p| p.name.eq_ignore_ascii_case(&self.name))
            .map(|p| p.schedule)
            .unwrap_or_default();
        d.set_txt(1594, &self.name);
        d.set_chk(1583, !sc.periodic);
        d.set_chk(1584, sc.periodic);
        d.set_chk(1585, sc.action == GrabAction::ExploreOnly);
        d.set_chk(1586, sc.action == GrabAction::ExploreAndDownload);
        d.set_chk(1587, sc.action == GrabAction::DownloadChecked);
        let now = wdm::util::now_ts();
        d.set_chk(1218, sc.start_on);
        d.dtp_set(1216, &ldt_from_secs(core, sc.start_at.unwrap_or(now)));
        d.set_chk(1595, sc.every_on);
        d.set_txt(1596, &sc.every_h.to_string());
        d.set_txt(1040, &sc.every_m.to_string());
        for id in [1219, 1221, 1599, 1220] {
            d.show(id, false);
        }
        for (i, id) in DAYS.into_iter().enumerate() {
            d.set_chk(id, sc.days[i]);
        }
        d.set_chk(1225, sc.stop_on);
        d.dtp_set(1226, &ldt_from_secs(core, sc.stop_at.unwrap_or(now)));
        d.set_chk(1271, sc.exit_when_done);
        d.set_chk(1228, sc.shutdown_when_done);
        d.set_chk(1235, sc.force);
        // Nothing to hang up: no dial-up connections.
        d.enable(1227, false);
        d.combo_clear(1443);
        for t in ["Shut down", "Restart", "Stand by", "Hibernate"] {
            d.combo_add(1443, t);
        }
        d.combo_sel(1443, sc.power_action.min(3) as i32);
        d.set_chk(1590, sc.open_file.is_some());
        d.set_txt(1591, sc.open_file.as_deref().unwrap_or(""));
        Self::gates(d);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        let DEvent::Cmd { id, .. } = ev else {
            return Act::None;
        };
        match id {
            1583 | 1584 | 1218 | 1595 | 1225 | 1228 | 1590 => Self::gates(d),
            1592 => {
                if let Some(f) = rfd::FileDialog::new()
                    .set_title("Open the following file when done")
                    .pick_file()
                {
                    d.set_txt(1591, &f.to_string_lossy());
                }
            }
            1 => {
                let Some(mut p) = core
                    .grab_projects()
                    .into_iter()
                    .find(|p| p.name.eq_ignore_ascii_case(&self.name))
                else {
                    return tip("Please select the project name!");
                };
                let mut days = [false; 7];
                for (i, id) in DAYS.into_iter().enumerate() {
                    days[i] = d.chk(id);
                }
                let start_on = d.chk(1218);
                let every_on = d.chk(1584) && d.chk(1595);
                p.schedule = GrabSchedule {
                    enabled: start_on || every_on,
                    periodic: d.chk(1584),
                    action: if d.chk(1585) {
                        GrabAction::ExploreOnly
                    } else if d.chk(1587) {
                        GrabAction::DownloadChecked
                    } else {
                        GrabAction::ExploreAndDownload
                    },
                    start_on,
                    start_at: Some(secs_from_ldt(core, &d.dtp_get(1216))),
                    every_on,
                    every_h: d.txt(1596).trim().parse().unwrap_or(0),
                    every_m: d.txt(1040).trim().parse().unwrap_or(0),
                    days,
                    stop_on: d.chk(1225),
                    stop_at: Some(secs_from_ldt(core, &d.dtp_get(1226))),
                    exit_when_done: d.chk(1271),
                    shutdown_when_done: d.chk(1228),
                    power_action: d.combo_cur(1443).max(0) as u8,
                    force: d.chk(1235),
                    open_file: d
                        .chk(1590)
                        .then(|| d.txt(1591))
                        .filter(|f| !f.trim().is_empty()),
                    last_run: None,
                };
                let sched = p.schedule.clone();
                if let Err(e) = core.grab_save_project(&mut p) {
                    return tip(e);
                }
                if let Some(s) = &self.s {
                    s.borrow_mut().project.schedule = sched;
                }
                return Act::Close;
            }
            2 => return Act::Close,
            _ => {}
        }
        Act::None
    }
}
