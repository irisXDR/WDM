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

//! Options property sheet: the "WDM - Web Download Manager Configuration"
//! window, a multiline tab strip hosting eight stretched page templates
//! with Apply/OK/Cancel on the bottom row.
//!
//! Every edit lands on a working copy (`Opts`): only Apply commits via
//! `apply_options`, Cancel resets the draft in place and the window X
//! discards it. The category, login, connection, proxy and browser
//! subdialogs buffer their edits there too; Apply merges edited fields
//! into the live settings.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;

const BROWSER_SETUP: i32 = 0x9520;

use wdm::appcore::AppCore;
use wdm::layouts::{self, Ctl, Dlg, K};
use wdm::model::{Category, Endpoint, ProxyCfg, ProxyMode, Settings, SiteConn, SiteLogin, Sounds};

use crate::dialogs::Virus;
use crate::dlgrt::style;
use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};

/// Page indices.
pub mod pg {
    pub const GENERAL: usize = 0;
    pub const FILETYPES: usize = 1;
    pub const SAVETO: usize = 2;
    pub const DOWNLOADS: usize = 3;
    pub const CONN: usize = 4;
    pub const PROXY: usize = 5;
    pub const LOGINS: usize = 6;
    pub const SOUNDS: usize = 7;
}

/// Shell control ids of the tab strip and the three buttons.
pub const TAB: i32 = 0x9300;
pub const OK: i32 = 0x9501;
pub const CANCEL: i32 = 0x9502;
pub const APPLY: i32 = 0x9503;

/// The property-sheet host window: one multiline tab strip and
/// OK/Cancel/Apply, in dialog units.
pub static OPTS: Dlg = Dlg {
    id: 0x9300,
    cap: "WDM - Web Download Manager Configuration",
    w: 284,
    h: 323,
    font: "Tahoma",
    ctls: &[
        Ctl {
            k: K::Tabs,
            id: TAB,
            x: 4,
            y: 4,
            w: 276,
            h: 296,
            t: "",
            st: style::TCS_MULTILINE | 0x50000000, // WS_VISIBLE
        },
        Ctl {
            k: K::Push,
            id: APPLY,
            x: 122,
            y: 304,
            w: 50,
            h: 15,
            t: "Apply",
            st: 0x50010000 | style::WS_DISABLED,
        },
        Ctl {
            k: K::DefPush,
            id: OK,
            x: 176,
            y: 304,
            w: 50,
            h: 15,
            t: "OK",
            st: 0x50010000,
        },
        Ctl {
            k: K::Push,
            id: CANCEL,
            x: 231,
            y: 304,
            w: 50,
            h: 15,
            t: "Cancel",
            st: 0x50010000 | style::WS_DISABLED,
        },
    ],
};

/// Tab captions and page templates in order; `pg` indexes follow it.
pub const PAGES: &[(&str, &Dlg)] = &[
    ("General", &layouts::D139),
    ("File types", &layouts::D294),
    ("Save to", &layouts::D143),
    ("Downloads", &layouts::D291),
    ("Connection", &layouts::D141),
    ("Proxy / Socks", &layouts::D140),
    ("Sites Logins", &layouts::D145),
    ("Sounds", &layouts::D195),
];

/// What "Default" (1077) restores.
pub const DEFAULT_EXTS: &str = "3GP 7Z AAC ACE AIF ARJ ASF AVI BIN BZ2 EXE GZ GZIP ICO ISO LZH M4A M4V MKV MOV MP3 MP4 MPA MPE MPEG MPG MSI MSU OGG OGV PDF PLJ PPS PPT QT RM RMVB SEA SIT SITX TAR TIF TIFF WAV WMA WMV Z ZIP";

/// Browser check-list rows; every row maps to a real registration action
/// in platform::nm::install_all. All are captured by default.
pub const BROWSERS: &[&str] = wdm::model::DEFAULT_BROWSERS;

/// Duplicate-link combo order; the index IS the `settings.dup_action`
/// value:
///   0 do not start (stopped add)
///   1 show the dialog (ask; the out-of-range fallback)
///   2 start downloading the duplicate link
///   3 add and overwrite the existing file
///   4 resume the existing download / show complete
///   5 add with a numbered file name
pub const DUP_ACTIONS: &[&str] = &[
    "Do not start downloading",
    "Show the dialog",
    "Start downloading the duplicate link",
    "Add and overwrite the existing file",
    "Resume the existing download / show complete",
    "Add with a numbered file name",
];

/// OS seams the Options logic needs, injected so tests never touch the
/// registry, LaunchAgents or real file pickers. Production values
/// delegate to `platform::*`; `SysOps::silent()` stubs everything out.
pub struct SysOps {
    /// Autostart registration.
    pub set_autostart: Rc<dyn Fn(bool)>,
    /// Browser-integration install; takes the SAVED `settings.browsers`,
    /// not the list's check states.
    pub install_all: Rc<dyn Fn(&[String]) -> Result<(), String>>,
    /// Push committed settings to the interception backend (enable flag,
    /// watched processes, file types, min size; starts/restarts interception
    /// on enable).
    #[cfg(any(windows, unix))]
    pub driver_apply: Rc<dyn Fn(&wdm::model::Settings)>,
    #[cfg(windows)]
    pub open_dialup: Rc<dyn Fn() -> Result<(), String>>,
    /// Kernel-interception status line for the General checkbox label;
    /// injected so tests never read the real helper's status file.
    #[cfg(windows)]
    pub interception_status: Rc<dyn Fn() -> Option<String>>,
    /// Resolved system proxy: "Get System" on the Proxy page.
    pub system_proxy: Rc<dyn Fn() -> wdm::net::SystemProxy>,
    /// Folder picker.
    pub pick_folder: Rc<dyn Fn(&str) -> Option<PathBuf>>,
    /// File picker: (title, filter label, extensions).
    pub pick_file: Rc<dyn Fn(&str, &str, &[&str]) -> Option<PathBuf>>,
    /// Play a wav; false when it can't be played, so the caller beeps.
    pub play_sound: Rc<dyn Fn(&str) -> bool>,
    /// The MessageBeep fallback.
    pub beep: Rc<dyn Fn()>,
}

impl Default for SysOps {
    fn default() -> SysOps {
        SysOps {
            set_autostart: Rc::new(wdm::platform::autostart::set_autostart),
            install_all: Rc::new(wdm::platform::nm::install_all),
            #[cfg(windows)]
            driver_apply: Rc::new(wdm::platform::divert::apply),
            #[cfg(unix)]
            driver_apply: Rc::new(wdm::platform::redir::apply),
            #[cfg(windows)]
            open_dialup: Rc::new(wdm::platform::sys::open_dialup_phonebook),
            #[cfg(windows)]
            interception_status: Rc::new(wdm::platform::divert::status_note),
            system_proxy: Rc::new(wdm::net::SystemProxy::get),
            pick_folder: Rc::new(|title| rfd::FileDialog::new().set_title(title).pick_folder()),
            pick_file: Rc::new(|title, label, exts| {
                let dialog = rfd::FileDialog::new().set_title(title);
                let dialog = if exts.is_empty() {
                    dialog
                } else {
                    dialog.add_filter(label, exts)
                };
                dialog.pick_file()
            }),
            play_sound: Rc::new(wdm::platform::sys::play_sound),
            beep: Rc::new(|| {
                #[cfg(windows)]
                wdm::platform::win32::beep();
            }),
        }
    }
}

impl SysOps {
    /// All-safe ops for tests: pickers return None, system calls do
    /// nothing.
    pub fn silent() -> SysOps {
        SysOps {
            set_autostart: Rc::new(|_| {}),
            install_all: Rc::new(|_| Ok(())),
            #[cfg(any(windows, unix))]
            driver_apply: Rc::new(|_| {}),
            #[cfg(windows)]
            open_dialup: Rc::new(|| Ok(())),
            #[cfg(windows)]
            interception_status: Rc::new(|| None),
            system_proxy: Rc::new(wdm::net::SystemProxy::default),
            pick_folder: Rc::new(|_| None),
            pick_file: Rc::new(|_, _, _| None),
            play_sound: Rc::new(|_| true),
            beep: Rc::new(|| {}),
        }
    }
}

/// Working copies edited by the pages. Committed to `settings` only on
/// OK/Apply; Cancel drops them.
#[derive(Default)]
pub struct Opts {
    pub site_conn: Vec<SiteConn>,
    pub site_logins: Vec<SiteLogin>,
    pub sounds: Sounds,
    pub categories: Vec<Category>,
    /// D140 page fields plus everything D369 edits.
    pub proxy: ProxyCfg,
    /// What General's Keys / Edit / "..." dialogs edit (D229, D334/D335,
    /// D340/D348).
    pub browser: wdm::model::BrowserCfg,
}

/// The property sheet: one logic owns all eight pages, addressed through
/// numbered scopes (ids collide between templates: 1344/1346 exist on CONN
/// and SAVETO).
pub struct Options {
    /// `--opts N` preselected page (options_at's `tab` arg).
    tab: usize,
    /// Page index -> scope (filled by init).
    pages: [usize; 8],
    /// Category whose fields are shown on Save-to; edits commit to the
    /// working copy on switch.
    cur_cat: usize,
    /// Working copies — pub so tests can inspect buffered edits.
    pub wc: Opts,
    pub sys: SysOps,
    displayed: Option<wdm::model::Settings>,
    /// Shared cell the D146 child edits, plus its commit flag.
    logins_shared: Option<(Rc<RefCell<Vec<SiteLogin>>>, Rc<Cell<bool>>)>,
    /// Same for the D369 advanced-proxy child.
    proxy_shared: Option<(Rc<RefCell<ProxyCfg>>, Rc<Cell<bool>>)>,
    /// Same for the D226 site-conn child.
    siteconns_shared: Option<(Rc<RefCell<Vec<SiteConn>>>, Rc<Cell<bool>>)>,
    /// Same for the D204 categories child.
    cats_shared: Option<(Rc<RefCell<Vec<Category>>>, Rc<Cell<bool>>)>,
    category_renames: Rc<RefCell<Vec<(String, String)>>>,
    /// Same for the browser-integration children.
    browser_shared: Option<crate::dialogs::browser_cfg::Shared>,
}

// Keep dirty detection and the field-wise commit on the same field list.
macro_rules! option_fields {
    ($f:ident) => {
        $f!(
            launch_on_startup,
            monitor_clipboard,
            browsers,
            kernel_intercept,
            min_capture_kb,
            file_types,
            dont_take_over,
            max_conn_per_server,
            site_conn,
            retries,
            remote_file_ops,
            confirm_delete,
            quota_warn,
            warn_before_stop,
            temp_dir,
            use_server_time,
            parts_in_temp,
            download_dir,
            show_add_dialog,
            start_while_choosing,
            add_only_queue,
            show_complete_dialog,
            queue_panel_later,
            queue_panel_batch,
            ignore_time_changes,
            notify_complete,
            dup_action,
            user_agent,
            proxy,
            site_logins,
            sounds,
            browser,
        )
    };
}

impl Options {
    pub fn new(tab: usize) -> Options {
        Options::with_ops(tab, SysOps::default())
    }

    pub fn with_ops(tab: usize, sys: SysOps) -> Options {
        Options {
            tab,
            pages: [0; 8],
            cur_cat: 0,
            wc: Opts::default(),
            sys,
            displayed: None,
            logins_shared: None,
            proxy_shared: None,
            siteconns_shared: None,
            cats_shared: None,
            category_renames: Default::default(),
            browser_shared: None,
        }
    }

    /// Page scope for tests and handlers — `pages[pg::X]`.
    pub fn scope(&self, page: usize) -> usize {
        self.pages[page]
    }

    /// Deterministic scope for `pg::X`: pages are added in order after
    /// scope 0, so page i owns scope i+1 (asserted in init). Lets tests
    /// address page controls without reaching the boxed logic.
    pub const fn page_scope(page: usize) -> usize {
        page + 1
    }

    // ---------------------------------------------------------- fills

    // Fills
    fn sounds_fill(v: &mut crate::dlgrt::ScopeView<'_>, s: &Sounds) {
        v.lv_clear(1028);
        for (i, (ev, path)) in [
            ("Download complete", &s.complete),
            ("Download failed", &s.failed),
            ("Queue finished", &s.queue_done),
        ]
        .iter()
        .enumerate()
        {
            v.lv_row(1028, i as i32, &[ev, path]);
        }
    }


    fn site_conn_fill(v: &mut crate::dlgrt::ScopeView<'_>, e: &[SiteConn]) {
        v.lv_clear(1023);
        for (i, e) in e.iter().enumerate() {
            v.lv_row(1023, i as i32, &[&e.pattern, &e.max.to_string()]);
        }
    }


    fn logins_fill(v: &mut crate::dlgrt::ScopeView<'_>, l: &[SiteLogin]) {
        v.lv_clear(1024);
        for (i, l) in l.iter().enumerate() {
            v.lv_row(1024, i as i32, &[&l.host, &l.user]);
        }
    }

    fn refresh_cat_combo(&self, d: &mut DlgCtx, root: &Path) {
        let sv = self.pages[pg::SAVETO];
        let mut v = d.at(sv);
        v.combo_clear(1282);
        for c in &self.wc.categories {
            v.combo_add(1282, &c.name);
        }
        v.combo_sel(1282, self.cur_cat as i32);
        self.show_category(&mut v, root);
    }

    fn show_category(&self, v: &mut crate::dlgrt::ScopeView<'_>, root: &Path) {
        if let Some(c) = self.wc.categories.get(self.cur_cat) {
            v.set_txt(1038, &c.exts.join(" "));
            v.set_txt(1032, &c.dir_or(root).to_string_lossy());
            v.set_txt(
                1136,
                &format!("Default download directory for \"{}\" category", c.name),
            );
            v.set_txt(
                1624,
                &format!(
                    "Automatically put in \"{}\" category the following file types:",
                    c.name
                ),
            );
            v.set_txt(
                1190,
                &format!("Change folder for \"{}\" category on last selected", c.name),
            );
            v.set_chk(1190, c.remember_dir);
        }
    }

    fn read_category(
        c: &mut Category,
        v: &crate::dlgrt::ScopeView<'_>,
        root: &Path,
        original: Option<&Category>,
    ) {
        let dir = v.txt(1032);
        let exts = v.txt(1038);
        // Restoring the displayed text restores the original inherited
        // path and extension spelling.
        if let Some(original) =
            original.filter(|original| original.dir_or(root).to_string_lossy() == dir)
        {
            c.dir.clone_from(&original.dir);
        } else if c.dir_or(root).to_string_lossy() != dir {
            c.dir = (!dir.is_empty()).then(|| PathBuf::from(dir));
        }
        if let Some(original) = original.filter(|original| original.exts.join(" ") == exts) {
            c.exts.clone_from(&original.exts);
        } else if c.exts.join(" ") != exts {
            c.exts = exts.split_whitespace().map(str::to_lowercase).collect();
        }
        c.remember_dir = v.chk(1190);
    }

    /// The baseline's entry of the same name, when there is one.
    fn original_category<'a>(baseline: Option<&'a Settings>, c: &Category) -> Option<&'a Category> {
        baseline?.categories.iter().find(|original| original.name == c.name)
    }

    // --------------------------------------------------------- notify

    fn on_notify(&mut self, d: &mut DlgCtx, scope: usize, id: i32, code: i32) -> Act {
        let p = self.pages;
        // TCN_SELCHANGE on the strip → select_page (dlg.rs 2478).
        if scope == 0 && id == TAB && code == crate::dlgrt::TCN_SELCHANGE {
            d.select_page(d.tab_sel(TAB) as usize);
            return Act::None;
        }
        // Save-to: category combo switch commits the previously-shown
        // category's edits to the working copy first (2484-2528).
        if scope == p[pg::SAVETO] && id == 1282 && code == crate::dlgrt::CBN_SELCHANGE {
            let sv = p[pg::SAVETO];
            let i = d.at(sv).combo_cur(1282) as usize;
            let prev = std::mem::replace(&mut self.cur_cat, i);
            // A reselect of the SAME row rewrites nothing: read+show would
            // normalize the category (phantom edit) and clobber typing.
            if prev != i {
                let baseline = self.displayed.as_ref().expect("Options is initialized");
                let root = &baseline.download_dir;
                if let Some(c) = self.wc.categories.get_mut(prev) {
                    let original = Self::original_category(Some(baseline), c);
                    Self::read_category(c, &d.at(sv), root, original);
                }
                self.show_category(&mut d.at(sv), root);
            }
            return Act::None;
        }
        // Connection exceptions list: Edit/Delete need a selection.
        if scope == p[pg::CONN] && id == 1023 && code == crate::dlgrt::LVN_ITEMCHANGED {
            let on = d.at(p[pg::CONN]).lv_sel(1023) >= 0;
            let mut v = d.at(p[pg::CONN]);
            v.enable(1346, on);
            v.enable(1345, on);
            return Act::None;
        }
        // Sites Logins: Edit/Remove need a selection; dbl-click = Edit.
        if scope == p[pg::LOGINS] && id == 1024 && code == crate::dlgrt::LVN_ITEMCHANGED {
            let on = d.at(p[pg::LOGINS]).lv_sel(1024) >= 0;
            let mut v = d.at(p[pg::LOGINS]);
            v.enable(1196, on);
            v.enable(1050, on);
            return Act::None;
        }
        if scope == p[pg::LOGINS] && id == 1024 && code == crate::dlgrt::NM_DBLCLK {
            let i = d.at(p[pg::LOGINS]).lv_sel(1024);
            if i >= 0 {
                return site_login_open(&mut self.logins_shared, &self.wc.site_logins, i as usize);
            }
            return Act::None;
        }
        // Sounds: Browse/Clear/Play need a selected row.
        if scope == p[pg::SOUNDS] && id == 1028 && code == crate::dlgrt::LVN_ITEMCHANGED {
            let on = d.at(p[pg::SOUNDS]).lv_sel(1028) >= 0;
            let mut v = d.at(p[pg::SOUNDS]);
            v.enable(1172, on);
            v.enable(1092, on);
            v.enable(1091, on);
            return Act::None;
        }
        Act::None
    }

    // ------------------------------------------------------------ cmd

    fn on_cmd(&mut self, d: &mut DlgCtx, core: &mut AppCore, scope: usize, id: i32) -> Act {
        let p = self.pages;
        if scope == p[pg::GENERAL] {
            match id {
                BROWSER_SETUP => return crate::dialogs::browser_cfg::browser_setup(),
                // Add browser: pick exe and check it, or apply_general
                // drops the row (it collects checked rows only).
                1633 => {
                    let exts: &[&str] = if cfg!(windows) { &["exe"] } else { &[] };
                    if let Some(f) =
                        (self.sys.pick_file)("Choose browser executable", "Programs", exts)
                    {
                        let g = p[pg::GENERAL];
                        let row = d.at(g).lv_count(1351);
                        let name = f
                            .file_name()
                            .unwrap_or_default()
                            .to_string_lossy()
                            .to_string();
                        d.at(g).lv_row(1351, row, &[&name]);
                        d.at(g).lv_check(1351, row, true);
                    }
                }
                // Re-register: rewrite manifests and registry entries for
                // the SAVED browser set. The label must say the *browser*
                // restarts.
                1866 => {
                    let label =
                        |message| crate::language::text(core.settings.desktop_language, message);
                    if !wdm::platform::nm::automatic_registration_enabled() {
                        d.at(p[pg::GENERAL])
                            .set_txt(1865, label("Using an isolated WDM instance"));
                        return Act::None;
                    }
                    let b = core.settings.browsers.clone();
                    match (self.sys.install_all)(&b) {
                        Ok(()) => d
                            .at(p[pg::GENERAL])
                            .set_txt(1865, label("Restart the browser to finish")),
                        Err(error) => {
                            d.at(p[pg::GENERAL])
                                .set_txt(1865, label("Registration failed"));
                            core.emit(wdm::appcore::Effect::Tip(error));
                        }
                    }
                }
                // Keys... / Edit... (menu items) / "..." (download panels):
                // each edits the shared browser copy, copied back by tick.
                1367 | 1688 | 1721 => {
                    use crate::dialogs::browser_cfg as bc;
                    let wc: bc::Shared = (
                        Rc::new(RefCell::new(self.wc.browser.clone())),
                        Rc::new(Cell::new(false)),
                    );
                    self.browser_shared = Some(wc.clone());
                    let (tpl, title, logic): (&'static Dlg, &str, Box<dyn DialogLogic>) = match id {
                        1367 => (
                            &layouts::D229,
                            "Using special keys",
                            Box::new(bc::KeysDlg::new(wc)),
                        ),
                        1688 => (
                            &bc::MENUS,
                            "Customize WDM menu items in context menu of browsers",
                            Box::new(bc::MenusDlg::new(wc)),
                        ),
                        _ => (
                            &bc::PANELS,
                            "Customize WDM Download panels in browsers",
                            Box::new(bc::PanelsDlg::new(wc)),
                        ),
                    };
                    return Act::Open {
                        tpl,
                        title: title.into(),
                        modal: true,
                        logic,
                    };
                }
                _ => {}
            }
            return Act::None;
        }
        if scope == p[pg::FILETYPES] {
            match id {
                1077 => d.at(p[pg::FILETYPES]).set_txt(1071, DEFAULT_EXTS),
                1629 => d.at(p[pg::FILETYPES]).set_txt(1031, ""),
                // Address exceptions list: edits settings live, bypassing
                // the working copy.
                1656 => {
                    return Act::Open {
                        tpl: &layouts::D303,
                        title: "The list of address exceptions".into(),
                        modal: true,
                        logic: Box::new(crate::dialogs::Exceptions::new()),
                    };
                }
                _ => {}
            }
            return Act::None;
        }
        if scope == p[pg::CONN] {
            match id {
                #[cfg(windows)]
                3901 => {
                    if let Err(err) = (self.sys.open_dialup)() {
                        core.emit(wdm::appcore::Effect::Tip(err));
                    }
                }
                1254 => {
                    return Act::Open {
                        tpl: &layouts::D194,
                        title: "Download limits".into(),
                        modal: true,
                        logic: Box::new(super::download_limits::DownloadLimits),
                    }
                }
                // New / Edit site-conn limit (D226): the child lands the
                // edited entry in the shared copy.
                1344 => {
                    return site_conn_open(
                        &mut self.siteconns_shared,
                        &self.wc.site_conn,
                        usize::MAX,
                        "Max. connections number for a server",
                    );
                }
                1346 => {
                    let i = d.at(p[pg::CONN]).lv_sel(1023);
                    if i >= 0 && self.wc.site_conn.get(i as usize).is_some() {
                        return site_conn_open(
                            &mut self.siteconns_shared,
                            &self.wc.site_conn,
                            i as usize,
                            "Edit max. connections number",
                        );
                    }
                }
                1345 => {
                    let cn = p[pg::CONN];
                    let i = d.at(cn).lv_sel(1023);
                    if i >= 0 {
                        self.wc.site_conn.remove(i as usize);
                        let rows = self.wc.site_conn.clone();
                        Self::site_conn_fill(&mut d.at(cn), &rows);
                        let mut v = d.at(cn);
                        v.enable(1346, false);
                        v.enable(1345, false);
                    }
                }
                _ => {}
            }
            return Act::None;
        }
        if scope == p[pg::SAVETO] {
            match id {
                // New / Edit category (D204) on the working copy; the child
                // commits via the dirty flag.
                1344 => {
                    return self.categories_open(d, usize::MAX);
                }
                1346 => {
                    let i = d.at(p[pg::SAVETO]).combo_cur(1282);
                    if i >= 0 {
                        return self.categories_open(d, i as usize);
                    }
                }
                // Folder browse: 1049→1032 (category), 1054→1217 (temp),
                // 1449→1448 (default folder).
                1049 | 1054 | 1449 => {
                    if let Some(dir) = (self.sys.pick_folder)("Choose folder") {
                        let target = match id {
                            1049 => 1032,
                            1054 => 1217,
                            _ => 1448,
                        };
                        d.at(p[pg::SAVETO]).set_txt(target, &dir.to_string_lossy());
                    }
                }
                _ => {}
            }
            return Act::None;
        }
        if scope == p[pg::DOWNLOADS] {
            match id {
                // "Show start download dialog" gates the queue-only option.
                1059 => {
                    let dn = p[pg::DOWNLOADS];
                    let on = d.at(dn).chk(1059);
                    d.at(dn).enable(1862, on);
                }
                1688 => {
                    return Act::Open {
                        tpl: &layouts::D367,
                        title: "Customize download progress dialog".into(),
                        modal: false,
                        logic: Box::new(crate::dialogs::CustomizeProgress),
                    }
                }
                1841 => {
                    return Act::Open {
                        tpl: &layouts::D494,
                        title: "Virus checking".into(),
                        modal: true,
                        logic: Box::new(Virus),
                    };
                }
                _ => {}
            }
            return Act::None;
        }
        if scope == p[pg::PROXY] {
            match id {
                // "Get System": copy the resolved system proxy into the
                // MANUAL fields so the user can review and tweak it.
                1863 => {
                    let sys = (self.sys.system_proxy)();
                    let ep = sys.http.as_ref().or(sys.https.as_ref());
                    let px = p[pg::PROXY];
                    if let Some(url) = &sys.pac_url {
                        d.at(px).set_txt(1660, url);
                        set_proxy_radio(d, px, 1796);
                    } else if let Some(e) = ep {
                        d.at(px).set_txt(1103, &e.host);
                        d.at(px).set_txt(1104, &e.port.to_string());
                        set_proxy_radio(d, px, 1823);
                        self.wc.proxy.adv_http = sys.http.clone();
                        self.wc.proxy.adv_https = sys.https.clone();
                        self.wc.proxy.socks = sys.socks.clone();
                        self.wc.proxy.bypass = sys.bypass.clone();
                    } else if let Some(s) = &sys.socks {
                        self.wc.proxy.socks = Some(s.clone());
                        self.wc.proxy.bypass = sys.bypass.clone();
                        set_proxy_radio(d, px, 1823);
                    } else if sys.auto_detect {
                        // "Automatically detect settings" only: the script
                        // option with no address finds it too.
                        d.at(px).set_txt(1660, "");
                        set_proxy_radio(d, px, 1796);
                    } else {
                        return Act::Open {
                            tpl: &layouts::D147,
                            title: "WDM".into(),
                            modal: true,
                            logic: Box::new(crate::dialogs::Tip::new(
                                "Could not find proxy configuration in System Settings",
                            )),
                        };
                    }
                }
                1777 => {
                    // Shared proxy copy plus dirty flag; tick copies it
                    // back into wc.proxy.
                    let cell = Rc::new(RefCell::new(self.wc.proxy.clone()));
                    let dirty = Rc::new(Cell::new(false));
                    self.proxy_shared = Some((cell.clone(), dirty.clone()));
                    return Act::Open {
                        tpl: &layouts::D369,
                        title: "Advanced proxy settings".into(),
                        modal: true,
                        logic: Box::new(crate::dialogs::AdvProxy::new_wc(cell, dirty)),
                    };
                }
                _ => {}
            }
            return Act::None;
        }
        if scope == p[pg::LOGINS] {
            match id {
                1087 => {
                    return site_login_open(
                        &mut self.logins_shared,
                        &self.wc.site_logins,
                        usize::MAX,
                    );
                }
                1196 => {
                    let i = d.at(p[pg::LOGINS]).lv_sel(1024);
                    if i >= 0 {
                        return site_login_open(
                            &mut self.logins_shared,
                            &self.wc.site_logins,
                            i as usize,
                        );
                    }
                }
                1050 => {
                    let sl = p[pg::LOGINS];
                    let i = d.at(sl).lv_sel(1024);
                    if i >= 0 {
                        self.wc.site_logins.remove(i as usize);
                        let rows = self.wc.site_logins.clone();
                        Self::logins_fill(&mut d.at(sl), &rows);
                        let mut v = d.at(sl);
                        v.enable(1196, false);
                        v.enable(1050, false);
                    }
                }
                _ => {}
            }
            return Act::None;
        }
        if scope == p[pg::SOUNDS] {
            match id {
                // Browse: working copy plus row text. The original called
                // lv_row (LVM_INSERTITEM), which INSERTS a duplicate row at
                // the selection; lv_set_row is what it meant, so the row's
                // event name is preserved.
                1172 => {
                    let sd = p[pg::SOUNDS];
                    let i = d.at(sd).lv_sel(1028);
                    if i >= 0 {
                        if let Some(f) =
                            (self.sys.pick_file)("Choose sound", "Wave files", &["wav"])
                        {
                            let path = f.to_string_lossy().to_string();
                            match i {
                                0 => self.wc.sounds.complete = path.clone(),
                                1 => self.wc.sounds.failed = path.clone(),
                                _ => self.wc.sounds.queue_done = path.clone(),
                            }
                            let name = d.at(sd).lv_text(1028, i, 0);
                            d.at(sd).lv_set_row(1028, i, &[&name, &path]);
                        }
                    }
                }
                // Clear → empty the selected row's sound.
                1092 => {
                    let sd = p[pg::SOUNDS];
                    let i = d.at(sd).lv_sel(1028);
                    if i >= 0 {
                        match i {
                            0 => self.wc.sounds.complete.clear(),
                            1 => self.wc.sounds.failed.clear(),
                            _ => self.wc.sounds.queue_done.clear(),
                        }
                        let name = d.at(sd).lv_text(1028, i, 0);
                        d.at(sd).lv_set_row(1028, i, &[&name, ""]);
                    }
                }
                // Play → selected row's file, else the system beep.
                1091 => {
                    let sd = p[pg::SOUNDS];
                    let i = d.at(sd).lv_sel(1028);
                    if i >= 0 {
                        let path = match i {
                            0 => self.wc.sounds.complete.clone(),
                            1 => self.wc.sounds.failed.clone(),
                            _ => self.wc.sounds.queue_done.clone(),
                        };
                        if !(self.sys.play_sound)(&path) {
                            (self.sys.beep)();
                        }
                    }
                }
                _ => {}
            }
            return Act::None;
        }
        Act::None
    }

    // ---------------------------------------------------------- apply

    /// (Re)fill every page's values from `st` — init and Cancel share
    /// this so a discard restores exactly what a reopen would show.
    /// One-time setup (columns, combo items, labels) stays in `init`.
    fn fill_settings(&mut self, d: &mut DlgCtx, st: &Settings) {
        let selected_category = self.wc.categories.get(self.cur_cat).map(|c| c.name.clone());
        self.wc = Opts {
            site_conn: st.site_conn.clone(),
            site_logins: st.site_logins.clone(),
            sounds: st.sounds.clone(),
            categories: st.categories.clone(),
            proxy: st.proxy.clone(),
            browser: st.browser.clone(),
        };
        self.cur_cat = selected_category
            .and_then(|name| self.wc.categories.iter().position(|c| c.name == name))
            .unwrap_or(0);

        // ---- General (2336-2363)
        {
            let mut v = d.at(self.pages[pg::GENERAL]);
            v.set_chk(1056, st.launch_on_startup);
            v.set_chk(1061, st.monitor_clipboard);
            #[cfg(any(windows, unix))]
            v.set_chk(1650, st.kernel_intercept);
            v.lv_clear(1351);
            for name in BROWSERS {
                let row = v.lv_count(1351);
                v.lv_row(1351, row, &[name]);
                v.lv_check(1351, row, st.browsers.iter().any(|b| b == name));
            }
            // "Add browser..." rows live only in settings.browsers; list
            // them too, or the parent Apply would drop them.
            for name in st
                .browsers
                .iter()
                .filter(|b| !BROWSERS.contains(&b.as_str()))
            {
                let row = v.lv_count(1351);
                v.lv_row(1351, row, &[name]);
                v.lv_check(1351, row, true);
            }
        }
        // ---- File types (2364-2367)
        {
            let mut v = d.at(self.pages[pg::FILETYPES]);
            v.set_txt(1071, &st.file_types.join(" "));
            v.set_txt(1031, &st.dont_take_over.join(" "));
            v.set_txt(1447, &st.min_capture_kb.to_string());
        }
        // ---- Connection (2368-2387)
        {
            let cn = self.pages[pg::CONN];
            let mut v = d.at(cn);
            v.combo_select_text(1206, &st.max_conn_per_server.to_string());
            v.set_txt(1445, &st.retries.to_string());
            v.set_chk(1268, st.warn_before_stop);
            v.set_chk(1446, st.remote_file_ops);
            v.set_chk(1450, st.confirm_delete);
        }
        Self::site_conn_fill(&mut d.at(self.pages[pg::CONN]), &self.wc.site_conn);
        {
            // Cleared rows mean nothing is selected.
            let mut v = d.at(self.pages[pg::CONN]);
            v.enable(1346, false);
            v.enable(1345, false);
        }
        // ---- Save to (2388-2415)
        self.refresh_cat_combo(d, &st.download_dir);
        {
            let mut v = d.at(self.pages[pg::SAVETO]);
            v.set_txt(1217, &st.temp_dir.to_string_lossy());
            v.set_chk(1795, st.use_server_time);
            v.set_chk(1796, st.parts_in_temp);
            v.set_txt(1448, &st.download_dir.to_string_lossy());
        }
        // ---- Downloads (2416-2437)
        {
            let mut v = d.at(self.pages[pg::DOWNLOADS]);
            v.set_chk(1059, st.show_add_dialog);
            v.set_chk(1862, st.add_only_queue);
            v.enable(1862, st.show_add_dialog);
            v.set_chk(1623, st.start_while_choosing);
            v.set_chk(1236, st.show_complete_dialog);
            v.set_chk(1739, st.queue_panel_later);
            v.set_chk(1738, st.queue_panel_batch);
            v.set_chk(1615, st.ignore_time_changes);
            v.set_chk(1867, st.notify_complete);
            v.set_txt(1840, &st.user_agent);
            v.combo_sel(1443, wdm::model::dup_mode(st.dup_action) as i32);
        }
        // ---- Proxy / Socks (2438-2450)
        let mode_id = match st.proxy.mode {
            ProxyMode::None => 1826,
            ProxyMode::System => 1825,
            ProxyMode::Manual => 1823,
            ProxyMode::Script => 1796,
        };
        set_proxy_radio(d, self.pages[pg::PROXY], mode_id);
        {
            let mut v = d.at(self.pages[pg::PROXY]);
            v.set_txt(1660, &st.proxy.pac_url);
            v.set_chk(1784, st.proxy.use_for_ftp);
            v.set_chk(1116, st.proxy.ftp_pasv);
            v.set_chk(1844, st.proxy.browser_proxy);
            v.set_txt(1103, &st.proxy.main.host);
            v.set_txt(1104, &port_txt(st.proxy.main.port));
            v.set_txt(1105, &st.proxy.main.user);
            v.set_txt(1106, &st.proxy.main.pass);
            v.set_chk(1782, st.proxy.use_for_http);
            v.set_chk(1783, st.proxy.use_for_https);
            v.set_txt(1376, &st.proxy.bypass.join(" "));
        }
        // ---- Sites Logins (2451-2457)
        Self::logins_fill(&mut d.at(self.pages[pg::LOGINS]), &self.wc.site_logins);
        {
            let mut v = d.at(self.pages[pg::LOGINS]);
            // edit/remove start disabled: nothing selected yet
            v.enable(1196, false);
            v.enable(1050, false);
        }
        // ---- Sounds (2458-2464)
        Self::sounds_fill(&mut d.at(self.pages[pg::SOUNDS]), &self.wc.sounds);
        {
            let mut v = d.at(self.pages[pg::SOUNDS]);
            v.enable(1172, false); // Browse needs a selected row
            v.enable(1092, false); // Clear
            v.enable(1091, false); // Play
        }
    }

    /// Cancel on a dirty sheet: drop every buffered edit and repaint the
    /// baseline into the controls, staying open. `core` is untouched.
    fn discard_options(&mut self, d: &mut DlgCtx) {
        let baseline = self.displayed.as_ref().expect("Options is initialized").clone();
        self.logins_shared = None;
        self.proxy_shared = None;
        self.browser_shared = None;
        self.siteconns_shared = None;
        self.cats_shared = None;
        self.category_renames.borrow_mut().clear();
        self.fill_settings(d, &baseline);
        Self::set_pending(d, false);
    }

    /// A clean sheet can close; a dirty sheet can apply or discard its draft.
    fn set_pending(d: &mut DlgCtx, pending: bool) {
        d.enable(OK, !pending);
        d.enable(APPLY, pending);
        d.enable(CANCEL, pending);
    }

    /// Compare the normalized draft with what the sheet last displayed,
    /// not live settings. Refreshes the footer buttons and returns the
    /// draft when it differs.
    fn pending_options(&self, d: &mut DlgCtx) -> Option<wdm::model::Settings> {
        let baseline = self.displayed.as_ref().expect("Options is initialized");
        let draft = self.read_options(d, baseline.clone());
        let categories_changed = draft.categories != baseline.categories;
        if !categories_changed {
            // A rename that returned to the original category list has
            // nothing to apply.
            self.category_renames.borrow_mut().clear();
        }
        macro_rules! any_changed {
            ($($field:ident),+ $(,)?) => { false $(|| draft.$field != baseline.$field)+ };
        }
        let pending = categories_changed || option_fields!(any_changed);
        Self::set_pending(d, pending);
        pending.then_some(draft)
    }

    fn read_options(&self, d: &mut DlgCtx, mut st: wdm::model::Settings) -> wdm::model::Settings {
        self.apply_general(&mut st, &mut d.at(self.pages[pg::GENERAL]));
        self.apply_filetypes(&mut st, &mut d.at(self.pages[pg::FILETYPES]));
        self.apply_conn(&mut st, &mut d.at(self.pages[pg::CONN]));
        self.apply_saveto(&mut st, &mut d.at(self.pages[pg::SAVETO]));
        self.apply_downloads(&mut st, &mut d.at(self.pages[pg::DOWNLOADS]));
        self.apply_proxy(&mut st, &mut d.at(self.pages[pg::PROXY]));
        st.site_logins = self.wc.site_logins.clone();
        st.sounds = self.wc.sounds.clone();
        st.browser = self.wc.browser.clone();
        st
    }

    fn apply_options(&mut self, d: &mut DlgCtx, core: &mut AppCore, draft: wdm::model::Settings) {
        let baseline = self.displayed.as_ref().expect("Options is initialized");
        let changes_browsers = draft.browsers != baseline.browsers;
        #[cfg(any(windows, unix))]
        let changes_kernel_rules = changes_browsers
            || draft.kernel_intercept != baseline.kernel_intercept
            || draft.file_types != baseline.file_types
            || draft.min_capture_kb != baseline.min_capture_kb;
        let mut renames = self.category_renames.borrow_mut();
        if draft.categories != baseline.categories {
            core.replace_categories(draft.categories.clone(), &renames);
        }
        renames.clear();
        macro_rules! apply_changed {
            ($($field:ident),+ $(,)?) => {$(
                if draft.$field != baseline.$field {
                    core.settings.$field.clone_from(&draft.$field);
                }
            )+};
        }
        option_fields!(apply_changed);
        if changes_browsers {
            core.settings.browsers_set = true;
        }
        self.wc.categories.clone_from(&draft.categories);
        // Re-render the displayed category off the NEW default root so a
        // changed download folder (or typed extensions) doesn't diff as a
        // phantom category edit on the next event.
        self.show_category(&mut d.at(self.pages[pg::SAVETO]), &draft.download_dir);
        self.displayed = Some(draft);
        // New proxy config reaches in-flight downloads on their next
        // (re)connect: the live cell is what every agent build reads.
        core.engine.set_proxy(&core.settings.proxy);
        // The two General flags with OS side-effects apply right away.
        (self.sys.set_autostart)(core.settings.launch_on_startup);
        // Re-registering reflects the just-committed browser check-list.
        let browsers = core.settings.browsers.clone();
        if changes_browsers {
            if let Err(error) = (self.sys.install_all)(&browsers) {
                core.emit(wdm::appcore::Effect::Tip(error));
            }
        }
        // Kernel rules (watched processes, file types, min size) follow
        // the committed settings; no-op without the driver.
        #[cfg(any(windows, unix))]
        if changes_kernel_rules {
            (self.sys.driver_apply)(&core.settings);
        }
    }

    fn apply_general(&self, st: &mut wdm::model::Settings, v: &mut crate::dlgrt::ScopeView<'_>) {
        st.launch_on_startup = v.chk(1056);
        st.monitor_clipboard = v.chk(1061);
        // Control 1650 configures kernel-level
        // interception: on windows the WinDivert helper, on unix the
        // netfilter/pf redirect proxy.
        #[cfg(any(windows, unix))]
        {
            st.kernel_intercept = v.chk(1650);
        }
        let browsers: Vec<String> = (0..v.lv_count(1351))
            .filter(|&i| v.lv_checked(1351, i))
            .map(|i| v.lv_text(1351, i, 0))
            .collect();
        // Only a real change is a saved choice: OK on an untouched list
        // keeps following the built-in default.
        if browsers != st.browsers {
            st.browsers_set = true;
        }
        st.browsers = browsers;
    }

    fn apply_filetypes(&self, st: &mut wdm::model::Settings, v: &mut crate::dlgrt::ScopeView<'_>) {
        st.min_capture_kb = v.txt(1447).parse().unwrap_or(st.min_capture_kb);
        st.file_types = v
            .txt(1071)
            .split_whitespace()
            .map(|s| s.to_lowercase())
            .collect();
        st.dont_take_over = v
            .txt(1031)
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
    }

    /// Unparseable or blank combos keep the current setting rather than
    /// silently resetting it.
    fn apply_conn(&self, st: &mut wdm::model::Settings, v: &mut crate::dlgrt::ScopeView<'_>) {
        st.max_conn_per_server = v
            .txt(1206)
            .parse()
            .unwrap_or(st.max_conn_per_server as u32)
            .clamp(1, 32) as u8;
        st.site_conn = self.wc.site_conn.clone();
        st.retries = v.txt(1445).parse().unwrap_or(st.retries).clamp(0, 99);
        st.warn_before_stop = v.chk(1268);
        st.remote_file_ops = v.chk(1446);
        st.confirm_delete = v.chk(1450);
    }

    /// Writes back the currently displayed category's exts/dir/remember
    /// flag first.
    fn apply_saveto(&self, st: &mut wdm::model::Settings, v: &mut crate::dlgrt::ScopeView<'_>) {
        st.temp_dir = PathBuf::from(v.txt(1217));
        st.use_server_time = v.chk(1795);
        st.parts_in_temp = v.chk(1796);
        let ci = v.combo_cur(1282) as usize;
        st.categories.clone_from(&self.wc.categories);
        if let Some(c) = st.categories.get_mut(ci) {
            let original = Self::original_category(self.displayed.as_ref(), c);
            Self::read_category(c, v, &st.download_dir, original);
        }
        let dd = v.txt(1448);
        if !dd.is_empty() {
            st.download_dir = PathBuf::from(dd);
        }
    }

    /// The dup combo's INDEX is the stored value (see DUP_ACTIONS).
    fn apply_downloads(&self, st: &mut wdm::model::Settings, v: &mut crate::dlgrt::ScopeView<'_>) {
        st.show_add_dialog = v.chk(1059);
        st.add_only_queue = v.chk(1862);
        st.start_while_choosing = v.chk(1623);
        st.show_complete_dialog = v.chk(1236);
        st.queue_panel_later = v.chk(1739);
        st.queue_panel_batch = v.chk(1738);
        st.ignore_time_changes = v.chk(1615);
        st.notify_complete = v.chk(1867);
        st.dup_action = wdm::model::dup_mode(v.combo_cur(1443) as u8);
        st.user_agent = v.txt(1840);
    }

    /// The page supplies mode, the shared endpoint, the protocol
    /// checkboxes and the bypass list; D369's edits stay on the working
    /// copy.
    fn apply_proxy(&self, st: &mut wdm::model::Settings, v: &mut crate::dlgrt::ScopeView<'_>) {
        let mut cfg = self.wc.proxy.clone();
        cfg.mode = if v.chk(1826) {
            ProxyMode::None
        } else if v.chk(1825) {
            ProxyMode::System
        } else if v.chk(1796) {
            ProxyMode::Script
        } else {
            ProxyMode::Manual
        };
        cfg.pac_url = v.txt(1660).trim().to_string();
        cfg.main = endpoint_from(v, 1103, 1104, 1105, 1106).unwrap_or_default();
        cfg.use_for_http = v.chk(1782);
        cfg.use_for_https = v.chk(1783);
        cfg.use_for_ftp = v.chk(1784);
        cfg.ftp_pasv = v.chk(1116);
        cfg.browser_proxy = v.chk(1844);
        cfg.bypass = v
            .txt(1376)
            .split_whitespace()
            .map(|s| s.to_string())
            .collect();
        st.proxy = cfg;
    }
}

/// "8080" when set, "" for port 0.
fn port_txt(port: u16) -> String {
    if port == 0 {
        String::new()
    } else {
        port.to_string()
    }
}

/// None when the host is empty.
fn endpoint_from(
    v: &crate::dlgrt::ScopeView<'_>,
    h: i32,
    pt: i32,
    u: i32,
    p: i32,
) -> Option<Endpoint> {
    let ep = Endpoint {
        host: v.txt(h).trim().to_string(),
        port: v.txt(pt).trim().parse().unwrap_or(0),
        user: v.txt(u),
        pass: v.txt(p),
    };
    ep.is_set().then_some(ep)
}

/// Site login child (D146): New, Edit and double-click all land here. The
/// child edits a shared working copy; our tick picks up the dirty flag and
/// refills the list.
fn site_login_open(
    shared: &mut Option<(Rc<RefCell<Vec<SiteLogin>>>, Rc<Cell<bool>>)>,
    wc: &[SiteLogin],
    edit: usize,
) -> Act {
    let cell = Rc::new(RefCell::new(wc.to_vec()));
    let dirty = Rc::new(Cell::new(false));
    *shared = Some((cell.clone(), dirty.clone()));
    Act::Open {
        tpl: &layouts::D146,
        title: "Site login".into(),
        modal: true,
        logic: Box::new(crate::dialogs::SiteLoginDlg::new_wc(cell, edit, dirty)),
    }
}

/// Max-connections child (D226) for New/Edit on the CONN page. Same
/// shared-copy plus dirty-flag handoff as `site_login_open`.
fn site_conn_open(
    shared: &mut Option<(Rc<RefCell<Vec<SiteConn>>>, Rc<Cell<bool>>)>,
    wc: &[SiteConn],
    edit: usize,
    title: &str,
) -> Act {
    let cell = Rc::new(RefCell::new(wc.to_vec()));
    let dirty = Rc::new(Cell::new(false));
    *shared = Some((cell.clone(), dirty.clone()));
    Act::Open {
        tpl: &layouts::D226,
        title: title.into(),
        modal: true,
        logic: Box::new(crate::dialogs::SiteConnDlg::new_wc(cell, edit, dirty)),
    }
}

impl Options {
    /// Categories child (D204) for New (`usize::MAX`) or Edit. The child
    /// edits a shared copy; tick applies it and refreshes the combo.
    fn categories_open(&mut self, d: &mut DlgCtx, edit: usize) -> Act {
        if let Some(c) = self.wc.categories.get_mut(self.cur_cat) {
            let baseline = self.displayed.as_ref().expect("Options is initialized");
            let original = Self::original_category(Some(baseline), c);
            Self::read_category(c, &d.at(self.pages[pg::SAVETO]), &baseline.download_dir, original);
        }
        let cell = Rc::new(RefCell::new(self.wc.categories.clone()));
        let dirty = Rc::new(Cell::new(false));
        self.cats_shared = Some((cell.clone(), dirty.clone()));
        Act::Open {
            tpl: &layouts::D204,
            title: "WDM categories".into(),
            modal: true,
            logic: Box::new(crate::dialogs::CategoriesDlg::new_wc(
                cell,
                edit,
                dirty,
                self.category_renames.clone(),
                self.sys.pick_folder.clone(),
            )),
        }
    }
}

impl DialogLogic for Options {
    /// Tab strip, eight stretched pages, then the control fills.
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        // Tab items and page containers; every page is stretched into the
        // tab's display rect. Headings use a 9 pt semibold font,
        // except General's "Browser/System Integration".
        let headings = [
            (pg::FILETYPES, 1630),
            (pg::SAVETO, 1626),
            (pg::DOWNLOADS, 1529),
            (pg::CONN, 1525),
            (pg::PROXY, 1528),
            (pg::LOGINS, 1530),
            (pg::SOUNDS, 1531),
        ];
        for (i, (name, tpl)) in PAGES.iter().enumerate() {
            d.tab_add(TAB, name);
            // comctl32 property-sheet pages: unscaled, MS Shell Dlg units.
            self.pages[i] = d.add_sheet_page(TAB, tpl);
            debug_assert_eq!(self.pages[i], Self::page_scope(i));
        }
        for (page, id) in headings {
            d.at(self.pages[page])
                .set_font(id, crate::dlgrt::wctl::HEADING);
        }
        let sel = self.tab.min(PAGES.len() - 1);
        d.tab_set_sel(TAB, sel as i32);
        d.select_page(sel);

        // ---- one-time control setup (Cancel's refill skips these) ----
        {
            let g = self.pages[pg::GENERAL];
            d.spawn_ctl(g, K::Push, BROWSER_SETUP, 13, 174, 104, 14, 0x50010000);
            let mut v = d.at(g);
            v.set_txt(BROWSER_SETUP, "Browser setup...");
            v.set_txt(
                1865,
                crate::language::text(
                    core.settings.desktop_language,
                    "Browser extension required",
                ),
            );
            // Control 1650 configures kernel-level
            // interception; on unix that is the netfilter/pf redirect
            // into the userland proxy, always available in-process.
            #[cfg(unix)]
            {
                v.set_txt(
                    1650,
                    crate::language::text(
                        core.settings.desktop_language,
                        "Use kernel-level download interception (netfilter/pf redirect)",
                    ),
                );
                v.enable(1650, true);
            }
            #[cfg(windows)]
            {
                let label = match (self.sys.interception_status)() {
                    Some(e) => format!("Kernel interception helper error: {e}"),
                    None => "Use kernel-level download interception (WinDivert)".to_string(),
                };
                v.set_txt(1650, &label);
                v.enable(1650, true);
            }
            v.lv_col(1351, 0, "Browser", -2);
            v.lv_checkboxes(1351, true);
        }
        {
            let cn = self.pages[pg::CONN];
            let mut v = d.at(cn);
            v.lv_col(1023, 0, "Address", 240);
            v.lv_col(1023, 1, "Max. conn.", -2);
            for n in [1u32, 2, 4, 8, 16, 24, 32] {
                v.combo_add(1206, &n.to_string());
            }
        }
        {
            let mut v = d.at(self.pages[pg::DOWNLOADS]);
            for s in DUP_ACTIONS {
                v.combo_add(1443, s);
            }
        }
        {
            let sl = self.pages[pg::LOGINS];
            let mut v = d.at(sl);
            v.lv_col(1024, 0, "Site", 120);
            v.lv_col(1024, 1, "Login", -2);
        }
        {
            let sd = self.pages[pg::SOUNDS];
            let mut v = d.at(sd);
            v.lv_col(1028, 0, "Event", 150);
            v.lv_col(1028, 1, "Sound", -2);
        }
        let st = &core.settings;
        self.fill_settings(d, st);
        self.displayed = Some(self.read_options(d, st.clone()));
        Self::set_pending(d, false);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        // A child may have committed before the parent had a chance to tick.
        self.sync_children(d);
        let act = match ev {
            DEvent::Notify { scope, id, code } => self.on_notify(d, scope, id, code),
            DEvent::Cmd { scope: 0, id } => match id {
                CANCEL => {
                    if self.pending_options(d).is_some() {
                        self.discard_options(d);
                    }
                    return Act::None;
                }
                OK => {
                    return if self.pending_options(d).is_none() {
                        Act::Close
                    } else {
                        Act::None
                    };
                }
                APPLY => {
                    if let Some(draft) = self.pending_options(d) {
                        self.apply_options(d, core, draft);
                        core.save_state();
                        Self::set_pending(d, false);
                    }
                    return Act::None;
                }
                _ => Act::None,
            },
            DEvent::Cmd { scope, id } => self.on_cmd(d, core, scope, id),
        };
        self.pending_options(d);
        act
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, _core: &mut AppCore) -> Act {
        if self.sync_children(d) {
            self.pending_options(d);
        }
        Act::None
    }
}

impl Options {
    /// Pick up committed child-editor copies (shared cell + dirty flag).
    /// True when any child had committed since the last sync.
    fn sync_children(&mut self, d: &mut DlgCtx) -> bool {
        let mut changed = false;
        // The child flagged its shared list: copy it into the working copy
        // and refill the page list.
        if let Some((cell, dirty)) = &self.logins_shared {
            if dirty.replace(false) {
                changed = true;
                self.wc.site_logins = cell.borrow().clone();
                let rows = self.wc.site_logins.clone();
                Self::logins_fill(&mut d.at(self.pages[pg::LOGINS]), &rows);
            }
        }
        // Advanced-proxy child: no list to refill, just the copy.
        if let Some((cell, dirty)) = &self.proxy_shared {
            if dirty.replace(false) {
                changed = true;
                self.wc.proxy = cell.borrow().clone();
            }
        }
        // Browser-integration children.
        if let Some((cell, dirty)) = &self.browser_shared {
            if dirty.replace(false) {
                changed = true;
                self.wc.browser = cell.borrow().clone();
            }
        }
        // Site-conn child: refill the CONN page list.
        if let Some((cell, dirty)) = &self.siteconns_shared {
            if dirty.replace(false) {
                changed = true;
                self.wc.site_conn = cell.borrow().clone();
                let rows = self.wc.site_conn.clone();
                Self::site_conn_fill(&mut d.at(self.pages[pg::CONN]), &rows);
            }
        }
        // Categories child: sync the copy and reload the Save-to combo
        // and fields.
        if let Some((cell, dirty)) = &self.cats_shared {
            if dirty.replace(false) {
                changed = true;
                self.wc.categories = cell.borrow().clone();
                self.cur_cat = self.cur_cat.min(self.wc.categories.len().saturating_sub(1));
                let root = &self
                    .displayed
                    .as_ref()
                    .expect("Options is initialized")
                    .download_dir;
                self.refresh_cat_combo(d, root);
            }
        }
        changed
    }
}

// Parity manifest: one WIRED set per page template (the registry keys
// rows by the page's own template id).
pub const WIRED_GENERAL: &[i32] = &[1056, 1061, 1351, 1633, 1866, 1865, 1367, 1688, 1721];
pub const WIRED_FILETYPES: &[i32] = &[1071, 1077, 1031, 1629, 1656, 1447];
pub const WIRED_CONN: &[i32] = &[1344, 1345, 1346, 1023, 1206, 1445, 1446, 1450, 1254, 1268];
pub const WIRED_SAVETO: &[i32] = &[
    1344, 1346, 1282, 1038, 1136, 1624, 1032, 1049, 1190, 1217, 1054, 1448, 1449, 1795, 1796,
];
pub const WIRED_DOWNLOADS: &[i32] = &[
    1688, 1059, 1862, 1623, 1236, 1739, 1738, 1615, 1867, 1443, 1840, 1841,
];
pub const WIRED_PROXY: &[i32] = &[
    1863, 1844, 1826, 1825, 1796, 1660, 1823, 1103, 1104, 1105, 1106, 1782, 1783, 1784, 1777, 1376,
    1116,
];

/// Check one of the page's four mode radios. BM_SETCHECK on a
/// BS_AUTORADIOBUTTON doesn't clear its group, and set_chk is that raw
/// message, so the siblings are spelled out.
fn set_proxy_radio(d: &mut DlgCtx, page: usize, on: i32) {
    for id in [1826, 1825, 1796, 1823] {
        d.at(page).set_chk(id, id == on);
    }
}
pub const WIRED_LOGINS: &[i32] = &[1024, 1087, 1196, 1050];
pub const WIRED_SOUNDS: &[i32] = &[1028, 1172, 1092, 1091];

/// The shell's own wired controls (OPTS has no template row in
/// layouts.rs; kept for the report and external checks).
pub const SHEET_WIRED: &[i32] = &[TAB, OK, CANCEL, APPLY];
