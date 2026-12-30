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

//! Template -> egui renderer. Every `layouts::K` kind maps to a widget
//! drawn at its fitted rect; interactions produce the DEvents a ported
//! handler expects (Cmd for clicks, Notify with the Win32 code for
//! selections/edits/changes).

use super::fit::drawn_caption;
use super::style;
use super::wctl;
use super::{dialog_size, CtlOps, DEvent, DlgCtx, Extra, LocalDateTime, OpenDialog, TvItem};
use crate::theme;
use crate::wintext;
use eframe::egui;
use std::collections::HashMap;
use wdm::layouts::{Ctl, Dlg, K};

/// What a render pass produced: events for the logic plus the stats the
/// per-template test asserts on.
#[derive(Default)]
pub struct RenderOut {
    pub events: Vec<DEvent>,
    pub stats: RenderStats,
    /// Every control drawn this pass, in body coordinates; read by the
    /// layout audit (tests) and the dev geometry dump.
    pub drawn: Vec<Drawn>,
}

/// One drawn control: where it landed (moves, docking, page scaling and
/// spawned controls included) and what it showed.
#[derive(Clone)]
pub struct Drawn {
    pub scope: usize,
    pub id: i32,
    pub kind: K,
    pub rect: egui::Rect,
    pub text: String,
    pub enabled: bool,
    pub style: u32,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
pub struct RenderStats {
    pub controls_total: usize,
    pub controls_drawn: usize,
    /// Not created at all (bad template rect) or hidden by style/state.
    pub controls_hidden_by_style: usize,
}

/// The rect a control actually occupies when drawn. Dropdown combos are
/// authored with their full drop-list height (the RC height covers the
/// open list), but only the collapsed edit line is on screen until
/// opened, so siblings may sit inside the authored rect.
pub fn effective_rect(c: &Ctl, r: egui::Rect) -> egui::Rect {
    // Drop combos keep only the one-line field when closed: the authored
    // height is the OPEN list's extent. CBS_SIMPLE keeps the full rect.
    // The style bits decide, never the K label.
    if matches!(
        c.k,
        K::ComboSimple | K::ComboEdit | K::ComboList | K::ComboEx
    ) && style::combo_style(c.st) != style::CBS_SIMPLE
    {
        let h = r.height().min(wctl::combo_h());
        egui::Rect::from_min_size(r.min, egui::vec2(r.width(), h))
    } else {
        r
    }
}

pub fn is_interactive(k: &K) -> bool {
    matches!(
        k,
        K::Push
            | K::DefPush
            | K::Check
            | K::AutoCheck
            | K::Radio
            | K::AutoRadio
            | K::State3
            | K::AutoCheck3
            | K::Edit
            | K::EditMulti
            | K::EditPass
            | K::EditRead
            | K::ComboSimple
            | K::ComboEdit
            | K::ComboList
            | K::ComboEx
            | K::ListBox
            | K::LvReport
            | K::LvList
            | K::LvIcon
            | K::LvSmall
            | K::Tree
            | K::Tabs
            | K::Spin
            | K::DateTime
    )
}

/// Strip `&` mnemonics for display; `SS_NOPREFIX` keeps them literal.
/// `<a href>` markup is unwrapped only on K::Link; plain statics draw
/// angle-bracket text verbatim (fit still measures the stripped width).
fn caption(c: &Ctl, text: &str) -> String {
    let t = if matches!(c.k, K::Link) {
        drawn_caption(text)
    } else {
        text.to_string()
    };
    if style::noprefix(c.st) {
        t
    } else {
        t.replace('&', "")
    }
}

/// The `&X` mnemonic in a caption (first marked char, lowercased).
pub(crate) fn mnemonic(t: &str) -> Option<char> {
    let mut chars = t.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '&' {
            if let Some(&n) = chars.peek() {
                if n != '&' {
                    return Some(n.to_ascii_lowercase());
                }
                chars.next();
            }
        }
    }
    None
}

/// Fitted rects for a template, keyed by control id, in dialog-space
/// points; shared by the window renderer, page layout and overlap test.
pub fn fitted_rects(ctx: &egui::Context, tpl: &'static Dlg) -> HashMap<usize, egui::Rect> {
    fitted_rects_units(ctx, tpl, false)
}

/// `fitted_rects` in a property-sheet page's units when `sheet`.
pub fn fitted_rects_units(
    ctx: &egui::Context,
    tpl: &'static Dlg,
    sheet: bool,
) -> HashMap<usize, egui::Rect> {
    // Keyed by ctl INDEX, not id — static controls share id -1/65535.
    super::fit::fit_rects_units(ctx, tpl, theme::dlg_font(), sheet)
        .into_iter()
        .enumerate()
        .filter_map(|(i, r)| r.map(|r| (i, r)))
        .collect()
}

// ------------------------------------------------------------ frame

/// Client size and the template's offset inside it, in px: the template's
/// du(w)x(h), the legacy padded client when
/// `edge_margins`, plus any `set_extra_h` / `set_client_pad` growth.
pub(crate) fn client_geometry(d: &OpenDialog) -> (egui::Vec2, egui::Vec2) {
    let tpl = d.tpl;
    let (mut size, c_off) = if d.edge_margins {
        // Each term rounds on its own: du_x(w) + du_x(10), not du_x(w + 10).
        (
            egui::vec2(
                (super::du_px_x(tpl.w) + super::du_px_x(10)) as f32,
                (super::du_px_y(tpl.h) + super::du_px_y(12)) as f32,
            ),
            egui::vec2(super::du_px_x(4) as f32, super::du_px_y(2) as f32),
        )
    } else {
        (
            egui::vec2(super::du_px_x(tpl.w) as f32, super::du_px_y(tpl.h) as f32),
            egui::Vec2::ZERO,
        )
    };
    size.y += d.ctx.extra_h_px();
    size.x += d.ctx.extra_w_px();
    // A menu bar sits above the client (Win32 non-client area).
    let mh = d.ctx.menubar_h();
    size.y += mh;
    (size, c_off + d.ctx.content_off_px() + egui::vec2(0.0, mh))
}

/// Render one OpenDialog and return the events its controls produced.
/// On a multi-viewport backend each dialog is a real OS window (native
/// caption/border/[X], centered on the owner, so a big sheet never clips
/// against the main window). On single-viewport backends (tests,
/// embed_viewports) the in-client caption and Modal/Window overlay draw
/// the same thing inside the parent.
pub fn render_frame(ctx: &egui::Context, d: &mut OpenDialog, blocker: Option<u64>) -> Vec<DEvent> {
    theme::ensure_du_scales(ctx);
    let mut out = RenderOut::default();
    // The legacy client is (w+10)x(h+12)du with content at (4,2)du;
    // property-sheet hosts fill du(w)x(h) at 0,0.
    let tpl = d.tpl;
    let (size, c_off) = client_geometry(d);
    let title = crate::language::text(crate::language::current(ctx), &d.title).to_owned();

    if !ctx.embed_viewports() {
        return render_native(ctx, d, blocker, size, c_off, &title);
    }
    let top = blocker.is_none();
    let id = egui::Id::unique(("wdm_dlg", d.uid));
    if std::mem::take(&mut d.ctx.raise) && top {
        let order = if d.modal {
            egui::Order::Foreground
        } else {
            egui::Order::Middle
        };
        ctx.move_to_top(egui::LayerId::new(order, id));
    }

    // Keep the caption and scrollbars reachable in a small parent.
    let chrome = egui::vec2(2.0, theme::caption_h(ctx) + 2.0);
    let body_size = size.min((ctx.content_rect().size() - chrome).max(egui::Vec2::splat(1.0)));
    let win = body_size + chrome;
    if std::env::var_os("WDM_DEBUG_DU").is_some() {
        eprintln!(
            "frame: tpl={}x{}du client={size:?} win={win:?} ppp={}",
            tpl.w,
            tpl.h,
            ctx.pixels_per_point()
        );
    }
    let font = theme::dlg_font();

    // Caption + body split shared by both frame kinds.
    let inside = |ui: &mut egui::Ui, d: &mut OpenDialog, out: &mut RenderOut| {
        // fixed_size only seeds Resize::desired_size: the frame wraps the
        // union of ALLOCATED rects. Controls paint through `painter` at
        // template rects without allocating, so claim the whole inner rect
        // here or the frame shrinks to the controls. Inner = client +
        // caption; the 1px frame wraps it to the outer size.
        let inner_sz = body_size + egui::vec2(0.0, theme::caption_h(ctx));
        let r = egui::Rect::from_min_size(ui.max_rect().min, inner_sz);
        let cap = egui::Rect::from_min_size(r.min, egui::vec2(r.width(), theme::caption_h(ctx)));
        theme::caption_bar(ui.painter(), cap, &title, &font);
        // [X]: thin caption glyph; hover paints the caption button red
        // like Windows. Cmd 2 on click.
        let xr = theme::caption_close_rect(cap);
        let xresp = ui.interact(xr, egui::Id::unique(("capx", d.uid)), egui::Sense::click());
        if xresp.hovered() || xresp.is_pointer_button_down_on() {
            ui.painter().rect_filled(xr, 0.0, theme::CLOSE_HOVER);
            theme::close_glyph(ui.painter(), xr, egui::Color32::WHITE);
        } else {
            theme::close_glyph(ui.painter(), xr, theme::TEXT);
        }
        if xresp.clicked() {
            out.events.push(DEvent::Cmd { scope: 0, id: 2 });
        }
        // Caption drag moves the window (non-modal path).
        let dragr = egui::Rect::from_min_max(cap.min, egui::pos2(xr.min.x - 2.0, cap.max.y));
        let dresp = ui.interact(
            dragr,
            egui::Id::unique(("capd", d.uid)),
            egui::Sense::drag(),
        );
        if dresp.dragged() {
            if let Some(p) = d.pos {
                d.pos = Some(p + dresp.drag_delta());
            }
        }
        // Body below the caption; controls paint at template offsets plus
        // the margin. Sized from `size` (not r.max: a not-yet-settled
        // min_rect can be smaller on frame one).
        let body = egui::Rect::from_min_size(
            egui::pos2(r.min.x, r.min.y + theme::caption_h(ctx)),
            body_size,
        );
        ui.painter().rect_filled(body, 0.0, wctl::FACE_BG);
        let mh = d.ctx.menubar_h();
        if mh > 0.0 {
            let band = egui::Rect::from_min_size(body.min, egui::vec2(body_size.x, mh));
            draw_menubar(ui, ctx, d, band, top, out);
        }
        render_client(ui, d, out, body, size, c_off, top);
        draw_popup(ctx, d, out);
        // Claim the whole inner rect so the window frame wraps `win`
        // exactly.
        ui.advance_cursor_after_rect(r);
    };

    if d.modal {
        egui::Modal::new(id)
            .frame(theme::window_frame())
            .backdrop_color(egui::Color32::TRANSPARENT)
            .show(ctx, |ui| {
                let inner_sz = body_size + egui::vec2(0.0, theme::caption_h(ctx));
                ui.set_min_size(inner_sz);
                ui.set_max_size(inner_sz);
                inside(ui, d, &mut out);
            });
    } else {
        let bounds = ctx.content_rect();
        let pos = d.pos.unwrap_or_else(|| bounds.center() - win * 0.5);
        d.pos = Some(pos.clamp(bounds.min, (bounds.max - win).max(bounds.min)));
        egui::Window::new(&title)
            .id(id)
            .title_bar(false)
            .frame(theme::window_frame())
            .fixed_size(win - egui::Vec2::splat(2.0))
            .collapsible(false)
            .resizable(false)
            .current_pos(d.pos.unwrap())
            .show(ctx, |ui| inside(ui, d, &mut out));
    }
    out.events
}

/// The app icon every dialog window shows in its native caption,
/// loaded once.
fn dlg_icon() -> std::sync::Arc<egui::IconData> {
    static ICON: std::sync::OnceLock<std::sync::Arc<egui::IconData>> = std::sync::OnceLock::new();
    ICON.get_or_init(|| {
        let img = image::load_from_memory(include_bytes!("../../../../res/app.png"))
            .expect("res/app.png decodes")
            .to_rgba8();
        std::sync::Arc::new(egui::IconData {
            rgba: img.as_raw().clone(),
            width: img.width(),
            height: img.height(),
        })
    })
    .clone()
}

/// Esc -> Cmd 2, Enter -> default push, Alt+mnemonic -> Cmd: the key
/// handling a dialog window eats. The embedded caller injects it on the
/// parent ctx; the native path runs it inside the dialog's own viewport so
/// keys land in the focused window.
pub(crate) fn synth_keys(ctx: &egui::Context, d: &mut DlgCtx, events: &mut Vec<DEvent>) {
    if d.menu_open.is_some() || d.popup.is_some() {
        return;
    }
    if ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        events.push(DEvent::Cmd { scope: 0, id: 2 });
        return;
    }
    let focused = ctx.memory(|m| m.focused());
    let mut default = None;
    let mut focused_handles_enter = false;
    let mut access_key = None;
    for (scope, tpl, shown) in d.scopes() {
        if !shown {
            continue;
        }
        for (index, c) in tpl.ctls.iter().enumerate() {
            let key = super::state_key(c.id, index);
            let Some(state) = d.ctl(scope, key).filter(|s| s.enabled && s.visible) else {
                continue;
            };
            let widget_id = egui::Id::unique((d.uid(), scope, key));
            if matches!(c.k, K::Edit | K::EditRead | K::EditPass | K::EditMulti)
                && style::multiline(c.st)
                && focused == Some(widget_id.with("medit"))
            {
                focused_handles_enter = true;
            }
            if !is_command_control(c.k) {
                continue;
            }
            focused_handles_enter |= focused == Some(widget_id);
            if matches!(c.k, K::DefPush) {
                default.get_or_insert((scope, key, c));
            }
            if mnemonic(crate::language::text(
                crate::language::current(ctx),
                &state.text,
            ))
            .and_then(super::key_of)
            .is_some_and(|k| {
                ctx.input(|i| i.modifiers.alt && !i.modifiers.ctrl && i.key_pressed(k))
            }) {
                access_key.get_or_insert((scope, key, c));
            }
        }
    }
    let enter = ctx.input(|i| !i.modifiers.alt && i.key_pressed(egui::Key::Enter));
    let action = if enter && !focused_handles_enter {
        default
    } else {
        access_key
    };
    if let Some((scope, key, c)) = action {
        if !events.contains(&DEvent::Cmd { scope, id: c.id }) {
            activate_control(d, scope, key, c, events);
        }
    }
}

fn is_command_control(kind: K) -> bool {
    matches!(
        kind,
        K::Push
            | K::DefPush
            | K::Check
            | K::AutoCheck
            | K::State3
            | K::AutoCheck3
            | K::Radio
            | K::AutoRadio
    )
}

fn activate_control(d: &mut DlgCtx, scope: usize, key: i32, c: &Ctl, events: &mut Vec<DEvent>) {
    match c.k {
        K::AutoCheck | K::AutoCheck3 => d.set_chk_at(scope, key, !d.chk_at(scope, key)),
        K::AutoRadio => {
            d.uncheck_radio_group(scope, key);
            d.set_chk_at(scope, key, true);
        }
        _ => {}
    }
    events.push(DEvent::Cmd { scope, id: c.id });
}

/// The native-window path: a real OS window per dialog. Windows/Linux use
/// `show_viewport_immediate` (painted synchronously in the parent's pass).
/// On macOS immediate viewports come up black and never paint (eframe 0.37
/// bug, reproduced on glow and wgpu), so macOS uses
/// `show_viewport_deferred`: its 'static callback carries the uid and
/// resolves the dialog through `vp_lookup` on this UI thread, queueing
/// events on `OpenDialog.events` for the manager's next pass.
fn render_native(
    ctx: &egui::Context,
    d: &mut OpenDialog,
    blocker: Option<u64>,
    size: egui::Vec2,
    c_off: egui::Vec2,
    title: &str,
) -> Vec<DEvent> {
    let top = blocker.is_none();
    let vp_id = egui::ViewportId::from_hash_of(("wdm_dlg", d.uid));
    // ViewportBuilder fields are egui points, i.e. physical px under the
    // ppp=1 pin, so `size` passes through unchanged.
    let monitor = ctx.input(|i| i.viewport().monitor_size);
    let window_size = monitor.map_or(size, |monitor| {
        size.min((monitor - egui::vec2(16.0, 96.0)).max(egui::Vec2::splat(1.0)))
    });
    let mut builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(window_size)
        .with_resizable(false)
        .with_maximize_button(false)
        .with_minimize_button(d.ctx.minimize_box())
        .with_icon(dlg_icon());
    #[cfg(target_os = "macos")]
    if d.level_float {
        // Deferred windows open under the owner on macOS; a floating level
        // keeps them above it while the app is active.
        builder = builder.with_window_level(egui::WindowLevel::AlwaysOnTop);
    }
    if d.pos.is_none() {
        // Center on the owner once; after that the OS owns the position
        // (native caption drag). The ~25px lift accounts for the caption
        // the OS adds above inner_size.
        let r = ctx
            .input(|i| i.viewport().outer_rect)
            .unwrap_or_else(|| ctx.viewport_rect());
        let mut p = r.center() - window_size * 0.5 - egui::vec2(0.0, 25.0);
        if let Some(monitor) = monitor {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, monitor);
            // The viewport only supplies the monitor's dimensions, so use
            // zero as its origin when the owner is on that screen.
            if screen.contains(r.center()) {
                let max = (monitor - window_size - egui::vec2(12.0, 56.0)).max(egui::Vec2::ZERO);
                p = p.clamp(egui::Pos2::ZERO, max.to_pos2());
            }
        }
        d.pos = Some(p);
        builder = builder.with_position(p).with_active(!d.ctx.start_minimized);
    }
    let paint = move |d: &mut OpenDialog, ui: &mut egui::Ui, out: &mut RenderOut| {
        let vctx = ui.ctx().clone();
        if std::mem::take(&mut d.ctx.start_minimized) {
            vctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        theme::track_input_cues(&vctx);
        let had_menu = d.ctx.menu_open.is_some() || d.ctx.popup.is_some();
        if vctx.input(|i| i.viewport().close_requested()) {
            if let Some(uid) = blocker {
                vctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
                raise_native_dialog(&vctx, uid);
            } else {
                out.events.push(DEvent::Cmd { scope: 0, id: 2 });
            }
        } else if let Some(uid) = blocker {
            redirect_modal_input(&vctx, uid);
        }
        crate::guitrace::cp(&format!("render: paint uid {} pre-face", d.uid));
        let r = ui.max_rect();
        ui.painter().rect_filled(r, 0.0, wctl::FACE_BG);
        let mh = d.ctx.menubar_h();
        if mh > 0.0 {
            let band = egui::Rect::from_min_size(r.min, egui::vec2(r.width(), mh));
            draw_menubar(ui, &vctx, d, band, top, out);
        }
        crate::guitrace::cp(&format!("render: paint uid {} pre-client", d.uid));
        render_client(ui, d, out, r, size, c_off, top);
        crate::guitrace::cp(&format!("render: paint uid {} post-client", d.uid));
        if top && !had_menu {
            synth_keys(&vctx, &mut d.ctx, &mut out.events);
        }
        if top {
            draw_popup(&vctx, d, out);
        }
        // Dev geometry dump (parity tooling): every fitted control rect in
        // client px, once per dialog.
        #[cfg(debug_assertions)]
        if let Some(path) = std::env::var_os("WDM_DUMP_RECTS") {
            static DONE: std::sync::Mutex<Vec<u64>> = std::sync::Mutex::new(Vec::new());
            let mut done = DONE.lock().unwrap();
            if !done.contains(&d.uid) && !out.drawn.is_empty() {
                done.push(d.uid);
                // scope, id, kind, x, y, w, h (client px), enabled, style,
                // current text.
                let mut s = String::new();
                for dr in &out.drawn {
                    let r = dr.rect;
                    s.push_str(&format!(
                        "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{:#x}\t{}\n",
                        dr.scope,
                        dr.id,
                        dr.kind as u8,
                        (r.min.x + c_off.x).round(),
                        (r.min.y + c_off.y).round(),
                        r.width().round(),
                        r.height().round(),
                        dr.enabled,
                        dr.style,
                        dr.text.replace(['\t', '\n', '\r'], " ")
                    ));
                }
                let _ = std::fs::write(path, s);
            }
        }
    };

    // A single-instance command was re-invoked: bring the existing window
    // forward once instead of opening a duplicate.
    if std::mem::take(&mut d.ctx.raise) && top {
        raise_native_dialog(ctx, d.uid);
    }

    #[cfg(target_os = "macos")]
    {
        let uid = d.uid;
        let parent_id = ctx.viewport_id();
        ctx.show_viewport_deferred(vp_id, builder, move |ui, _class| {
            let Some(p) = super::vp_lookup(uid) else {
                return;
            };
            // Sound: the pointer is registered while the dialog lives on
            // the manager's stack (VP_DLGS contract), and eframe invokes
            // this callback only on the UI thread outside the parent's
            // pass, so no `&mut` to the dialog can be live.
            let d = unsafe { &mut *p };
            let mut out = RenderOut::default();
            paint(d, ui, &mut out);
            let produced = !out.events.is_empty();
            d.events.append(&mut out.events);
            // Live dialogs (transfer %) repaint on the app cadence; a
            // fast extra frame after input shows the logic's result as
            // soon as the parent has routed the event.
            if d.logic.polls_while_idle() {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(250));
            }
            if produced {
                ui.ctx().request_repaint_of(parent_id);
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(16));
            }
        });
        // Deferred windows come up under the owner on macOS and `Focus`
        // alone can't raise them: hold them floating while any app window
        // is focused, demote on deactivate (like Win32 owned windows). Runs
        // on the parent pass because the child callback is skipped while
        // fully occluded.
        let app_active =
            ctx.input(|i| i.focused || i.raw.viewports.values().any(|v| v.focused == Some(true)));
        if app_active != d.level_float {
            d.level_float = app_active;
            ctx.send_viewport_cmd_to(
                vp_id,
                egui::ViewportCommand::WindowLevel(if app_active {
                    egui::WindowLevel::AlwaysOnTop
                } else {
                    egui::WindowLevel::Normal
                }),
            );
            if app_active && top && d.modal {
                ctx.send_viewport_cmd_to(vp_id, egui::ViewportCommand::Focus);
            }
        }
        // Deferred callbacks queue events between passes; drain them.
        std::mem::take(&mut d.events)
    }

    #[cfg(not(target_os = "macos"))]
    {
        let mut out = RenderOut::default();
        crate::guitrace::cp(&format!(
            "render: show_viewport_immediate uid {} enter",
            d.uid
        ));
        ctx.show_viewport_immediate(vp_id, builder, |ui, _class| {
            crate::guitrace::cp(&format!("render: paint cb uid {} begin", d.uid));
            paint(d, ui, &mut out);
            crate::guitrace::cp(&format!("render: paint cb uid {} end", d.uid));
        });
        crate::guitrace::cp(&format!(
            "render: show_viewport_immediate uid {} returned",
            d.uid
        ));
        std::mem::take(&mut out.events)
    }
}

pub(crate) fn raise_native_dialog(ctx: &egui::Context, uid: u64) {
    let target = egui::ViewportId::from_hash_of(("wdm_dlg", uid));
    ctx.send_viewport_cmd_to(target, egui::ViewportCommand::Visible(true));
    if ctx.input(|i| i.raw.viewports.get(&target).and_then(|v| v.minimized) == Some(true)) {
        ctx.send_viewport_cmd_to(target, egui::ViewportCommand::Minimized(false));
    }
    // Focus alone loses to Windows' foreground lock whenever the browser
    // owns the foreground — exactly the interception case, where the
    // click happened in Brave. The attention request maps to
    // FlashWindowEx there: the taskbar button flashes even when the
    // window itself can't come forward.
    ctx.send_viewport_cmd_to(
        target,
        egui::ViewportCommand::RequestUserAttention(egui::UserAttentionType::Critical),
    );
    ctx.send_viewport_cmd_to(target, egui::ViewportCommand::Focus);
}

/// A user trying to act on a blocked native window should see the question
/// that needs an answer, even after a system prompt changed the window order.
pub(crate) fn redirect_modal_input(ctx: &egui::Context, uid: u64) {
    if ctx.input(|i| {
        i.pointer.any_pressed()
            || i.events.iter().any(|e| {
                matches!(
                    e,
                    egui::Event::WindowFocused(true) | egui::Event::Key { pressed: true, .. }
                )
            })
    }) {
        raise_native_dialog(ctx, uid);
    }
}

pub(super) fn render_client(
    ui: &mut egui::Ui,
    d: &mut OpenDialog,
    out: &mut RenderOut,
    client: egui::Rect,
    natural_size: egui::Vec2,
    offset: egui::Vec2,
    enabled: bool,
) {
    let ctx = ui.ctx().clone();
    // Only the menu stays outside the scrolling client: controls in client
    // coordinates can occupy the template padding (the Grabber toolbar).
    let menu_offset = egui::vec2(0.0, d.ctx.menubar_h());
    let area = egui::Rect::from_min_max((client.min + menu_offset).min(client.max), client.max);
    let required = (natural_size - menu_offset).max(egui::Vec2::ZERO);
    let uid = d.uid;
    let mut paint = |ui: &mut egui::Ui| {
        let origin = ui.min_rect().min + (offset - menu_offset);
        render_body_at(ui, &ctx, d, out, origin);
    };
    ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
        ui.set_clip_rect(ui.clip_rect().intersect(area));
        ui.set_max_size(area.size());
        if !enabled {
            ui.disable();
        }
        let overflow = [
            required.x > area.width() + 1.0,
            required.y > area.height() + 1.0,
        ];
        if overflow.into_iter().any(|axis| axis) {
            // Keep scrollbars visible even when the pointer is over a
            // control. A solid bar also takes space from the other axis,
            // which can make that axis scrollable.
            ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
            let scroll = &ui.spacing().scroll;
            let gutter = scroll.bar_width + scroll.bar_inner_margin + scroll.bar_outer_margin;
            let axes = [
                overflow[0] || (overflow[1] && required.x > area.width() - gutter),
                overflow[1] || (overflow[0] && required.y > area.height() - gutter),
            ];
            egui::ScrollArea::new(axes)
                .id_salt(("dialog_client", uid))
                .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::AlwaysVisible)
                .auto_shrink([false, false])
                .show(ui, |ui| {
                    ui.set_min_size(required);
                    paint(ui);
                });
        } else {
            paint(ui);
        }
    });
}

/// All scopes of `d` inside `ui`: the whole dialog body. Also the entry
/// the headless tests use (wrapped in any egui container).
pub fn render_body(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    d: &mut OpenDialog,
    out: &mut RenderOut,
) {
    render_body_at(ui, ctx, d, out, ui.min_rect().min);
}

fn render_body_at(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    d: &mut OpenDialog,
    out: &mut RenderOut,
    origin: egui::Pos2,
) {
    theme::ensure_du_scales(ctx);
    let first_drawn = out.drawn.len();
    let scopes: Vec<(usize, &'static Dlg, bool)> = d.ctx.scopes().collect();
    for (scope, tpl, shown) in scopes {
        if scope > 0 && !shown {
            // Hidden page: count every control as hidden, skip render.
            out.stats.controls_total += tpl.ctls.len();
            out.stats.controls_hidden_by_style += tpl.ctls.len();
            continue;
        }
        let fits = fitted_rects_units(ctx, tpl, d.ctx.is_sheet(scope));
        // Page scopes map into the host tab's display rect; stretched
        // pages also scale (fill_sc).
        let (page_off, scale) = if scope > 0 {
            page_layout(d, scope, tpl)
        } else {
            (egui::Vec2::ZERO, egui::Vec2::splat(1.0))
        };
        for (i, r) in &fits {
            // `fitted` records where the control actually drew (translated
            // and scaled), so the geometry and overlap checks see the real
            // rect.
            d.fitted.insert(
                (scope, *i as i32),
                scale_rect(*r, scale).translate(page_off),
            );
        }
        // SetWindowPos / raw_mk coordinates are dialog CLIENT px, not
        // template-relative: undo open()'s (4,2)du template margin.
        let abs_shift = if scope == 0 {
            // ...and any `set_client_pad` offset: client px are absolute.
            let pad = -d.ctx.content_off_px();
            if d.edge_margins {
                pad - egui::vec2(super::du_px_x(4) as f32, super::du_px_y(2) as f32)
            } else {
                pad
            }
        } else {
            egui::Vec2::ZERO
        };
        render_scope(
            ui,
            &mut d.ctx,
            scope,
            tpl,
            &fits,
            origin + page_off,
            scale,
            abs_shift,
            out,
        );
    }
    // Drawn rects relative to the body (dialog client) origin.
    for dr in &mut out.drawn[first_drawn..] {
        dr.rect = dr.rect.translate(-origin.to_vec2());
    }
}

/// A dialog-space rect scaled about (0,0), the page's top-left anchor.
/// Round common edges once so adjacent controls meet.
fn scale_rect(r: egui::Rect, s: egui::Vec2) -> egui::Rect {
    if s == egui::Vec2::splat(1.0) {
        return r;
    }
    egui::Rect::from_min_max(
        egui::pos2((r.min.x * s.x).round(), (r.min.y * s.y).round()),
        egui::pos2((r.max.x * s.x).round(), (r.max.y * s.y).round()),
    )
}

/// Page layout inside the host tab's display rect: (offset, scale).
/// Stretched pages reproduce fill_sc: the natural fitted size is scaled to
/// FILL the display rect.
fn page_layout(d: &OpenDialog, scope: usize, tpl: &'static Dlg) -> (egui::Vec2, egui::Vec2) {
    if let Some((x, y)) = d.ctx.page_origin(scope) {
        // Placed pages sit at client px; the template origin is the
        // dialog's content origin (content_off is already applied).
        let off = d.ctx.content_off_px();
        return (
            egui::vec2(x as f32 - off.x, y as f32 - off.y),
            egui::Vec2::splat(1.0),
        );
    }
    let tab = d.ctx.page_tab(scope);
    let (x, y, w, h) = d.ctx.tab_display_rect(tab);
    let scale = if d.ctx.page_stretch(scope) {
        let nat = dialog_size(tpl);
        egui::vec2(w as f32 / nat.x.max(1.0), h as f32 / nat.y.max(1.0))
    } else {
        egui::Vec2::splat(1.0)
    };
    (egui::vec2(x as f32, y as f32), scale)
}

// ------------------------------------------------------------ scope

fn render_scope(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    tpl: &'static Dlg,
    fits: &HashMap<usize, egui::Rect>,
    origin: egui::Pos2,
    scale: egui::Vec2,
    abs_shift: egui::Vec2,
    out: &mut RenderOut,
) {
    let font = theme::dlg_font();
    let sheet = d.is_sheet(scope);
    // UDS_AUTOBUDDY + UDS_ALIGNRIGHT/LEFT: comctl32 docks the up-down
    // inside the buddy edit (the previous control): it takes
    // SM_CXVSCROLL + 1 px at the buddy's edge, full height, and the buddy
    // shrinks so they overlap by its 2px client edge (measured at 144 dpi).
    let mut docked: HashMap<usize, egui::Rect> = HashMap::new();
    let ud_w = crate::win32m::Sys::get(theme::m(ui.ctx())).scroll + 1.0;
    for (si, sc) in tpl.ctls.iter().enumerate() {
        let Some(bi) = DlgCtx::docked_buddy_idx(tpl, si) else {
            continue;
        };
        if d.moved_rect(scope, super::state_key(sc.id, si)).is_some() {
            continue;
        }
        let Some(br) = fits.get(&bi).map(|r| scale_rect(*r, scale)) else {
            continue;
        };
        let (spin, edit) = if sc.st & style::UDS_ALIGNLEFT != 0 {
            (
                egui::Rect::from_min_max(br.min, egui::pos2(br.min.x + ud_w, br.max.y)),
                egui::Rect::from_min_max(egui::pos2(br.min.x + ud_w - 2.0, br.min.y), br.max),
            )
        } else {
            (
                egui::Rect::from_min_max(egui::pos2(br.max.x - ud_w, br.min.y), br.max),
                egui::Rect::from_min_max(br.min, egui::pos2(br.max.x - ud_w + 2.0, br.max.y)),
            )
        };
        docked.insert(si, spin);
        docked.insert(bi, edit);
    }
    for (ci, c) in tpl.ctls.iter().enumerate() {
        out.stats.controls_total += 1;
        // move_ctl (Win32 SetWindowPos) overrides the fitted rect.
        let rel = match d.moved_rect(scope, super::state_key(c.id, ci)) {
            Some((x, y, w, h)) => {
                Some(super::fit::unit_rect(x, y, w, h, sheet).translate(abs_shift))
            }
            None => fits.get(&ci).copied(),
        };
        let Some(rel) = rel else {
            out.stats.controls_hidden_by_style += 1;
            continue;
        };
        let mut rr = docked
            .get(&ci)
            .copied()
            .unwrap_or_else(|| scale_rect(rel, scale));
        // Compact add/browse buttons share the closed field's top and
        // bottom edges. Combo templates include the open list in their
        // authored height.
        if matches!(c.k, K::Push)
            && matches!(c.t, "+" | "..." | "…")
            && ci > 0
            && d.moved_rect(scope, c.id).is_none()
        {
            let field = &tpl.ctls[ci - 1];
            if matches!(field.k, K::ComboEdit | K::ComboList | K::Edit)
                && (field.y - c.y).abs() <= 1
                && (0..=8).contains(&(c.x - field.x - field.w))
                && d.moved_rect(scope, field.id).is_none()
            {
                if let Some(base) = fits.get(&(ci - 1)) {
                    let field_rect = effective_rect(field, scale_rect(*base, scale));
                    rr.min.y = field_rect.min.y;
                    rr.max.y = field_rect.max.y;
                }
            }
        }
        let __ct = std::time::Instant::now();
        render_ctl(
            ui,
            d,
            scope,
            c,
            rr,
            origin,
            &font,
            out,
            super::state_key(c.id, ci),
        );
        let __ce = __ct.elapsed();
        if __ce.as_millis() > 50 {
            crate::guitrace::cp(&format!(
                "render: SLOW ctl kind {} id {} scope {} took {}ms",
                c.k as u8, c.id, scope, __ce.as_millis()
            ));
        }
        if std::env::var_os("WDM_DEBUG_DU").is_some() {
            let mr = ui.min_rect();
            if mr.max.x > origin.x + super::du_px_x(tpl.w) as f32 {
                eprintln!("grow: ctl id={} txt={:?} -> min_rect {:?}", c.id, c.t, mr);
            }
        }
    }
    // spawn_ctl controls (Win32 raw_mk): plain template-unit rects.
    let n = d.spawned_ctls(scope).len();
    for i in 0..n {
        let c = {
            let s = &d.spawned_ctls(scope)[i];
            Ctl {
                k: s.k,
                id: s.id,
                x: s.x,
                y: s.y,
                w: s.w,
                h: s.h,
                t: s.t,
                st: s.st,
            }
        };
        out.stats.controls_total += 1;
        let rel = match d.px_rect(scope, c.id) {
            Some((x, y, w, h)) => egui::Rect::from_min_size(
                egui::pos2(x as f32, y as f32),
                egui::vec2(w as f32, h as f32),
            ),
            None => super::fit::unit_rect(c.x, c.y, c.w, c.h, sheet),
        };
        let __ct = std::time::Instant::now();
        render_ctl(
            ui,
            d,
            scope,
            &c,
            scale_rect(rel, scale).translate(abs_shift),
            origin,
            &font,
            out,
            super::state_key(c.id, tpl.ctls.len() + i),
        );
        let __ce = __ct.elapsed();
        if __ce.as_millis() > 50 {
            crate::guitrace::cp(&format!(
                "render: SLOW spawned ctl kind {} id {} scope {} took {}ms",
                c.k as u8, c.id, scope, __ce.as_millis()
            ));
        }
    }
}

/// Render one control (template or spawned) at its dialog-space rect.
fn render_ctl(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    rel: egui::Rect,
    origin: egui::Pos2,
    font: &egui::FontId,
    out: &mut RenderOut,
    key: i32,
) {
    let r = rel.translate(origin.to_vec2());
    // `key` is the per-control state-map key: template index-derived for
    // id==-1 controls (IDC_STATIC), `c.id` otherwise. Events still carry
    // the real `c.id` (Win32 can't address -1 controls either).
    let visible = d.ctl(scope, key).map(|s| s.visible).unwrap_or(false);
    if !visible {
        out.stats.controls_hidden_by_style += 1;
        return;
    }
    out.stats.controls_drawn += 1;
    let enabled = d.ctl(scope, key).map(|s| s.enabled).unwrap_or(false);
    let language = crate::language::current(ui.ctx());
    let original = d.txt_s(scope, key);
    let display = if original == c.t
        || matches!(
            c.k,
            K::Push
                | K::DefPush
                | K::Check
                | K::AutoCheck
                | K::State3
                | K::AutoCheck3
                | K::Radio
                | K::AutoRadio
                | K::Group
        ) {
        crate::language::text(language, &original)
    } else {
        &original
    };
    out.drawn.push(Drawn {
        scope,
        id: c.id,
        kind: c.k,
        rect: r,
        text: display.to_owned(),
        enabled,
        style: c.st,
    });
    let id = egui::Id::unique((d.uid(), scope, key));
    match c.k {
        K::Push | K::DefPush => {
            let resp = ui.interact(
                r,
                id,
                if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            let truncated = wctl::push_button(
                ui,
                r,
                display,
                wctl::btn_state(&resp, enabled),
                matches!(c.k, K::DefPush),
                wctl::FACE_BG,
            );
            if truncated {
                resp.clone().on_hover_text(crate::winmenu::strip(display));
            }
            if resp.clicked() {
                activate_control(d, scope, key, c, &mut out.events);
            }
        }
        K::Check | K::AutoCheck | K::State3 | K::AutoCheck3 => {
            let checked = d.chk_at(scope, key);
            let tick = d.ctl_mut(scope, key).map_or(1.0, |ctl| {
                ctl.cue.paint_phase(
                    ui.ctx(),
                    i32::from(checked),
                    checked && enabled && ui.is_enabled(),
                    crate::motion::CHECK,
                )
            });
            let resp = ui.interact(
                r,
                id,
                if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            let truncated = wctl::check_like(
                ui,
                r,
                display,
                checked,
                enabled,
                false,
                style::btn_multiline(c.st),
                c.st & 0x0C00 == 0x0400,
                wctl::FACE_BG,
                tick,
            );
            if truncated {
                resp.clone().on_hover_text(crate::winmenu::strip(display));
            }
            if resp.clicked() {
                activate_control(d, scope, key, c, &mut out.events);
            }
        }
        K::Radio | K::AutoRadio => {
            let checked = d.chk_at(scope, key);
            let resp = ui.interact(
                r,
                id,
                if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            let truncated = wctl::check_like(
                ui,
                r,
                display,
                checked,
                enabled,
                true,
                style::btn_multiline(c.st),
                c.st & 0x0C00 == 0x0400,
                wctl::FACE_BG,
                1.0,
            );
            if truncated {
                resp.clone().on_hover_text(crate::winmenu::strip(display));
            }
            if resp.clicked() {
                activate_control(d, scope, key, c, &mut out.events);
            }
        }
        K::Group => {
            // No fill: a Win32 groupbox doesn't paint its interior, and
            // filling would erase the controls inside (they render before
            // the group in template order).
            wctl::group_box(ui, r, display, wctl::FACE_BG);
        }
        K::OwnerDraw => {
            // Segment strip: the progress dialog's chunk map.
            let (total, segs) = match d.ctl(scope, key).map(|s| &s.extra) {
                Some(Extra::Seg { total, segs }) => (*total, segs.clone()),
                _ => (0, vec![]),
            };
            draw_seg_strip(ui.painter(), r, total, &segs);
        }
        K::Text | K::TextC | K::TextR => {
            if c.st & style::SS_SUNKEN != 0 {
                // SS_SUNKEN static (the batch file readouts):
                // BDR_SUNKENOUTER on the dialog colour, a #A0A0A0 top/left
                // edge and white bottom/right.
                let p = ui.painter();
                let (x0, y0, x1, y1) = (
                    r.min.x.round(),
                    r.min.y.round(),
                    r.max.x.round(),
                    r.max.y.round(),
                );
                crate::win32m::fill(p, r, wctl::FACE_BG);
                let sh = egui::Color32::from_gray(0xA0);
                crate::win32m::hline(p, x0, x1 - 1.0, y0, sh);
                crate::win32m::vline(p, x0, y0, y1 - 1.0, sh);
                crate::win32m::hline(p, x0, x1, y1 - 1.0, egui::Color32::WHITE);
                crate::win32m::vline(p, x1 - 1.0, y0, y1, egui::Color32::WHITE);
            }
            let text = display.to_owned();
            // The STATIC aligns by its style word: three RTEXT rows carry
            // SS_LEFT and draw left-aligned in the live dialogs.
            let align = match c.st & 0xF {
                0x1 => wctl::Align::Center,
                0x2 => wctl::Align::Right,
                _ => wctl::Align::Left,
            };
            // DrawText at the rect top, word-wrapped unless the style says
            // otherwise, clipped at the bounds; SS_CENTERIMAGE centres a
            // single line; `&` is a mnemonic unless SS_NOPREFIX.
            let bg = wctl::FACE_BG;
            let face = d
                .font_of(scope, c.id)
                .map(|f| f.face())
                .unwrap_or_else(wctl::face);
            let prefix = c.st & style::SS_NOPREFIX == 0;
            let ctx = ui.ctx().clone();
            let r = if c.st & style::SS_SUNKEN != 0 {
                r.shrink2(egui::vec2(
                    wctl::field_padding(&ctx).min(r.width() / 2.0),
                    0.0,
                ))
            } else {
                r
            };
            let one_line = r.height() < wctl::cell_f(&ctx, &face) * 2.0;
            let fitted = if one_line && wctl::width_f(&ctx, &face, &text, prefix) > r.width() {
                let full = if prefix {
                    crate::menus::split_label(&text).0
                } else {
                    text.clone()
                };
                let short = wintext::ellipsize(&ctx, &face, &full, r.width());
                ui.interact(r, id.with("full_text"), egui::Sense::hover())
                    .on_hover_text(full);
                Some(short)
            } else {
                None
            };
            wctl::static_text_f(
                ui,
                r,
                fitted.as_deref().unwrap_or(&text),
                align,
                one_line || c.st & 0x0200 != 0,
                fitted.is_none() && !style::nowrap(c.st),
                enabled,
                fitted.is_none() && prefix,
                bg,
                &face,
            );
        }
        K::Link => {
            let text = caption(c, display);
            // SysLink: left-aligned at the rect top, #0066CC, the link run
            // underlined 1px below the baseline.
            let ctx = ui.ctx().clone();
            let f = wctl::face();
            let tw = wintext::width(&ctx, &f, &text);
            let p = ui.painter_at(r);
            let link = egui::Color32::from_rgb(0x00, 0x66, 0xCC);
            wintext::paint_on(&p, &f, r.min, &text, link, wctl::FACE_BG);
            let base = r.min.y + wintext::ascent(&ctx, &f);
            crate::win32m::hline(&p, r.min.x, r.min.x + tw, base + 1.0, link);
            let resp = ui.interact(
                egui::Rect::from_min_size(r.min, egui::vec2(tw, wctl::cell(&ctx))).intersect(r),
                id,
                if enabled {
                    egui::Sense::click()
                } else {
                    egui::Sense::hover()
                },
            );
            if resp.hovered() {
                ctx.set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if resp.clicked() {
                out.events.push(DEvent::Notify {
                    scope,
                    id: c.id,
                    code: super::NM_CLICK,
                });
            }
            if resp.double_clicked() {
                out.events.push(DEvent::Notify {
                    scope,
                    id: c.id,
                    code: super::NM_DBLCLK,
                });
            }
        }
        // Every etch is created with SS_ETCHEDHORZ, but the live static
        // draws an EDGE_ETCHED rectangle edge on its thin client: the last
        // px of a horizontal line is white, and a 2px-wide "horizontal"
        // etch (the scheduler's divider) is a vertical line. Large etch
        // rects draw nothing.
        K::EtchedH | K::EtchedV | K::EtchedF => {
            // Every template etch carries style 0x17 (SS_ETCHEDHORZ in the
            // low bits): the themed static draws a line only when the rect
            // is thin, nothing for larger ones.
            if r.height() <= 4.0 || r.width() <= 4.0 {
                wctl::etched(ui.painter(), r, 2)
            }
        }
        K::Icon | K::Bmp | K::Metafile => {
            if let Some((tex, w, h)) = d.icon_image_tex(ui.ctx(), scope, c.id) {
                let ir = contain_image(r, egui::vec2(w as f32, h as f32));
                ui.painter_at(r).image(
                    tex.id(),
                    ir,
                    egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                    egui::Color32::WHITE,
                );
            } else {
                draw_image_ctl(ui, r, c, &mut d.scopes[scope].static_images, key);
            }
        }
        K::Edit | K::EditRead | K::EditPass | K::EditMulti => {
            let mut state = d.ctl(scope, key).cloned();
            if let Some(st) = state.as_mut() {
                // ES_READONLY and ES_DISABLENOSCROLL are stripped from
                // every EDIT, so neither the K::EditRead label nor the
                // template bit makes a field readonly; only enable() does.
                // Masking follows the ES_PASSWORD bit alone: the URL/dir
                // fields (K::EditPass, no 0x20) render as plain text, and a
                // field with 0x20 masks whatever its label says.
                let multi = style::multiline(c.st);
                // Windows ignores ES_PASSWORD on a multiline edit.
                let pw = edit_is_password(c);
                if !multi {
                    let want = d.take_init_focus(scope, key);
                    let (changed, _) = wctl::gdi_edit_at(
                        ui,
                        id.with("edit"),
                        r,
                        &mut st.text,
                        enabled,
                        pw,
                        want,
                        wctl::FACE_BG,
                        // ES_CENTER (1) / ES_RIGHT (2).
                        (c.st & 0x3) as u8,
                    );
                    let eid = id.with("edit");
                    let (mine, other) = ui
                        .ctx()
                        .memory(|m| (m.has_focus(eid), m.focused().is_some_and(|f| f != eid)));
                    let pressed_out = ui.ctx().input(|i| {
                        i.pointer.any_pressed()
                            && i.pointer.interact_pos().is_some_and(|pp| !r.contains(pp))
                    });
                    if want && (other || pressed_out) {
                        d.clear_init_focus();
                    } else if mine {
                        d.note_focus(scope, key);
                    }
                    if c.st & 0x8 != 0 {
                        st.text = super::es_upper(&st.text);
                    }
                    if changed
                        || d.ctl(scope, key).map(|x| x.text.as_str()) != Some(st.text.as_str())
                    {
                        if let Some(x) = d.ctl_mut(scope, key) {
                            x.text = st.text.clone();
                        }
                        out.events.push(DEvent::Notify {
                            scope,
                            id: c.id,
                            code: super::EN_CHANGE,
                        });
                    }
                    return;
                }
                // Multi-line: the same frame; unfocused text is GDI-wrapped
                // at the formatting rect, the focused field edits through
                // egui's TextEdit.
                let te_id = id.with("medit");
                let had_focus = ui.ctx().memory(|m| m.has_focus(te_id));
                wctl::edit_frame(ui.painter(), r, had_focus, enabled, wctl::FACE_BG);
                // WS_VSCROLL: the thin bar inside the 2px frame, always
                // present (disabled arrows when nothing scrolls); the text
                // keeps its normal inset from it.
                let vsb = c.st & style::WS_VSCROLL != 0;
                let sbw = crate::win32m::Sys::get(theme::m(ui.ctx())).scroll;
                let ch = wctl::cell(ui.ctx());
                let available = egui::Rect::from_min_max(
                    r.min,
                    egui::pos2(r.max.x - if vsb { sbw + 2.0 } else { 0.0 }, r.max.y),
                );
                let mut inner = available.shrink(
                    wctl::field_padding(ui.ctx())
                        .min(available.width().min(available.height()) / 2.0),
                );
                if inner.height() < 2.0 * ch {
                    inner.min.y = wctl::centered_line_y(r, ch);
                    inner.max.y = (inner.min.y + ch).min(r.max.y);
                }
                // WS_VSCROLL scrolling, item-granular over the wrapped
                // lines. The bar and wheel drive the UNFOCUSED static
                // painting; once focused, egui's TextEdit owns its internal
                // scrolling and the wheel. The custom bar still drives the
                // static-path offset, which the text returns to when focus
                // leaves (the TextEdit's offset is not synchronized back).
                let lines = wctl::wrap(ui.ctx(), &st.text, inner.width(), false).len() as f32;
                let client = r.shrink(2.0);
                let page = (inner.height() / ch).floor().max(1.0);
                let max_top = (lines - page).max(0.0);
                let mut scr = d.scroll_of(scope, key);
                scr.v = scr.v.clamp(0.0, max_top);
                if vsb && enabled && ui.is_enabled() {
                    if !had_focus {
                        let w = crate::scroll::wheel(ui.ctx(), ui.layer_id(), r, ch, page);
                        apply_wheel(&mut scr, w, max_top, 0.0);
                    }
                    let rct = egui::Rect::from_min_max(
                        egui::pos2(client.max.x - sbw, client.min.y),
                        client.max,
                    );
                    if let Some(v) = crate::scroll::bar(
                        ui,
                        id.with("evsb"),
                        rct,
                        false,
                        sbw - 1.0,
                        lines,
                        page,
                        scr.v,
                        1.0,
                        true,
                        true,
                    ) {
                        scr.v = v;
                        scr.vrem = 0.0;
                    }
                }
                scr.v = scr.v.clamp(0.0, max_top);
                *d.scroll_mut(scope, key) = scr;
                if vsb {
                    crate::win32m::scrollbar_edit(
                        ui.painter(),
                        egui::Rect::from_min_max(
                            egui::pos2(client.max.x - sbw, client.min.y),
                            client.max,
                        ),
                        sbw - 1.0,
                        lines,
                        page,
                        scr.v,
                    );
                }
                if !had_focus {
                    wctl::static_text_off(
                        ui,
                        inner,
                        &st.text,
                        wctl::Align::Left,
                        false,
                        true,
                        enabled,
                        false,
                        if enabled {
                            egui::Color32::WHITE
                        } else {
                            wctl::FACE_BG
                        },
                        &wctl::face(),
                        scr.v,
                    );
                }
                {
                    // A multiline TextEdit can allocate more height than its
                    // clip; keep that inside the field so it cannot move the
                    // dialog.
                    let mut ui = ui.new_child(egui::UiBuilder::new().max_rect(inner));
                    ui.set_clip_rect(ui.clip_rect().intersect(inner));
                    let mut read_only = st.text.as_str();
                    let text: &mut dyn egui::TextBuffer = if matches!(st.extra, Extra::ReadOnlyText)
                    {
                        &mut read_only
                    } else {
                        &mut st.text
                    };
                    let mut te = egui::TextEdit::multiline(text)
                        .id(te_id)
                        .font(font.clone())
                        .desired_width(inner.width())
                        .desired_rows(1)
                        .min_size(inner.size())
                        .margin(egui::Margin::ZERO)
                        .frame(egui::Frame::NONE)
                        .interactive(enabled && ui.is_enabled());
                    if !had_focus {
                        te = te.text_color(egui::Color32::TRANSPARENT);
                    }
                    ui.add(te);
                }
                // ES_UPPERCASE: converts typed chars on input.
                if c.st & 0x8 != 0 {
                    st.text = super::es_upper(&st.text);
                }
                let before = d.ctl(scope, key).map(|x| x.text.clone());
                if before.as_deref() != Some(st.text.as_str()) {
                    if let Some(x) = d.ctl_mut(scope, key) {
                        x.text = st.text.clone();
                    }
                    out.events.push(DEvent::Notify {
                        scope,
                        id: c.id,
                        code: super::EN_CHANGE,
                    });
                }
            }
        }
        K::ComboSimple | K::ComboEdit | K::ComboList | K::ComboEx => {
            render_combo(ui, d, scope, c, r, enabled, id, out);
        }
        K::ListBox => {
            render_list(ui, d, scope, c, r, enabled, id, out);
        }
        K::Scroll => {
            // Thin scrollbar control: render as a slider with the spin
            // range.
            let pos = d.ud_pos_at(scope, key) as f64;
            ui.scope_builder(egui::UiBuilder::new().max_rect(r), |ui| {
                ui.add_enabled(
                    enabled,
                    egui::Slider::new(&mut { pos }, 0.0..=100.0).show_value(false),
                )
            });
        }
        K::LvReport | K::LvList | K::LvIcon | K::LvSmall => {
            render_lv(ui, d, scope, c, r, enabled, id, out);
        }
        K::Tree => {
            render_tree(ui, d, scope, c, r, enabled, id, out);
        }
        K::Tabs => {
            render_tabs(ui, d, scope, c, r, enabled, out);
        }
        K::Progress => {
            let (pos, lo, hi, marquee) = match d.ctl(scope, key).map(|s| &s.extra) {
                Some(Extra::Progress {
                    pos,
                    lo,
                    hi,
                    marquee,
                }) => (*pos, *lo, *hi, *marquee),
                _ => (0, 0, 100, false),
            };
            // msctls_progress32 as drawn live: WS_BORDER #646464, a #BCBCBC
            // frame, #E6E6E6 track, flat #0F7B0F bar.
            let green = egui::Color32::from_rgb(0x0F, 0x7B, 0x0F);
            crate::win32m::fill(ui.painter(), r, egui::Color32::from_rgb(0xBC, 0xBC, 0xBC));
            crate::win32m::ws_border(ui.painter(), r);
            let inner = r.shrink(2.0);
            crate::win32m::fill(
                ui.painter(),
                inner,
                egui::Color32::from_rgb(0xE6, 0xE6, 0xE6),
            );
            let reduced = crate::motion::reduced(ui.ctx());
            if marquee {
                let frac = if reduced {
                    0.5
                } else {
                    let t = ui.ctx().input(|i| i.time) % 1.6;
                    if t < 0.8 { t / 0.8 } else { (1.6 - t) / 0.8 }
                };
                let w = inner.width() * 0.3;
                let x = inner.min.x + frac as f32 * (inner.width() - w);
                crate::win32m::fill(
                    ui.painter(),
                    egui::Rect::from_min_size(
                        egui::pos2(x.round(), inner.min.y),
                        egui::vec2(w.round(), inner.height()),
                    ),
                    green,
                );
                if !reduced {
                    ui.ctx().request_repaint();
                }
            } else {
                let frac = if hi > lo {
                    ((pos - lo) as f32 / (hi - lo) as f32).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                // comctl32 sizes the fill with integer division (34% of a
                // 588px track draws 199px, not 200).
                let data_w = (inner.width() * frac + 1e-4).floor();
                // The ripple choreography decides what may actually
                // paint: pending growth waits for the crest to carry it
                // across the fill before committing.
                let fill_w = super::pbglow::choreograph(ui, id.with("pb"), data_w);
                crate::win32m::fill(
                    ui.painter(),
                    egui::Rect::from_min_size(inner.min, egui::vec2(fill_w, inner.height())),
                    green,
                );
                if fill_w > 0.0 {
                    super::pbglow::paint(ui, id.with("pb"), inner, fill_w);
                }
            }
        }
        K::Track => {
            let (lo, hi, pos) = match d.ctl(scope, key).map(|s| &s.extra) {
                Some(Extra::Spin { lo, hi, pos }) => (*lo, *hi, *pos),
                _ => (0, 100, 0),
            };
            let mut v = pos;
            let resp = ui.put(r, egui::Slider::new(&mut v, lo..=hi).show_value(false));
            if resp.changed() {
                if let Some(Extra::Spin { pos: p, .. }) =
                    d.ctl_mut(scope, key).map(|x| &mut x.extra)
                {
                    *p = v;
                }
            }
        }
        K::Spin => {
            render_spin(ui, d, scope, c, r, enabled, id, out);
        }
        K::Anim => {
            ui.painter().rect_stroke(
                r,
                0.0,
                egui::Stroke::new(1.0, theme::EDGE_SHADOW),
                egui::StrokeKind::Inside,
            );
            ui.painter().text(
                r.center(),
                egui::Align2::CENTER_CENTER,
                caption(c, display),
                font.clone(),
                theme::TEXT_DISABLED,
            );
        }
        K::DateTime => {
            render_dtp(ui, d, scope, c, r, enabled, id, out);
        }
        K::IpAddr => {
            // Four-octet text field, kept as plain text (the model parses
            // it); readonly rules same as Edit.
            let mut state = d.ctl(scope, key).cloned();
            if let Some(st) = state.as_mut() {
                wctl::gdi_edit(
                    ui,
                    id.with("edit"),
                    r,
                    &mut st.text,
                    enabled,
                    false,
                    false,
                    wctl::FACE_BG,
                );
                let before = d.ctl(scope, key).map(|x| x.text.clone());
                if before.as_deref() != Some(st.text.as_str()) {
                    if let Some(x) = d.ctl_mut(scope, key) {
                        x.text = st.text.clone();
                    }
                    out.events.push(DEvent::Notify {
                        scope,
                        id: c.id,
                        code: super::EN_CHANGE,
                    });
                }
            }
        }
        K::Toolbar => {
            let btns = d.toolbar(scope, c.id).cloned().unwrap_or_default();
            if btns.is_empty() {
                // No buttons: the etched container keeps the layout.
                ui.painter().rect_filled(r, 0.0, theme::DLG_BG);
                theme::sunken(ui.painter(), r);
            } else {
                draw_toolbar(ui, r, id, scope, &btns, out);
            }
        }
        K::Rich => {
            let mut text = d.txt_s(scope, key);
            ui.painter().rect_filled(r, 0.0, theme::INPUT_BG);
            theme::sunken(ui.painter(), r);
            ui.scope_builder(egui::UiBuilder::new().max_rect(r.shrink(3.0)), |ui| {
                ui.add(
                    egui::TextEdit::multiline(&mut text)
                        .font(font.clone())
                        .desired_width(f32::INFINITY)
                        .frame(egui::Frame::NONE)
                        .interactive(false),
                )
            });
        }
    }
}
// ------------------------------------------------------------- pieces

/// A flat Win32 toolbar (TBSTYLE_FLAT plus tooltips): square buttons that
/// light up under the mouse, greyed icons when disabled, etched
/// separators.
fn draw_toolbar(
    ui: &mut egui::Ui,
    r: egui::Rect,
    id: egui::Id,
    scope: usize,
    btns: &[super::TbButton],
    out: &mut RenderOut,
) {
    const HOT: egui::Color32 = egui::Color32::from_rgb(0xE5, 0xF3, 0xFF);
    const HOT_LINE: egui::Color32 = egui::Color32::from_rgb(0xCC, 0xE8, 0xFF);
    const DOWN: egui::Color32 = egui::Color32::from_rgb(0xCC, 0xE8, 0xFF);
    const DOWN_LINE: egui::Color32 = egui::Color32::from_rgb(0x99, 0xD1, 0xFF);
    let s = theme::m(ui.ctx());
    ui.painter().rect_filled(r, 0.0, wctl::FACE_BG);
    let bw = (r.height() - (4.0 * s).round()).max(8.0).round();
    let icon_px = (bw - (8.0 * s).round()).max(8.0) as u32;
    let mut x = r.min.x + (2.0 * s).round();
    let y = r.min.y + ((r.height() - bw) / 2.0).round();
    for (i, b) in btns.iter().enumerate() {
        if b.sep {
            let sx = (x + (3.0 * s).round()).round();
            crate::win32m::vline(
                ui.painter(),
                sx,
                y + 2.0,
                y + bw - 2.0,
                egui::Color32::from_rgb(0xA0, 0xA0, 0xA0),
            );
            crate::win32m::vline(
                ui.painter(),
                sx + 1.0,
                y + 2.0,
                y + bw - 2.0,
                egui::Color32::WHITE,
            );
            x += (8.0 * s).round();
            continue;
        }
        let br = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(bw, bw));
        let resp = ui.interact(
            br,
            id.with(("tb", i)),
            if b.enabled {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        if b.enabled && (resp.hovered() || resp.is_pointer_button_down_on()) {
            let down = resp.is_pointer_button_down_on();
            ui.painter()
                .rect_filled(br, 0.0, if down { DOWN } else { HOT });
            ui.painter().rect_stroke(
                br.shrink(0.5),
                0.0,
                egui::Stroke::new(1.0, if down { DOWN_LINE } else { HOT_LINE }),
                egui::StrokeKind::Inside,
            );
        }
        if let Some(icon) = &b.icon {
            let p = br.center() - egui::vec2(icon_px as f32 / 2.0, icon_px as f32 / 2.0);
            crate::icons::paint(ui.painter(), icon, p, icon_px, !b.enabled);
        }
        if resp.clicked() && b.enabled {
            out.events.push(DEvent::Cmd { scope, id: b.cmd });
        }
        if !b.tip.is_empty() {
            resp.on_hover_text(&b.tip);
        }
        x += bw + (1.0 * s).round();
    }
}

/// A context menu the logic opened (`DlgCtx::open_popup`): a
/// TrackPopupMenu at the right-click position.
fn draw_popup(ctx: &egui::Context, d: &mut OpenDialog, out: &mut RenderOut) {
    let Some((pos, entries)) = d.ctx.popup.clone() else {
        return;
    };
    let s = theme::m(ctx);
    let g = crate::win32m::geo(ctx, ctx.content_rect(), s, &wdm::model::Settings::default());
    let mut st = std::mem::take(&mut d.ctx.popup_st);
    let res = crate::winmenu::show(ctx, &g, ("dlgpop", d.uid), pos, &entries, &mut st, None);
    d.ctx.popup_st = st;
    match res {
        Some(Some(id)) => {
            d.ctx.popup = None;
            out.events.push(DEvent::Cmd {
                scope: 0,
                id: id as i32,
            });
        }
        Some(None) => d.ctx.popup = None,
        None => {}
    }
}

/// A dialog menu bar in the main window's look: white band, hover/pushed
/// bands, Segoe titles, popups via `winmenu`.
fn draw_menubar(
    ui: &mut egui::Ui,
    ctx: &egui::Context,
    d: &mut OpenDialog,
    band: egui::Rect,
    top: bool,
    out: &mut RenderOut,
) {
    const LINE: egui::Color32 = egui::Color32::from_rgb(0xF2, 0xF2, 0xF2);
    const HOT: egui::Color32 = egui::Color32::from_rgb(0xF5, 0xF5, 0xF5);
    const PUSHED: egui::Color32 = egui::Color32::from_rgb(0xF9, 0xF9, 0xF9);
    let s = theme::m(ctx);
    let p = ui.painter().clone();
    let white_h = (band.height() - 2.0).max(0.0);
    p.rect_filled(
        egui::Rect::from_min_size(band.min, egui::vec2(band.width(), white_h)),
        0.0,
        egui::Color32::WHITE,
    );
    crate::win32m::hline(&p, band.min.x, band.max.x, band.min.y + white_h, LINE);
    let sys = crate::win32m::Sys::get(s);
    let face = crate::wintext::Face::segoe(sys.menu_em);
    let cell = crate::wintext::height(ctx, &face);
    let pad = (7.34 * s).round();
    let ty = band.min.y + ((white_h - cell) / 2.0).ceil();
    let titles: Vec<(String, Vec<crate::winmenu::Entry>)> = d
        .ctx
        .menubar()
        .iter()
        .map(|t| (t.text.clone(), t.entries.clone()))
        .collect();
    let mut x = band.min.x;
    let mut rects = Vec::new();
    for (k, (text, _)) in titles.iter().enumerate() {
        let shown = crate::winmenu::strip(text);
        let tw = crate::wintext::width(ctx, &face, &shown);
        let ir = egui::Rect::from_min_size(
            egui::pos2(x, band.min.y),
            egui::vec2(tw + 2.0 * pad, white_h),
        );
        let resp = ui.interact(
            ir,
            egui::Id::unique(("dlgmenu", d.uid, k)),
            if top {
                egui::Sense::click()
            } else {
                egui::Sense::hover()
            },
        );
        if top && resp.clicked() {
            d.ctx.menu_open = if d.ctx.menu_open == Some(k) {
                None
            } else {
                Some(k)
            };
        } else if top && resp.hovered() && d.ctx.menu_open.is_some() && d.ctx.menu_open != Some(k) {
            d.ctx.menu_open = Some(k);
        }
        let open = d.ctx.menu_open == Some(k);
        let hot = resp.hovered() || open;
        if hot {
            crate::win32m::fill(&p, ir, if open { PUSHED } else { HOT });
        }
        crate::wintext::paint_on(
            &p,
            &face,
            egui::pos2(ir.min.x + pad, ty),
            &shown,
            crate::win32m::TEXT,
            if hot {
                if open {
                    PUSHED
                } else {
                    HOT
                }
            } else {
                egui::Color32::WHITE
            },
        );
        rects.push(ir);
        x += ir.width();
    }
    if d.ctx.menu_open != d.ctx.menu_shown {
        d.ctx.menu_shown = d.ctx.menu_open;
        d.ctx.menu_st = Default::default();
    }
    if let Some(k) = d.ctx.menu_open {
        let (Some(ir), Some((_, entries))) = (rects.get(k).copied(), titles.get(k)) else {
            d.ctx.menu_open = None;
            return;
        };
        let view = ctx.content_rect();
        let g = crate::win32m::geo(ctx, view, s, &wdm::model::Settings::default());
        let mut st = std::mem::take(&mut d.ctx.menu_st);
        let res = crate::winmenu::show(
            ctx,
            &g,
            ("dlgbar", d.uid, k),
            egui::pos2(ir.min.x, band.max.y - 1.0),
            entries,
            &mut st,
            Some(band),
        );
        d.ctx.menu_st = st;
        match res {
            Some(Some(id)) => {
                d.ctx.menu_open = None;
                out.events.push(DEvent::Cmd {
                    scope: 0,
                    id: id as i32,
                });
            }
            Some(None) => d.ctx.menu_open = None,
            None => {}
        }
    }
}

/// Progress-dialog segment strip: per-segment (start, end, pos),
/// proportional blue fill, a 2px red position marker and a 1px grey
/// separator between segments.
fn draw_seg_strip(p: &egui::Painter, r: egui::Rect, total: u64, segs: &[(u64, u64, u64)]) {
    p.rect_filled(r, 0.0, theme::INPUT_BG);
    theme::sunken(p, r);
    if total == 0 {
        return;
    }
    let inner = egui::Rect::from_min_max(
        egui::pos2(r.min.x + 1.0, r.min.y + 1.0),
        egui::pos2(r.max.x - 1.0, r.max.y - 1.0),
    );
    let iw = inner.width().max(1.0);
    let n = segs.len();
    for (i, &(start, end, pos)) in segs.iter().enumerate() {
        let len = end.saturating_sub(start).max(1) as f32;
        let x0 = inner.min.x + iw * start as f32 / total as f32;
        let x1 = inner.min.x + iw * end.saturating_add(1).min(total) as f32 / total as f32;
        let fill = (x1 - x0) * pos.saturating_sub(start) as f32 / len;
        p.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(x0, inner.min.y),
                egui::pos2((x0 + fill).min(x1), inner.max.y),
            ),
            0.0,
            theme::PROGRESS,
        );
        if pos > start && pos <= end {
            let px = (x0 + fill - 1.0).max(x0);
            p.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(px, inner.min.y),
                    egui::pos2(px + 2.0, inner.max.y),
                ),
                0.0,
                egui::Color32::from_rgb(0xCC, 0x00, 0x00),
            );
        }
        if i + 1 < n {
            p.rect_filled(
                egui::Rect::from_min_max(
                    egui::pos2(x1 - 1.0, inner.min.y),
                    egui::pos2(x1, inner.max.y),
                ),
                0.0,
                egui::Color32::from_rgb(0x80, 0x80, 0x80),
            );
        }
    }
}

/// Icon/Bmp/Metafile assets: `#APP` -> res/app.ico, `#N` ->
/// res/icons/dlg/iN.ico (`#Q` is the system '?' drawn separately).
/// Embedded, so the binary works outside the repo root. A missing or
/// undecodable asset draws a bordered placeholder in the same rect
/// instead of panicking.
fn dlg_icon_bytes(t: &str) -> Option<&'static [u8]> {
    Some(match t {
        "#APP" => include_bytes!("../../../../res/app.ico") as &[u8],
        "#272" => include_bytes!("../../../../res/icons/dlg/i272.ico"),
        "#273" => include_bytes!("../../../../res/icons/dlg/i273.ico"),
        "#274" => include_bytes!("../../../../res/icons/dlg/i274.ico"),
        "#276" => include_bytes!("../../../../res/icons/dlg/i276.ico"),
        "#277" => include_bytes!("../../../../res/icons/dlg/i277.ico"),
        "#278" => include_bytes!("../../../../res/icons/dlg/i278.ico"),
        "#293" => include_bytes!("../../../../res/icons/dlg/i293.ico"),
        "#295" => include_bytes!("../../../../res/icons/dlg/i295.ico"),
        "#285" | "#331" => include_bytes!("../../../../res/icons/dlg/i331.ico"),
        _ => return None,
    })
}

fn draw_image_ctl(
    ui: &mut egui::Ui,
    r: egui::Rect,
    c: &Ctl,
    map: &mut std::collections::HashMap<i32, (Option<u32>, super::StaticImage)>,
    key: i32,
) {
    let t = c.t;
    if t == "#Q" {
        // IDI_QUESTION — the Win11 flat slate-blue badge with a white ?.
        let d = r.width().min(r.height()).min(32.0);
        let ir = egui::Rect::from_center_size(r.center(), egui::vec2(d, d));
        ui.painter().circle_filled(
            ir.center(),
            d / 2.0,
            egui::Color32::from_rgb(0x3F, 0x6E, 0xB4),
        );
        ui.painter().text(
            ir.center() + egui::vec2(0.0, -d * 0.04),
            egui::Align2::CENTER_CENTER,
            "?",
            egui::FontId::proportional(d * 0.72),
            egui::Color32::WHITE,
        );
        return;
    }
    // An SS_ICON static with no `#` resource falls back to the app icon
    // (D135's 1094 relies on it for the Properties page glyph).
    let eff_t = if matches!(c.k, K::Icon) && dlg_icon_bytes(t).is_none() {
        "#APP"
    } else {
        t
    };
    // Decoded textures are dialog-owned (per render key) and cached by the
    // requested side: SS_ICON resamples the .ico frame to the control's
    // edge, everything else draws the bitmap at its own size. Redecode only
    // on a size change; the old texture is dropped with the entry.
    let side = matches!(c.k, K::Icon).then(|| r.width().min(r.height()).round().max(1.0) as u32);
    let hit = matches!(map.get(&key), Some((s, _)) if *s == side);
    if !hit {
        let decoded = dlg_icon_bytes(eff_t).and_then(|bytes| {
            if let Some(side) = side {
                let sizes = crate::icons::ico_sizes(bytes);
                let frame = sizes
                    .iter()
                    .copied()
                    .filter(|&s| s as f32 >= side as f32)
                    .min()
                    .or_else(|| sizes.iter().copied().max())
                    .unwrap_or(32);
                if let Some(tex) = crate::icons::static_icon(ui.ctx(), eff_t, bytes, frame, side) {
                    return Some(super::StaticImage::Scaled(tex));
                }
            }
            image::load_from_memory(bytes).ok().map(|img| {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                super::StaticImage::Native(ui.ctx().load_texture(
                    format!("dlg_icon_{key}_{eff_t}"),
                    egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
                    egui::TextureOptions::LINEAR,
                ))
            })
        });
        if let Some(image) = decoded {
            map.insert(key, (side, image));
        }
    }
    if let Some((s, image)) = map.get(&key) {
        if *s == side {
            match image {
                super::StaticImage::Scaled(tex) => {
                    let side = side.unwrap_or(1) as f32;
                    let ox = ((r.width().round() - side) / 2.0).floor();
                    let oy = ((r.height().round() - side) / 2.0).floor();
                    let ir = egui::Rect::from_min_size(
                        egui::pos2(r.min.x.round() + ox, r.min.y.round() + oy),
                        egui::vec2(side, side),
                    );
                    ui.painter().image(
                        tex.id(),
                        ir,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
                super::StaticImage::Native(tex) => {
                    // SS_ICON draws at the icon's size centred in the
                    // control, never stretched to the template rect. Cap at
                    // 32px@96dpi: LoadImage's SM_CXICON ceiling.
                    let ppp = ui.ctx().pixels_per_point();
                    let px = tex.resolution_vec2();
                    let sc = (32.0 * ppp / px.x.max(px.y).max(1.0)).min(1.0);
                    let ir = contain_image(r, px * sc / ppp);
                    ui.painter().image(
                        tex.id(),
                        ir,
                        egui::Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
                        egui::Color32::WHITE,
                    );
                }
            }
            return;
        }
    }
    // Missing asset — the old fallback: frame plus a tiny drawn folder.
    ui.painter().rect_stroke(
        r,
        0.0,
        egui::Stroke::new(1.0, theme::EDGE_SHADOW),
        egui::StrokeKind::Inside,
    );
    {
        let g = r.shrink((r.height() * 0.25).clamp(2.0, 6.0));
        let th = g.height() * 0.22;
        ui.painter().rect_filled(
            egui::Rect::from_min_size(g.min, egui::vec2(g.width() * 0.45, th)),
            0.0,
            theme::TEXT_DISABLED,
        );
        ui.painter().rect_stroke(
            egui::Rect::from_min_max(egui::pos2(g.min.x, g.min.y + th), g.max),
            0.0,
            egui::Stroke::new(1.0, theme::TEXT_DISABLED),
            egui::StrokeKind::Inside,
        );
    }
}

fn contain_image(bounds: egui::Rect, size: egui::Vec2) -> egui::Rect {
    let scale = (bounds.width() / size.x)
        .min(bounds.height() / size.y)
        .clamp(0.0, 1.0);
    egui::Rect::from_center_size(bounds.center(), size * scale)
}

/// The masking decision, factored out for tests: ES_PASSWORD (0x20) alone
/// decides, never the `K::EditPass` label (D130's URL field, D286's
/// 1603/1040 and D298's 1640 carry that label WITHOUT the bit and render as
/// plain text in Win32). Windows ignores the bit on multiline edits.
pub(crate) fn edit_is_password(c: &Ctl) -> bool {
    style::password(c.st) && !style::multiline(c.st)
}

fn render_combo(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    r: egui::Rect,
    enabled: bool,
    id: egui::Id,
    out: &mut RenderOut,
) {
    // The variant comes from the low two style bits (CBS_SIMPLE /
    // CBS_DROPDOWN / CBS_DROPDOWNLIST), like the real COMBOBOX create, never
    // the K label.
    let list_style = style::combo_style(c.st) == style::CBS_DROPDOWNLIST;
    let (mut items, sel) = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::Combo { items, sel }) => (items.clone(), *sel),
        _ => (vec![], -1),
    };
    let r = effective_rect(c, r);
    let mut button = r;
    if list_style {
        // Only translate built-in choices. Category and queue names are user data.
        let tpl = d.scope_tpl(scope).map(|t| t.id).unwrap_or_default();
        let language = crate::language::current(ui.ctx());
        if language != wdm::model::DesktopLanguage::English {
            for (index, item) in items.iter_mut().enumerate() {
                if matches!((tpl, c.id), (367, 1207) | (291, 1443) | (306, 1443))
                    || (tpl, c.id) == (147, 0xb100) && index < 2
                    || tpl == 228 && (c.id == 1358 && index < 2 || c.id == 1213 && index == 0)
                {
                    *item = crate::language::text(language, item).to_owned();
                } else if tpl == 228 && c.id == 1213 {
                    if let Some(queue) = item.strip_prefix("Add to queue: ") {
                        *item = format!(
                            "{} {queue}",
                            crate::language::text(language, "Add to queue:")
                        );
                    }
                }
            }
        }
        let cur = if sel >= 0 {
            items.get(sel as usize).cloned().unwrap_or_default()
        } else {
            d.txt_s(scope, c.id)
        };
        // Win11 drop-list: a button-like rounded face with the selected
        // text 4px in and the chevron 19px from the right.
        {
            let ctx = ui.ctx().clone();
            let p = ui.painter().clone();
            wctl::combo_face(&p, r, enabled, wctl::FACE_BG);
            let origin = wctl::edit_text_origin(&ctx, r);
            let fill = if enabled {
                egui::Color32::from_rgb(0xFD, 0xFD, 0xFD)
            } else {
                egui::Color32::from_rgb(0xF5, 0xF5, 0xF5)
            };
            wctl::line(
                &ui.painter_at(egui::Rect::from_min_max(
                    r.min + egui::vec2(2.0, 2.0),
                    egui::pos2(
                        (r.max.x - wctl::combo_arrow_width(&ctx)).max(origin.x),
                        r.max.y - 2.0,
                    ),
                )),
                origin,
                &cur,
                if enabled { wctl::TEXT } else { wctl::TEXT_DIS },
                fill,
                false,
            );
        }
    } else {
        // Only the arrow opens an editable combo. The remaining field keeps its caret.
        button.min.x = (r.max.x - wctl::combo_arrow_width(ui.ctx())).max(r.min.x);
        let mut state = d.ctl(scope, c.id).cloned();
        if let Some(st) = state.as_mut() {
            // Win11 CBS_DROPDOWN: white r=2 field, #8D8D8D frame, chevron
            // inside the right end; the child edit's text runs through the
            // same GDI edit as a standalone EDIT.
            let want = d.take_init_focus(scope, c.id);
            wctl::combo_edit_frame(ui.painter(), r, enabled, wctl::FACE_BG);
            let er = egui::Rect::from_min_max(r.min, egui::pos2(button.min.x, r.max.y));
            let _ = wctl::gdi_edit_bare(ui, id.with("cbedit"), er, &mut st.text, enabled, want);
            let before = d.ctl(scope, c.id).map(|x| x.text.clone());
            if before.as_deref() != Some(st.text.as_str()) {
                if let Some(x) = d.ctl_mut(scope, c.id) {
                    x.text = st.text.clone();
                }
                out.events.push(DEvent::Notify {
                    scope,
                    id: c.id,
                    code: super::CBN_EDITCHANGE,
                });
            }
        }
    }

    let popup_id = id.with("choices");
    if !enabled {
        egui::Popup::close_id(ui.ctx(), popup_id);
        return;
    }
    let response = ui.interact(button, id, egui::Sense::click());
    egui::Popup::menu(&response)
        .id(popup_id)
        .anchor(r)
        .width(r.width())
        .show(|ui| {
            egui::ScrollArea::vertical()
                .max_height(ui.spacing().combo_height)
                .show(ui, |ui| {
                    for (index, item) in items.iter().enumerate() {
                        if ui.selectable_label(sel == index as i32, item).clicked() {
                            d.combo_sel_at(scope, c.id, index as i32);
                            out.events.push(DEvent::Notify {
                                scope,
                                id: c.id,
                                code: super::CBN_SELCHANGE,
                            });
                            ui.close();
                        }
                    }
                });
        });
}

fn render_list(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    r: egui::Rect,
    enabled: bool,
    id: egui::Id,
    out: &mut RenderOut,
) {
    let (items, sel) = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::List { items, sel }) => (items.clone(), *sel),
        _ => (vec![], -1),
    };
    // LISTBOX: 1px #7A7A7A frame on white, items one dialog-font cell tall,
    // text 2px into the client.
    let ctx = ui.ctx().clone();
    let s = theme::m(&ctx);
    let ch = wctl::cell(&ctx);
    let lface = wctl::face();
    crate::win32m::fill(ui.painter(), r, egui::Color32::WHITE);
    let fc = egui::Color32::from_rgb(0x7A, 0x7A, 0x7A);
    crate::win32m::hline(ui.painter(), r.min.x, r.max.x, r.min.y, fc);
    crate::win32m::hline(ui.painter(), r.min.x, r.max.x, r.max.y - 1.0, fc);
    crate::win32m::vline(ui.painter(), r.min.x, r.min.y, r.max.y, fc);
    crate::win32m::vline(ui.painter(), r.max.x - 1.0, r.min.y, r.max.y, fc);
    let row_h = ch;
    // The vertical scrollbar shows whenever WS_VSCROLL is set or rows
    // overflow; the track shrinks the row area.
    let sbw = crate::win32m::Sys::get(s).scroll;
    let need_vsb = c.st & style::WS_VSCROLL != 0 || items.len() as f32 * row_h > r.height() - 2.0;
    // Horizontal scrolling is px-granular over the widest item and only
    // exists when the template asks for WS_HSCROLL.
    let view_w = if need_vsb {
        r.width() - sbw - 1.0
    } else {
        r.width() - 2.0
    };
    let text_w = items
        .iter()
        .map(|it| wintext::width(&ctx, &lface, it))
        .fold(0.0f32, f32::max)
        + (1.34 * s).round()
        + 2.0;
    let need_hsb = c.st & style::WS_HSCROLL != 0 && text_w > view_w + 0.5;
    let inner = egui::Rect::from_min_max(
        r.min + egui::vec2(1.0, 1.0),
        egui::pos2(
            r.max.x - if need_vsb { sbw } else { 1.0 },
            r.max.y - if need_hsb { sbw } else { 1.0 },
        ),
    );
    let per = (inner.height() / row_h).floor().max(1.0);
    let per_page = per as usize;
    let max_top = items.len().saturating_sub(per_page) as f32;
    let max_x = if need_hsb {
        (text_w - inner.width()).max(0.0)
    } else {
        0.0
    };

    // ---- scroll state + input before painting (same-frame response).
    let mut scr = d.scroll_of(scope, c.id);
    scr.v = scr.v.clamp(0.0, max_top);
    scr.x = scr.x.clamp(0.0, max_x);
    // Listboxes ensure the selection is visible on ANY change,
    // programmatic included (unlike the listview).
    if sel >= 0 && Some(sel as i64) != scr.sel_seen {
        ensure_visible(&mut scr.v, sel as usize, per_page, max_top as usize);
    }
    scr.sel_seen = Some(sel as i64);
    if enabled && ui.is_enabled() {
        let w = crate::scroll::wheel(&ctx, ui.layer_id(), r, row_h, per);
        apply_wheel(&mut scr, w, max_top, max_x);
        if need_vsb {
            let rct = egui::Rect::from_min_max(
                egui::pos2(inner.max.x - 1.0, inner.min.y),
                egui::pos2(r.max.x - 1.0, inner.max.y),
            );
            if let Some(v) = crate::scroll::bar(
                ui,
                id.with("vsb"),
                rct,
                false,
                sbw,
                items.len() as f32,
                per,
                scr.v,
                1.0,
                true,
                false,
            ) {
                scr.v = v;
                scr.vrem = 0.0;
            }
        }
        if need_hsb {
            let rct = egui::Rect::from_min_max(
                egui::pos2(inner.min.x, inner.max.y - 1.0),
                egui::pos2(inner.max.x, r.max.y - 1.0),
            );
            if let Some(x) = crate::scroll::bar(
                ui,
                id.with("hsb"),
                rct,
                true,
                sbw,
                text_w,
                inner.width(),
                scr.x,
                row_h,
                false,
                false,
            ) {
                scr.x = x;
            }
        }
        if nav_active(ui, d, scope, c.id, enabled) && !items.is_empty() {
            let page_step = per_page.saturating_sub(1).max(1);
            let last = items.len() - 1;
            let mut sel_now = sel;
            for (k, m) in crate::scroll::pressed_keys(&ctx) {
                if m.ctrl || m.command {
                    continue;
                }
                let cur = if sel_now >= 0 {
                    Some(sel_now as usize)
                } else {
                    None
                };
                let tgt = match k {
                    egui::Key::ArrowDown => Some(match cur {
                        None => 0,
                        Some(i) => (i + 1).min(last),
                    }),
                    egui::Key::ArrowUp => Some(match cur {
                        None => last,
                        Some(i) => i.saturating_sub(1),
                    }),
                    egui::Key::PageDown => Some(match cur {
                        None => 0,
                        Some(i) => (i + page_step).min(last),
                    }),
                    egui::Key::PageUp => Some(match cur {
                        None => last,
                        Some(i) => i.saturating_sub(page_step),
                    }),
                    egui::Key::Home => Some(0),
                    egui::Key::End => Some(last),
                    _ => None,
                };
                if let Some(i) = tgt {
                    if i as i32 != sel_now {
                        sel_now = i as i32;
                        d.list_set_sel_at(scope, c.id, sel_now);
                        scr.sel_seen = Some(sel_now as i64);
                        out.events.push(DEvent::Notify {
                            scope,
                            id: c.id,
                            code: super::LBN_SELCHANGE,
                        });
                        ensure_visible(&mut scr.v, i, per_page, max_top as usize);
                        ctx.request_repaint();
                    }
                }
            }
        }
    }
    scr.v = scr.v.clamp(0.0, max_top);
    scr.x = scr.x.clamp(0.0, max_x);
    let cur_sel = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::List { sel, .. }) => *sel,
        _ => sel,
    };
    let hx = scr.x;
    let vtop = scr.v;

    if need_vsb {
        crate::win32m::scrollbar(
            ui.painter(),
            egui::Rect::from_min_max(
                egui::pos2(inner.max.x - 1.0, inner.min.y),
                egui::pos2(r.max.x - 1.0, inner.max.y),
            ),
            false,
            sbw,
            items.len() as f32,
            per,
            vtop,
        );
    }
    if need_hsb {
        crate::win32m::scrollbar(
            ui.painter(),
            egui::Rect::from_min_max(
                egui::pos2(inner.min.x, inner.max.y - 1.0),
                egui::pos2(inner.max.x, r.max.y - 1.0),
            ),
            true,
            sbw,
            text_w,
            inner.width(),
            hx,
        );
        if need_vsb {
            crate::win32m::fill(
                ui.painter(),
                egui::Rect::from_min_max(
                    egui::pos2(inner.max.x - 1.0, inner.max.y - 1.0),
                    egui::pos2(r.max.x - 1.0, r.max.y - 1.0),
                ),
                crate::win32m::FACE,
            );
        }
    }
    let mut clicked: Option<i32> = None;
    let mut dbl = false;
    {
        // Rows paint item-granular from the scroll top; whole-row offsets
        // keep the rest bit-identical.
        let cp = ui.painter().with_clip_rect(inner);
        for (i, it) in items.iter().enumerate() {
            if (i as f32) < vtop {
                continue;
            }
            let row = egui::Rect::from_min_size(
                egui::pos2(inner.min.x, inner.min.y + (i as f32 - vtop) * row_h),
                egui::vec2(inner.width(), row_h),
            );
            if row.min.y >= inner.max.y {
                break;
            }
            let resp = ui.interact(
                row,
                egui::Id::unique(("lrow", d.uid(), scope, c.id, i)),
                egui::Sense::click(),
            );
            let selected = cur_sel == i as i32;
            let bg = if selected {
                theme::SEL_BG
            } else {
                egui::Color32::WHITE
            };
            if selected {
                crate::win32m::fill(&cp, row, bg);
            }
            wctl::line(
                &cp,
                egui::pos2(row.min.x + (1.34 * s).round() - hx, row.min.y),
                it,
                if selected { theme::SEL_FG } else { wctl::TEXT },
                bg,
                false,
            );
            if resp.clicked() {
                clicked = Some(i as i32);
            }
            if resp.double_clicked() {
                dbl = true;
            }
        }
    }
    *d.scroll_mut(scope, c.id) = scr;
    if clicked.is_some() {
        d.note_focus(scope, c.id);
    }
    if let Some(i) = clicked {
        d.list_set_sel_at(scope, c.id, i);
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::LBN_SELCHANGE,
        });
    }
    if dbl {
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::LBN_DBLCLK,
        });
    }
}

// ------------------------------------------------------ scroll input

/// May the control at (scope, id) eat nav keys this frame? Win32 key
/// routing: it must own the dialog focus (set_focus or a row click), no
/// egui widget may hold keyboard focus (a focused EDIT swallows keys
/// first), and both the control and its dialog must be enabled (a non-top
/// native dialog renders disabled).
fn nav_active(ui: &egui::Ui, d: &DlgCtx, scope: usize, id: i32, enabled: bool) -> bool {
    enabled
        && ui.is_enabled()
        && d.init_focus == Some(Some((scope, id)))
        && ui.ctx().memory(|m| m.focused().is_none())
}

/// Ensure-visible for item-granular controls: `row` must end fully inside
/// the page of `per` rows; scroll the minimum amount, clamped to `max_top`.
fn ensure_visible(top: &mut f32, row: usize, per: usize, max_top: usize) {
    let r = row as f32;
    if r < *top {
        *top = r;
    } else if per > 0 && r >= *top + per as f32 {
        *top = r + 1.0 - per as f32;
    }
    *top = top.clamp(0.0, max_top as f32);
}

/// Apply one frame's wheel to a control's scroll state: rows item-granular
/// (fractions collect in `vrem`, and a clamp drops them so a held wheel
/// never stores a jump), px direct. Shared by the list, tree and edit
/// renderers.
fn apply_wheel(scr: &mut super::CtlScroll, w: crate::scroll::Wheel, max_top: f32, max_x: f32) {
    if w.rows != 0.0 {
        let n = crate::scroll::take_whole(&mut scr.vrem, w.rows);
        if n != 0 {
            let want = scr.v + n as f32;
            let got = want.clamp(0.0, max_top);
            if (got - want).abs() > 0.001 {
                scr.vrem = 0.0;
            }
            scr.v = got;
        }
    }
    if w.px != 0.0 {
        scr.x = (scr.x + w.px).clamp(0.0, max_x);
    }
}

fn accept_row_drop(
    resp: &egui::Response,
    d: &mut DlgCtx,
    out: &mut RenderOut,
    scope: usize,
    id: i32,
    target: u64,
) {
    if !resp
        .dnd_hover_payload::<super::DragRow>()
        .is_some_and(|drag| drag.dialog == d.uid())
    {
        return;
    }
    resp.ctx.layer_painter(resp.layer_id).hline(
        resp.rect.x_range(),
        resp.rect.top(),
        egui::Stroke::new(2.0, theme::SEL_BG),
    );
    if let Some(row) = resp.dnd_release_payload::<super::DragRow>() {
        d.row_drop = Some((row.item, target));
        out.events.push(DEvent::Notify {
            scope,
            id,
            code: super::ROW_DROPPED,
        });
    }
}

fn render_lv(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    r: egui::Rect,
    enabled: bool,
    id: egui::Id,
    out: &mut RenderOut,
) {
    struct LvSnap {
        cols: Vec<(String, i32)>,
        row_count: usize,
        sel: i32,
        checkboxes: bool,
        order: Option<Vec<usize>>,
    }
    let snap = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::Lv {
            cols,
            rows,
            sel,
            checkboxes,
            ..
        }) => {
            // Sort the display order only for controls that request it.
            // Selection and notifications still use the insertion index.
            let sort_ascending = c.st & style::LVS_SORTASCENDING != 0;
            let sort_descending = c.st & style::LVS_SORTDESCENDING != 0;
            let order = (sort_ascending || sort_descending).then(|| {
                let mut order: Vec<_> = (0..rows.len()).collect();
                if sort_ascending {
                    order.sort_by_cached_key(|&i| rows[i][0].to_lowercase());
                } else {
                    order.sort_by_cached_key(|&i| std::cmp::Reverse(rows[i][0].to_lowercase()));
                }
                order
            });
            LvSnap {
                cols: cols.clone(),
                row_count: rows.len(),
                sel: *sel,
                checkboxes: *checkboxes,
                order,
            }
        }
        _ => return,
    };
    let item_at = |display_index| {
        snap.order
            .as_ref()
            .map_or(display_index, |order| order[display_index])
    };
    // SysListView32 report view: WS_BORDER #646464 on white, header cell+6
    // with #E5E5E5 dividers, rows cell+4 (no grid), text 6px into a column
    // and 2px under the row top, check boxes 4px in / 1px down.
    let ctx = ui.ctx().clone();
    let s = theme::m(&ctx);
    let lface = wctl::face();
    let ch = wctl::cell(&ctx);
    crate::win32m::fill(ui.painter(), r, egui::Color32::WHITE);
    crate::win32m::ws_border(ui.painter(), r);
    let inner = r.shrink(1.0);
    let hdr_h = ch + (4.0 * s).round();
    let margin = (4.0 * s).round();
    // Column widths are literal px, exactly what the ported code passed to
    // lv_col (LVM_INSERTCOLUMN cx). The LAST column always fills the rest:
    // every call puts -2 (LVSCW_AUTOSIZE_FILL) there.
    let mut xs: Vec<f32> = vec![inner.min.x];
    let gsz = (13.34 * s).round();
    // LVS_EX_CHECKBOXES: state image 4px in, label 3px past it, text 2px
    // into the label (label at item+27, ink at item+30).
    let check_w = if snap.checkboxes {
        (2.67 * s).round() + gsz + (3.34 * s).round() - margin
    } else {
        0.0
    };
    for (i, (_, w)) in snap.cols.iter().enumerate() {
        let last = i == snap.cols.len() - 1;
        let wpx = if last {
            inner.max.x - *xs.last().unwrap()
        } else {
            (*w as f32).max(10.0)
        };
        xs.push(*xs.last().unwrap() + wpx.max(10.0));
    }
    // Pure layout: bars, viewport, scroll ranges (item-granular vertically,
    // px horizontally, the Win32 listview model).
    let no_header = c.st & style::LVS_NOCOLUMNHEADER != 0;
    let rows_top = inner.min.y
        + if snap.cols.is_empty() || no_header {
            0.0
        } else {
            hdr_h
        };
    let row_h = ch + (2.67 * s).round();
    // Vertical scrollbar when rows overflow, or always with WS_VSCROLL.
    // Win11 thin bar, SM_CXVSCROLL.
    let sbw = crate::win32m::Sys::get(s).scroll;
    let need_vsb = c.st & style::WS_VSCROLL != 0
        || snap.row_count as f32 * row_h > inner.height() - (rows_top - inner.min.y);
    let full = inner;
    // The fill column was sized before the vertical bar appeared (-2
    // resolves against the client at insert time), so growing a vertical
    // bar also grows a horizontal one.
    let total_w = xs.last().copied().unwrap_or(full.min.x) - full.min.x;
    let view_w = full.width() - if need_vsb { sbw } else { 0.0 };
    let need_hsb = !snap.cols.is_empty() && total_w > view_w + 0.5;
    let inner = egui::Rect::from_min_max(
        full.min,
        egui::pos2(
            full.max.x - if need_vsb { sbw } else { 0.0 },
            full.max.y - if need_hsb { sbw } else { 0.0 },
        ),
    );
    let per = ((inner.height() - (rows_top - inner.min.y)) / row_h)
        .floor()
        .max(1.0);
    let per_page = per as usize;
    let max_top = snap.row_count.saturating_sub(per_page) as f32;
    let max_x = if need_hsb {
        (total_w - view_w).max(0.0)
    } else {
        0.0
    };
    // Scroll state and input before any scroll-dependent painting, so a
    // wheel detent or thumb drag moves the content THIS frame.
    let mut scr = d.scroll_of(scope, c.id);
    scr.v = scr.v.clamp(0.0, max_top);
    scr.x = scr.x.clamp(0.0, max_x);
    if enabled && ui.is_enabled() {
        let w = crate::scroll::wheel(&ctx, ui.layer_id(), r, row_h, per);
        apply_wheel(&mut scr, w, max_top, max_x);
        if need_vsb {
            let rct = egui::Rect::from_min_max(
                egui::pos2(inner.max.x, full.min.y),
                egui::pos2(full.max.x, inner.max.y),
            );
            if let Some(v) = crate::scroll::bar(
                ui,
                id.with("vsb"),
                rct,
                false,
                sbw,
                snap.row_count as f32,
                per,
                scr.v,
                1.0,
                true,
                false,
            ) {
                scr.v = v;
                scr.vrem = 0.0;
            }
        }
        if need_hsb {
            let rct = egui::Rect::from_min_max(
                egui::pos2(full.min.x, inner.max.y),
                egui::pos2(inner.max.x, full.max.y),
            );
            if let Some(x) = crate::scroll::bar(
                ui,
                id.with("hsb"),
                rct,
                true,
                sbw,
                total_w,
                view_w,
                scr.x,
                row_h,
                false,
                false,
            ) {
                scr.x = x;
            }
        }
        // Nav keys operate on the DISPLAY order and, unlike clicks or
        // programmatic selection (which never scroll a listview), ensure the
        // moved-to row is visible.
        if nav_active(ui, d, scope, c.id, enabled) && snap.row_count != 0 {
            let page_step = per_page.saturating_sub(1).max(1);
            let last = snap.row_count - 1;
            let mut sel_now = snap.sel;
            for (k, m) in crate::scroll::pressed_keys(&ctx) {
                if m.ctrl || m.command {
                    continue;
                }
                let cur = usize::try_from(sel_now)
                    .ok()
                    .and_then(|sel| match &snap.order {
                        Some(order) => order.iter().position(|&i| i == sel),
                        None => (sel < snap.row_count).then_some(sel),
                    });
                let tgt = match k {
                    egui::Key::ArrowDown => Some(match cur {
                        None => 0,
                        Some(di) => (di + 1).min(last),
                    }),
                    egui::Key::ArrowUp => Some(match cur {
                        None => last,
                        Some(di) => di.saturating_sub(1),
                    }),
                    egui::Key::PageDown => Some(match cur {
                        None => 0,
                        Some(di) => (di + page_step).min(last),
                    }),
                    egui::Key::PageUp => Some(match cur {
                        None => last,
                        Some(di) => di.saturating_sub(page_step),
                    }),
                    egui::Key::Home => Some(0),
                    egui::Key::End => Some(last),
                    _ => None,
                };
                if let Some(di) = tgt {
                    let item = item_at(di) as i32;
                    if item != sel_now {
                        sel_now = item;
                        d.select_lv_row(scope, c.id, item, m);
                        out.events.push(DEvent::Notify {
                            scope,
                            id: c.id,
                            code: super::LVN_ITEMCHANGED,
                        });
                        ensure_visible(&mut scr.v, di, per_page, max_top as usize);
                        ctx.request_repaint();
                    }
                }
            }
        }
    }
    scr.v = scr.v.clamp(0.0, max_top);
    scr.x = scr.x.clamp(0.0, max_x);
    // Keys above may have moved the selection; paint what is current.
    let cur_sel = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::Lv { sel, .. }) => *sel,
        _ => snap.sel,
    };
    let hx = scr.x;
    let vtop = scr.v;

    // Header, shifted sideways with the rows it labels.
    let mut header_clicked = false;
    if !snap.cols.is_empty() && !no_header {
        let hp = ui.painter_at(full);
        for (i, (name, _)) in snap.cols.iter().enumerate() {
            let hr = egui::Rect::from_min_max(
                egui::pos2(xs[i] + if i == 0 { check_w } else { 0.0 } - hx, inner.min.y),
                egui::pos2(xs[i + 1] - hx, inner.min.y + hdr_h),
            );
            let resp = ui.interact(
                hr,
                egui::Id::unique(("lvh", d.uid(), scope, c.id, i)),
                egui::Sense::click(),
            );
            let hbg = if resp.is_pointer_button_down_on() {
                egui::Color32::from_rgb(0xBC, 0xDC, 0xF4)
            } else if resp.hovered() {
                egui::Color32::from_rgb(0xD9, 0xEB, 0xF9)
            } else {
                egui::Color32::WHITE
            };
            crate::win32m::fill(&hp, hr, hbg);
            crate::win32m::vline(
                &hp,
                hr.max.x - 1.0,
                hr.min.y,
                hr.max.y,
                egui::Color32::from_rgb(0xE5, 0xE5, 0xE5),
            );
            wctl::line(
                &ui.painter_at(hr.intersect(inner)),
                egui::pos2(hr.min.x + margin, hr.min.y + ((hdr_h - ch) / 2.0).floor()),
                crate::language::text(crate::language::current(&ctx), name),
                wctl::TEXT,
                hbg,
                false,
            );
            if resp.clicked() {
                header_clicked = true;
            }
        }
    }
    if need_vsb {
        crate::win32m::scrollbar(
            ui.painter(),
            egui::Rect::from_min_max(
                egui::pos2(inner.max.x, full.min.y),
                egui::pos2(full.max.x, inner.max.y),
            ),
            false,
            sbw,
            snap.row_count as f32,
            per.max(1.0),
            vtop,
        );
    }
    if need_hsb {
        crate::win32m::scrollbar(
            ui.painter(),
            egui::Rect::from_min_max(
                egui::pos2(full.min.x, inner.max.y),
                egui::pos2(inner.max.x, full.max.y),
            ),
            true,
            sbw,
            total_w,
            view_w,
            hx,
        );
        if need_vsb {
            crate::win32m::fill(
                ui.painter(),
                egui::Rect::from_min_max(inner.max, full.max),
                crate::win32m::FACE,
            );
        }
    }
    let mut click: Option<i32> = None;
    let mut dbl = false;
    let mut toggled: Option<i32> = None;
    let mut rclick: Option<i32> = None;
    // Nothing is focused unless the dialog asked or the user clicked the
    // list. Unfocused, the selection is COLOR_BTNFACE with COLOR_BTNTEXT
    // under LVS_SHOWSELALWAYS, hidden otherwise.
    let lv_focused = d.take_init_focus(scope, c.id);
    let show_sel = lv_focused || c.st & style::LVS_SHOWSELALWAYS != 0;
    let (sel_bg, sel_fg) = if lv_focused {
        (theme::SEL_BG, theme::SEL_FG)
    } else {
        (egui::Color32::from_rgb(0xF0, 0xF0, 0xF0), wctl::TEXT)
    };
    {
        // Copy only the visible rows so drawing can update the dialog's
        // focus and drag state without borrowing the list.
        let row_y = |di| rows_top + (di as f32 - vtop) * row_h;
        let visible: Vec<_> = match d.ctl(scope, c.id).map(|s| &s.extra) {
            Some(Extra::Lv { rows, checks, .. }) => (vtop.ceil() as usize..snap.row_count)
                .take_while(|&di| row_y(di) < inner.max.y)
                .map(|di| {
                    let i = item_at(di);
                    (di, i, rows[i].clone(), checks.get(i).copied().unwrap_or(false))
                })
                .collect(),
            _ => Vec::new(),
        };
        for (di, i, row, checked) in visible {
            let rr = egui::Rect::from_min_size(
                egui::pos2(inner.min.x, row_y(di)),
                egui::vec2(inner.width(), row_h),
            );
            let item = d
                .draggable_rows
                .get(&(scope, c.id))
                .and_then(|rows| rows.ids.get(i))
                .copied();
            let resp = ui.interact(
                rr.intersect(inner),
                egui::Id::unique(("lvr", d.uid(), scope, c.id, i)),
                if item.is_some() {
                    egui::Sense::click_and_drag()
                } else {
                    egui::Sense::click()
                },
            );
            if let Some(item) = item.filter(|_| enabled && ui.is_enabled()) {
                resp.dnd_set_drag_payload(super::DragRow {
                    dialog: d.uid(),
                    item,
                });
                accept_row_drop(&resp, d, out, scope, c.id, item);
            }
            let selected = show_sel
                && match item {
                    Some(item) => d.draggable_rows[&(scope, c.id)].selected.contains(&item),
                    None => cur_sel == i as i32,
                };
            let row_bg = if selected {
                sel_bg
            } else {
                egui::Color32::WHITE
            };
            if selected {
                crate::win32m::fill(
                    &ui.painter_at(inner),
                    egui::Rect::from_min_max(
                        egui::pos2(xs[0] + check_w + margin - 2.0 - hx, rr.min.y),
                        rr.max,
                    ),
                    row_bg,
                );
            }
            if snap.checkboxes {
                let b = egui::Rect::from_min_size(
                    egui::pos2(
                        rr.min.x + (2.67 * s).round() - hx,
                        wctl::centered_line_y(rr, gsz),
                    ),
                    egui::vec2(gsz, gsz),
                );
                wctl::check_glyph(
                    &ui.painter_at(inner),
                    b,
                    checked,
                    true,
                    egui::Color32::WHITE,
                );
                let bresp = ui.interact(
                    b,
                    egui::Id::unique(("lvc", d.uid(), scope, c.id, i)),
                    egui::Sense::click(),
                );
                if bresp.clicked() {
                    toggled = Some(i as i32);
                }
            }
            for (ci, txt) in row.iter().enumerate() {
                if ci >= snap.cols.len() {
                    break;
                }
                let x0 = xs[ci] + if ci == 0 { check_w } else { 0.0 } - hx;
                let cr = egui::Rect::from_min_max(
                    egui::pos2(x0 + 1.0, rr.min.y),
                    egui::pos2(xs[ci + 1] - hx, rr.max.y),
                )
                .intersect(inner);
                let avail =
                    xs[ci + 1] - xs[ci] - if ci == 0 { check_w } else { 0.0 } - 2.0 * margin;
                let shown = wintext::ellipsize(&ctx, &lface, txt, avail.max(0.0));
                wctl::line(
                    &ui.painter_at(cr),
                    egui::pos2(x0 + margin, rr.min.y + ((row_h - ch) / 2.0).floor()),
                    &shown,
                    if selected { sel_fg } else { wctl::TEXT },
                    row_bg,
                    false,
                );
            }
            if resp.clicked() {
                click = Some(i as i32);
            }
            if resp.double_clicked() {
                dbl = true;
            }
            if resp.secondary_clicked() {
                rclick = Some(i as i32);
            }
        }
    }
    *d.scroll_mut(scope, c.id) = scr;
    if let Some(i) = toggled {
        let cur = d.lv_checked_at(scope, c.id, i);
        d.lv_check_at(scope, c.id, i, !cur);
        // checkbox toggles also fire LVN_ITEMCHANGED in Win32
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::LVN_ITEMCHANGED,
        });
    }
    if click.is_some() || toggled.is_some() {
        d.note_focus(scope, c.id);
    }
    if let Some(i) = click {
        d.select_lv_row(scope, c.id, i, ui.input(|input| input.modifiers));
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::LVN_ITEMCHANGED,
        });
    }
    if dbl {
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::NM_DBLCLK,
        });
    }
    if let Some(i) = rclick {
        // NM_RCLICK selects the row first, like the live list view.
        d.select_lv_row(scope, c.id, i, egui::Modifiers::NONE);
        d.note_popup_pos(ui.ctx().pointer_latest_pos());
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::NM_RCLICK,
        });
    }
    if header_clicked {
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::LVN_COLUMNCLICK,
        });
    }
}
fn render_tree(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    r: egui::Rect,
    enabled: bool,
    id: egui::Id,
    out: &mut RenderOut,
) {
    let (mut nodes, sel, images) = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::Tree { nodes, sel, images }) => (nodes.clone(), *sel, *images),
        _ => (vec![], 0, false),
    };
    // Scheduler's two synthetic rows are UI labels. Stored queue names are user data.
    if c.id == 1682 && d.scope_tpl(scope).is_some_and(|tpl| tpl.id == 308) {
        let language = crate::language::current(ui.ctx());
        for node in nodes.iter_mut().filter(|node| matches!(node.data, -1 | -2)) {
            node.text = crate::language::text(language, &node.text).to_owned();
        }
    }
    // SysTreeView32: WS_BORDER #646464 on white, item height = the 24px
    // image, image 4px into the client, label rect = text + 2px each side
    // starting 2px past the image, text cell 1px under the row top; an
    // unfocused selection is the label in COLOR_BTNFACE.
    let ctx = ui.ctx().clone();
    let s = theme::m(&ctx);
    let ch = wctl::cell(&ctx);
    let tface = wctl::face();
    crate::win32m::fill(ui.painter(), r, egui::Color32::WHITE);
    crate::win32m::ws_border(ui.painter(), r);
    let icon = (16.0 * s).round();
    // Item height: the text cell + 3, or the image when taller.
    let row_h = (ch + (2.0 * s).round()).max(if images { icon } else { 0.0 });
    let indent = (18.0 * s).round();
    // Depth-first visible rows: a node shows iff all ancestors expanded.
    let mut visible_rows: Vec<(usize, usize)> = vec![]; // (node idx, depth)
    let has_children =
        |nodes: &[super::TvNode], p: usize| nodes.iter().any(|n| n.parent == Some(p));
    fn walk(
        nodes: &[super::TvNode],
        parent: Option<usize>,
        depth: usize,
        out: &mut Vec<(usize, usize)>,
    ) {
        for (i, n) in nodes.iter().enumerate() {
            if n.parent == parent {
                out.push((i, depth));
                if n.expanded {
                    walk(nodes, Some(i), depth + 1, out);
                }
            }
        }
    }
    walk(&nodes, None, 0, &mut visible_rows);
    let full = r.shrink(1.0);
    // Label geometry: with an image list the image sits 4px in and the
    // label 2px past it; without one the label starts 3px in. Text 2px
    // into the label.
    let pad = (1.34 * s).round();
    let label_x = |depth: usize| -> (f32, f32) {
        let icon_x = full.min.x + (2.67 * s).round() + depth as f32 * indent;
        if images {
            (icon_x, icon_x + icon + pad)
        } else {
            (
                icon_x,
                full.min.x + (2.0 * s).round() + depth as f32 * indent,
            )
        }
    };
    // No TVS_NOHSCROLL: a label past the client edge brings up the
    // horizontal bar along the bottom.
    let sbw = crate::win32m::Sys::get(s).scroll;
    let content_w = visible_rows
        .iter()
        .map(|&(i, depth)| {
            // comctl32's scroll extent runs 4px past the widest label.
            label_x(depth).1 + wintext::width(&ctx, &tface, &nodes[i].text) + 2.0 * pad - full.min.x
                + (2.67 * s).round()
        })
        .fold(0.0f32, f32::max);
    // Win32 bar ordering: vertical when rows overflow; horizontal when the
    // widest label passes the (possibly narrowed) client; a horizontal bar
    // then re-checks the vertical one.
    let mut need_vsb = visible_rows.len() as f32 * row_h > full.height();
    let view_w = full.width() - if need_vsb { sbw } else { 0.0 };
    let need_hsb = content_w > view_w;
    if need_hsb && !need_vsb && visible_rows.len() as f32 * row_h > full.height() - sbw {
        need_vsb = true;
    }
    let inner = egui::Rect::from_min_max(
        full.min,
        egui::pos2(
            full.max.x - if need_vsb { sbw } else { 0.0 },
            full.max.y - if need_hsb { sbw } else { 0.0 },
        ),
    );
    let per = (inner.height() / row_h).floor().max(1.0);
    let per_page = per as usize;
    let max_top = visible_rows.len().saturating_sub(per_page) as f32;
    let max_x = if need_hsb {
        (content_w - inner.width()).max(0.0)
    } else {
        0.0
    };

    // Scroll state and input before painting.
    let mut scr = d.scroll_of(scope, c.id);
    scr.v = scr.v.clamp(0.0, max_top);
    scr.x = scr.x.clamp(0.0, max_x);
    // TreeViews ensure the selection is visible on ANY change, programmatic
    // included (unlike the listview). sel is a 1-based handle, 0 = none.
    if sel > 0 && Some(sel as i64) != scr.sel_seen {
        if let Some(vr) = visible_rows
            .iter()
            .position(|&(i, _)| i as isize == sel - 1)
        {
            ensure_visible(&mut scr.v, vr, per_page, max_top as usize);
        }
    }
    scr.sel_seen = Some(sel as i64);
    if enabled && ui.is_enabled() {
        let w = crate::scroll::wheel(&ctx, ui.layer_id(), r, row_h, per);
        apply_wheel(&mut scr, w, max_top, max_x);
        if need_vsb {
            let rct = egui::Rect::from_min_max(
                egui::pos2(inner.max.x, full.min.y),
                egui::pos2(full.max.x, inner.max.y),
            );
            if let Some(v) = crate::scroll::bar(
                ui,
                id.with("vsb"),
                rct,
                false,
                sbw,
                visible_rows.len() as f32,
                per,
                scr.v,
                1.0,
                true,
                false,
            ) {
                scr.v = v;
                scr.vrem = 0.0;
            }
        }
        if need_hsb {
            let rct = egui::Rect::from_min_max(
                egui::pos2(full.min.x, inner.max.y),
                egui::pos2(inner.max.x, full.max.y),
            );
            if let Some(x) = crate::scroll::bar(
                ui,
                id.with("hsb"),
                rct,
                true,
                sbw - 1.0,
                content_w,
                inner.width(),
                scr.x,
                row_h,
                false,
                false,
            ) {
                scr.x = x;
            }
        }
        // TVM-key semantics, generalized to depth: Left on a child selects
        // its parent, on an expanded parent collapses, on a collapsed root
        // does nothing; Right on a collapsed expandable parent expands, on
        // an expanded one enters the first child, on a child nothing.
        // Selection changes ensure visibility.
        if nav_active(ui, d, scope, c.id, enabled) && !visible_rows.is_empty() {
            let page_step = per_page.saturating_sub(1).max(1);
            let last = visible_rows.len() - 1;
            let mut sel_now = sel;
            for (k, m) in crate::scroll::pressed_keys(&ctx) {
                if m.ctrl || m.command {
                    continue;
                }
                let cur_vr = if sel_now > 0 {
                    visible_rows
                        .iter()
                        .position(|&(i, _)| i as isize == sel_now - 1)
                } else {
                    None
                };
                let mut moved: Option<usize> = None; // target visible row
                match k {
                    egui::Key::ArrowDown => {
                        moved = Some(match cur_vr {
                            None => 0,
                            Some(vr) => (vr + 1).min(last),
                        });
                    }
                    egui::Key::ArrowUp => {
                        moved = Some(match cur_vr {
                            None => last,
                            Some(vr) => vr.saturating_sub(1),
                        });
                    }
                    egui::Key::PageDown => {
                        moved = Some(match cur_vr {
                            None => 0,
                            Some(vr) => (vr + page_step).min(last),
                        });
                    }
                    egui::Key::PageUp => {
                        moved = Some(match cur_vr {
                            None => last,
                            Some(vr) => vr.saturating_sub(page_step),
                        });
                    }
                    egui::Key::Home => moved = Some(0),
                    egui::Key::End => moved = Some(last),
                    egui::Key::ArrowLeft => {
                        if let Some(vr) = cur_vr {
                            let (ni, _) = visible_rows[vr];
                            let n = &nodes[ni];
                            if has_children(&nodes, ni) && n.expanded {
                                if let Some(Extra::Tree { nodes, .. }) =
                                    d.ctl_mut(scope, c.id).map(|x| &mut x.extra)
                                {
                                    if let Some(nn) = nodes.get_mut(ni) {
                                        nn.expanded = false;
                                    }
                                }
                                ctx.request_repaint();
                            } else if let Some(pi) = n.parent {
                                if let Some(pvr) = visible_rows.iter().position(|&(i, _)| i == pi) {
                                    moved = Some(pvr);
                                }
                            }
                        }
                    }
                    egui::Key::ArrowRight => {
                        if let Some(vr) = cur_vr {
                            let (ni, _) = visible_rows[vr];
                            let n = &nodes[ni];
                            if has_children(&nodes, ni) {
                                if !n.expanded {
                                    if let Some(Extra::Tree { nodes, .. }) =
                                        d.ctl_mut(scope, c.id).map(|x| &mut x.extra)
                                    {
                                        if let Some(nn) = nodes.get_mut(ni) {
                                            nn.expanded = true;
                                        }
                                    }
                                    ctx.request_repaint();
                                } else {
                                    // enter the first child (it is the
                                    // next visible row by construction)
                                    if vr < last {
                                        let (ci, cdepth) = visible_rows[vr + 1];
                                        if nodes[ci].parent == Some(ni) && cdepth > 0 {
                                            moved = Some(vr + 1);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    _ => {}
                }
                if let Some(vr) = moved {
                    let h = visible_rows[vr].0 as isize + 1;
                    if h != sel_now {
                        sel_now = h;
                        d.tv_select_at(scope, c.id, TvItem(h));
                        scr.sel_seen = Some(h as i64);
                        out.events.push(DEvent::Notify {
                            scope,
                            id: c.id,
                            code: super::TVN_SELCHANGEDW,
                        });
                    }
                    ensure_visible(&mut scr.v, vr, per_page, max_top as usize);
                    ctx.request_repaint();
                }
            }
        }
    }
    scr.v = scr.v.clamp(0.0, max_top);
    scr.x = scr.x.clamp(0.0, max_x);
    let cur_sel = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::Tree { sel, .. }) => *sel,
        _ => sel,
    };
    let hx = scr.x;
    let vtop = scr.v;

    if need_vsb {
        crate::win32m::scrollbar(
            ui.painter(),
            egui::Rect::from_min_max(
                egui::pos2(inner.max.x, full.min.y),
                egui::pos2(full.max.x, inner.max.y),
            ),
            false,
            sbw,
            visible_rows.len() as f32,
            per,
            vtop,
        );
    }
    if need_hsb {
        crate::win32m::scrollbar(
            ui.painter(),
            egui::Rect::from_min_max(
                egui::pos2(full.min.x, inner.max.y),
                egui::pos2(inner.max.x, full.max.y),
            ),
            true,
            sbw - 1.0,
            content_w,
            inner.width(),
            hx,
        );
        if need_vsb {
            crate::win32m::fill(
                ui.painter(),
                egui::Rect::from_min_max(inner.max, full.max),
                crate::win32m::FACE,
            );
        }
    }
    let tv_focused = d.take_init_focus(scope, c.id);
    let mut click: Option<isize> = None;
    let mut toggle: Option<usize> = None;
    {
        // Rows paint item-granular from the scroll top; content shifts
        // horizontally by the px offset, clipped to the client.
        for (row, (i, depth)) in visible_rows.iter().enumerate() {
            if (row as f32) < vtop {
                continue;
            }
            let rr = egui::Rect::from_min_size(
                egui::pos2(inner.min.x, inner.min.y + (row as f32 - vtop) * row_h),
                egui::vec2(inner.width(), row_h),
            );
            if rr.min.y >= inner.max.y {
                break;
            }
            let resp = ui.interact(
                rr,
                egui::Id::unique(("tvr", d.uid(), scope, c.id, i)),
                egui::Sense::click(),
            );
            if let Some(target) = d
                .tree_drop_targets
                .get(&(scope, c.id))
                .and_then(|rows| rows.iter().find(|(h, _)| h.0 == *i as isize + 1))
                .map(|(_, id)| *id)
                .filter(|_| enabled && ui.is_enabled())
            {
                accept_row_drop(&resp, d, out, scope, c.id, target);
            }
            let selected = cur_sel == (*i as isize) + 1;
            let n = &nodes[*i];
            let gx = rr.min.x + (*depth) as f32 * indent + 6.0 - hx;
            if has_children(&nodes, *i) {
                let ar = egui::Rect::from_center_size(
                    egui::pos2(gx, rr.center().y),
                    egui::vec2(9.0, 9.0),
                );
                let aresp = ui.interact(
                    ar,
                    egui::Id::unique(("tvx", d.uid(), scope, c.id, i)),
                    egui::Sense::click(),
                );
                ui.painter_at(inner).rect_stroke(
                    ar,
                    0.0,
                    egui::Stroke::new(1.0, theme::EDGE_DARK),
                    egui::StrokeKind::Inside,
                );
                ui.painter_at(inner).text(
                    ar.center(),
                    egui::Align2::CENTER_CENTER,
                    if n.expanded { "−" } else { "+" },
                    egui::FontId::proportional(9.0),
                    theme::TEXT,
                );
                if aresp.clicked() {
                    toggle = Some(*i);
                }
            }
            // The 24px image list (the scheduler queue tree reuses
            // CAT_ICONS), blitted 1:1.
            let cp = ui.painter_at(inner);
            let (icon_x, lx) = label_x(*depth);
            let (icon_x, lx) = (icon_x - hx, lx - hx);
            if images && n.img >= 0 {
                if let Some(src) = crate::tree::CAT_ICONS
                    .get((n.img as usize).min(crate::tree::CAT_ICONS.len() - 1))
                {
                    crate::icons::paint(
                        &cp,
                        src,
                        egui::pos2(icon_x, rr.min.y + ((row_h - icon) / 2.0).floor()),
                        icon as u32,
                        false,
                    );
                }
            }
            let tw = wintext::width(&ctx, &tface, &n.text);
            let lr = egui::Rect::from_min_size(
                egui::pos2(lx, rr.min.y),
                egui::vec2(tw + 2.0 * pad, row_h),
            );
            let (lbg, lfg) = if selected && tv_focused {
                (theme::SEL_BG, theme::SEL_FG)
            } else if selected {
                (egui::Color32::from_rgb(0xF0, 0xF0, 0xF0), wctl::TEXT)
            } else {
                (egui::Color32::WHITE, wctl::TEXT)
            };
            if selected {
                crate::win32m::fill(&cp, lr, lbg);
            }
            wctl::line(
                &ui.painter_at(lr.intersect(inner)),
                egui::pos2(lr.min.x + pad, rr.min.y + ((row_h - ch) / 2.0).floor()),
                &n.text,
                lfg,
                lbg,
                false,
            );
            if resp.clicked() {
                click = Some(*i as isize + 1);
            }
        }
    }
    *d.scroll_mut(scope, c.id) = scr;
    if let Some(i) = toggle {
        if let Some(Extra::Tree { nodes, .. }) = d.ctl_mut(scope, c.id).map(|x| &mut x.extra) {
            if let Some(n) = nodes.get_mut(i) {
                n.expanded = !n.expanded;
            }
        }
    }
    if click.is_some() || toggle.is_some() {
        d.note_focus(scope, c.id);
    }
    if let Some(h) = click {
        d.tv_select_at(scope, c.id, TvItem(h));
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::TVN_SELCHANGEDW,
        });
    }
}
fn render_tabs(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    r: egui::Rect,
    enabled: bool,
    out: &mut RenderOut,
) {
    let (items, sel) = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::Tabs { items, sel, .. }) => {
            let lang = crate::language::current(ui.ctx());
            (
                items
                    .iter()
                    .map(|s| crate::language::text(lang, s).to_owned())
                    .collect(),
                *sel,
            )
        }
        _ => (vec![], -1),
    };
    if items.is_empty() {
        // Empty tab strip still owns the page frame.
        theme::page_frame(ui.painter(), r);
        return;
    }
    let th = super::tab_row_h() as f32;
    // TCS_MULTILINE, verified against a live SysTabControl32: natural width
    // = DrawText extent + 11px (144 dpi); rows counted by total/inner and
    // split by equal-width balancing; a lone row draws at natural widths,
    // multi-row strips justify each row with equal slack per item. The 2px
    // border each side and 2px top inset are comctl32's own margins.
    let ctx = ui.ctx().clone();
    let s = theme::m(&ctx);
    let tface = wctl::face();
    let mut nat_w: Vec<f32> = items
        .iter()
        .map(|t| wintext::width(&ctx, &tface, &t.replace('&', "")) + (7.34 * s).round())
        .collect();
    let inner_x = r.min.x + 2.0;
    // Justified rows end 5px in from the right edge (the page frame sits
    // 3px in; the selected tab's 2px inflation reaches it).
    let inner_w = (r.width() - 7.0).max(1.0);
    let justify = c.st & style::TCS_MULTILINE != 0;
    let rows: Vec<Vec<usize>> = if justify {
        super::tab_rows_w(&nat_w, inner_w)
    } else {
        vec![(0..items.len()).collect()]
    };
    if justify && rows.len() > 1 {
        // Measured on the live 8-tab Options strip: comctl32 sizes item 0
        // 1px narrower than its GDI extent + padding (the Scheduler strip
        // shows the same); justified edges only line up with this applied.
        // Cause not identified: glyph metrics, ABC widths and theme text
        // extents all give the GDI value.
        nat_w[0] -= 1.0;
    }
    // Feed the measured row count back so tab_display_rect reserves the
    // real strip height (this frame for later scopes, next frame otherwise).
    if let Some(Extra::Tabs { rows: rc, .. }) = d.ctl_mut(scope, c.id).map(|x| &mut x.extra) {
        *rc = rows.len() as i32;
    }
    let sel_row = rows
        .iter()
        .position(|row| row.contains(&(sel as usize)))
        .unwrap_or(0);
    let mut order: Vec<usize> = (0..rows.len()).collect();
    order.remove(sel_row);
    order.push(sel_row);
    let mut click: Option<i32> = None;
    // Win11 classic tab look: #F0F0F0 strip, unselected tabs #F3F3F3 with
    // #E5E5E5 edges, the selected tab inflated 2px (sides and top) in the
    // page colour and open into the page; text cell 3px under the tab top.
    const STRIP: egui::Color32 = egui::Color32::from_rgb(0xF0, 0xF0, 0xF0);
    const TAB_FILL: egui::Color32 = egui::Color32::from_rgb(0xF3, 0xF3, 0xF3);
    const EDGE: egui::Color32 = egui::Color32::from_rgb(0xE5, 0xE5, 0xE5);
    let page_top = r.min.y + 2.0 + rows.len() as f32 * th;
    {
        let p = ui.painter();
        crate::win32m::fill(
            p,
            egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, page_top)),
            STRIP,
        );
        // Page frame: right edge 3px and bottom 2px in from the control's,
        // the strip colour in the margin past them.
        crate::win32m::fill(
            p,
            egui::Rect::from_min_max(egui::pos2(r.min.x, page_top), r.max),
            TAB_FILL,
        );
        let pr = egui::Rect::from_min_max(
            egui::pos2(r.min.x, page_top),
            egui::pos2(r.max.x - 2.0, r.max.y - 1.0),
        );
        crate::win32m::fill(p, pr, wctl::FACE_BG);
        crate::win32m::hline(p, pr.min.x, pr.max.x, page_top, EDGE);
        crate::win32m::hline(p, pr.min.x, pr.max.x, pr.max.y - 1.0, EDGE);
        crate::win32m::vline(p, pr.min.x, page_top, pr.max.y, EDGE);
        crate::win32m::vline(p, pr.max.x - 1.0, page_top, pr.max.y, EDGE);
    }
    let ch = wctl::cell(&ctx);
    let mut sel_rect: Option<(egui::Rect, usize)> = None;
    for (ri, &ridx) in order.iter().enumerate() {
        let row = &rows[ridx];
        let y = r.min.y + 2.0 + ri as f32 * th;
        // comctl32 justifies only when the strip wrapped: each tab gains
        // ceil(extra / n), the last takes the rest so the row ends at the
        // inner edge.
        let (slack, last_slack) = if justify && rows.len() > 1 {
            let nat_sum: f32 = row.iter().map(|&i| nat_w[i]).sum();
            let extra = (inner_w - nat_sum).max(0.0);
            let n = row.len().max(1) as f32;
            let each = (extra / n).ceil();
            (each, (extra - each * (n - 1.0)).max(0.0))
        } else {
            (0.0, 0.0)
        };
        let mut x = inner_x;
        // Label x, fitted on live strips: centred with floor in the selected
        // row; each tab of a back row sits one more px right than the one
        // before it.
        let back_shift = |k: usize| if ridx == sel_row { 0.0 } else { k as f32 };
        for (k, &i) in row.iter().enumerate() {
            let tw = nat_w[i]
                + if k + 1 == row.len() {
                    last_slack
                } else {
                    slack
                };
            let hr = egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(tw, th));
            let resp = ui.interact(
                hr,
                egui::Id::unique(("tab", d.uid(), scope, c.id, i)),
                egui::Sense::click(),
            );
            if sel == i as i32 {
                sel_rect = Some((hr, i));
            } else {
                let p = ui.painter();
                let tr = egui::Rect::from_min_max(
                    egui::pos2(hr.min.x.round(), hr.min.y.round()),
                    egui::pos2(hr.max.x.round() + 1.0, hr.max.y.round() + 1.0),
                );
                crate::win32m::fill(p, tr.shrink(1.0), TAB_FILL);
                crate::win32m::hline(p, tr.min.x, tr.max.x, tr.min.y, EDGE);
                crate::win32m::hline(p, tr.min.x, tr.max.x, tr.max.y - 1.0, EDGE);
                crate::win32m::vline(p, tr.min.x, tr.min.y, tr.max.y, EDGE);
                crate::win32m::vline(p, tr.max.x - 1.0, tr.min.y, tr.max.y, EDGE);
                let t = items[i].replace('&', "");
                let txw = wintext::width(&ctx, &tface, &t);
                let tx = (hr.min.x + (hr.width() - txw) / 2.0).floor() + back_shift(k);
                wctl::line(
                    &ui.painter_at(tr.shrink(1.0)),
                    egui::pos2(tx, wctl::centered_line_y(tr, ch)),
                    &items[i],
                    wctl::TEXT,
                    TAB_FILL,
                    true,
                );
            }
            if resp.clicked() {
                click = Some(i as i32);
            }
            x += tw;
        }
    }
    // The selected tab last: inflated 2px left/right/up, page-coloured,
    // open at the bottom, rounded top corners.
    let phase = d.ctl_mut(scope, c.id).map_or(1.0, |ctl| {
        ctl.cue.paint_phase(
            &ctx,
            sel,
            enabled && ui.is_enabled() && sel_rect.is_some(),
            crate::motion::TAB,
        )
    });
    if let Some((hr, i)) = sel_rect {
        let p = ui.painter();
        let tr = egui::Rect::from_min_max(
            egui::pos2(hr.min.x.round() - 2.0, hr.min.y.round() - 2.0),
            egui::pos2(hr.max.x.round() + 3.0, hr.max.y.round() + 1.0),
        );
        let edge = EDGE.lerp_to_gamma(egui::Color32::from_rgb(0x00, 0x78, 0xD4), (1.0 - phase) * 0.45);
        wctl::rounded(p, tr, 1.5, STRIP, edge, EDGE, wctl::FACE_BG, wctl::FACE_BG);
        // Open bottom: page colour over the frame line under it.
        crate::win32m::fill(
            p,
            egui::Rect::from_min_max(
                egui::pos2(tr.min.x + 1.0, tr.max.y - 2.0),
                egui::pos2(tr.max.x - 1.0, tr.max.y),
            ),
            wctl::FACE_BG,
        );
        crate::win32m::vline(p, tr.min.x, tr.max.y - 2.0, tr.max.y, EDGE);
        crate::win32m::vline(p, tr.max.x - 1.0, tr.max.y - 2.0, tr.max.y, EDGE);
        let t = items[i].replace('&', "");
        let txw = wintext::width(&ctx, &tface, &t);
        let tx = (hr.min.x + (hr.width() - txw) / 2.0).floor() + 1.0;
        wctl::line(
            &ui.painter_at(tr.shrink(1.0)),
            egui::pos2(tx, wctl::centered_line_y(tr, ch)),
            &items[i],
            wctl::TEXT,
            wctl::FACE_BG,
            true,
        );
    }
    if let Some(i) = click {
        if i != sel {
            if let Some(Extra::Tabs { sel: s, .. }) = d.ctl_mut(scope, c.id).map(|x| &mut x.extra) {
                *s = i;
            }
            out.events.push(DEvent::Notify {
                scope,
                id: c.id,
                code: super::TCN_SELCHANGE,
            });
        }
    }
}

/// The themed up-down face. `mid` splits the two buttons; a pressed one
/// darkens its face.
fn paint_updown(
    p: &egui::Painter,
    r: egui::Rect,
    mid: f32,
    enabled: bool,
    up_down: bool,
    dn_down: bool,
) {
    use crate::win32m::{dot, fill, hline, vline};
    let c = |v: u8| egui::Color32::from_gray(v);
    let (x0, y0, x1, y1) = (r.min.x, r.min.y, r.max.x, r.max.y);
    fill(p, r, c(0xF0));
    hline(p, x0, x1, y0, c(0xAB));
    hline(p, x0, x1, y1 - 1.0, c(0xAB));
    vline(p, x1 - 1.0, y0, y1, c(0xAB));
    let (bx0, bx1) = (x0 + 1.0, x1 - 2.0);
    if bx1 - bx0 < 6.0 || y1 - y0 < 10.0 {
        return;
    }
    let face = |down: bool| if down { c(0xE0) } else { c(0xFA) };
    // Up button [y0+2, mid).
    let (uy0, uy1) = (y0 + 2.0, mid);
    fill(
        p,
        egui::Rect::from_min_max(egui::pos2(bx0, uy0), egui::pos2(bx1, uy1)),
        face(up_down),
    );
    vline(p, bx0, uy0, uy1, c(0xD2));
    vline(p, bx1 - 1.0, uy0, uy1, c(0xD2));
    hline(p, bx0, bx1, uy0, c(0xD2));
    hline(p, bx0, bx1, uy1 - 1.0, c(0xBC));
    dot(p, bx0, uy0, c(0xE4));
    dot(p, bx1 - 1.0, uy0, c(0xE4));
    dot(p, bx0 + 1.0, uy0, c(0xD3));
    dot(p, bx1 - 2.0, uy0, c(0xD5));
    dot(p, bx0, uy0 + 1.0, c(0xD5));
    dot(p, bx1 - 1.0, uy0 + 1.0, c(0xD4));
    dot(p, bx0 + 1.0, uy0 + 1.0, c(0xF5));
    dot(p, bx1 - 2.0, uy0 + 1.0, c(0xF5));
    // Down button [mid, y1-2).
    let (dy0, dy1) = (mid, y1 - 2.0);
    fill(
        p,
        egui::Rect::from_min_max(egui::pos2(bx0, dy0), egui::pos2(bx1, dy1)),
        face(dn_down),
    );
    vline(p, bx0, dy0, dy1, c(0xD2));
    vline(p, bx1 - 1.0, dy0, dy1, c(0xD2));
    hline(p, bx0, bx1, dy0, c(0xD2));
    hline(p, bx0, bx1, dy1 - 1.0, c(0xBC));
    dot(p, bx0, dy1 - 1.0, c(0xDC));
    dot(p, bx1 - 1.0, dy1 - 1.0, c(0xDC));
    dot(p, bx0 + 1.0, dy1 - 1.0, c(0xC3));
    dot(p, bx1 - 2.0, dy1 - 1.0, c(0xC0));
    dot(p, bx0, dy1 - 2.0, c(0xD3));
    dot(p, bx1 - 1.0, dy1 - 2.0, c(0xD6));
    dot(p, bx0 + 1.0, dy1 - 2.0, c(0xF5));
    dot(p, bx1 - 2.0, dy1 - 2.0, c(0xF5));
    // Center each arrow within its own button face.
    const UP: [&[(u8, u8)]; 6] = [
        &[(3, 32), (4, 158), (5, 31)],
        &[(2, 32), (3, 223), (4, 255), (5, 222), (6, 31)],
        &[(2, 206), (3, 255), (4, 255), (5, 255), (6, 206), (7, 16)],
        &[
            (1, 142),
            (2, 255),
            (3, 255),
            (4, 255),
            (5, 255),
            (6, 255),
            (7, 158),
        ],
        &[
            (0, 128),
            (1, 255),
            (2, 255),
            (3, 255),
            (4, 255),
            (5, 255),
            (6, 255),
            (7, 255),
            (8, 128),
        ],
        &[
            (0, 191),
            (1, 255),
            (2, 255),
            (3, 255),
            (4, 255),
            (5, 255),
            (6, 255),
            (7, 255),
            (8, 206),
        ],
    ];
    let ax = bx0 + ((bx1 - bx0 - 9.0) / 2.0).floor();
    let ink = if enabled { c(0x1A) } else { wctl::TEXT_DIS };
    let up_y = ((uy0 + uy1 - UP.len() as f32) / 2.0).floor();
    let down_y = ((dy0 + dy1 - UP.len() as f32) / 2.0).floor();
    let blend = |bg: egui::Color32, a: u8| {
        let t = a as f32 / 255.0;
        let m = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
        egui::Color32::from_rgb(m(bg.r(), ink.r()), m(bg.g(), ink.g()), m(bg.b(), ink.b()))
    };
    for (j, row) in UP.iter().enumerate() {
        for &(i, a) in row.iter() {
            dot(p, ax + i as f32, up_y + j as f32, blend(face(up_down), a));
            // The down arrow is the up one turned 180 degrees.
            dot(
                p,
                ax + (8 - i) as f32,
                down_y + (UP.len() - 1 - j) as f32,
                blend(face(dn_down), a),
            );
        }
    }
}

fn spin_buttons(ui: &mut egui::Ui, id: egui::Id, r: egui::Rect, enabled: bool) -> i32 {
    // msctls_updown32: #ABABAB frame on top/right/bottom over #F0F0F0, two
    // #FAFAFA buttons 1px inside with #D2D2D2 sides, #BCBCBC feet, softened
    // outer corners, a 9x6 #1A1A1A arrow per button.
    let r = egui::Rect::from_min_max(r.min.round(), r.max.round());
    let mid = r.min.y + 2.0 + ((r.height() - 4.0) / 2.0).floor();
    let up = egui::Rect::from_min_max(r.min, egui::pos2(r.max.x, mid));
    let dn = egui::Rect::from_min_max(egui::pos2(r.min.x, mid), r.max);
    let sense = if enabled {
        egui::Sense::click()
    } else {
        egui::Sense::hover()
    };
    let uresp = ui.interact(up, id.with("up"), sense);
    let dresp = ui.interact(dn, id.with("down"), sense);
    paint_updown(
        ui.painter(),
        r,
        mid,
        enabled,
        uresp.is_pointer_button_down_on(),
        dresp.is_pointer_button_down_on(),
    );
    if uresp.clicked() {
        1
    } else if dresp.clicked() {
        -1
    } else {
        0
    }
}

fn render_spin(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    r: egui::Rect,
    enabled: bool,
    id: egui::Id,
    out: &mut RenderOut,
) {
    // UpDown buddy arrows: up increments, down decrements, clamped; each
    // click reports UDN_DELTAPOS like comctl32.
    let (lo, hi, pos) = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::Spin { lo, hi, pos }) => (*lo, *hi, *pos),
        _ => (0, 100, 0),
    };
    let delta = spin_buttons(ui, id, r, enabled);
    if delta != 0 {
        let nv = (pos + delta).clamp(lo, hi);
        if let Some(Extra::Spin { pos: p, .. }) = d.ctl_mut(scope, c.id).map(|x| &mut x.extra) {
            *p = nv;
        }
        // UDS_AUTOBUDDY|UDS_SETBUDDYINT: the click writes the buddy's text
        // (SetWindowText -> EN_CHANGE), then UDN_DELTAPOS reports.
        let buddy = d.spin_sync_buddy(scope, c.id);
        if let Some(b) = buddy {
            out.events.push(DEvent::Notify {
                scope,
                id: b,
                code: super::EN_CHANGE,
            });
        }
        out.events.push(DEvent::Notify {
            scope,
            id: c.id,
            code: super::UDN_DELTAPOS,
        });
    }
}

fn render_dtp(
    ui: &mut egui::Ui,
    d: &mut DlgCtx,
    scope: usize,
    c: &Ctl,
    r: egui::Rect,
    enabled: bool,
    id: egui::Id,
    out: &mut RenderOut,
) {
    // DTS_TIMEFORMAT (0x9) carries the UPDOWN bit; a time picker shows
    // "h:mm:ss tt" plus an up-down, a date picker the ISO-style text.
    let is_time = c.st & 0x8 != 0;
    let has_ud = c.st & 0x1 != 0;
    let mut cur = match d.ctl(scope, c.id).map(|s| &s.extra) {
        Some(Extra::DateTime(v)) => *v,
        _ => LocalDateTime::default(),
    };
    let mut text = d
        .ctl(scope, c.id)
        .map(|s| s.text.clone())
        .unwrap_or_default();
    let edit_id = id.with("edit");
    if text == c.t || (text.is_empty() && !ui.ctx().memory(|m| m.has_focus(edit_id))) {
        // Never edited, still the RC placeholder: show the value.
        text = if c.id == 1220 {
            format!("{:04}-{:02}-{:02}", cur.y, cur.mo, cur.d)
        } else {
            fmt_dtp_text(&cur, is_time)
        };
        if let Some(state) = d.ctl_mut(scope, c.id) {
            state.text.clone_from(&text);
        }
    }
    let ud_w = if has_ud {
        wctl::combo_arrow_width(ui.ctx()).min(r.width())
    } else {
        0.0
    };
    let edit_r = egui::Rect::from_min_max(r.min, egui::pos2(r.max.x - ud_w, r.max.y));
    let (changed, _) = wctl::gdi_edit_at(
        ui,
        edit_id,
        edit_r,
        &mut text,
        enabled,
        false,
        false,
        wctl::FACE_BG,
        1,
    );
    // DTS_UPDOWN buddy arrows: up/down bump the hour like comctl32 with the
    // whole picker focused.
    if has_ud {
        let ud = egui::Rect::from_min_max(egui::pos2(r.max.x - ud_w, r.min.y), r.max);
        let delta = spin_buttons(ui, id, ud, enabled);
        if delta != 0 {
            cur.h = ((cur.h as i32 + delta).rem_euclid(24)) as u32;
            text = fmt_dtp_text(&cur, is_time);
            if let Some(x) = d.ctl_mut(scope, c.id) {
                x.text = text.clone();
                if let Extra::DateTime(dst) = &mut x.extra {
                    *dst = cur;
                }
            }
            out.events.push(DEvent::Notify {
                scope,
                id: c.id,
                code: super::EN_CHANGE,
            });
            return;
        }
    }
    if changed {
        if let Some(x) = d.ctl_mut(scope, c.id) {
            x.text = text.clone();
        }
        let parsed = if is_time {
            parse_dtp_time(&text).map(|(h, mi, s)| LocalDateTime { h, mi, s, ..cur })
        } else {
            parse_dtp(&text)
        };
        if let Some(v) = parsed {
            if let Some(Extra::DateTime(dst)) = d.ctl_mut(scope, c.id).map(|x| &mut x.extra) {
                *dst = v;
            }
            out.events.push(DEvent::Notify {
                scope,
                id: c.id,
                code: super::EN_CHANGE,
            });
        }
    }
}

/// "5:52:13 AM"-style time pickers vs the ISO fallback of date pickers.
fn fmt_dtp_text(v: &LocalDateTime, is_time: bool) -> String {
    if is_time {
        let (h12, ap) = match v.h {
            0 => (12, "AM"),
            12 => (12, "PM"),
            h if h < 12 => (h, "AM"),
            h => (h - 12, "PM"),
        };
        format!("{}:{:02}:{:02} {}", h12, v.mi, v.s, ap)
    } else {
        format!(
            "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
            v.y, v.mo, v.d, v.h, v.mi, v.s
        )
    }
}

/// "h:mm:ss tt" → (h24, m, s); the AM/PM suffix is optional.
fn parse_dtp_time(s: &str) -> Option<(u32, u32, u32)> {
    let s = s.trim();
    let (body, pm) = match s.rsplit_once(' ') {
        Some((b, ap)) if ap.eq_ignore_ascii_case("am") => (b, false),
        Some((b, ap)) if ap.eq_ignore_ascii_case("pm") => (b, true),
        _ => (s, false),
    };
    let t: Vec<u32> = body
        .split(':')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    if t.len() < 2 || t[0] > 12 || t[1] > 59 || t.get(2).is_some_and(|s| *s > 59) {
        return None;
    }
    let h = (t[0] % 12) + if pm { 12 } else { 0 };
    Some((h, t[1], *t.get(2).unwrap_or(&0)))
}

/// "yyyy-mm-dd hh:mm:ss" or "yyyy-mm-dd" → LocalDateTime; None invalid.
fn parse_dtp(s: &str) -> Option<LocalDateTime> {
    let s = s.trim();
    let (date, time) = match s.split_once(' ') {
        Some((a, b)) => (a, b),
        None => (s, "00:00:00"),
    };
    let d: Vec<u32> = date
        .split('-')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    let t: Vec<u32> = time
        .split(':')
        .map(|x| x.parse().ok())
        .collect::<Option<_>>()?;
    if d.len() != 3 || t.len() != 3 {
        return None;
    }
    let last = match d[1] {
        2 if d[0].is_multiple_of(4) && (!d[0].is_multiple_of(100) || d[0].is_multiple_of(400)) => {
            29
        }
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        _ => 0,
    };
    if !(1..=9999).contains(&d[0])
        || !(1..=last).contains(&d[2])
        || t[0] > 23
        || t[1] > 59
        || t[2] > 59
    {
        return None;
    }
    Some(LocalDateTime {
        y: d[0] as i32,
        mo: d[1],
        d: d[2],
        h: t[0],
        mi: t[1],
        s: t[2],
    })
}
