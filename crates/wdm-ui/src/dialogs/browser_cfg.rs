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

//! Options -> General's browser-integration buttons: "Keys..." (D229),
//! "Edit..." (context-menu items, D334 Chrome/Edge + D335 Firefox) and
//! "..." (download panel: D340 web players + D348 selected links, with D370
//! exceptions and D488 minimum size). Each edits the Options working copy
//! of `BrowserCfg` (shared cell + dirty flag); Options' Apply saves it.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use wdm::appcore::AppCore;
use wdm::layouts::{self, Ctl, Dlg, K};
use wdm::model::{BrowserCfg, PanelCfg, PanelType};

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};

const SETUP: Dlg = Dlg {
    id: 0x9520,
    cap: "Browser extension setup",
    w: 258,
    h: 102,
    font: "Tahoma",
    ctls: &[
        Ctl {
            k: K::Text,
            id: 100,
            x: 8,
            y: 8,
            w: 58,
            h: 11,
            t: "Browser",
            st: 0x50020000,
        },
        Ctl {
            k: K::ComboList,
            id: 101,
            x: 68,
            y: 6,
            w: 182,
            h: 72,
            t: "",
            st: 0x50010003,
        },
        Ctl {
            k: K::Text,
            id: 102,
            x: 8,
            y: 27,
            w: 242,
            h: 45,
            t: "",
            st: 0x50020000,
        },
        Ctl {
            k: K::Push,
            id: 103,
            x: 8,
            y: 80,
            w: 84,
            h: 14,
            t: "Extension files",
            st: 0x50010000,
        },
        Ctl {
            k: K::Push,
            id: 104,
            x: 97,
            y: 80,
            w: 98,
            h: 14,
            t: "Browser documentation",
            st: 0x50010000,
        },
        Ctl {
            k: K::DefPush,
            id: 1,
            x: 200,
            y: 80,
            w: 50,
            h: 14,
            t: "Close",
            st: 0x50010001,
        },
    ],
};

const CHROMIUM_GUIDE: &str =
    "https://developer.chrome.com/docs/extensions/get-started/tutorial/hello-world#load-unpacked";
const BROWSER_GUIDES: &[(&str, &str, &str)] = &[
    ("Google Chrome", "Open chrome://extensions in Chrome. Turn on Developer mode, choose Load unpacked, and select the WDM extension folder.", CHROMIUM_GUIDE),
    ("Microsoft Edge", "Open edge://extensions in Edge. Turn on Developer mode, choose Load unpacked, and select the WDM extension folder.", "https://learn.microsoft.com/en-us/microsoft-edge/extensions/getting-started/extension-sideloading"),
    ("Mozilla Firefox", "For a temporary install, open about:debugging, choose This Firefox and Load Temporary Add-on, then select manifest.json from the WDM extension folder. Firefox removes the temporary add-on on restart.", "https://extensionworkshop.com/documentation/develop/temporary-installation-in-firefox/"),
    ("Other Chromium browser", "Open the browser's extension manager. Turn on Developer mode, choose Load unpacked, and select the WDM extension folder.", CHROMIUM_GUIDE),
];

pub(super) fn browser_setup() -> Act {
    Act::Open {
        tpl: &SETUP,
        title: SETUP.cap.into(),
        modal: true,
        logic: Box::new(BrowserSetup),
    }
}

struct BrowserSetup;

impl BrowserSetup {
    fn guide(d: &DlgCtx) -> &'static (&'static str, &'static str, &'static str) {
        BROWSER_GUIDES
            .get(d.combo_cur(101) as usize)
            .unwrap_or(&BROWSER_GUIDES[0])
    }
}

impl DialogLogic for BrowserSetup {
    fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
        for (browser, _, _) in BROWSER_GUIDES {
            d.combo_add(101, browser);
        }
        d.combo_sel(101, 0);
        d.set_txt(102, Self::guide(d).1);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Notify {
                id: 101,
                code: crate::dlgrt::CBN_SELCHANGE,
                ..
            } => {
                d.set_txt(102, Self::guide(d).1);
            }
            DEvent::Cmd { id: 103, .. } => {
                let folder = std::env::current_exe().ok().and_then(|exe| {
                    let folder = exe.parent()?.join("extension");
                    folder.join("manifest.json").is_file().then_some(folder)
                });
                if let Some(folder) = folder {
                    core.platform().open_path(&folder);
                } else {
                    core.platform()
                        .open_url("https://github.com/irisXDR/WDM#browser-extension");
                }
            }
            DEvent::Cmd { id: 104, .. } => core.platform().open_url(Self::guide(d).2),
            DEvent::Cmd { id: 1 | 2, .. } => return Act::Close,
            _ => {}
        }
        Act::None
    }
}

/// The Options working copy these dialogs edit, and its "changed" flag.
pub type Shared = (Rc<RefCell<BrowserCfg>>, Rc<Cell<bool>>);

/// A scratch copy for a dialog opened on its own (dev opener, gallery):
/// `direct` dialogs load it from settings and save it back on OK.
fn scratch() -> Shared {
    (
        Rc::new(RefCell::new(BrowserCfg::default())),
        Rc::new(Cell::new(false)),
    )
}

fn save_direct(core: &mut AppCore, cfg: &BrowserCfg) {
    core.settings.browser = cfg.clone();
    core.save_state();
}

// ------------------------------------------------------------- Keys D229

pub const KEYS_WIRED: &[i32] = &[
    1361, 1362, 1363, 1064, 1835, 1067, 1364, 1365, 1373, 1252, 1366, 1754, 1753, 1, 2,
];

/// Runtime text for the second note (the template says "Note 2:").
const NOTE2: &str = "Note 2:\nSometimes when you click on a link, your browser requests other files AT THE SAME TIME like Java scripts, web pages, pictures, etc. When you press and hold down a special key, WDM intercepts these files, and the browser may not request the necessary file because it will not run a Javascript, which has been intercepted by WDM erroneously. If you want to intercept and download only the necessary files with WDM, please turn on the option below:";

pub struct KeysDlg {
    wc: Shared,
    direct: bool,
}

impl KeysDlg {
    pub fn new(wc: Shared) -> Self {
        KeysDlg { wc, direct: false }
    }

    /// Opened on its own: edits settings directly.
    pub fn new_direct() -> Self {
        KeysDlg {
            wc: scratch(),
            direct: true,
        }
    }

    fn sync(d: &mut DlgCtx) {
        let p = d.chk(1361);
        for id in [1362, 1363, 1064, 1835] {
            d.enable(id, p);
        }
        let f = d.chk(1067);
        for id in [1364, 1365, 1373, 1252, 1366] {
            d.enable(id, f);
        }
    }
}

impl DialogLogic for KeysDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.wc.0.borrow_mut() = core.settings.browser.clone();
        }
        let k = self.wc.0.borrow().keys.clone();
        for (id, v) in [
            (1361, k.prevent),
            (1362, k.prevent_alt),
            (1363, k.prevent_shift),
            (1064, k.prevent_ctrl),
            (1835, k.prevent_del),
            (1067, k.force),
            (1364, k.force_alt),
            (1365, k.force_shift),
            (1373, k.force_ctrl),
            (1252, k.force_ins),
            (1366, k.force_needs_click),
            (1753, k.skip_pages),
        ] {
            d.set_chk(id, v);
        }
        d.set_txt(1754, NOTE2);
        Self::sync(d);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        let DEvent::Cmd { id, .. } = ev else {
            return Act::None;
        };
        match id {
            1361 | 1067 => Self::sync(d),
            1 => {
                let mut c = self.wc.0.borrow_mut();
                let k = &mut c.keys;
                k.prevent = d.chk(1361);
                k.prevent_alt = d.chk(1362);
                k.prevent_shift = d.chk(1363);
                k.prevent_ctrl = d.chk(1064);
                k.prevent_del = d.chk(1835);
                k.force = d.chk(1067);
                k.force_alt = d.chk(1364);
                k.force_shift = d.chk(1365);
                k.force_ctrl = d.chk(1373);
                k.force_ins = d.chk(1252);
                k.force_needs_click = d.chk(1366);
                k.skip_pages = d.chk(1753);
                if self.direct {
                    save_direct(core, &c);
                }
                self.wc.1.set(true);
                return Act::Close;
            }
            2 => return Act::Close,
            _ => {}
        }
        Act::None
    }
}

// ------------------------------------------------------ property sheets

pub const TAB: i32 = 0x9300;
pub const OK: i32 = 0x9501;
pub const CANCEL: i32 = 0x9502;

/// The download-panel sheet's shell: tab strip + OK / Cancel (pages are
/// D340 and D348, 323x258 du).
pub static PANELS: Dlg = Dlg {
    id: 0x9310,
    cap: "Customize WDM Download panels in browsers",
    w: 339,
    h: 323,
    font: "Tahoma",
    ctls: &[
        Ctl {
            k: K::Tabs,
            id: TAB,
            x: 4,
            y: 4,
            w: 331,
            h: 296,
            t: "",
            st: 0x50000000,
        },
        Ctl {
            k: K::DefPush,
            id: OK,
            x: 230,
            y: 304,
            w: 50,
            h: 15,
            t: "OK",
            st: 0x50010000,
        },
        Ctl {
            k: K::Push,
            id: CANCEL,
            x: 285,
            y: 304,
            w: 50,
            h: 15,
            t: "Cancel",
            st: 0x50010000,
        },
    ],
};

/// The menu-items sheet's shell (pages D334 / D335, 275x71 du).
pub static MENUS: Dlg = Dlg {
    id: 0x9320,
    cap: "Customize WDM menu items in context menu of browsers",
    w: 291,
    h: 135,
    font: "Tahoma",
    ctls: &[
        Ctl {
            k: K::Tabs,
            id: TAB,
            x: 4,
            y: 4,
            w: 283,
            h: 108,
            t: "",
            st: 0x50000000,
        },
        Ctl {
            k: K::DefPush,
            id: OK,
            x: 182,
            y: 116,
            w: 50,
            h: 15,
            t: "OK",
            st: 0x50010000,
        },
        Ctl {
            k: K::Push,
            id: CANCEL,
            x: 237,
            y: 116,
            w: 50,
            h: 15,
            t: "Cancel",
            st: 0x50010000,
        },
    ],
};

pub const SHEET_WIRED: &[i32] = &[TAB, OK, CANCEL];

// --------------------------------------------- menu items D334 / D335

pub const MENU_WIRED: &[i32] = &[1691, 1693, 1696];

pub struct MenusDlg {
    wc: Shared,
    pages: [usize; 2],
    direct: bool,
}

impl MenusDlg {
    pub fn new(wc: Shared) -> Self {
        MenusDlg {
            wc,
            pages: [0; 2],
            direct: false,
        }
    }

    /// Opened on its own: edits settings directly.
    pub fn new_direct() -> Self {
        MenusDlg {
            direct: true,
            ..MenusDlg::new(scratch())
        }
    }
}

impl DialogLogic for MenusDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.wc.0.borrow_mut() = core.settings.browser.clone();
        }
        for (i, (name, tpl)) in [
            (" Chrome, Edge, IE ", &layouts::D334),
            ("Firefox and other Mozilla based", &layouts::D335),
        ]
        .into_iter()
        .enumerate()
        {
            d.tab_add(TAB, name.trim());
            self.pages[i] = d.add_sheet_page(TAB, tpl);
        }
        d.tab_set_sel(TAB, 0);
        d.select_page(0);
        let m = self.wc.0.borrow().menus.clone();
        d.at(self.pages[0]).set_chk(1691, m.chrome_download_with);
        d.at(self.pages[0]).set_chk(1693, m.chrome_all_links);
        d.at(self.pages[1]).set_chk(1691, m.firefox_download_with);
        d.at(self.pages[1]).set_chk(1693, m.firefox_all_links);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Notify {
                scope: 0,
                id: TAB,
                code,
            } if code == crate::dlgrt::TCN_SELCHANGE => {
                d.select_page(d.tab_sel(TAB) as usize);
            }
            DEvent::Cmd { scope: 0, id: OK } => {
                let mut c = self.wc.0.borrow_mut();
                c.menus.chrome_download_with = d.at(self.pages[0]).chk(1691);
                c.menus.chrome_all_links = d.at(self.pages[0]).chk(1693);
                c.menus.firefox_download_with = d.at(self.pages[1]).chk(1691);
                c.menus.firefox_all_links = d.at(self.pages[1]).chk(1693);
                if self.direct {
                    save_direct(core, &c);
                }
                self.wc.1.set(true);
                return Act::Close;
            }
            DEvent::Cmd {
                scope: 0,
                id: CANCEL,
            } => return Act::Close,
            _ => {}
        }
        Act::None
    }
}

// ------------------------------------- download panels D340 / D348

pub const PANEL_WIRED: &[i32] = &[
    1717, 1718, 1023, 1423, 1822, 1742, 1743, 1787, 1725, 1720, 1762,
];
pub const SEL_WIRED: &[i32] = &[1744, 1745, 1746, 1747, 1345, 1423, 1717, 1718];

/// Status note under the web-player type list.
const PANEL_NOTE: &str = "Note: If you uncheck a file type on the list above and if the file type is in the list on \"Options->File Types\" tab, downloads of this file type are captured by WDM automatically and won't be played in the web-player. If you want to prevent it, check the box below:";

pub struct PanelsDlg {
    wc: Shared,
    /// This sheet's own copy (children edit it through `child`).
    cfg: Rc<RefCell<PanelCfg>>,
    child: Rc<Cell<bool>>,
    pages: [usize; 2],
    direct: bool,
}

impl PanelsDlg {
    pub fn new(wc: Shared) -> Self {
        let cfg = Rc::new(RefCell::new(wc.0.borrow().panel.clone()));
        PanelsDlg {
            wc,
            cfg,
            child: Rc::new(Cell::new(false)),
            pages: [0; 2],
            direct: false,
        }
    }

    /// Opened on its own: edits settings directly.
    pub fn new_direct() -> Self {
        PanelsDlg {
            direct: true,
            ..PanelsDlg::new(scratch())
        }
    }

    fn type_row(t: &PanelType) -> Vec<String> {
        vec![
            t.ext.to_ascii_uppercase(),
            if t.min_kb > 0 {
                format!("{} KB", t.min_kb)
            } else {
                String::new()
            },
        ]
    }

    fn fill_types(&self, d: &mut DlgCtx) {
        let p = self.pages[0];
        let mut v = d.at(p);
        v.lv_clear(1023);
        for (i, t) in self.cfg.borrow().types.iter().enumerate() {
            let row = Self::type_row(t);
            v.lv_row(1023, i as i32, &[&row[0], &row[1]]);
            v.lv_check(1023, i as i32, t.on);
        }
    }

    fn fill_sites(&self, d: &mut DlgCtx) {
        let mut v = d.at(self.pages[1]);
        v.lv_clear(1747);
        for (i, s) in self.cfg.borrow().sel_sites.iter().enumerate() {
            v.lv_row(1747, i as i32, &[s]);
        }
    }

    /// The type list's checkboxes into the copy.
    fn read_checks(&self, d: &mut DlgCtx) {
        let v = d.at(self.pages[0]);
        let mut c = self.cfg.borrow_mut();
        for (i, t) in c.types.iter_mut().enumerate() {
            t.on = v.lv_checked(1023, i as i32);
        }
    }

    fn sync_sel(&self, d: &mut DlgCtx) {
        let mut v = d.at(self.pages[1]);
        let only = v.chk(1746);
        v.enable(1747, only);
        v.enable(1423, only);
        v.enable(1345, only);
    }
}

impl DialogLogic for PanelsDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.wc.0.borrow_mut() = core.settings.browser.clone();
            *self.cfg.borrow_mut() = core.settings.browser.panel.clone();
        }
        for (i, (name, tpl)) in [
            ("Web-players", &layouts::D340),
            ("Selected links", &layouts::D348),
        ]
        .into_iter()
        .enumerate()
        {
            d.tab_add(TAB, name);
            self.pages[i] = d.add_sheet_page(TAB, tpl);
        }
        d.tab_set_sel(TAB, 0);
        d.select_page(0);
        let c = self.cfg.borrow().clone();
        {
            let mut v = d.at(self.pages[0]);
            v.set_chk(1717, !c.mini);
            v.set_chk(1718, c.mini);
            v.lv_checkboxes(1023, true);
            v.lv_col(1023, 0, "File type", 90);
            v.lv_col(1023, 1, "Minimum size", -2);
            v.set_txt(1725, PANEL_NOTE);
            v.set_chk(1720, c.no_auto_player);
            v.set_chk(1762, c.show_protected);
        }
        {
            let mut v = d.at(self.pages[1]);
            v.set_chk(1744, c.sel_mode == 0);
            v.set_chk(1745, c.sel_mode == 1);
            v.set_chk(1746, c.sel_mode == 2);
            v.set_chk(1717, !c.sel_mini);
            v.set_chk(1718, c.sel_mini);
            v.lv_col(1747, 0, "Site", -2);
        }
        self.fill_types(d);
        self.fill_sites(d);
        self.sync_sel(d);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        let (p0, p1) = (self.pages[0], self.pages[1]);
        match ev {
            DEvent::Notify {
                scope: 0,
                id: TAB,
                code,
            } if code == crate::dlgrt::TCN_SELCHANGE => {
                d.select_page(d.tab_sel(TAB) as usize);
            }
            DEvent::Cmd { scope: 0, id: OK } => {
                self.read_checks(d);
                let mut c = self.cfg.borrow().clone();
                c.mini = d.at(p0).chk(1718);
                c.no_auto_player = d.at(p0).chk(1720);
                c.show_protected = d.at(p0).chk(1762);
                c.sel_mode = if d.at(p1).chk(1746) {
                    2
                } else if d.at(p1).chk(1745) {
                    1
                } else {
                    0
                };
                c.sel_mini = d.at(p1).chk(1718);
                self.wc.0.borrow_mut().panel = c;
                if self.direct {
                    let all = self.wc.0.borrow().clone();
                    save_direct(core, &all);
                }
                self.wc.1.set(true);
                return Act::Close;
            }
            DEvent::Cmd {
                scope: 0,
                id: CANCEL,
            } => return Act::Close,
            DEvent::Cmd { scope, id } if scope == p0 => match id {
                1742 | 1743 => {
                    let n = self.cfg.borrow().types.len();
                    for i in 0..n {
                        d.at(p0).lv_check(1023, i as i32, id == 1742);
                    }
                }
                1423 => {
                    self.read_checks(d);
                    let (cfg, child) = (self.cfg.clone(), self.child.clone());
                    return Act::Open {
                        tpl: &layouts::D341,
                        title: "Add file type".into(),
                        modal: true,
                        logic: Box::new(crate::dialogs::notices::Input::file_type(
                            move |_core, v| {
                                let e = v.trim().trim_start_matches('.').to_ascii_lowercase();
                                if e.is_empty() || !e.chars().all(|c| c.is_ascii_alphanumeric()) {
                                    return;
                                }
                                // A type already listed is just ticked.
                                let mut c = cfg.borrow_mut();
                                match c.types.iter_mut().find(|t| t.ext == e) {
                                    Some(t) => t.on = true,
                                    None => c.types.push(PanelType {
                                        ext: e,
                                        on: true,
                                        min_kb: 0,
                                    }),
                                }
                                child.set(true);
                            },
                        )),
                    };
                }
                1822 => {
                    self.read_checks(d);
                    let i = d.at(p0).lv_sel(1023);
                    if i < 0 {
                        return Act::None;
                    }
                    return Act::Open {
                        tpl: &layouts::D488,
                        title: "Minimum size".into(),
                        modal: true,
                        logic: Box::new(MinSizeDlg::new(
                            (self.cfg.clone(), self.child.clone()),
                            i as usize,
                        )),
                    };
                }
                1787 => {
                    self.read_checks(d);
                    return Act::Open {
                        tpl: &layouts::D370,
                        title: "Download panel exceptions".into(),
                        modal: true,
                        logic: Box::new(ExceptionsDlg::new((self.cfg.clone(), self.child.clone()))),
                    };
                }
                _ => {}
            },
            DEvent::Cmd { scope, id } if scope == p1 => match id {
                1744..=1746 => self.sync_sel(d),
                1345 => {
                    let i = d.at(p1).lv_sel(1747);
                    if i >= 0 {
                        self.cfg.borrow_mut().sel_sites.remove(i as usize);
                        self.fill_sites(d);
                    }
                }
                1423 => {
                    let (cfg, child) = (self.cfg.clone(), self.child.clone());
                    return Act::Open {
                        tpl: &layouts::D349,
                        title: "Enter site name".into(),
                        modal: true,
                        logic: Box::new(crate::dialogs::notices::Input::site(move |_core, v| {
                            let s = v.trim().to_ascii_lowercase();
                            if s.is_empty() || s.contains(char::is_whitespace) {
                                return;
                            }
                            let mut c = cfg.borrow_mut();
                            if !c.sel_sites.contains(&s) {
                                c.sel_sites.push(s);
                                child.set(true);
                            }
                        })),
                    };
                }
                _ => {}
            },
            _ => {}
        }
        Act::None
    }

    fn polls_while_idle(&self) -> bool {
        true
    }

    fn tick(&mut self, d: &mut DlgCtx, _core: &mut AppCore) -> Act {
        if self.child.replace(false) {
            self.fill_types(d);
            self.fill_sites(d);
        }
        Act::None
    }
}

// --------------------------------------------- D370 / D488 (children)

pub const EXC_WIRED: &[i32] = &[1031, 1, 2];
pub const MIN_WIRED: &[i32] = &[1820, 1660, 1821, 1, 2];

pub struct ExceptionsDlg {
    cfg: Rc<RefCell<PanelCfg>>,
    child: Rc<Cell<bool>>,
    direct: bool,
}

impl ExceptionsDlg {
    pub fn new((cfg, child): (Rc<RefCell<PanelCfg>>, Rc<Cell<bool>>)) -> Self {
        ExceptionsDlg {
            cfg,
            child,
            direct: false,
        }
    }

    /// Opened on its own: edits settings directly.
    pub fn new_direct() -> Self {
        ExceptionsDlg {
            direct: true,
            ..ExceptionsDlg::new(Default::default())
        }
    }
}

impl DialogLogic for ExceptionsDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.cfg.borrow_mut() = core.settings.browser.panel.clone();
        }
        d.set_txt(1031, &self.cfg.borrow().exceptions.join(" "));
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                self.cfg.borrow_mut().exceptions = d
                    .txt(1031)
                    .split_whitespace()
                    .map(|s| s.to_ascii_lowercase())
                    .collect();
                if self.direct {
                    core.settings.browser.panel = self.cfg.borrow().clone();
                    core.save_state();
                }
                self.child.set(true);
                Act::Close
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}

/// The note under the minimum size.
const MIN_NOTE: &str = "Note: This limitation works only if the size of media file is known. There are situations when only duration is known, or nothing is known until file is fully downloaded. For such situations this limitation of file size will not work.";

pub struct MinSizeDlg {
    cfg: Rc<RefCell<PanelCfg>>,
    child: Rc<Cell<bool>>,
    row: usize,
    direct: bool,
}

impl MinSizeDlg {
    pub fn new((cfg, child): (Rc<RefCell<PanelCfg>>, Rc<Cell<bool>>), row: usize) -> Self {
        MinSizeDlg {
            cfg,
            child,
            row,
            direct: false,
        }
    }

    /// Opened on its own (the first file type): edits settings directly.
    pub fn new_direct() -> Self {
        MinSizeDlg {
            direct: true,
            ..MinSizeDlg::new(Default::default(), 0)
        }
    }
}

impl DialogLogic for MinSizeDlg {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        if self.direct {
            *self.cfg.borrow_mut() = core.settings.browser.panel.clone();
        }
        let c = self.cfg.borrow();
        let Some(t) = c.types.get(self.row) else {
            return;
        };
        d.set_txt(1820, &format!("{}:", t.ext.to_ascii_uppercase()));
        d.set_txt(1660, &t.min_kb.to_string());
        d.set_txt(1821, MIN_NOTE);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        match ev {
            DEvent::Cmd { id: 1, .. } => {
                let kb = d.txt(1660).trim().parse::<u64>().unwrap_or(0);
                if let Some(t) = self.cfg.borrow_mut().types.get_mut(self.row) {
                    t.min_kb = kb;
                }
                if self.direct {
                    core.settings.browser.panel = self.cfg.borrow().clone();
                    core.save_state();
                }
                self.child.set(true);
                Act::Close
            }
            DEvent::Cmd { id: 2, .. } => Act::Close,
            _ => Act::None,
        }
    }
}
