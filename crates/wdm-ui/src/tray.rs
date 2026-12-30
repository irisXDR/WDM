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

//! System tray icon, menu, and event dispatch.

use tray_icon::menu::{
    CheckMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem, Submenu,
};
use tray_icon::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

use wdm::appcore::AppCore;

use crate::cmd::{self, Cmd};
use crate::shell::ShellState;

fn brand_tray_image(size: u32) -> Option<image::DynamicImage> {
    let ico = include_bytes!("../../../res/tray-brand.ico");
    crate::icons::ico_frame(ico, size).or_else(|| {
        crate::icons::ico_frame(ico, 64)
            .map(|img| img.resize_exact(size, size, image::imageops::FilterType::Triangle))
    })
}

/// The app icon decoded for the tray. `Icon` is `!Sync` on some platforms,
/// so it is built at tray-init rather than cached.
fn tray_rgba(classic: bool) -> Option<tray_icon::Icon> {
    let img = if classic {
        image::load_from_memory(include_bytes!("../../../res/tray-classic.png")).ok()?
    } else {
        brand_tray_image(wdm::platform::sys::tray_icon_pixels())?
    };
    let rgba = img.to_rgba8();
    tray_icon::Icon::from_rgba(rgba.as_raw().clone(), rgba.width(), rgba.height()).ok()
}

/// One tray-menu row as data: label plus the command it dispatches, a
/// separator, or a submenu.
pub enum TrayRow {
    Item(&'static str, Cmd),
    Sep,
    Sub(&'static str, Vec<TrayRow>),
}

pub fn tray_rows() -> Vec<TrayRow> {
    use TrayRow::*;
    vec![
        Item("Help", Cmd::HelpContents),
        Item("About WDM", Cmd::About),
        Sep,
        Sub(
            "Speed Limiter",
            vec![
                Item("Turn on", Cmd::LimOn),
                Item("Turn off", Cmd::LimOff),
                Sep,
                Item("Settings...", Cmd::LimSettings),
            ],
        ),
        Sep,
        Item("Show drop target", Cmd::DropTarget),
        Item("Restore", Cmd::Restore),
        Sep,
        Item("Exit", Cmd::Exit),
    ]
}

/// Live tray state; `None` when the platform rejected the icon (headless
/// Linux, no StatusNotifier host, test runners). The menu check then
/// answers `false`, as when Win32's tray window is absent.
pub struct Tray {
    pub(crate) language: wdm::model::DesktopLanguage,
    icon: TrayIcon,
    /// Menu id → command.
    ids: Vec<(MenuId, Cmd)>,
    /// Check items (Turn on/off, Show drop target), resynced per frame.
    checks: Vec<(CheckMenuItem, Cmd)>,
}

impl Tray {
    pub(crate) fn with_language(
        classic: bool,
        language: wdm::model::DesktopLanguage,
    ) -> Option<Tray> {
        let menu = Menu::new();
        let mut ids = Vec::new();
        let mut checks = Vec::new();
        for row in tray_rows() {
            match row {
                TrayRow::Sep => menu.append(&PredefinedMenuItem::separator()).ok()?,
                TrayRow::Item(label, c) => {
                    Self::add(
                        &|it| menu.append(it).is_ok(),
                        crate::language::text(language, label),
                        c,
                        &mut ids,
                        &mut checks,
                    )?;
                }
                TrayRow::Sub(label, rows) => {
                    let sub = Submenu::new(crate::language::text(language, label), true);
                    for r in rows {
                        match r {
                            TrayRow::Sep => sub.append(&PredefinedMenuItem::separator()).ok()?,
                            TrayRow::Item(l, c) => Self::add(
                                &|it| sub.append(it).is_ok(),
                                crate::language::text(language, l),
                                c,
                                &mut ids,
                                &mut checks,
                            )?,
                            TrayRow::Sub(..) => {}
                        }
                    }
                    menu.append(&sub).ok()?;
                }
            }
        }
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_tooltip("WDM - Web Download Manager")
            .with_icon(tray_rgba(classic)?)
            .build()
            .ok()?;
        Some(Tray {
            icon,
            ids,
            checks,
            language,
        })
    }

    fn add(
        parent: &dyn Fn(&dyn tray_icon::menu::IsMenuItem) -> bool,
        label: &str,
        c: Cmd,
        ids: &mut Vec<(MenuId, Cmd)>,
        checks: &mut Vec<(CheckMenuItem, Cmd)>,
    ) -> Option<()> {
        let checkable = cmd::checked(&c, &wdm::model::Settings::default(), false, true).is_some();
        if checkable {
            let it = CheckMenuItem::new(label, true, false, None);
            ids.push((it.id().clone(), c));
            parent(&it).then_some(())?;
            checks.push((it, c));
        } else {
            let it = MenuItem::new(label, true, None);
            ids.push((it.id().clone(), c));
            parent(&it).then_some(())?;
        }
        Some(())
    }

    pub fn set_style(&self, classic: bool) -> Result<(), String> {
        let icon = tray_rgba(classic).ok_or("Could not read the WDM tray artwork.")?;
        self.icon.set_icon(Some(icon)).map_err(|e| e.to_string())
    }
    pub fn set_visible(&self, on: bool) {
        let _ = self.icon.set_visible(on);
    }

    /// Check marks follow the live state (limiter, drop target).
    fn sync(&self, sh: &ShellState, core: &AppCore) {
        for (it, c) in &self.checks {
            let on = cmd::checked(c, &core.settings, sh.drop_open, sh.tray_vis) == Some(true);
            if it.is_checked() != on {
                it.set_checked(on);
            }
        }
    }

    fn cmd_for(&self, id: &MenuId) -> Option<Cmd> {
        self.ids.iter().find(|(i, _)| i == id).map(|(_, c)| *c)
    }
}

/// Left-click restore/hide, shared by the tray click and the Restore menu
/// item. A minimized window counts as hidden, so a click restores.
pub fn toggle_window(sh: &mut ShellState, core: &mut AppCore) {
    if core.window_visible && !sh.minimized {
        core.window_visible = false;
    } else {
        core.window_visible = true;
        sh.show_window = true; // un-minimize + focus like app::show_window
    }
}

pub(crate) struct NativeEvents {
    clicks: std::sync::mpsc::Receiver<TrayIconEvent>,
    menus: std::sync::mpsc::Receiver<MenuEvent>,
}

impl NativeEvents {
    pub(crate) fn install(ctx: &egui::Context) -> Self {
        let (tx, clicks) = std::sync::mpsc::channel();
        let root = ctx.clone();
        TrayIconEvent::set_event_handler(Some(move |event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Down,
                    ..
                }
            ) && tx.send(event).is_ok()
            {
                root.request_repaint_of(egui::ViewportId::ROOT);
            }
        }));
        let (tx, menus) = std::sync::mpsc::channel();
        let root = ctx.clone();
        MenuEvent::set_event_handler(Some(move |event| {
            if tx.send(event).is_ok() {
                root.request_repaint_of(egui::ViewportId::ROOT);
            }
        }));
        Self { clicks, menus }
    }
}

/// Per-frame drain of click and menu events.
pub fn poll(sh: &mut ShellState, core: &mut AppCore) {
    if let Some(Some(tray)) = sh.tray.as_ref() {
        tray.sync(sh, core);
    }
    let events = sh.native_events.take();
    for ev in TrayIconEvent::receiver()
        .try_iter()
        .chain(events.iter().flat_map(|e| e.clicks.try_iter()))
    {
        if let TrayIconEvent::Click {
            button: MouseButton::Left,
            button_state: MouseButtonState::Down,
            ..
        } = ev
        {
            toggle_window(sh, core);
        }
    }
    // The macOS app menu shares MenuEvent::receiver(): take it out so
    // dispatch can borrow `sh` freely, then put it back.
    let mut mb = sh.menubar.take();
    for ev in MenuEvent::receiver()
        .try_iter()
        .chain(events.iter().flat_map(|e| e.menus.try_iter()))
    {
        let tray_cmd = match sh.tray.as_ref() {
            Some(Some(t)) => t.cmd_for(&ev.id),
            _ => None,
        };
        match tray_cmd {
            // Exit takes File > Exit's path (D352, then the core saves and
            // stops).
            Some(c) => cmd::dispatch(sh, core, c),
            None => {
                if let Some(m) = mb.as_ref() {
                    m.dispatch(&ev.id, sh, core);
                }
            }
        }
    }
    if let Some(m) = mb.as_mut() {
        m.sync(sh, core);
    }
    sh.menubar = mb;
    sh.native_events = events;
}

#[cfg(test)]
#[test]
fn brand_tray_image_matches_requested_pixels() {
    for size in [16, 20, 24, 27, 28, 32, 40, 48, 64] {
        let img = brand_tray_image(size).expect("tray icon decodes");
        assert_eq!((img.width(), img.height()), (size, size));
    }
}
