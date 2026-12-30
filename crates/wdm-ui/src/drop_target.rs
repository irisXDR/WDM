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

//! The floating drop zone: a borderless always-on-top square (D187's
//! 35x23 du frame) that takes file drops. egui's secondary viewport
//! receives `raw.dropped_files` on every OS. On Windows
//! `ole_drop::ensure` registers our own IDropTarget on this window's HWND
//! (found by title), so URL and text drags reach the app like the Win32
//! target did.

use wdm::appcore::AppCore;

use crate::shell::ShellState;

const VIEWPORT_ID: &str = "wdm-drop-target";

/// The native window title, invisible under `decorations(false)`, used to
/// locate this viewport's HWND.
pub const TITLE: &str = "wdm-drop-target";

/// Toggle writes through like Win32's WM_DESTROY arm: a user close clears
/// the persisted flag, the launcher re-opens when it was left on.
pub fn toggle(sh: &mut ShellState, core: &mut AppCore) {
    sh.drop_open = !sh.drop_open;
    core.settings.drop_target = sh.drop_open;
    core.save_state();
}

/// Effects a zone-viewport paint produces. On macOS the 'static deferred
/// callback can't borrow `sh`/`core`, so it queues them and `draw` applies
/// them next pass (dlgrt's `OpenDialog::events` model).
enum ZoneEv {
    /// Window close requested: toggle off.
    Close,
    /// Right-click: open the menu at `Pos2` (absolute screen coords).
    MenuAt(egui::Pos2),
    /// Files dropped on the zone.
    Dropped(Vec<std::path::PathBuf>),
}

/// Effects a menu-viewport paint produces.
enum MenuEv {
    /// Dismiss without action (deactivate, outside click, Alt+F4).
    Dismiss,
    /// The window gained focus — `drop_menu_had_focus`.
    HadFocus,
    /// "Open WDM": raise the main window, then dismiss.
    OpenMain,
    /// "Hide drop target": toggle off, then dismiss.
    HideTarget,
}

#[cfg(target_os = "macos")]
mod imp {
    use super::{MenuEv, ZoneEv};
    use std::cell::{Cell, RefCell};

    thread_local! {
        /// Queued effects from the 'static deferred callbacks (macOS
        /// immediate viewports paint black: eframe 0.37).
        pub static ZONE_EVENTS: RefCell<Vec<ZoneEv>> = const { RefCell::new(Vec::new()) };
        pub static MENU_EVENTS: RefCell<Vec<MenuEv>> = const { RefCell::new(Vec::new()) };
        /// `sh.drop_menu_had_focus` mirrored for the menu callback, which
        /// can't borrow ShellState; `draw_menu` refreshes it each frame.
        pub static MENU_HAD_FOCUS: Cell<bool> = const { Cell::new(false) };
    }
}

#[cfg(target_os = "macos")]
use imp::{MENU_EVENTS, MENU_HAD_FOCUS, ZONE_EVENTS};

fn zone_builder() -> egui::ViewportBuilder {
    egui::ViewportBuilder::default()
        .with_title(TITLE)
        .with_always_on_top()
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([56.0, 42.0])
}

/// The zone's body, shared by the immediate and deferred paints.
/// `ole_hover` is platform state (dead off Windows); shell writes go out
/// through `fx`.
fn paint_zone(ui: &mut egui::Ui, ole_hover: bool, fx: &mut Vec<ZoneEv>) {
    // OS close (Alt-F4 / taskbar): same persist-clear as "Hide drop
    // target".
    if ui.input(|i| i.viewport().close_requested()) {
        fx.push(ZoneEv::Close);
        return;
    }
    // winit file-drag hover, or our IDropTarget's DragEnter (URL/text
    // drags, and files once winit's own target is revoked).
    let hovered = ui.input(|i| !i.raw.hovered_files.is_empty()) || ole_hover;
    let r = ui.max_rect();
    let (bg, edge) = if hovered {
        (
            egui::Color32::from_rgb(0x1b, 0x5e, 0xa8),
            egui::Color32::WHITE,
        )
    } else {
        (
            egui::Color32::from_rgb(0x2b, 0x2b, 0x2b),
            egui::Color32::from_rgb(0x66, 0x66, 0x66),
        )
    };
    let painter = ui.painter();
    painter.rect_filled(r, 0.0, bg);
    painter.rect_stroke(
        r,
        3.0,
        egui::Stroke::new(1.5, edge),
        egui::StrokeKind::Inside,
    );
    let label = painter.layout_no_wrap(
        "WDM".into(),
        egui::FontId::proportional(9.0),
        egui::Color32::WHITE,
    );
    let icon = crate::theme::app_icon(ui.ctx());
    let icon_height = if icon.is_some() { 20.0 } else { 0.0 };
    let top = (r.center().y - (icon_height + label.size().y) / 2.0).round();
    if let Some(tex) = icon {
        let icon_rect = egui::Rect::from_center_size(
            egui::pos2(r.center().x, top + 9.0),
            egui::Vec2::splat(18.0),
        );
        painter.image(
            tex,
            icon_rect,
            egui::Rect::from_min_max(egui::Pos2::ZERO, egui::pos2(1.0, 1.0)),
            egui::Color32::WHITE,
        );
    }
    painter.galley(
        egui::pos2(
            (r.center().x - label.size().x / 2.0).round(),
            top + icon_height,
        ),
        label,
        egui::Color32::WHITE,
    );

    let resp = ui.interact(r, ui.scope_id().with("zone"), egui::Sense::click_and_drag());
    // Left-drag moves the borderless square (Win32's
    // HTCAPTION trick → ViewportCommand::StartDrag).
    if resp.drag_started() {
        ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
    }
    // Bring the main window forward
    // or hide the target. The 56x42 viewport can't host a
    // popup — record the click and draw_menu renders it as
    // its own viewport at the same screen spot.
    if resp.secondary_clicked() {
        let local = ui.input(|i| i.pointer.interact_pos()).unwrap_or(r.center());
        // Absolute screen position for the menu viewport.
        let pos = ui.input(|i| {
            i.viewport()
                .outer_rect
                .map(|o| local + o.min.to_vec2())
                .unwrap_or(local)
        });
        fx.push(ZoneEv::MenuAt(pos));
    }

    // File drops land on this viewport's own raw input.
    let paths: Vec<std::path::PathBuf> = ui.input(|i| {
        i.raw
            .dropped_files
            .iter()
            .map(|f| f.path().to_path_buf())
            .filter(|p| !p.as_os_str().is_empty())
            .collect()
    });
    if !paths.is_empty() {
        fx.push(ZoneEv::Dropped(paths));
    }
}

fn apply_zone_events(fx: Vec<ZoneEv>, sh: &mut ShellState, core: &mut AppCore) -> bool {
    let mut open = true;
    for ev in fx {
        match ev {
            ZoneEv::Close => open = false,
            ZoneEv::MenuAt(pos) => {
                sh.drop_menu = Some(pos);
                sh.drop_menu_had_focus = false;
            }
            ZoneEv::Dropped(paths) => core.add_urls_from_files(&paths),
        }
    }
    open
}

/// Draw the drop-target viewport — called every frame while
/// `sh.drop_open` (dlg.rs' `app.drop_hwnd != 0`). Windows/Linux use
/// `show_viewport_immediate` (non-'static, mutates core directly);
/// macOS uses `show_viewport_deferred` — eframe 0.37's immediate
/// viewports render black there.
pub fn draw(ctx: &egui::Context, sh: &mut ShellState, core: &mut AppCore) {
    if !sh.drop_open {
        // Menu-toggle close skips the viewport body — revoke here
        // too so the dead HWND doesn't keep the registration.
        #[cfg(windows)]
        if sh.ole.hwnd != 0 {
            unsafe { crate::ole_drop::revoke(sh.ole.hwnd) };
            sh.ole.hwnd = 0;
        }
        return;
    }
    // dlg.rs:4112-4120 — RegisterDragDrop on the target HWND. The
    // viewport's native window appears a frame or two after the
    // first show; `ensure` polls until it exists.
    #[cfg(windows)]
    crate::ole_drop::ensure(&mut sh.ole);
    crate::theme::apply_icon(ctx);
    #[cfg(windows)]
    let ole_hover = sh.ole.hover;
    #[cfg(not(windows))]
    let ole_hover = false;

    #[cfg(target_os = "macos")]
    {
        let vp_id = egui::ViewportId::from_hash_of(VIEWPORT_ID);
        let parent_ctx = ctx.clone();
        ctx.show_viewport_deferred(vp_id, zone_builder(), move |ui, _class| {
            let produced = ZONE_EVENTS.with(|q| {
                let mut q = q.borrow_mut();
                let n = q.len();
                paint_zone(ui, ole_hover, &mut q);
                q.len() != n
            });
            // Wake the parent pass so queued effects apply now —
            // `ui.ctx()` here is this viewport's own context.
            if produced {
                parent_ctx.request_repaint();
            }
        });
        // Deferred callbacks queue effects between passes — drain
        // what earlier repaints produced.
        let fx = ZONE_EVENTS.with(|q| std::mem::take(&mut *q.borrow_mut()));
        let open = apply_zone_events(fx, sh, core);
        if !open {
            // The menu dies with its target (TrackPopupMenu is owned
            // by the same hwnd).
            sh.drop_menu = None;
            sh.drop_menu_had_focus = false;
            toggle(sh, core);
        }
    }

    #[cfg(not(target_os = "macos"))]
    {
        let mut fx = Vec::new();
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of(VIEWPORT_ID),
            zone_builder(),
            |ui, _class| paint_zone(ui, ole_hover, &mut fx),
        );
        let open = apply_zone_events(fx, sh, core);
        if !open {
            // Revoke while the HWND is still alive — the viewport is
            // about to die with the registration attached otherwise.
            #[cfg(windows)]
            if sh.ole.hwnd != 0 {
                unsafe { crate::ole_drop::revoke(sh.ole.hwnd) };
                sh.ole.hwnd = 0;
            }
            // The menu dies with its target (TrackPopupMenu is owned
            // by the same hwnd).
            sh.drop_menu = None;
            sh.drop_menu_had_focus = false;
            toggle(sh, core);
        }
    }
}

/// The menu's body, shared by both render paths — `had_focus` is the
/// persisted flag (shell field on Windows/Linux, TLS mirror on
/// macOS); writes go out through `fx`.
fn paint_menu(ui: &mut egui::Ui, had_focus: bool, fx: &mut Vec<MenuEv>) {
    // OS close (Alt+F4).
    if ui.input(|i| i.viewport().close_requested()) {
        fx.push(MenuEv::Dismiss);
        return;
    }
    // TrackPopupMenu dismisses on deactivate. The flag is
    // needed because a brand-new viewport may not have focus on its first
    // frames.
    let focused = ui.input(|i| i.focused);
    if focused {
        fx.push(MenuEv::HadFocus);
    }
    // macOS defers the deactivate-dismiss to the parent pass: a borderless
    // window's `focused` flickers on creation, so focus loss can't be
    // trusted per window.
    if cfg!(not(target_os = "macos")) && had_focus && !focused {
        fx.push(MenuEv::Dismiss);
        return;
    }
    egui::Frame::popup(ui.style()).show(ui, |ui| {
        ui.set_min_width(110.0);
        if ui
            .add(egui::Button::new(
                egui::RichText::new("Open WDM").font(crate::theme::ui_font()),
            ))
            .clicked()
        {
            ui.ctx()
                .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Visible(true));
            ui.ctx().send_viewport_cmd_to(
                egui::ViewportId::ROOT,
                egui::ViewportCommand::Minimized(false),
            );
            ui.ctx()
                .send_viewport_cmd_to(egui::ViewportId::ROOT, egui::ViewportCommand::Focus);
            fx.push(MenuEv::OpenMain);
        }
        if ui
            .add(egui::Button::new(
                egui::RichText::new("Hide drop target").font(crate::theme::ui_font()),
            ))
            .clicked()
        {
            fx.push(MenuEv::HideTarget);
        }
    });
}

fn apply_menu_events(
    fx: Vec<MenuEv>,
    sh: &mut ShellState,
    core: &mut AppCore,
    outside_click: bool,
) {
    let mut open = true;
    for ev in &fx {
        match ev {
            MenuEv::HadFocus => sh.drop_menu_had_focus = true,
            MenuEv::Dismiss => open = false,
            MenuEv::OpenMain => {
                crate::cmd::dispatch(sh, core, crate::cmd::Cmd::Restore);
                open = false;
            }
            MenuEv::HideTarget => {
                toggle(sh, core);
                open = false;
            }
        }
    }
    // A click in the main window dismisses the menu (click-outside).
    if outside_click {
        open = false;
    }
    if !open {
        sh.drop_menu = None;
        sh.drop_menu_had_focus = false;
    }
}

/// The drop target's right-click menu: its own always-on-top viewport at
/// the click point, like Win32's TrackPopupMenu (reachable while the main
/// window is minimized or hidden, and it dies with the drop target). The
/// stub viewport is too small to host it. `sh.drop_menu` holds the click
/// position in screen coords.
pub fn draw_menu(ctx: &egui::Context, sh: &mut ShellState, core: &mut AppCore) {
    if !sh.drop_open {
        sh.drop_menu = None;
        sh.drop_menu_had_focus = false;
        return;
    }
    let Some(pos) = sh.drop_menu else { return };
    // TrackPopupMenu flips at the screen edge: clamp to the work area so
    // both items stay clickable.
    const MENU_W: f32 = 118.0;
    const MENU_H: f32 = 50.0;
    let screen = ctx.input(|i| i.raw.screen_rect);
    let pos = match screen {
        Some(s) => egui::pos2(
            if pos.x + MENU_W > s.max.x {
                (pos.x - MENU_W).max(s.min.x)
            } else {
                pos.x
            },
            if pos.y + MENU_H > s.max.y {
                (pos.y - MENU_H).max(s.min.y)
            } else {
                pos.y
            },
        ),
        None => pos,
    };
    let builder = egui::ViewportBuilder::default()
        .with_title("WDM")
        .with_always_on_top()
        .with_decorations(false)
        .with_resizable(false)
        .with_inner_size([MENU_W, MENU_H])
        .with_position(pos);

    #[cfg(target_os = "macos")]
    {
        MENU_HAD_FOCUS.with(|c| c.set(sh.drop_menu_had_focus));
        let parent_ctx = ctx.clone();
        ctx.show_viewport_deferred(
            egui::ViewportId::from_hash_of("wdm-drop-menu"),
            builder,
            move |ui, _class| {
                let had_focus = MENU_HAD_FOCUS.with(|c| c.get());
                let produced = MENU_EVENTS.with(|q| {
                    let mut q = q.borrow_mut();
                    let n = q.len();
                    paint_menu(ui, had_focus, &mut q);
                    q.len() != n
                });
                if produced {
                    parent_ctx.request_repaint();
                }
            },
        );
        let fx = MENU_EVENTS.with(|q| std::mem::take(&mut *q.borrow_mut()));
        let outside = ctx.input(|i| {
            i.pointer.any_click()
                // Deactivate-dismiss: every viewport unfocused means the
                // app itself resigned, so the menu goes with it.
                || !(i.focused || i.raw.viewports.values().any(|v| v.focused == Some(true)))
        });
        apply_menu_events(fx, sh, core, outside);
    }

    #[cfg(not(target_os = "macos"))]
    {
        let mut fx = Vec::new();
        ctx.show_viewport_immediate(
            egui::ViewportId::from_hash_of("wdm-drop-menu"),
            builder,
            |ui, _class| paint_menu(ui, sh.drop_menu_had_focus, &mut fx),
        );
        let outside = ctx.input(|i| i.pointer.any_click());
        apply_menu_events(fx, sh, core, outside);
    }
}
