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

//! The macOS application menu bar, the one place egui can't reach: the
//! strip at the top of the screen belongs to NSApplication, so a macOS
//! build without this shows a bare default menu. muda (via
//! `tray_icon::menu`) installs a real NSMenu through `init_for_nsapp`,
//! built from the same `menus::menu_bar()` table the in-window bar draws:
//! same labels, same `Cmd` dispatch.
//!
//! The module compiles everywhere so Windows/Linux CI keeps it honest;
//! only `init_for_nsapp` and the two call sites are `cfg(macos)`. Menu
//! events share `MenuEvent::receiver()` with the tray menu, so
//! `tray::poll` forwards ids it doesn't own to `MacMenu::dispatch`.

use std::collections::HashMap;

use tray_icon::menu::accelerator::{Accelerator, Code, Modifiers};
use tray_icon::menu::{CheckMenuItem, Menu, MenuId, MenuItem, PredefinedMenuItem, Submenu};
use wdm::appcore::AppCore;
use wdm::model::Settings;

use crate::cmd::{self, Cmd, SelSummary};
use crate::menus::{self, Node};
use crate::shell::ShellState;

/// A menu item whose enabled/check state syncs every frame.
enum Handle {
    Plain(MenuItem),
    Check(CheckMenuItem),
}

/// Live app-menu state: the Menu plus a flat `id -> (handle, cmd)` map for
/// event dispatch and per-frame enabled/check sync.
pub struct MacMenu {
    pub language: wdm::model::DesktopLanguage,
    _menu: Menu,
    items: Vec<(MenuId, Handle, Cmd)>,
    ids: HashMap<MenuId, Cmd>,
    /// The "Hide/Show categories" item index; its label flips with
    /// `categories_visible` (cmd::hide_cats_label).
    hide_cats: Option<usize>,
}

/// muda parses `CmdOrCtrl` to Cmd on macOS and Ctrl elsewhere, exactly the
/// semantic the `Ctrl+` labels mean here.
fn accel_of(text: &str) -> Option<Accelerator> {
    text.replace("Ctrl", "CmdOrCtrl").parse().ok()
}

/// `"&Find\tCtrl+F"` -> (`"Find"`, `Some(CmdOrCtrl+F)`): `&` mnemonics and
/// the tab accel column are Win32 menu idioms, not macOS text.
fn mac_label(label: &str) -> (String, Option<Accelerator>) {
    let (text, accel) = menus::split_label(label);
    (
        text.replace('&', ""),
        if accel.is_empty() {
            None
        } else {
            accel_of(&accel)
        },
    )
}

/// The enabled rule, reusable per item.
fn item_enabled(c: &Cmd, sum: &SelSummary) -> bool {
    cmd::enabled(c, sum).unwrap_or(true)
}

impl MacMenu {
    /// Build and install. `init_for_nsapp` needs NSApplication alive, so
    /// this runs on the first frame like the tray's lazy init.
    pub fn install(sh: &ShellState, core: &AppCore) -> Option<MacMenu> {
        let language = core.settings.desktop_language;
        let menu = Menu::new();
        let mut items = Vec::new();
        let mut ids = HashMap::new();
        let mut hide_cats = None;
        // AppKit reserves the first submenu for the application. Route Quit
        // through WDM's save-and-stop path even when a child window is key.
        let app_menu = Submenu::new("WDM", true);
        let quit_id = MenuId("wdm.quit".into());
        let quit = MenuItem::with_id(
            quit_id.clone(),
            crate::language::text(language, "Quit WDM"),
            true,
            Some(Accelerator::new(Modifiers::META, Code::KeyQ)),
        );
        app_menu.append(&quit).ok()?;
        menu.append(&app_menu).ok()?;
        ids.insert(quit_id, Cmd::Exit);
        for top in menus::menu_bar() {
            let Node::Sub { label, children } = top else {
                continue;
            };
            let (text, _) = mac_label(crate::language::text(language, &label));
            let sub = Submenu::new(text, true);
            Self::fill(
                &sub,
                &children,
                &mut items,
                &mut ids,
                &mut hide_cats,
                language,
            );
            menu.append(&sub).ok()?;
        }
        // NSApplication eats menus installed after activation; the first
        // frame is still early enough.
        #[cfg(target_os = "macos")]
        menu.init_for_nsapp();
        let mut this = MacMenu {
            language,
            _menu: menu,
            items,
            ids,
            hide_cats,
        };
        this.sync(sh, core);
        Some(this)
    }

    /// Recursive Node -> muda item fill; commands with a `checked` source
    /// become CheckMenuItem (menus::draw's check gutter).
    fn fill(
        parent: &Submenu,
        children: &[Node],
        items: &mut Vec<(MenuId, Handle, Cmd)>,
        ids: &mut HashMap<MenuId, Cmd>,
        hide_cats: &mut Option<usize>,
        language: wdm::model::DesktopLanguage,
    ) {
        for n in children {
            match n {
                Node::Sep => {
                    let _ = parent.append(&PredefinedMenuItem::separator());
                }
                Node::Sub { label, children } => {
                    let (text, _) = mac_label(crate::language::text(language, label));
                    let sub = Submenu::new(text, true);
                    Self::fill(&sub, children, items, ids, hide_cats, language);
                    let _ = parent.append(&sub);
                }
                Node::Item { label, cmd } => {
                    let (text, accel) = match cmd {
                        Cmd::Find => (
                            crate::language::text(language, "Find").to_owned(),
                            Some(Accelerator::new(Modifiers::META, Code::KeyF)),
                        ),
                        Cmd::FindNext => (
                            crate::language::text(language, "Find Next").to_owned(),
                            Some(Accelerator::new(Modifiers::empty(), Code::F3)),
                        ),
                        _ => mac_label(crate::language::text(language, label)),
                    };
                    let id = MenuId(format!("wdm.{}", ids.len()));
                    ids.insert(id.clone(), *cmd);
                    let checked = cmd::checked(cmd, &Settings::default(), false, true).is_some();
                    if *cmd == Cmd::HideCats {
                        *hide_cats = Some(items.len());
                    }
                    let h = if checked {
                        Handle::Check(CheckMenuItem::with_id(id.clone(), text, true, false, accel))
                    } else {
                        Handle::Plain(MenuItem::with_id(id.clone(), text, true, accel))
                    };
                    match &h {
                        Handle::Plain(it) => {
                            let _ = parent.append(it);
                        }
                        Handle::Check(it) => {
                            let _ = parent.append(it);
                        }
                    }
                    items.push((id, h, *cmd));
                }
                // The persistent NSMenu can't re-expand per queue, so it
                // offers the two built-in queues.
                Node::DynStart | Node::DynStop => {
                    let start = matches!(n, Node::DynStart);
                    for (q, name) in [(1u64, "Main download queue"), (2, "Synchronization queue")] {
                        let c = if start {
                            Cmd::QueueStartQ(q)
                        } else {
                            Cmd::QueueStopQ(q)
                        };
                        let id = MenuId(format!("wdm.{}", ids.len()));
                        ids.insert(id.clone(), c);
                        let it = MenuItem::with_id(
                            id.clone(),
                            crate::language::queue_action(
                                language,
                                start,
                                crate::language::text(language, name),
                            ),
                            true,
                            None,
                        );
                        let _ = parent.append(&it);
                        items.push((id, Handle::Plain(it), c));
                    }
                }
                Node::Fixed { .. } | Node::QueueMenu => {}
            }
        }
    }

    /// Per-frame state sync: menus::draw computes enabled/checked at popup
    /// time, a persistent NSMenu must be updated out-of-band.
    pub fn sync(&mut self, sh: &ShellState, core: &AppCore) {
        let sum = SelSummary::of(&core.items, &sh.sel_ids);
        for (i, (_, h, c)) in self.items.iter().enumerate() {
            let enabled = item_enabled(c, &sum)
                && (sh.dlgs.blocking_modal().is_none() || matches!(c, Cmd::Exit | Cmd::Grabber))
                && (!matches!(c, Cmd::Find | Cmd::FindNext) || !sh.dlgs.any_open());
            match h {
                Handle::Plain(it) => it.set_enabled(enabled),
                Handle::Check(it) => {
                    it.set_enabled(enabled);
                    it.set_checked(
                        cmd::checked(c, &core.settings, sh.drop_open, sh.tray_vis).unwrap_or(false),
                    );
                }
            }
            if Some(i) == self.hide_cats {
                let (text, _) = mac_label(crate::language::text(
                    self.language,
                    cmd::hide_cats_label(core.settings.categories_visible),
                ));
                match h {
                    Handle::Plain(it) => it.set_text(text),
                    Handle::Check(it) => it.set_text(text),
                }
            }
        }
    }

    /// A menu event the tray didn't own, dispatched through the same
    /// `cmd::dispatch` the in-window bar uses.
    pub fn dispatch(&self, id: &MenuId, sh: &mut ShellState, core: &mut AppCore) {
        if let Some(c) = self.ids.get(id) {
            if *c != Cmd::Exit {
                if let Some(modal) = sh.dlgs.blocking_modal() {
                    let template = modal.tpl.id;
                    sh.dlgs.raise_tpl(&[template]);
                    return;
                }
            }
            cmd::dispatch(sh, core, *c);
        }
    }
}
