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

//! Site Grabber: the wizard (D239 hosting steps D257, D259, D264, D240,
//! each with an "Advanced >>" half) and the grabber window (D241) with its
//! menu bar, toolbar, views tree and results list. Both windows share one
//! `Session`; Back/Next swap the windows. The crawl is
//! `wdm::grabber` through AppCore; helper dialogs live in `grabber_dlgs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wdm::appcore::AppCore;
use wdm::grabber::crawl::{GrabRun, GrabStatus};
use wdm::grabber::{self, GrabAction, GrabProject, SaveMode, SizeUnit, ALL_FILES, NO_EXCLUDE};
use wdm::layouts::{self, Dlg, K};

use super::grabber_dlgs as gd;
use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx, MenuTitle, TbButton, TvItem};
use crate::winmenu::Entry;

pub const TEMPLATE: u32 = 241;
/// The grabber window's own controls (D241).
pub const WIRED: &[i32] = &[
    1431, 1023, 1429, 1430, 1079, 1504, 1501, 1502, 1503, 1505, 1506,
];
/// The wizard frame (D239).
pub const WIZ_WIRED: &[i32] = &[1487, 1429, 1430, 1079];
pub const STEP1_WIRED: &[i32] = &[
    1411, 1402, 1443, 1470, 1439, 1033, 1041, 1485, 1441, 1070, 1561, 1562,
];
pub const STEP2_WIRED: &[i32] = &[
    1357, 1358, 1204, 1492, 1359, 1031, 1514, 1360, 1468, 1469, 1436,
];
pub const STEP3_WIRED: &[i32] = &[
    1435, 1445, 1406, 1472, 1489, 1494, 1416, 1493, 1565, 1567, 1485, 1474, 1040, 1476, 1070,
];
pub const STEP4_WIRED: &[i32] = &[
    1404, 1405, 1420, 1421, 1437, 1571, 1459, 1485, 1480, 1479, 1443, 1482, 1481, 1444, 1483, 1040,
    1486, 1041,
];

// Menu and toolbar command IDs.
pub const CMD_NEW: i32 = 1458;
pub const CMD_LOAD: i32 = 1438;
pub const CMD_SAVE: i32 = 1442;
pub const CMD_SAVE_TEMPLATE: i32 = 34020;
pub const CMD_RECENT: i32 = 34100;
pub const CMD_CLOSE: i32 = 1079;
pub const CMD_SETTINGS: i32 = 1457;
pub const CMD_SCHEDULE: i32 = 34021;
pub const CMD_HELP: i32 = 57670;
pub const TB_EXPLORE: i32 = 1398;
pub const TB_STOP_EXPLORE: i32 = 1401;
pub const TB_CHECK_ALL: i32 = 1353;
pub const TB_UNCHECK_ALL: i32 = 1354;
pub const TB_DOWNLOAD: i32 = 1432;
pub const TB_STOP_DOWNLOAD: i32 = 1433;
pub const TB_ADD_MAIN: i32 = 1434;
pub const TB_UPDATE: i32 = 34025;
pub const TB_STATS: i32 = 34023;
const TOOLBAR: i32 = 59392;

const NEXT: i32 = 1430;
const BACK: i32 = 1429;

const STEPS: [&str; 4] = [
    "Set start page",
    "Save files to",
    "Set explorer filters",
    "Set file filters",
];

fn pages() -> [&'static Dlg; 4] {
    [
        &layouts::D257,
        &layouts::D259,
        &layouts::D264,
        &layouts::D240,
    ]
}

/// What the wizard and the grabber window share.
pub struct GrabSession {
    /// The wizard's settings (the run keeps its own copy and results).
    pub project: GrabProject,
    pub run: Option<GrabRun>,
    pub step: usize,
    /// "Advanced >>" open, per step.
    pub adv: [bool; 4],
    /// Unsaved settings or results.
    pub dirty: bool,
    /// A child dialog replaced the project (Load, New).
    pub reloaded: bool,
    /// After a load: show the grabber window (the project has results).
    pub open_explorer: bool,
    /// The save-on-close question was answered: close now.
    pub close: bool,
    /// The Update-all question was answered Yes.
    pub update_all: bool,
    /// A window-level request opened from a callback (schedule after a save).
    pub want_schedule: bool,
    requested_project: Option<String>,
    pub(super) project_generation: u64,
}

pub type Session = Rc<RefCell<GrabSession>>;

pub fn new_session(core: &AppCore, start: &str) -> Session {
    Rc::new(RefCell::new(GrabSession {
        project: core.grab_new_project(start),
        run: None,
        step: 0,
        adv: [false; 4],
        dirty: false,
        reloaded: false,
        open_explorer: false,
        close: false,
        update_all: false,
        want_schedule: false,
        requested_project: None,
        project_generation: 0,
    }))
}

impl GrabSession {
    /// The project with its latest results (from the run when there is one).
    pub fn full_project(&self) -> GrabProject {
        wdm::appcore::grab::project_snapshot(&self.project, self.run.as_ref())
    }

    /// Replace the project (Load / New) with a fresh idle run over it.
    pub fn load(&mut self, core: &AppCore, p: GrabProject) {
        if let Some(r) = &self.run {
            r.stop_exploring();
            r.stop_downloading();
        }
        let has_results = !p.results.files.is_empty();
        self.run = has_results.then(|| core.grab_open(p.clone()));
        self.project = p;
        self.project_generation = self.project_generation.wrapping_add(1);
        self.step = 0;
        self.dirty = false;
        self.reloaded = true;
        self.open_explorer = has_results;
    }
}

fn switch_requested_project(s: &Session, core: &mut AppCore) -> Option<Act> {
    let name = s.borrow_mut().requested_project.take()?;
    let current = s.borrow();
    if current.project.saved_at != 0 && current.project.name.eq_ignore_ascii_case(&name) {
        return None;
    }
    let confirm = current.dirty || current.run.as_ref().is_some_and(GrabRun::is_busy);
    drop(current);
    let session = s.clone();
    let load = move |core: &mut AppCore, yes: bool| {
        if yes {
            if let Some(p) = core.grab_load_project(&name) {
                session.borrow_mut().load(core, p);
            }
        }
    };
    if confirm {
        Some(question(
            crate::language::text(core.settings.desktop_language, "Stop work on this project and discard unsaved changes to open the selected project?"),
            load,
        ))
    } else {
        load(core, true);
        None
    }
}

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

/// The grabber windows' menu bar.
fn menubar(core: &AppCore) -> Vec<MenuTitle> {
    let item = |text: &str, id: i32| Entry::Item {
        text: text.into(),
        accel: String::new(),
        enabled: true,
        checked: false,
        id: id as usize,
    };
    let recent: Vec<Entry> = core
        .settings
        .grabber
        .recent
        .iter()
        .enumerate()
        .map(|(i, n)| item(&format!("&{} {}", i + 1, n), CMD_RECENT + i as i32))
        .collect();
    vec![
        MenuTitle {
            text: "&Project".into(),
            entries: vec![
                item("&New", CMD_NEW),
                item("&Load...", CMD_LOAD),
                item("&Save", CMD_SAVE),
                item("Save current settings as a &template", CMD_SAVE_TEMPLATE),
                Entry::Sep,
                Entry::Sub {
                    text: "&Recent Projects".into(),
                    enabled: !recent.is_empty(),
                    children: recent,
                },
                Entry::Sep,
                item("&Close", CMD_CLOSE),
            ],
        },
        MenuTitle {
            text: "&Options".into(),
            entries: vec![
                item("&Grabber Settings", CMD_SETTINGS),
                item("&Schedule the project", CMD_SCHEDULE),
            ],
        },
        MenuTitle {
            text: "&Help".into(),
            entries: vec![item("Site &Grabber help", CMD_HELP)],
        },
    ]
}

/// Menu commands both windows share; `None` = not a shared command.
fn shared_menu(s: &Session, core: &mut AppCore, id: i32) -> Option<Act> {
    match id {
        CMD_NEW => {
            let p = core.grab_new_project("");
            s.borrow_mut().load(core, p);
            s.borrow_mut().open_explorer = false;
            Some(Act::None)
        }
        CMD_LOAD => Some(Act::Open {
            tpl: &layouts::D270,
            title: "Load project".into(),
            modal: true,
            logic: Box::new(gd::LoadProject::new(s.clone())),
        }),
        CMD_SAVE => Some(save_project(s, core)),
        CMD_SAVE_TEMPLATE => Some(Act::Open {
            tpl: &layouts::D268,
            title: "Template Name".into(),
            modal: true,
            logic: Box::new(gd::TemplateName::new(s.clone())),
        }),
        CMD_SETTINGS => Some(Act::Open {
            tpl: &layouts::D262,
            title: "Settings of WDM Grabber".into(),
            modal: true,
            logic: Box::new(gd::GrabSettings),
        }),
        CMD_SCHEDULE => Some(schedule(s, core)),
        CMD_HELP => Some(Act::Open {
            tpl: &super::HELP_TOPIC,
            title: super::HelpTopic::Grabber.title().into(),
            modal: true,
            logic: Box::new(super::HelpTopic::Grabber),
        }),
        _ if (CMD_RECENT..CMD_RECENT + 8).contains(&id) => {
            let name = core
                .settings
                .grabber
                .recent
                .get((id - CMD_RECENT) as usize)
                .cloned()?;
            match core.grab_load_project(&name) {
                Some(p) => {
                    s.borrow_mut().load(core, p);
                    Some(Act::None)
                }
                None => Some(tip("Cannot open the project. Some of project files have been corrupted or deleted.")),
            }
        }
        _ => None,
    }
}

/// Project -> Save: the name dialog (D269) unless it is turned off and
/// the name is unique.
pub fn save_project(s: &Session, core: &mut AppCore) -> Act {
    let name = s.borrow().project.name.clone();
    let mine = core
        .grab_projects()
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&name));
    if core.settings.grabber.skip_name_prompt
        && (mine || !core.grab_name_taken(&name))
        && !name.is_empty()
    {
        let mut p = s.borrow().full_project();
        return match core.grab_save_project(&mut p) {
            Ok(()) => {
                let mut ss = s.borrow_mut();
                ss.project.saved_at = p.saved_at;
                ss.dirty = false;
                Act::None
            }
            Err(e) => tip(e),
        };
    }
    Act::Open {
        tpl: &layouts::D269,
        title: "Saving the project of WDM Grabber".into(),
        modal: true,
        logic: Box::new(gd::SaveProject::new(s.clone())),
    }
}

/// Options -> Schedule the project (it must be saved first).
fn schedule(s: &Session, core: &mut AppCore) -> Act {
    let name = s.borrow().project.name.clone();
    if !core
        .grab_projects()
        .iter()
        .any(|p| p.name.eq_ignore_ascii_case(&name))
    {
        let sess = s.clone();
        return question(
            "To use project scheduler you should save the project at first. Save the project now?",
            move |core, yes| {
                if yes {
                    let mut p = sess.borrow().full_project();
                    if core.grab_save_project(&mut p).is_ok() {
                        let mut ss = sess.borrow_mut();
                        ss.dirty = false;
                        ss.want_schedule = true;
                    }
                }
            },
        );
    }
    Act::Open {
        tpl: &layouts::D284,
        title: "Schedule the grabber project".into(),
        modal: true,
        logic: Box::new(gd::ScheduleDlg::new(name, Some(s.clone()))),
    }
}

/// Ask to save, then close (both windows).
fn close_flow(s: &Session) -> Act {
    if s.borrow().dirty {
        let sess = s.clone();
        return question("Save the grabber project?", move |core, yes| {
            if yes {
                let mut p = sess.borrow().full_project();
                let _ = core.grab_save_project(&mut p);
                sess.borrow_mut().dirty = false;
            }
            sess.borrow_mut().close = true;
        });
    }
    s.borrow_mut().close = true;
    Act::None
}

/// The closing work: stop the run and add checked files when asked.
fn finish_close(s: &Session, core: &mut AppCore) -> Act {
    let p = s.borrow().full_project();
    if let Some(r) = &s.borrow().run {
        r.stop_exploring();
        r.stop_downloading();
    }
    core.grab_close(&p);
    Act::Close
}

// ---------------------------------------------------------------- wizard

/// D239 plus the four step pages.
pub struct GrabWizard {
    s: Session,
    pages: [usize; 4],
    shown_step: usize,
    /// The start page step 3's "main domain" box was last set for.
    start_seen: String,
}

impl GrabWizard {
    pub fn new(s: Session) -> Self {
        let start_seen = s.borrow().project.start.clone();
        GrabWizard {
            s,
            pages: [0; 4],
            shown_step: usize::MAX,
            start_seen,
        }
    }

    /// Show the current step: page, title, Back/Next, Advanced half.
    fn show_step(&mut self, d: &mut DlgCtx) {
        let (step, adv) = {
            let s = self.s.borrow();
            (s.step, s.adv[s.step])
        };
        d.select_page(step);
        d.set_title(&format!(
            "WDM Site Grabber. Step {} --- {}",
            step + 1,
            STEPS[step]
        ));
        d.enable(BACK, step > 0 || self.s.borrow().run.is_some());
        d.enable(NEXT, true);
        let has_adv = step != 1;
        let open = has_adv && adv;
        if has_adv {
            let mut page = d.at(self.pages[step]);
            page.set_txt(1485, if open { "Advanced <<" } else { "Advanced >>" });
            // The advanced section begins below the divider at 176-177 du;
            // collapsing only the window leaves these controls over the footer.
            for ctl in pages()[step].ctls.iter().filter(|ctl| ctl.y > 177) {
                page.show(ctl.id, open);
            }
        }
        let dy = if open { 92 } else { 0 };
        d.move_ctl(0, 1487, 7, 183 + dy, 392, 1);
        d.move_ctl(0, BACK, 155, 190 + dy, 60, 14);
        d.move_ctl(0, NEXT, 221, 190 + dy, 60, 14);
        d.move_ctl(0, 1079, 324, 190 + dy, 60, 14);
        // Move the bottom edge with the footer, including on a DPI change.
        d.set_extra_h_du(dy - 92);
        self.shown_step = step;
    }

    fn fill_all(&self, d: &mut DlgCtx, core: &AppCore) {
        let p = self.s.borrow().project.clone();
        self.fill1(d, core, &p);
        self.fill2(d, core, &p);
        self.fill3(d, &p);
        self.fill4(d, core, &p);
    }

    fn fill1(&self, d: &mut DlgCtx, core: &AppCore, p: &GrabProject) {
        let mut v = d.at(self.pages[0]);
        v.set_txt(1411, &p.name);
        v.set_txt(1402, &p.start);
        v.combo_clear(1443);
        for t in core.grab_template_names() {
            v.combo_add(1443, &t);
        }
        v.combo_sel(1443, p.template as i32);
        v.set_chk(1439, p.auth.use_auth);
        v.set_txt(1033, &p.auth.user);
        v.set_txt(1041, &p.auth.pass);
        v.set_chk(1441, p.auth.manual);
        v.set_txt(1070, &p.auth.manual_url);
        v.set_chk(1561, p.auth.skip_logout);
        v.set_txt(1562, &p.auth.logout);
        // End the scope borrow before gates1 re-borrows the dialog.
        #[allow(clippy::drop_non_drop)]
        drop(v);
        self.gates1(d);
    }

    fn gates1(&self, d: &mut DlgCtx) {
        let mut v = d.at(self.pages[0]);
        let a = v.chk(1439);
        for id in [1184, 1033, 1186, 1041] {
            v.enable(id, a);
        }
        let m = v.chk(1441);
        v.enable(1070, m);
        let l = v.chk(1561);
        v.enable(1562, l);
    }

    fn read1(&self, d: &mut DlgCtx, p: &mut GrabProject) {
        let v = d.at(self.pages[0]);
        p.name = v.txt(1411).trim().to_string();
        p.start = v.txt(1402).trim().to_string();
        p.auth.use_auth = v.chk(1439);
        p.auth.user = v.txt(1033);
        p.auth.pass = v.txt(1041);
        p.auth.manual = v.chk(1441);
        p.auth.manual_url = v.txt(1070).trim().to_string();
        p.auth.skip_logout = v.chk(1561);
        p.auth.logout = v.txt(1562).trim().to_string();
    }

    fn fill2(&self, d: &mut DlgCtx, core: &AppCore, p: &GrabProject) {
        let mut v = d.at(self.pages[1]);
        v.set_chk(1357, p.save.mode == SaveMode::ByCategory);
        v.set_chk(1358, p.save.mode == SaveMode::OneCategory);
        v.set_chk(1359, p.save.mode == SaveMode::Folder);
        v.combo_clear(1204);
        for c in &core.settings.categories {
            v.combo_add(1204, &c.name);
        }
        let ci = core
            .settings
            .categories
            .iter()
            .position(|c| c.name.eq_ignore_ascii_case(&p.save.category))
            .unwrap_or(0);
        v.combo_sel(1204, ci as i32);
        let folder = if p.save.folder.is_empty() {
            core.settings.download_dir.to_string_lossy().into_owned()
        } else {
            p.save.folder.clone()
        };
        v.set_txt(1031, &folder);
        v.set_chk(1514, p.save.relative);
        v.set_chk(1468, p.save.convert_links);
        v.set_chk(1469, p.save.overwrite);
        v.set_chk(1436, p.save.add_on_close);
        // End the scope borrow before gates2 re-borrows the dialog.
        #[allow(clippy::drop_non_drop)]
        drop(v);
        self.gates2(d, core);
    }

    fn gates2(&self, d: &mut DlgCtx, core: &AppCore) {
        let mut v = d.at(self.pages[1]);
        let one = v.chk(1358);
        let folder = v.chk(1359);
        v.enable(1204, one);
        v.enable(1492, one);
        let ci = v.combo_cur(1204).max(0) as usize;
        let dir = core
            .settings
            .categories
            .get(ci)
            .map(|c| {
                c.dir_or(&core.settings.download_dir)
                    .to_string_lossy()
                    .into_owned()
            })
            .unwrap_or_default();
        v.set_txt(1492, &dir);
        for id in [1031, 1514, 1360] {
            v.enable(id, folder);
        }
    }

    fn read2(&self, d: &mut DlgCtx, core: &AppCore, p: &mut GrabProject) {
        let v = d.at(self.pages[1]);
        p.save.mode = if v.chk(1359) {
            SaveMode::Folder
        } else if v.chk(1358) {
            SaveMode::OneCategory
        } else {
            SaveMode::ByCategory
        };
        let ci = v.combo_cur(1204).max(0) as usize;
        if let Some(c) = core.settings.categories.get(ci) {
            p.save.category = c.name.clone();
        }
        p.save.folder = v.txt(1031).trim().to_string();
        p.save.relative = v.chk(1514);
        p.save.convert_links = v.chk(1468);
        p.save.overwrite = v.chk(1469);
        p.save.add_on_close = v.chk(1436);
    }

    fn fill3(&self, d: &mut DlgCtx, p: &GrabProject) {
        let mut v = d.at(self.pages[2]);
        let e = &p.explore;
        v.set_chk(1435, e.whole_site);
        v.set_chk(1445, !e.whole_site);
        v.set_txt(1406, &e.levels.to_string());
        v.set_txt(1472, &e.other_levels.to_string());
        v.set_chk(1494, e.ignore_popups);
        v.set_chk(1416, e.no_parent);
        v.set_chk(1493, e.main_domain);
        v.set_chk(1565, e.process_js);
        v.set_chk(1474, e.only_on);
        v.set_txt(1040, &e.only);
        v.set_chk(1476, e.skip_on);
        v.set_txt(1070, &e.skip);
        // End the scope borrow before gates3 re-borrows the dialog.
        #[allow(clippy::drop_non_drop)]
        drop(v);
        self.gates3(d);
    }

    fn gates3(&self, d: &mut DlgCtx) {
        let mut v = d.at(self.pages[2]);
        let levels = v.chk(1445);
        for id in [1406, 1472, 1490, 1491] {
            v.enable(id, levels);
        }
        let js = v.chk(1565);
        v.enable(1567, js);
        let o = v.chk(1474);
        v.enable(1040, o);
        let k = v.chk(1476);
        v.enable(1070, k);
    }

    fn read3(&self, d: &mut DlgCtx, p: &mut GrabProject) {
        let v = d.at(self.pages[2]);
        let e = &mut p.explore;
        e.whole_site = v.chk(1435);
        e.levels = v.txt(1406).trim().parse().unwrap_or(e.levels).min(100);
        e.other_levels = v
            .txt(1472)
            .trim()
            .parse()
            .unwrap_or(e.other_levels)
            .min(100);
        e.ignore_popups = v.chk(1494);
        e.no_parent = v.chk(1416);
        e.main_domain = v.chk(1493);
        e.process_js = v.chk(1565);
        e.only_on = v.chk(1474);
        e.only = v.txt(1040).trim().to_string();
        e.skip_on = v.chk(1476);
        e.skip = v.txt(1070).trim().to_string();
    }

    fn fill4(&self, d: &mut DlgCtx, core: &AppCore, p: &GrabProject) {
        let g = &core.settings.grabber;
        let mut v = d.at(self.pages[3]);
        v.combo_clear(1404);
        for f in &g.include_filters {
            v.combo_add(1404, &f.label());
        }
        let ii = g
            .include_filters
            .iter()
            .position(|f| f.name == p.files.include)
            .unwrap_or(0);
        v.combo_sel(1404, ii as i32);
        v.combo_clear(1420);
        v.combo_add(1420, NO_EXCLUDE);
        for f in &g.exclude_filters {
            v.combo_add(1420, &f.label());
        }
        let ei = p
            .files
            .exclude
            .as_deref()
            .and_then(|n| g.exclude_filters.iter().position(|f| f.name == n))
            .map(|i| i + 1)
            .unwrap_or(0);
        v.combo_sel(1420, ei as i32);
        let fl = &p.files;
        v.set_chk(1437, fl.this_site_only);
        v.set_chk(1571, fl.hide_dups);
        v.set_chk(1459, fl.start_now);
        v.set_chk(1480, fl.min_on);
        v.set_txt(1479, &fl.min.to_string());
        v.set_chk(1482, fl.max_on);
        v.set_txt(1481, &fl.max.to_string());
        for (id, u) in [(1443, fl.min_unit), (1444, fl.max_unit)] {
            v.combo_clear(id);
            for x in SizeUnit::ALL {
                v.combo_add(id, x.label());
            }
            v.combo_sel(id, u.index() as i32);
        }
        v.set_chk(1483, fl.only_on);
        v.set_txt(1040, &fl.only);
        v.set_chk(1486, fl.skip_on);
        v.set_txt(1041, &fl.skip);
        // End the scope borrow before gates4 re-borrows the dialog.
        #[allow(clippy::drop_non_drop)]
        drop(v);
        self.gates4(d, core);
    }

    fn gates4(&self, d: &mut DlgCtx, core: &AppCore) {
        let mut v = d.at(self.pages[3]);
        let ii = v.combo_cur(1404).max(0) as usize;
        let all = core
            .settings
            .grabber
            .include_filters
            .get(ii)
            .map(|f| f.name == ALL_FILES || f.mask.trim() == "*.*")
            .unwrap_or(true);
        // Exclude filters only apply when the include filter is "All Files".
        v.enable(1420, all);
        v.enable(1421, all);
        let lo = v.chk(1480);
        v.enable(1479, lo);
        v.enable(1443, lo);
        let hi = v.chk(1482);
        v.enable(1481, hi);
        v.enable(1444, hi);
        let o = v.chk(1483);
        v.enable(1040, o);
        let k = v.chk(1486);
        v.enable(1041, k);
    }

    fn read4(&self, d: &mut DlgCtx, core: &AppCore, p: &mut GrabProject) {
        let g = &core.settings.grabber;
        let v = d.at(self.pages[3]);
        let fl = &mut p.files;
        if let Some(f) = g.include_filters.get(v.combo_cur(1404).max(0) as usize) {
            fl.include = f.name.clone();
        }
        let ei = v.combo_cur(1420);
        fl.exclude = (ei > 0)
            .then(|| {
                g.exclude_filters
                    .get(ei as usize - 1)
                    .map(|f| f.name.clone())
            })
            .flatten();
        fl.this_site_only = v.chk(1437);
        fl.hide_dups = v.chk(1571);
        fl.start_now = v.chk(1459);
        fl.min_on = v.chk(1480);
        fl.min = v.txt(1479).trim().parse().unwrap_or(fl.min);
        fl.min_unit = SizeUnit::ALL[(v.combo_cur(1443).max(0) as usize).min(3)];
        fl.max_on = v.chk(1482);
        fl.max = v.txt(1481).trim().parse().unwrap_or(fl.max);
        fl.max_unit = SizeUnit::ALL[(v.combo_cur(1444).max(0) as usize).min(3)];
        fl.only_on = v.chk(1483);
        fl.only = v.txt(1040).trim().to_string();
        fl.skip_on = v.chk(1486);
        fl.skip = v.txt(1041).trim().to_string();
    }

    /// Every page into the session's project.
    fn read_all(&self, d: &mut DlgCtx, core: &AppCore) {
        let mut p = self.s.borrow().project.clone();
        self.read1(d, &mut p);
        self.read2(d, core, &mut p);
        self.read3(d, &mut p);
        self.read4(d, core, &mut p);
        let mut s = self.s.borrow_mut();
        if s.project != p {
            s.dirty = true;
        }
        s.project = p;
    }

    /// Next's checks for the current step; `Some(act)` stops.
    fn validate(&mut self, d: &mut DlgCtx, _core: &mut AppCore) -> Option<Act> {
        let step = self.s.borrow().step;
        let p = self.s.borrow().project.clone();
        match step {
            0 => {
                if p.name.is_empty() {
                    return Some(tip("Please select the project name!"));
                }
                if p.start.is_empty() {
                    return Some(tip("Please enter start page/address"));
                }
                if !p.start.contains("://") {
                    let fixed = format!("http://{}", p.start);
                    self.s.borrow_mut().project.start = fixed.clone();
                    d.at(self.pages[0]).set_txt(1402, &fixed);
                }
                if p.auth.use_auth && p.auth.user.is_empty() {
                    return Some(tip("Please enter login and password or uncheck the \"Use Authorization\" checkbox"));
                }
                if p.auth.manual && p.auth.manual_url.is_empty() {
                    return Some(tip(
                        "Please enter manual login page or uncheck the corresponding checkbox",
                    ));
                }
                if p.auth.skip_logout && p.auth.logout.is_empty() {
                    return Some(tip(
                        "Please enter the logout page or uncheck the corresponding checkbox",
                    ));
                }
                None
            }
            1 if p.save.mode == SaveMode::Folder => {
                let f = p.save.folder.trim().to_string();
                if f.is_empty() {
                    return Some(tip("Please select the folder to save files to"));
                }
                let path = std::path::PathBuf::from(&f);
                if path.is_dir() {
                    return None;
                }
                let sess = self.s.clone();
                Some(question(
                    format!(
                        "The folder \"{f}\" doesn't exist.\r\nDo you want to create the folder?"
                    ),
                    move |_core, yes| {
                        if yes && std::fs::create_dir_all(&path).is_ok() {
                            let mut s = sess.borrow_mut();
                            s.step = 2;
                            s.reloaded = true;
                        }
                    },
                ))
            }
            _ => None,
        }
    }

    /// Finish (Next on step 4): start exploring, show the grabber window.
    fn finish(&mut self, core: &mut AppCore) -> Act {
        {
            let mut s = self.s.borrow_mut();
            let p = s.project.clone();
            match &s.run {
                Some(r) => {
                    r.set_settings(&p);
                    if !r.is_busy() {
                        r.explore(false);
                    }
                }
                None => s.run = Some(core.grab_start(p, GrabAction::ExploreOnly)),
            }
            s.dirty = true;
        }
        Act::CloseThenOpen {
            tpl: &layouts::D241,
            title: "WDM Site Grabber".into(),
            modal: false,
            logic: Box::new(GrabExplorer::new(self.s.clone())),
        }
    }
}

impl DialogLogic for GrabWizard {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.set_menubar(menubar(core));
        for (i, tpl) in pages().into_iter().enumerate() {
            self.pages[i] = d.add_placed_page(tpl, 0, 0);
        }
        self.fill_all(d, core);
        self.show_step(d);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        let (scope, id, code) = match ev {
            DEvent::Cmd { scope, id } => (scope, id, None),
            DEvent::Notify { scope, id, code } => (scope, id, Some(code)),
        };
        let step = self.s.borrow().step;
        if scope == 0 && code.is_none() {
            // Menu commands see the pages' current values.
            self.read_all(d, core);
            match id {
                NEXT => {
                    if let Some(a) = self.validate(d, core) {
                        return a;
                    }
                    if step == 3 {
                        return self.finish(core);
                    }
                    if step == 0 {
                        let start = self.s.borrow().project.start.clone();
                        if start != self.start_seen {
                            self.start_seen = start.clone();
                            let mut p = self.s.borrow().project.clone();
                            p.explore.main_domain = grabber::has_subdomain(&start);
                            self.fill3(d, &p);
                            self.s.borrow_mut().project = p;
                        }
                    }
                    self.s.borrow_mut().step += 1;
                    self.show_step(d);
                    return Act::None;
                }
                BACK => {
                    if step == 0 {
                        // Back to the grabber window of a running project.
                        if self.s.borrow().run.is_some() {
                            return Act::CloseThenOpen {
                                tpl: &layouts::D241,
                                title: "WDM Site Grabber".into(),
                                modal: false,
                                logic: Box::new(GrabExplorer::new(self.s.clone())),
                            };
                        }
                        return Act::None;
                    }
                    self.s.borrow_mut().step -= 1;
                    self.show_step(d);
                    return Act::None;
                }
                CMD_CLOSE | 2 => return close_flow(&self.s),
                _ => {}
            }
            return match shared_menu(&self.s, core, id) {
                Some(a) => a,
                None => Act::None,
            };
        }
        let p = &self.pages;
        if scope == p[0] {
            match (id, code) {
                (1439 | 1441 | 1561, None) => self.gates1(d),
                (1443, Some(c)) if c == crate::dlgrt::CBN_SELCHANGE => {
                    // A template fills steps 2-4 (name and start stay).
                    self.read_all(d, core);
                    let idx = d.at(p[0]).combo_cur(1443).max(0) as usize;
                    let mut pr = self.s.borrow().project.clone();
                    core.grab_apply_template(&mut pr, idx);
                    self.s.borrow_mut().project = pr.clone();
                    self.fill2(d, core, &pr);
                    self.fill3(d, &pr);
                    self.fill4(d, core, &pr);
                }
                (1485, None) => self.toggle_adv(d),
                _ => {}
            }
        } else if scope == p[1] {
            match (id, code) {
                (1357..=1359, None) => self.gates2(d, core),
                (1204, Some(c)) if c == crate::dlgrt::CBN_SELCHANGE => self.gates2(d, core),
                (1360, None) => {
                    if let Some(dir) = rfd::FileDialog::new()
                        .set_title("Choose folder")
                        .pick_folder()
                    {
                        d.at(p[1]).set_txt(1031, &dir.to_string_lossy());
                        self.s.borrow_mut().dirty = true;
                    }
                }
                _ => {}
            }
        } else if scope == p[2] {
            match (id, code) {
                (1435 | 1445 | 1474 | 1476 | 1565, None) => self.gates3(d),
                (1485, None) => self.toggle_adv(d),
                (1489, _) => {
                    return tip(
                        "The start page is level 0, the pages it links to are level 1, the pages they link to are \
                         level 2, and so on. The grabber explores web pages up to the number of levels you set and \
                         lists every file those pages link to. \"Levels on other sites\" counts the same way for \
                         pages on other sites.",
                    )
                }
                (1567, _) => {
                    return tip(
                        "With this option the grabber also follows web addresses written in the pages' scripts. \
                         Scripts often hold addresses of advertising, counters and other sites, so the grabber may \
                         explore many pages you don't need. Turn it on only for sites whose links are made by scripts.",
                    )
                }
                _ => {}
            }
        } else if scope == p[3] {
            match (id, code) {
                (1404, Some(c)) if c == crate::dlgrt::CBN_SELCHANGE => self.gates4(d, core),
                (1480 | 1482 | 1483 | 1486, None) => self.gates4(d, core),
                (1485, None) => self.toggle_adv(d),
                (1405 | 1421, None) => {
                    self.read_all(d, core);
                    return Act::Open {
                        tpl: &layouts::D244,
                        title: "Filters".into(),
                        modal: true,
                        logic: Box::new(gd::FiltersDlg::new(id == 1405, self.s.clone())),
                    };
                }
                _ => {}
            }
        }
        if matches!(
            code,
            Some(
                crate::dlgrt::EN_CHANGE
                    | crate::dlgrt::CBN_SELCHANGE
                    | crate::dlgrt::CBN_EDITCHANGE
            )
        ) || (code.is_none()
            && d.ctl_def(scope, id)
                .is_some_and(|c| matches!(c.k, K::Check | K::AutoCheck | K::Radio | K::AutoRadio)))
        {
            self.s.borrow_mut().dirty = true;
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        if let Some(action) = switch_requested_project(&self.s, core) {
            return action;
        }
        let (close, reloaded, explorer, want_sched) = {
            let s = self.s.borrow();
            (s.close, s.reloaded, s.open_explorer, s.want_schedule)
        };
        if close {
            self.s.borrow_mut().close = false;
            return finish_close(&self.s, core);
        }
        if want_sched {
            self.s.borrow_mut().want_schedule = false;
            return schedule(&self.s, core);
        }
        if reloaded {
            self.s.borrow_mut().reloaded = false;
            if explorer {
                self.s.borrow_mut().open_explorer = false;
                return Act::CloseThenOpen {
                    tpl: &layouts::D241,
                    title: "WDM Site Grabber".into(),
                    modal: false,
                    logic: Box::new(GrabExplorer::new(self.s.clone())),
                };
            }
            d.set_menubar(menubar(core));
            self.fill_all(d, core);
            self.show_step(d);
        }
        if self.shown_step != self.s.borrow().step {
            self.show_step(d);
        }
        Act::None
    }
}

impl GrabWizard {
    fn toggle_adv(&mut self, d: &mut DlgCtx) {
        {
            let mut s = self.s.borrow_mut();
            let st = s.step;
            s.adv[st] = !s.adv[st];
        }
        self.show_step(d);
    }
}

// ---------------------------------------------------------------- window

/// What a tree node shows.
#[derive(Clone, Debug, PartialEq)]
enum Node {
    Thumbs,
    All,
    Empty,
    Page(usize),
    /// Files in a folder: (host with port, directory path).
    Dir(String, String),
}

/// D241: the grabber window.
pub struct GrabExplorer {
    s: Session,
    version: u64,
    nodes: Vec<Node>,
    node: Node,
    /// List row -> file index (None for the "No downloaded files" row).
    rows: Vec<Option<usize>>,
    tree_sig: (usize, usize),
    /// Created on the first tick; the statistics window holds the only weak reference.
    stats_owner: Option<Rc<Cell<bool>>>,
    tick_n: u32,
}

impl GrabExplorer {
    pub fn new(s: Session) -> Self {
        GrabExplorer {
            s,
            version: u64::MAX,
            nodes: vec![],
            node: Node::All,
            rows: vec![],
            tree_sig: (usize::MAX, usize::MAX),
            stats_owner: None,
            tick_n: 0,
        }
    }

    fn run(&self) -> Option<GrabRun> {
        self.s.borrow().run.clone()
    }

    fn open_stats(&mut self) -> Act {
        let owner = self
            .stats_owner
            .get_or_insert_with(|| Rc::new(Cell::new(false)));
        if Rc::weak_count(owner) != 0 {
            owner.set(true);
            return Act::None;
        }
        Act::Open {
            tpl: &layouts::D271,
            title: "WDM Grabber Statistics".into(),
            modal: false,
            logic: Box::new(gd::Stats::new(self.s.clone(), Rc::downgrade(owner))),
        }
    }

    fn toolbar() -> Vec<TbButton> {
        vec![
            TbButton::new(
                TB_EXPLORE,
                egui::include_image!("../../../../res/icons/grabber.png"),
                "Start Exploring",
            ),
            TbButton::new(
                TB_STOP_EXPLORE,
                egui::include_image!("../../../../res/icons/stopq.png"),
                "Stop Exploring",
            ),
            TbButton::sep(),
            TbButton::new(
                TB_CHECK_ALL,
                egui::include_image!("../../../../res/icons/f_done.png"),
                "Check All Files",
            ),
            TbButton::new(
                TB_UNCHECK_ALL,
                egui::include_image!("../../../../res/icons/f_gen.png"),
                "Uncheck All Files",
            ),
            TbButton::new(
                TB_DOWNLOAD,
                egui::include_image!("../../../../res/icons/resume.png"),
                "Start Downloading the checked files",
            ),
            TbButton::new(
                TB_STOP_DOWNLOAD,
                egui::include_image!("../../../../res/icons/stop.png"),
                "Stop downloading the checked files",
            ),
            TbButton::new(
                TB_ADD_MAIN,
                egui::include_image!("../../../../res/icons/add.png"),
                "Add checked files to the main WDM list and to the download queue",
            ),
            TbButton::new(
                TB_UPDATE,
                egui::include_image!("../../../../res/icons/startq.png"),
                "Update all",
            ),
            TbButton::new(
                CMD_SCHEDULE,
                egui::include_image!("../../../../res/icons/scheduler.png"),
                "Schedule the project",
            ),
            TbButton::new(
                TB_STATS,
                egui::include_image!("../../../../res/icons/options.png"),
                "Show grabber statistics",
            ),
        ]
    }

    fn host_port(url: &str) -> String {
        grabber::host_port(url)
    }

    fn dir_of(url: &str) -> String {
        grabber::url_dir(url)
    }

    fn rebuild_tree(&mut self, d: &mut DlgCtx, p: &GrabProject) {
        d.tv_del_all(1431);
        self.nodes.clear();
        let mut sel_item = None;
        let mut add =
            |d: &mut DlgCtx, nodes: &mut Vec<Node>, parent: Option<TvItem>, text: &str, n: Node| {
                nodes.push(n.clone());
                let it = d.tv_add(1431, parent, text, nodes.len() as isize);
                if n == self.node {
                    sel_item = Some(it);
                }
                it
            };
        add(d, &mut self.nodes, None, "Thumbnails View", Node::Thumbs);
        add(d, &mut self.nodes, None, "All Files", Node::All);
        let lv = add(d, &mut self.nodes, None, "Link View", Node::Empty);
        let mut items: Vec<TvItem> = Vec::new();
        for (i, pg) in p.results.pages.iter().enumerate() {
            let parent = pg.parent.and_then(|x| items.get(x).copied()).unwrap_or(lv);
            let label = match pg.parent {
                None => pg
                    .url
                    .split_once("://")
                    .map(|x| x.1)
                    .unwrap_or(&pg.url)
                    .to_string(),
                Some(_) => {
                    let start_dir = Self::dir_of(&p.start);
                    let path = grabber::url_path(&pg.url);
                    match path.strip_prefix(&format!("{start_dir}/")) {
                        Some(rest) if !start_dir.is_empty() => rest.to_string(),
                        _ => path,
                    }
                }
            };
            let it = add(d, &mut self.nodes, Some(parent), &label, Node::Page(i));
            items.push(it);
        }
        let fv = add(d, &mut self.nodes, None, "Folder View", Node::Empty);
        // Hosts under the start site's main domain, then other sites.
        let main = grabber::main_domain(&p.start_host());
        let mut hosts: Vec<String> = Vec::new();
        let mut dirs: Vec<(String, String)> = Vec::new();
        for (_, f) in p.results.listed() {
            let h = Self::host_port(&f.url);
            if !hosts.contains(&h) {
                hosts.push(h.clone());
            }
            let dir = Self::dir_of(&f.url);
            let mut acc = String::new();
            for seg in dir.split('/').filter(|s| !s.is_empty()) {
                acc = if acc.is_empty() {
                    seg.to_string()
                } else {
                    format!("{acc}/{seg}")
                };
                if !dirs.contains(&(h.clone(), acc.clone())) {
                    dirs.push((h.clone(), acc.clone()));
                }
            }
        }
        let in_main = |h: &str| {
            let bare = h.split(':').next().unwrap_or(h).to_ascii_lowercase();
            bare == main || bare.ends_with(&format!(".{main}"))
        };
        let groups = [
            (format!("*.{main} sites"), true),
            ("Other sites".to_string(), false),
        ];
        for (label, mine) in groups {
            let g = add(d, &mut self.nodes, Some(fv), &label, Node::Empty);
            for h in hosts.iter().filter(|h| in_main(h) == mine) {
                let hi = add(
                    d,
                    &mut self.nodes,
                    Some(g),
                    h,
                    Node::Dir(h.clone(), String::new()),
                );
                let mut made: Vec<(String, TvItem)> = Vec::new();
                for (_, dir) in dirs.iter().filter(|(dh, _)| dh == h) {
                    let (parent_path, name) = match dir.rfind('/') {
                        Some(i) => (&dir[..i], &dir[i + 1..]),
                        None => ("", dir.as_str()),
                    };
                    let parent = made
                        .iter()
                        .find(|(p, _)| p == parent_path)
                        .map(|x| x.1)
                        .unwrap_or(hi);
                    let it = add(
                        d,
                        &mut self.nodes,
                        Some(parent),
                        name,
                        Node::Dir(h.clone(), dir.clone()),
                    );
                    made.push((dir.clone(), it));
                }
            }
        }
        for i in 0..self.nodes.len() {
            d.tv_expand(1431, TvItem(i as isize + 1));
        }
        match sel_item {
            Some(it) => d.tv_select(1431, it),
            None => {
                self.node = Node::All;
                d.tv_select(1431, TvItem(2));
            }
        }
    }

    /// The files a node shows.
    fn node_rows(&self, p: &GrabProject) -> Vec<Option<usize>> {
        let listed = |i: &usize| p.results.files.get(*i).map(|f| f.listed()).unwrap_or(false);
        match &self.node {
            Node::All => p.results.listed().map(|(i, _)| Some(i)).collect(),
            Node::Empty => vec![],
            Node::Page(pg) => p
                .results
                .pages
                .get(*pg)
                .map(|g| {
                    let own = p.results.files.iter().position(|f| f.url == g.url);
                    g.links
                        .iter()
                        .filter(|i| listed(i) && Some(**i) != own)
                        .map(|i| Some(*i))
                        .collect()
                })
                .unwrap_or_default(),
            Node::Dir(h, dir) => p
                .results
                .listed()
                .filter(|(_, f)| Self::host_port(&f.url) == *h && Self::dir_of(&f.url) == *dir)
                .map(|(i, _)| Some(i))
                .collect(),
            Node::Thumbs => {
                let v: Vec<Option<usize>> = p
                    .results
                    .listed()
                    .filter(|(_, f)| {
                        f.status == grabber::FileStatus::Complete
                            && matches!(
                                wdm::util::ext_of(&f.name()).to_ascii_lowercase().as_str(),
                                "jpg"
                                    | "jpeg"
                                    | "jpe"
                                    | "png"
                                    | "gif"
                                    | "bmp"
                                    | "tif"
                                    | "tiff"
                                    | "webp"
                            )
                    })
                    .map(|(i, _)| Some(i))
                    .collect();
                if v.is_empty() {
                    vec![None]
                } else {
                    v
                }
            }
        }
    }

    fn row_texts(core: &AppCore, p: &GrabProject, f: &grabber::GrabFile) -> [String; 7] {
        let saved = f.saved.clone().unwrap_or_else(|| {
            grabber::save_path(
                &p.save,
                &f.url,
                &core.settings.categories,
                &core.settings.download_dir,
            )
        });
        [
            f.name(),
            grabber::type_label(&f.url, f.ctype.as_deref()),
            grabber::size_label(f.size),
            f.status.label(),
            f.link_text.clone(),
            f.url.clone(),
            saved.to_string_lossy().into_owned(),
        ]
    }

    fn refill(&mut self, d: &mut DlgCtx, core: &AppCore, p: &GrabProject, rebuild: bool) {
        let rows = self.node_rows(p);
        if rebuild || rows != self.rows {
            d.lv_clear(1023);
            for (r, ix) in rows.iter().enumerate() {
                match ix.and_then(|i| p.results.files.get(i)) {
                    Some(f) => {
                        let t = Self::row_texts(core, p, f);
                        let refs: Vec<&str> = t.iter().map(|s| s.as_str()).collect();
                        d.lv_row(1023, r as i32, &refs);
                        d.lv_check(1023, r as i32, f.checked);
                    }
                    None => d.lv_row(1023, r as i32, &["No downloaded files"]),
                }
            }
            self.rows = rows;
        } else {
            for (r, ix) in self.rows.iter().enumerate() {
                if let Some(f) = ix.and_then(|i| p.results.files.get(i)) {
                    let t = Self::row_texts(core, p, f);
                    let refs: Vec<&str> = t.iter().map(|s| s.as_str()).collect();
                    d.lv_set_row(1023, r as i32, &refs);
                    d.lv_check(1023, r as i32, f.checked);
                }
            }
        }
    }

    fn refresh(&mut self, d: &mut DlgCtx, core: &AppCore, force: bool) {
        let Some(run) = self.run() else {
            return;
        };
        let v = run.version();
        if v == self.version && !force {
            return;
        }
        self.version = v;
        let st = run.snapshot();
        let p = &st.project;
        let sig = (p.results.pages.len(), p.results.listed().count());
        let tree_changed = sig != self.tree_sig;
        if tree_changed {
            self.tree_sig = sig;
            self.rebuild_tree(d, p);
        }
        self.refill(d, core, p, force);
        d.toolbar_enable(TB_EXPLORE, !st.exploring);
        d.toolbar_enable(TB_STOP_EXPLORE, st.exploring);
        d.toolbar_enable(TB_DOWNLOAD, !st.downloading);
        d.toolbar_enable(TB_STOP_DOWNLOAD, st.downloading);
        d.toolbar_enable(TB_UPDATE, !st.exploring);
        if st.status != GrabStatus::Exploring && st.status != GrabStatus::Downloading {
            for id in [1501, 1502, 1503, 1505, 1506] {
                d.set_txt(id, "");
            }
        }
    }

    /// The list's check marks into the run.
    fn sync_checks(&self, d: &mut DlgCtx) {
        let Some(run) = self.run() else {
            return;
        };
        let st = run.snapshot();
        for (r, ix) in self.rows.iter().enumerate() {
            if let Some(i) = ix {
                let on = d.lv_checked(1023, r as i32);
                if st.project.results.files.get(*i).map(|f| f.checked) != Some(on) {
                    run.set_checked(*i, on);
                    self.s.borrow_mut().dirty = true;
                }
            }
        }
    }
}

impl DialogLogic for GrabExplorer {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.set_menubar(menubar(core));
        let s = crate::theme::native_scale();
        // 1147x797 window at 144 dpi.
        let tb_h = (32.0 * s).round() as i32;
        d.spawn_ctl_px(
            0,
            K::Toolbar,
            TOOLBAR,
            0,
            0,
            crate::dlgrt::du_px_x(508),
            tb_h,
            0x5000_0000,
        );
        d.set_toolbar(0, TOOLBAR, Self::toolbar());
        d.set_extra_h(tb_h as f32);
        d.set_client_pad(0.0, 0.0, tb_h as f32);
        let w = |px144: f32| (px144 * s / 1.5).round() as i32;
        for (i, (name, px)) in [
            ("File Name", 225.0),
            ("File Type", 120.0),
            ("Size", 120.0),
            ("Status", 120.0),
            ("Link Text", 150.0),
            ("Download from", 375.0),
            ("Save to", 375.0),
        ]
        .into_iter()
        .enumerate()
        {
            d.lv_col(1023, i as i32, name, w(px));
        }
        d.lv_checkboxes(1023, true);
        d.enable(NEXT, false);
        if self.s.borrow().run.is_none() {
            let p = self.s.borrow().project.clone();
            self.s.borrow_mut().run = Some(core.grab_open(p));
        }
        self.refresh(d, core, true);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Notify {
                scope: 0,
                id: 1431,
                code,
            } if code == crate::dlgrt::TVN_SELCHANGEDW || code == crate::dlgrt::TVN_SELCHANGEDA => {
                let sel = d.tv_sel(1431);
                if sel > 0 {
                    let param = d.tv_param(1431, TvItem(sel));
                    if let Some(n) = self.nodes.get(param as usize - 1).cloned() {
                        self.node = n;
                        self.refresh(d, core, true);
                    }
                }
            }
            DEvent::Notify {
                scope: 0,
                id: 1023,
                code,
            } if code == crate::dlgrt::LVN_ITEMCHANGED => {
                self.sync_checks(d);
            }
            DEvent::Notify {
                scope: 0,
                id: 1023,
                code,
            } if code == crate::dlgrt::NM_DBLCLK => {
                // A downloaded file opens.
                let r = d.lv_sel(1023);
                if let (Some(Some(i)), Some(run)) =
                    (self.rows.get(r.max(0) as usize).copied(), self.run())
                {
                    if let Some(path) = run
                        .snapshot()
                        .project
                        .results
                        .files
                        .get(i)
                        .and_then(|f| f.saved.clone())
                    {
                        core.platform().open_path(&path);
                    }
                }
            }
            DEvent::Cmd { scope: 0, id } => {
                let run = self.run();
                match id {
                    BACK => {
                        self.s.borrow_mut().step = 3;
                        return Act::CloseThenOpen {
                            tpl: &layouts::D239,
                            title: "WDM Site Grabber".into(),
                            modal: false,
                            logic: Box::new(GrabWizard::new(self.s.clone())),
                        };
                    }
                    CMD_CLOSE | 2 => return close_flow(&self.s),
                    TB_EXPLORE => {
                        if let Some(r) = run {
                            r.explore(false);
                            self.s.borrow_mut().dirty = true;
                        }
                    }
                    TB_STOP_EXPLORE => {
                        if let Some(r) = run {
                            r.stop_exploring();
                        }
                    }
                    TB_CHECK_ALL | TB_UNCHECK_ALL => {
                        if let Some(r) = run {
                            let only: Vec<usize> = self.rows.iter().flatten().copied().collect();
                            r.check_all(id == TB_CHECK_ALL, Some(&only));
                            self.s.borrow_mut().dirty = true;
                        }
                    }
                    TB_DOWNLOAD => {
                        if let Some(r) = run {
                            r.download_checked();
                        }
                    }
                    TB_STOP_DOWNLOAD => {
                        if let Some(r) = run {
                            r.stop_downloading();
                        }
                    }
                    TB_ADD_MAIN => {
                        let p = self.s.borrow().full_project();
                        let idx: Vec<usize> = p
                            .results
                            .files
                            .iter()
                            .enumerate()
                            .filter(|(_, f)| f.checked && f.listed())
                            .map(|(i, _)| i)
                            .collect();
                        if idx.is_empty() {
                            return tip("No checked files!");
                        }
                        let n = core.grab_add_to_main(&p, &idx);
                        return tip(format!("{n} files were added to the main WDM list."));
                    }
                    TB_UPDATE => {
                        let sess = self.s.clone();
                        return question(
                            "Note that the old files that have been found before the update won't be deleted. The \
                             grabber will parse all web pages on the site again, and it may take a while.\r\n\r\nAre \
                             you sure you want to update this project?",
                            move |_core, yes| sess.borrow_mut().update_all = yes,
                        );
                    }
                    TB_STATS => return self.open_stats(),
                    _ => {
                        if let Some(a) = shared_menu(&self.s, core, id) {
                            return a;
                        }
                    }
                }
                self.version = u64::MAX;
            }
            _ => {}
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, core: &mut AppCore) -> Act {
        if let Some(action) = switch_requested_project(&self.s, core) {
            return action;
        }
        let (close, reloaded, explorer, update, want_sched) = {
            let s = self.s.borrow();
            (
                s.close,
                s.reloaded,
                s.open_explorer,
                s.update_all,
                s.want_schedule,
            )
        };
        if close {
            self.s.borrow_mut().close = false;
            return finish_close(&self.s, core);
        }
        if want_sched {
            self.s.borrow_mut().want_schedule = false;
            return schedule(&self.s, core);
        }
        if update {
            self.s.borrow_mut().update_all = false;
            if let Some(r) = self.run() {
                r.update_all();
            }
        }
        if reloaded {
            let mut s = self.s.borrow_mut();
            s.reloaded = false;
            s.open_explorer = false;
            if !explorer {
                drop(s);
                // A new / empty project goes back to the wizard.
                return Act::CloseThenOpen {
                    tpl: &layouts::D239,
                    title: "WDM Site Grabber".into(),
                    modal: false,
                    logic: Box::new(GrabWizard::new(self.s.clone())),
                };
            }
            drop(s);
            d.set_menubar(menubar(core));
            self.tree_sig = (usize::MAX, usize::MAX);
            self.node = Node::All;
            self.refresh(d, core, true);
        }
        if let Some(r) = self.run() {
            if let Some(e) = r.take_error() {
                return tip(e);
            }
            // The activity squares while exploring or downloading.
            self.tick_n = self.tick_n.wrapping_add(1);
            if r.is_busy() {
                let lit = (self.tick_n / 4 % 5) as usize;
                for (k, id) in [1501, 1502, 1503, 1505, 1506].into_iter().enumerate() {
                    d.set_txt(id, if k <= lit { "■" } else { "□" });
                }
            }
        }
        self.refresh(d, core, false);
        if self.stats_owner.is_none() {
            return self.open_stats();
        }
        Act::None
    }
}

/// Main menu "Run site grabber" / toolbar Grabber: the wizard on a new
/// project, with the clipboard's address as the start page.
pub fn open_grabber(sh: &mut crate::shell::ShellState, core: &mut AppCore) {
    // Single-instance: a second invocation raises the open
    // wizard (D239) or grabber window (D241).
    if sh.dlgs.raise_tpl(&[layouts::D241.id, layouts::D239.id]) {
        return;
    }
    let clip = sh.clipboard_text();
    let clip = clip.trim();
    let start = if (clip.starts_with("http://") || clip.starts_with("https://"))
        && !clip.contains(char::is_whitespace)
    {
        clip.to_string()
    } else {
        String::new()
    };
    let s = new_session(core, &start);
    open_session(sh, core, s);
}

fn open_session(sh: &mut crate::shell::ShellState, core: &mut AppCore, s: Session) {
    sh.grabber_session = Rc::downgrade(&s);
    sh.dlgs.open(
        &layouts::D239,
        "WDM Site Grabber",
        false,
        Box::new(GrabWizard::new(s)),
        core,
    );
}

pub fn open_saved_project(sh: &mut crate::shell::ShellState, core: &mut AppCore, name: &str) {
    let grabber = [layouts::D241.id, layouts::D239.id];
    if let Some(target) = sh.dlgs.raise_target(&grabber) {
        if grabber.contains(&target) {
            if let Some(s) = sh.grabber_session.upgrade() {
                s.borrow_mut().requested_project = Some(name.to_owned());
            }
        }
        return;
    }
    let Some(project) = core.grab_load_project(name) else {
        return;
    };
    let session = new_session(core, "");
    session.borrow_mut().load(core, project);
    open_session(sh, core, session);
}

/// The dev/gallery entry: a fresh wizard.
pub fn wizard_for(core: &AppCore) -> GrabWizard {
    GrabWizard::new(new_session(core, ""))
}

/// The dev/gallery entry for the grabber window: an idle project.
pub fn explorer_for(core: &AppCore) -> GrabExplorer {
    let s = new_session(core, "http://example.com/");
    let p = s.borrow().project.clone();
    s.borrow_mut().run = Some(core.grab_open(p));
    GrabExplorer::new(s)
}

/// Dev opener: the wizard at step `spec` ("1".."4", "a" suffix = the
/// Advanced half open).
pub fn wizard_at(core: &AppCore, spec: &str) -> GrabWizard {
    let s = new_session(core, "http://www.example.com/index.html");
    {
        let mut ss = s.borrow_mut();
        let n: usize = spec.trim_end_matches('a').parse().unwrap_or(1);
        ss.step = n.clamp(1, 4) - 1;
        let st = ss.step;
        ss.adv[st] = spec.ends_with('a');
    }
    GrabWizard::new(s)
}

/// Dev opener: the grabber window over sample results (no network).
pub fn explorer_demo(core: &AppCore) -> GrabExplorer {
    use wdm::grabber::{FileStatus, GrabFile, GrabPage};
    let base = "http://www.example.com";
    let s = new_session(core, &format!("{base}/index.html"));
    let mut p = s.borrow().project.clone();
    let files: [(&str, u64, &str, usize); 10] = [
        ("index.html", 361, "Home", 0),
        ("style.css", 26, "", 0),
        ("page2.html", 141, "Page 2", 0),
        ("files/a.zip", 2048, "Archive A", 0),
        ("files/b.mp3", 4096, "Song B", 0),
        ("files/d.pdf", 1500, "Manual D", 0),
        ("files/f.mp4", 11_990, "Video F", 0),
        ("files/g.rar", 3000, "Archive G", 1),
        ("pic2.png", 800, "", 1),
        ("sub/i.wav", 5000, "Sound I", 1),
    ];
    p.results.files = files
        .iter()
        .map(|(path, size, text, page)| GrabFile {
            url: format!("{base}/{path}"),
            size: Some(*size),
            link_text: text.to_string(),
            page: Some(*page),
            matched: true,
            explored: true,
            checked: path.ends_with(".zip"),
            status: if path.ends_with("a.zip") {
                FileStatus::Complete
            } else {
                FileStatus::None
            },
            ..Default::default()
        })
        .collect();
    p.results.pages = vec![
        GrabPage {
            url: format!("{base}/index.html"),
            parent: None,
            level: 0,
            links: (1..7).collect(),
        },
        GrabPage {
            url: format!("{base}/page2.html"),
            parent: Some(0),
            level: 1,
            links: vec![0, 7, 8, 9],
        },
    ];
    s.borrow_mut().run = Some(core.grab_open(p.clone()));
    s.borrow_mut().project = p;
    GrabExplorer::new(s)
}
