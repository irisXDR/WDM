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

//! Windows-11 flat dialog look, measured pixel-for-pixel off the real
//! Win32 shell: #F9F9F9 client background, #F3F3F3 caption/tab strip, flat
//! #FBFBFB buttons with thin #C0C0C0 borders, #0078D4 default ring, thin
//! field borders, no bevels, no shadow. `WDM_THEME=modern` keeps egui's
//! defaults untouched.

use eframe::egui::{self, Color32, FontId, Pos2, Rect, Stroke, Vec2};
use std::cell::Cell;
use std::sync::atomic::Ordering;
use wdm::model::DesktopTheme;

pub const DLG_BG: Color32 = Color32::WHITE;
pub const CAPTION_BG: Color32 = Color32::WHITE;
pub const FRAME: Color32 = Color32::from_rgb(0x70, 0x70, 0x70);
pub const INPUT_BG: Color32 = Color32::WHITE;
/// Classic field border, uniform #7A7A7A (focused edits take the #0078D7
/// accent instead).
pub const FIELD_BORDER: Color32 = Color32::from_rgb(0x7A, 0x7A, 0x7A);
pub const SEL_BG: Color32 = Color32::from_rgb(0x00, 0x78, 0xD7);
pub const SEL_FG: Color32 = Color32::WHITE;
pub const TEXT: Color32 = Color32::from_rgb(0x1B, 0x1B, 0x1B);
pub const TEXT_DISABLED: Color32 = Color32::from_rgb(0x6D, 0x6D, 0x6D);
/// dlgb.rs:1620's segment blue — 0x00C65E00 BGR.
pub const PROGRESS: Color32 = Color32::from_rgb(0x00, 0x5E, 0xC6);
pub const CLOSE_HOVER: Color32 = Color32::from_rgb(0xE8, 0x11, 0x23);
pub const CHROME_BG: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0);
/// Tab-strip separators — #D9D9D9 on the #F0F0F0 strip.
pub const TAB_LINE: Color32 = Color32::from_rgb(0xD9, 0xD9, 0xD9);
pub const EDGE_SHADOW: Color32 = FIELD_BORDER;
pub const EDGE_DARK: Color32 = FRAME;

/// WDM_THEME=modern: egui's stock look, no classic visuals and no OS font
/// injection into the proportional stack.
fn modern_theme() -> bool {
    std::env::var("WDM_THEME").map(|v| v == "modern") == Ok(true)
}

const THEME_PREFERENCE: &str = "wdm_desktop_theme";
#[cfg(all(unix, not(target_os = "macos")))]
const PORTAL_SYSTEM_THEME: &str = "wdm_portal_system_theme";

/// Linux portal support lives outside winit; the app records its latest
/// value here so both the repaint decision and the color transform use the
/// same source. `None` means the portal reported no preference.
#[cfg(all(unix, not(target_os = "macos")))]
pub(crate) fn set_portal_system_theme(ctx: &egui::Context, theme: Option<egui::Theme>) {
    ctx.data_mut(|data| {
        data.insert_temp(egui::Id::unique(PORTAL_SYSTEM_THEME), theme);
    });
}

fn effective_system_theme(ctx: &egui::Context) -> Option<egui::Theme> {
    #[cfg(all(unix, not(target_os = "macos")))]
    if ctx.system_theme().is_none() {
        return ctx
            .data(|data| {
                data.get_temp::<Option<egui::Theme>>(egui::Id::unique(PORTAL_SYSTEM_THEME))
            })
            .flatten();
    }
    ctx.system_theme()
}

pub(crate) fn sync_theme(ctx: &egui::Context, preference: DesktopTheme) {
    let dark = match preference {
        DesktopTheme::Light => false,
        DesktopTheme::Dark => true,
        DesktopTheme::System => effective_system_theme(ctx) == Some(egui::Theme::Dark),
    };
    let changed = ctx.data_mut(|data| {
        let id = egui::Id::unique(THEME_PREFERENCE);
        let cur = (preference, dark);
        if data.get_temp::<(DesktopTheme, bool)>(id) == Some(cur) {
            return false;
        }
        data.insert_temp(id, cur);
        true
    });
    if changed {
        let resolved = if dark { egui::Theme::Dark } else { egui::Theme::Light };
        ctx.set_theme(resolved);
        let native = match resolved {
            egui::Theme::Dark => egui::SystemTheme::Dark,
            egui::Theme::Light => egui::SystemTheme::Light,
        };
        // In System mode leave macOS appearance inheritance live for OS changes.
        #[cfg(target_os = "macos")]
        let native = if preference == DesktopTheme::System { egui::SystemTheme::SystemDefault } else { native };
        ctx.send_viewport_cmd(egui::ViewportCommand::SetTheme(native));
        ctx.request_repaint();
    }
}

pub(crate) fn uses_dark(ctx: &egui::Context) -> bool {
    ctx.data(|data| data.get_temp::<(DesktopTheme, bool)>(egui::Id::unique(THEME_PREFERENCE)))
        .is_some_and(|(_, dark)| dark)
}

fn dark_color(color: Color32) -> Color32 {
    if color == Color32::PLACEHOLDER || color.a() == 0 {
        return color;
    }
    let [r, g, b, a] = color.to_srgba_unmultiplied();
    // Reverse surface and ink luminance, retaining the hue of control accents.
    let l = (54 * i32::from(r) + 183 * i32::from(g) + 19 * i32::from(b)) / 256;
    let offset = 232 - l * 201 / 255 - l;
    let channel = |v| (i32::from(v) + offset).clamp(0, 255) as u8;
    Color32::from_rgba_unmultiplied(channel(r), channel(g), channel(b), a)
}

#[cfg(windows)]
pub(crate) fn text_color(ctx: &egui::Context, c: Color32) -> Color32 {
    if uses_dark(ctx) {
        dark_color(c)
    } else {
        c
    }
}

struct ClassicPalette;

pub(crate) fn has_classic_palette(ctx: &egui::Context) -> bool {
    ctx.plugin_opt::<ClassicPalette>().is_some()
}
impl egui::Plugin for ClassicPalette {
    fn debug_name(&self) -> &'static str {
        "WDM dialog palette"
    }
    fn output_hook(&mut self, ctx: &egui::Context, out: &mut egui::FullOutput) {
        if uses_dark(ctx) {
            for clipped in &mut out.shapes {
                dark_shape(&mut clipped.shape);
            }
        }
    }
}

fn dark_shape(shape: &mut egui::Shape) {
    match shape {
        egui::Shape::Vec(children) => children.iter_mut().for_each(dark_shape),
        // Artwork and native glyph bitmaps already carry their own colors.
        egui::Shape::Mesh(m) if m.texture_id != egui::TextureId::default() => {}
        egui::Shape::Rect(r) if r.brush.is_some() => {}
        _ => egui::epaint::shape_transform::adjust_colors(shape, |c| *c = dark_color(*c)),
    }
}

/// Apply the flat theme unless WDM_THEME asks for egui's defaults.
pub fn apply(ctx: &egui::Context) {
    let modern = modern_theme();
    // ui_font()/font() name the wdm-segoe family regardless of theme, so it
    // must exist under modern too or the first paint panics. Modern keeps
    // egui's stock proportional stack, so OS fonts load only for classic.
    install_fonts(ctx, None, !modern);
    if modern {
        return;
    }
    ctx.add_plugin(ClassicPalette);
    let dlg_pt = dlg_font_pt(m(ctx));
    ctx.all_styles_mut(|st| {
        st.visuals.window_fill = DLG_BG;
        st.visuals.panel_fill = DLG_BG;
        st.visuals.extreme_bg_color = INPUT_BG;
        st.visuals.faint_bg_color = DLG_BG;
        st.visuals.widgets.noninteractive.bg_fill = DLG_BG;
        st.visuals.widgets.noninteractive.fg_stroke.color = TEXT;
        st.visuals.widgets.inactive.bg_fill = DLG_BG;
        st.visuals.widgets.inactive.fg_stroke.color = TEXT;
        st.visuals.widgets.hovered.fg_stroke.color = TEXT;
        st.visuals.widgets.active.fg_stroke.color = TEXT;
        st.visuals.widgets.open.weak_bg_fill = DLG_BG;
        st.visuals.widgets.open.fg_stroke.color = TEXT;
        st.visuals.widgets.noninteractive.weak_bg_fill = DLG_BG;
        st.visuals.widgets.inactive.weak_bg_fill = DLG_BG;
        st.visuals.widgets.hovered.weak_bg_fill = DLG_BG;
        st.visuals.widgets.active.weak_bg_fill = DLG_BG;
        st.visuals.selection.bg_fill = SEL_BG;
        st.visuals.selection.stroke.color = SEL_FG;
        st.visuals.window_corner_radius = egui::CornerRadius::ZERO;
        st.visuals.menu_corner_radius = egui::CornerRadius::ZERO;
        st.visuals.widgets.noninteractive.corner_radius = egui::CornerRadius::ZERO;
        st.visuals.widgets.inactive.corner_radius = egui::CornerRadius::ZERO;
        st.visuals.widgets.hovered.corner_radius = egui::CornerRadius::ZERO;
        st.visuals.widgets.active.corner_radius = egui::CornerRadius::ZERO;
        st.visuals.widgets.open.corner_radius = egui::CornerRadius::ZERO;
        st.visuals.window_stroke = egui::Stroke::new(1.0, FRAME);
        st.visuals.window_shadow = egui::epaint::Shadow::NONE;
        st.visuals.popup_shadow = egui::epaint::Shadow::NONE;
        st.spacing.window_margin = egui::Margin::ZERO;
        st.text_styles
            .insert(egui::TextStyle::Body, FontId::proportional(dlg_pt));
        st.text_styles
            .insert(egui::TextStyle::Button, FontId::proportional(dlg_pt));
        st.spacing.item_spacing = Vec2::new(4.0, 4.0);
        st.spacing.button_padding = Vec2::new(6.0, 1.0);
        st.visuals.button_frame = false;
    });
    apply_icon(ctx);
}

/// Windows' MapDialogRect base units for the `px` Tahoma dialog font:
/// cxChar = GDI's average width of "A-Z a-z" (`(cx/26+1)/2`),
/// cyChar = tmHeight. Measured through
/// GDI for px 8..=48 (96 dpi -> 11 px, 144 dpi -> 16 px); hinting makes the
/// steps irregular, hence a table rather than a ratio. tmAveCharWidth,
/// used before, is ~22% narrower (1.75 vs 2.25 px/du at 144 dpi).
const TAHOMA_BASE: [(u8, u8); 41] = [
    (4, 10),
    (5, 11),
    (6, 12),
    (6, 13),
    (7, 14),
    (7, 16),
    (8, 17),
    (8, 18),
    (9, 19),
    (9, 21),
    (10, 22),
    (10, 23),
    (11, 24),
    (12, 25),
    (12, 27),
    (13, 28),
    (13, 29),
    (14, 30),
    (14, 31),
    (15, 33),
    (15, 34),
    (16, 35),
    (17, 36),
    (17, 37),
    (18, 39),
    (18, 40),
    (19, 41),
    (19, 42),
    (20, 43),
    (20, 45),
    (21, 46),
    (21, 47),
    (22, 48),
    (22, 49),
    (23, 51),
    (24, 52),
    (24, 53),
    (25, 54),
    (25, 56),
    (26, 57),
    (26, 58),
];

/// The same GDI measurement for "MS Shell Dlg" (Microsoft Sans Serif),
/// px 8..=48. comctl32 lays property-sheet pages out in the sheet's font
/// units (9x20 base units at 144 dpi) even though Options draws its text
/// in Tahoma.
const SHELL_BASE: [(u8, u8); 41] = [
    (5, 9),
    (6, 13),
    (6, 13),
    (6, 13),
    (6, 13),
    (8, 16),
    (8, 16),
    (8, 16),
    (9, 20),
    (10, 20),
    (10, 22),
    (11, 24),
    (12, 25),
    (12, 25),
    (13, 26),
    (14, 29),
    (14, 29),
    (15, 29),
    (15, 30),
    (16, 31),
    (16, 32),
    (17, 33),
    (17, 36),
    (18, 35),
    (19, 37),
    (19, 38),
    (20, 39),
    (20, 39),
    (21, 40),
    (22, 42),
    (22, 44),
    (23, 44),
    (23, 46),
    (24, 47),
    (24, 48),
    (25, 51),
    (26, 52),
    (26, 52),
    (27, 53),
    (27, 54),
    (28, 55),
];

/// (cxChar, cyChar) of "MS Shell Dlg" at `px` — see `SHELL_BASE`.
pub fn sheet_base_units(px: i32) -> (i32, i32) {
    match usize::try_from(px - 8).ok().and_then(|i| SHELL_BASE.get(i)) {
        Some(&(cx, cy)) => (cx as i32, cy as i32),
        None => (
            (px as f32 * 0.57).round().max(1.0) as i32,
            (px as f32 * 1.15).round().max(1.0) as i32,
        ),
    }
}

/// (cxChar, cyChar) for the dialog font at `px` — see `TAHOMA_BASE`.
pub fn dlg_base_units(px: i32) -> (i32, i32) {
    match usize::try_from(px - 8)
        .ok()
        .and_then(|i| TAHOMA_BASE.get(i))
    {
        Some(&(cx, cy)) => (cx as i32, cy as i32),
        None => (
            (px as f32 * 0.55).round().max(1.0) as i32,
            (px as f32 * 1.22).round().max(1.0) as i32,
        ),
    }
}
/// The monitor scale every shell metric multiplies by — win::px()'s
/// dpi_scale() equivalent (GetDeviceCaps of the primary display /96,
/// matched here by the window's monitor: identical on single-monitor
/// and same-DPI setups). Under the ppp=1 pin this is also the pt
/// multiplier that lands font EM heights in real physical px.
pub fn m(ctx: &egui::Context) -> f32 {
    ctx.native_pixels_per_point()
        .unwrap_or(ctx.pixels_per_point())
}

/// The last monitor scale `ensure_du_scales` saw (1.0 before any
/// frame) — for sizes needed outside a render pass.
pub fn native_scale() -> f32 {
    DIALOG_METRICS.get().native
}

/// Recompute when the monitor scale changes (apply() may run before
/// the window's native scale is known; render paths call this lazily
/// every frame, so a mid-session monitor move re-derives the DU scale
/// and the dialog font pt like a WM_DPICHANGED would).
pub fn ensure_du_scales(ctx: &egui::Context) {
    let native = m(ctx);
    let previous = DIALOG_METRICS.get();
    if (previous.native - native).abs() < 0.001 {
        return;
    }
    let pt = dlg_font_pt(native);
    let (cx, cy) = dlg_base_units(pt as i32);
    let (scx, scy) = sheet_base_units(pt as i32);
    let scale = |x, y| {
        egui::vec2(
            (x as f32 / 4.0).clamp(1.0, 8.0),
            (y as f32 / 8.0).clamp(1.0, 8.0),
        )
    };
    let units = scale(cx, cy);
    DIALOG_METRICS.set(DialogMetrics {
        native,
        font_px: pt,
        units,
        sheet: scale(scx, scy),
    });
    if (previous.font_px - pt).abs() > 0.001 {
        // apply() seeded Body/Button with a stale monitor scale —
        // re-point them at the real dialog size.
        ctx.all_styles_mut(|st| {
            st.text_styles
                .insert(egui::TextStyle::Body, FontId::proportional(pt));
            st.text_styles
                .insert(egui::TextStyle::Button, FontId::proportional(pt));
        });
    }
    if std::env::var_os("WDM_DEBUG_DU").is_some() {
        eprintln!("du scales: native={native} font_px={pt} units={units:?}");
    }
}

/// Win32's dialog font size in egui points under the ppp=1 pin:
/// dlgb::dlg_font creates -((8*dpi+36)/72)px (truncating division);
/// at ppp=1 the matching egui size is that same px count in pt.
fn dlg_font_pt(native: f32) -> f32 {
    ((8.0 * 96.0 * native + 36.0) / 72.0).trunc()
}

/// The dialog font's pixel height at the current monitor scale —
/// dlgb::dlg_font's `-(8*dpi+36)/72`. 11 before ensure_du_scales runs.
pub fn dlg_font_px() -> f32 {
    DIALOG_METRICS.get().font_px
}

/// `font()` — the list/tree typeface. "Choose Font..." swaps it for
/// the picked family+size (app.rs::apply_ui_font's Win32 job);
/// otherwise it is Segoe UI like the Win32 shell chrome.
static UI_FONT: std::sync::RwLock<Option<(String, f32)>> = std::sync::RwLock::new(None);

/// egui family alias the chosen UI font is always registered under —
/// `font()` points at it while the override is on.
pub(crate) const UI_FAMILY: &str = "wdm-ui";
/// Public alias of the "Choose Font" family name (wintext paints picked
/// faces with it).
pub const UI_FAMILY_NAME: &str = UI_FAMILY;

/// Switch/clear the list-font override. `set_ui_font(None, _)` is
/// FontReset: the registered family stays loaded but unreferenced.
/// The family's face must already be installed under `UI_FAMILY`
/// (`apply_ui_font`) before turning it on.
pub fn set_ui_font(name: Option<String>, pt: f32) {
    *UI_FONT.write().unwrap() = name.map(|n| (n, pt));
}

/// Choose Font OK — resolve `name` through fontdb, install it under
/// the `wdm-ui` alias, flip the override. `false` when the family has
/// no file-backed regular face (settings still persist; the next
/// launch retries the lookup).
pub fn apply_ui_font(ctx: &egui::Context, name: &str, style: &str, pt: f32) -> bool {
    let mut db = fontdb::Database::new();
    db.load_system_fonts();
    let Some((bytes, index)) = crate::dialogs::font::face_bytes(&db, name, style) else {
        return false;
    };
    // Same OS-font policy as apply(): under the modern theme the
    // picked list font registers under UI_FAMILY without pulling
    // Tahoma/Segoe into Proportional.
    install_fonts(ctx, Some((name, bytes, index)), !modern_theme());
    set_ui_font(Some(UI_FAMILY.to_string()), pt);
    true
}

/// The egui family alias Segoe UI is registered under — the shell
/// chrome typeface (menus, toolbar labels, list/tree cells, status
/// bar) unless "Choose Font" overrides `font()`.
pub const SEGOE_FAMILY: &str = "wdm-segoe";

/// Pixel height Win32 gives a `pt`-point dialog font at the current
/// monitor DPI: -((pt*dpi+36)/72), truncating like dlgb::dlg_font
/// (9 pt → 18 px at 144 dpi, 12 px at 96).
pub fn dlg_px_for_pt(pt: f32) -> f32 {
    ((pt * 96.0 * native_scale() + 36.0) / 72.0).trunc()
}

/// Segoe UI at an arbitrary 96-equivalent point size (scaled to the
/// window's monitor DPI under the ppp=1 pin).
pub fn ui_font_at(pt: f32) -> FontId {
    FontId::new(
        pt * native_scale(),
        egui::FontFamily::Name(SEGOE_FAMILY.into()),
    )
}

/// The Win32 shell's chrome font — Segoe UI ~9pt (12px at 96dpi).
pub fn ui_font() -> FontId {
    ui_font_at(12.0)
}

/// List/tree cell typeface: the "Choose Font" pick while the override
/// is set, Segoe UI otherwise (app.rs::apply_ui_font's target).
pub fn font() -> FontId {
    if let Some((fam, pt)) = &*UI_FONT.read().unwrap() {
        return FontId::new(
            *pt * native_scale(),
            egui::FontFamily::Name(fam.clone().into()),
        );
    }
    ui_font()
}

/// Dialog body font at the current pixels-per-point — Tahoma when the
/// OS provides it, egui's proportional font otherwise. Unaffected by
/// "Choose Font" (in Win32 that setting retargets only the list/tree).
pub fn dlg_font() -> FontId {
    FontId::proportional(dlg_font_px())
}

/// One (re)build of the font table: Tahoma first in Proportional,
/// Segoe UI under `SEGOE_FAMILY`, plus `ui` — the picked
/// ("Choose Font") family under `UI_FAMILY`. `load_os=false` skips
/// the OS font reads: Proportional stays egui's default and
/// `SEGOE_FAMILY` aliases onto it (WDM_THEME=modern).
fn install_fonts(ctx: &egui::Context, ui: Option<(&str, Vec<u8>, u32)>, load_os: bool) {
    const CANDIDATES: &[&str] = &[
        r"C:\Windows\Fonts\tahoma.ttf",
        "/System/Library/Fonts/Supplemental/Tahoma.ttf",
        "/Library/Fonts/Tahoma.ttf",
        "/usr/share/fonts/truetype/msttcorefonts/tahoma.ttf",
        "/usr/share/fonts/truetype/ms-fonts/tahoma.ttf",
        "/usr/share/fonts/tahoma.ttf",
    ];
    const SEGOE_CANDIDATES: &[&str] = &[
        r"C:\Windows\Fonts\segoeui.ttf",
        "/System/Library/Fonts/SFNS.ttf",
        "/usr/share/fonts/truetype/msttcorefonts/segoeui.ttf",
        "/usr/share/fonts/truetype/segoe/segoeui.ttf",
        "/usr/share/fonts/segoe-ui/segoeui.ttf",
    ];
    let mut defs = egui::FontDefinitions::default();
    for path in CANDIDATES.iter().filter(|_| load_os) {
        if let Ok(bytes) = std::fs::read(path) {
            defs.font_data.insert(
                "Tahoma".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            defs.families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "Tahoma".to_owned());
            break;
        }
    }
    // The chrome family: Segoe UI where it exists, the proportional
    // stack otherwise (so `SEGOE_FAMILY` always resolves). The cloned
    // stack already leads with Tahoma when it loaded — the Win32
    // fallback order for the stock GUI face.
    let mut segoe = defs
        .families
        .get(&egui::FontFamily::Proportional)
        .cloned()
        .unwrap_or_default();
    for path in SEGOE_CANDIDATES.iter().filter(|_| load_os) {
        if let Ok(bytes) = std::fs::read(path) {
            defs.font_data.insert(
                "Segoe UI".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            segoe.insert(0, "Segoe UI".to_owned());
            break;
        }
    }
    defs.families
        .insert(egui::FontFamily::Name(SEGOE_FAMILY.into()), segoe);
    if let Some((_name, bytes, index)) = ui {
        let mut data = egui::FontData::from_owned(bytes);
        data.index = index;
        defs.font_data
            .insert(UI_FAMILY.to_owned(), std::sync::Arc::new(data));
        let mut stack = defs
            .families
            .get(&egui::FontFamily::Proportional)
            .cloned()
            .unwrap_or_default();
        stack.insert(0, UI_FAMILY.to_owned());
        defs.families
            .insert(egui::FontFamily::Name(UI_FAMILY.into()), stack);
    }
    ctx.set_fonts(defs);
}

/// Dialog units and font metrics belong to the active rendering thread.
#[derive(Clone, Copy)]
struct DialogMetrics {
    native: f32,
    font_px: f32,
    units: egui::Vec2,
    sheet: egui::Vec2,
}

thread_local! {
    static DIALOG_METRICS: Cell<DialogMetrics> = const { Cell::new(DialogMetrics {
        native: 1.0,
        font_px: 11.0,
        units: egui::vec2(1.5, 1.625),
        sheet: egui::vec2(1.5, 1.625),
    }) };
}

pub fn du_sx() -> f32 {
    DIALOG_METRICS.get().units.x
}
pub fn du_sy() -> f32 {
    DIALOG_METRICS.get().units.y
}
/// du→pt for property-sheet pages (MS Shell Dlg units, 6x13 at 96 dpi).
pub fn du_sx_sheet() -> f32 {
    DIALOG_METRICS.get().sheet.x
}
pub fn du_sy_sheet() -> f32 {
    DIALOG_METRICS.get().sheet.y
}

/// The caption band every dialog window draws at its top — Win32's
/// NC area, in-client in our egui windows. SM_CYCAPTION is 34px under
/// a 144dpi monitor (~30px base at 96dpi), monitor-scaled like every
/// other chrome metric; left title + icon, thin caption-button [X].
pub fn caption_h(ctx: &egui::Context) -> f32 {
    30.0 * m(ctx)
}

/// Keep the texture handle in the egui context that owns it.
pub fn apply_icon(ctx: &egui::Context) {
    if app_icon(ctx).is_some() {
        return;
    }
    let bytes: &[u8] = include_bytes!("../../../res/app.png");
    if let Ok(img) = image::load_from_memory(bytes) {
        let rgba = img.to_rgba8();
        let size = [rgba.width() as usize, rgba.height() as usize];
        let tex = ctx.load_texture(
            "wdm_caption_icon",
            egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
            egui::TextureOptions::LINEAR,
        );
        ctx.data_mut(|d| d.insert_temp(egui::Id::unique("wdm_caption_icon"), tex));
    }
}

pub fn app_icon(ctx: &egui::Context) -> Option<egui::TextureId> {
    ctx.data(|d| d.get_temp::<egui::TextureHandle>(egui::Id::unique("wdm_caption_icon")))
        .map(|t| t.id())
}

/// Paint the caption band (no interaction — the caller owns the close
/// button's response via `caption_close_rect` and the drag via
/// `caption_drag_rect`).
pub fn caption_bar(p: &egui::Painter, r: Rect, title: &str, font: &FontId) {
    p.rect_filled(r, 0.0, CAPTION_BG);
    let mut x = r.min.x + 8.0;
    if let Some(tex) = app_icon(p.ctx()) {
        let ir = Rect::from_center_size(Pos2::new(x + 8.0, r.center().y), Vec2::splat(16.0));
        p.image(
            tex,
            ir,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
        x += 22.0;
    }
    let available = caption_close_rect(r).min.x - x - 4.0;
    if available > 0.0 {
        let mut job = egui::text::LayoutJob::simple(title.into(), font.clone(), TEXT, available);
        job.wrap.max_rows = 1;
        job.wrap.break_anywhere = true;
        let galley = p.layout_job(job);
        p.galley(
            Pos2::new(x, r.center().y - galley.size().y * 0.5),
            galley,
            TEXT,
        );
    }
}

/// The [X] caption button — thin glyph centred ~15px from the right
/// edge inside the 30px band (real caption buttons are ~45px wide;
/// our glyph sits where the real X does).
pub fn caption_close_rect(caption: Rect) -> Rect {
    Rect::from_center_size(
        Pos2::new(caption.max.x - 22.0, caption.center().y),
        Vec2::new(45.0, caption.height()),
    )
}

/// Draw the thin caption X inside `r` (a ~10px mark, centred).
pub fn close_glyph(p: &egui::Painter, r: Rect, color: Color32) {
    let g = Rect::from_center_size(r.center(), Vec2::splat(10.0));
    let s = Stroke::new(1.0, color);
    p.line_segment([g.left_top(), g.right_bottom()], s);
    p.line_segment([g.right_top(), g.left_bottom()], s);
}

/// Window frame for dialogs: square corners, 1px near-black border,
/// no shadow, no inner margin (the template owns every pixel).
pub fn window_frame() -> egui::Frame {
    egui::Frame::new()
        .fill(DLG_BG)
        .stroke(egui::Stroke::new(1.0, FRAME))
        .corner_radius(egui::CornerRadius::ZERO)
        .inner_margin(egui::Margin::ZERO)
        .outer_margin(egui::Margin::ZERO)
}

// ------------------------------------------------------------ painters

fn line(p: &egui::Painter, a: Pos2, b: Pos2, c: Color32) {
    p.line_segment([a, b], Stroke::new(1.0, c));
}

/// Push-button visual state (BS_PUSHBUTTON under the Win11 theme).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BtnState {
    Normal,
    Hot,
    Pressed,
    Disabled,
}

/// Corner coverage of the Win11 push button's 1px rounded frame, read
/// off the live controls (identical on the #F0F0F0 main window and the
/// #F9F9F9 dialogs, so it is pure geometry): `OUT` = shape over the
/// parent background, `IN` = fill over the frame colour. Rows top→down,
/// columns outside→in; the bottom row has its own (heavier) edge.
const BTN_OUT: [[f32; 4]; 4] = [
    [0.0, 0.125, 0.75, 0.94],
    [0.125, 0.94, 1.0, 1.0],
    [0.69, 1.0, 1.0, 1.0],
    [1.0, 1.0, 1.0, 1.0],
];
const BTN_IN: [[f32; 4]; 4] = [
    [0.0, 0.0, 0.0, 0.0],
    [0.0, 0.0, 0.51, 0.956],
    [0.0, 0.55, 1.0, 1.0],
    [0.0, 0.93, 1.0, 1.0],
];
const BTN_OUT_BOTTOM: [f32; 4] = [0.0, 0.1, 0.67, 0.985];

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let f = |x: u8, y: u8| (x as f32 + (y as f32 - x as f32) * t).round() as u8;
    Color32::from_rgb(f(a.r(), b.r()), f(a.g(), b.g()), f(a.b(), b.b()))
}

fn px1(p: &egui::Painter, x: f32, y: f32, c: Color32) {
    crate::win32m::dot(p, x, y, c);
}

/// The Win11 rounded 1px frame + fill used by push buttons (and the
/// same family of controls): `edge` on top/left/right, `bottom` on the
/// last row, anti-aliased corners composited over `bg`. `r` is the
/// visible face (the control's 1px transparent margin already removed).
pub fn win11_frame(
    p: &egui::Painter,
    r: Rect,
    bg: Color32,
    edge: Color32,
    bottom: Color32,
    fill: Color32,
) {
    let (x0, y0) = (r.min.x.round(), r.min.y.round());
    let (w, h) = (r.width().round(), r.height().round());
    if w < 8.0 || h < 8.0 {
        p.rect_filled(r, 0.0, fill);
        p.rect_stroke(r, 0.0, Stroke::new(1.0, edge), egui::StrokeKind::Inside);
        return;
    }
    let (x1, y1) = (x0 + w, y0 + h);
    // interior + straight edges
    p.rect_filled(
        Rect::from_min_max(Pos2::new(x0 + 1.0, y0 + 1.0), Pos2::new(x1 - 1.0, y1 - 1.0)),
        0.0,
        fill,
    );
    p.rect_filled(
        Rect::from_min_max(Pos2::new(x0 + 4.0, y0), Pos2::new(x1 - 4.0, y0 + 1.0)),
        0.0,
        edge,
    );
    p.rect_filled(
        Rect::from_min_max(Pos2::new(x0 + 4.0, y1 - 1.0), Pos2::new(x1 - 4.0, y1)),
        0.0,
        bottom,
    );
    p.rect_filled(
        Rect::from_min_max(Pos2::new(x0, y0 + 4.0), Pos2::new(x0 + 1.0, y1 - 4.0)),
        0.0,
        edge,
    );
    p.rect_filled(
        Rect::from_min_max(Pos2::new(x1 - 1.0, y0 + 4.0), Pos2::new(x1, y1 - 4.0)),
        0.0,
        edge,
    );
    // corners
    for j in 0..4usize {
        for i in 0..4usize {
            let ai = BTN_IN[j][i];
            let top_ao = BTN_OUT[j][i];
            let face = mix(edge, fill, ai);
            let c_top = mix(bg, face, top_ao);
            px1(p, x0 + i as f32, y0 + j as f32, c_top);
            px1(p, x1 - 1.0 - i as f32, y0 + j as f32, c_top);
            // bottom corners: mirrored rows; the last row uses the
            // heavier bottom edge.
            let (ao_b, e_b) = if j == 0 {
                (BTN_OUT_BOTTOM[i], bottom)
            } else {
                (BTN_OUT[j][i], edge)
            };
            let face_b = mix(e_b, fill, ai);
            let c_bot = mix(bg, face_b, ao_b);
            px1(p, x0 + i as f32, y1 - 1.0 - j as f32, c_bot);
            px1(p, x1 - 1.0 - i as f32, y1 - 1.0 - j as f32, c_bot);
        }
    }
}

/// `push_button` over an explicit parent background (dialogs #F9F9F9, the
/// main window #F0F0F0).
pub fn push_button_on(p: &egui::Painter, rect: Rect, state: BtnState, default: bool, bg: Color32) {
    let face = rect.shrink(1.0);
    let (edge, bottom, fill) = match (state, default) {
        (BtnState::Disabled, _) => (
            Color32::from_rgb(0xE5, 0xE5, 0xE5),
            Color32::from_rgb(0xE5, 0xE5, 0xE5),
            Color32::from_rgb(0xF5, 0xF5, 0xF5),
        ),
        (BtnState::Pressed, _) => (
            Color32::from_rgb(0x00, 0x54, 0x99),
            Color32::from_rgb(0x00, 0x54, 0x99),
            Color32::from_rgb(0xCC, 0xE4, 0xF7),
        ),
        (BtnState::Hot, _) => (
            Color32::from_rgb(0x00, 0x78, 0xD4),
            Color32::from_rgb(0x00, 0x6B, 0xBE),
            Color32::from_rgb(0xE0, 0xEE, 0xF9),
        ),
        (BtnState::Normal, true) => (
            Color32::from_rgb(0x00, 0x78, 0xD4),
            Color32::from_rgb(0x00, 0x6B, 0xBE),
            Color32::from_rgb(0xFD, 0xFD, 0xFD),
        ),
        (BtnState::Normal, false) => (
            Color32::from_rgb(0xD0, 0xD0, 0xD0),
            Color32::from_rgb(0xBA, 0xBA, 0xBA),
            Color32::from_rgb(0xFD, 0xFD, 0xFD),
        ),
    };
    win11_frame(p, face, bg, edge, bottom, fill);
}

/// The face colour `push_button` fills a state with; text drawn on it
/// needs it as its background.
pub fn push_button_fill(state: BtnState) -> Color32 {
    match state {
        BtnState::Disabled => Color32::from_rgb(0xF5, 0xF5, 0xF5),
        BtnState::Pressed => Color32::from_rgb(0xCC, 0xE4, 0xF7),
        BtnState::Hot => Color32::from_rgb(0xE0, 0xEE, 0xF9),
        BtnState::Normal => Color32::from_rgb(0xFD, 0xFD, 0xFD),
    }
}

/// Keyboard cues (mnemonic underlines): shown after keyboard input, hidden
/// after mouse input (WM_CHANGEUISTATE / UIS_INITIALIZE). Starts hidden,
/// the Windows default ("underline access keys" off) until a key is used.
static KB_CUES: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

pub fn kb_cues() -> bool {
    KB_CUES.load(Ordering::Relaxed)
}

/// Fold this frame's input into the cue state.
pub fn track_input_cues(ctx: &egui::Context) {
    ctx.input(|i| {
        for e in &i.events {
            match e {
                egui::Event::PointerButton { pressed: true, .. } => {
                    KB_CUES.store(false, Ordering::Relaxed)
                }
                egui::Event::Key { pressed: true, .. } => KB_CUES.store(true, Ordering::Relaxed),
                _ => {}
            }
        }
    });
}

/// Whether a "Choose Font" family is registered; wintext may only paint
/// with it then, since an unregistered egui family panics.
pub fn ui_font_installed() -> bool {
    UI_FONT.read().unwrap().is_some()
}

/// Field chrome (edits, lists, combos, progress wells): uniform #7A7A7A,
/// the classic edit border. The caller fills INPUT_BG first.
pub fn sunken(p: &egui::Painter, r: Rect) {
    let r = r.shrink(0.5);
    line(p, r.left_top(), r.right_top(), FIELD_BORDER);
    line(p, r.left_top(), r.left_bottom(), FIELD_BORDER);
    line(p, r.right_top(), r.right_bottom(), FIELD_BORDER);
    line(p, r.left_bottom(), r.right_bottom(), FIELD_BORDER);
}

/// The tab page's frame: light #D9D9D9, lighter than a field border.
pub fn page_frame(p: &egui::Painter, r: Rect) {
    p.rect_stroke(
        r.shrink(0.5),
        0.0,
        Stroke::new(1.0, TAB_LINE),
        egui::StrokeKind::Inside,
    );
}

#[cfg(test)]
mod tests {
    use super::{apply, dlg_font_pt, dlg_font_px, ensure_du_scales, native_scale, DLG_BG};

    /// Windows' MapDialogRect base units use the alphabet width, not
    /// tmAveCharWidth: 144 dpi is 9x19, or 2.25 px per horizontal du.
    #[test]
    fn dialog_base_units_match_windows() {
        use super::dlg_base_units;
        assert_eq!(dlg_base_units(11), (6, 13)); // 96 dpi
        assert_eq!(dlg_base_units(13), (7, 16)); // 120 dpi
        assert_eq!(dlg_base_units(16), (9, 19)); // 144 dpi
        assert_eq!(dlg_base_units(21), (12, 25)); // 192 dpi
        assert_eq!(dlg_base_units(32), (18, 39)); // 288 dpi
        // Outside the measured range: a sane extrapolation, never zero.
        assert_eq!(dlg_base_units(60), (33, 73));
        assert!(dlg_base_units(2).0 >= 1);
    }

    /// Property-sheet pages use the sheet font's units: MS Shell Dlg is
    /// 9x20 at 144 dpi (2.25 x 2.5 px/du), equal
    /// to Tahoma's 6x13 at 96 dpi.
    #[test]
    fn sheet_base_units_match_windows() {
        use super::sheet_base_units;
        assert_eq!(sheet_base_units(16), (9, 20));
        assert_eq!(sheet_base_units(11), (6, 13));
        assert_eq!(sheet_base_units(21), (12, 25));
        assert!(sheet_base_units(2).1 >= 1);
    }

    #[test]
    fn system_dark_preference_changes_surfaces_and_keeps_artwork_tints() {
        use super::*;
        let ctx = egui::Context::default();
        apply(&ctx);
        for (preference, system, dark) in [
            (DesktopTheme::System, Some(egui::Theme::Dark), true),
            (DesktopTheme::System, Some(egui::Theme::Light), false),
            (DesktopTheme::Dark, Some(egui::Theme::Light), true),
            (DesktopTheme::Light, Some(egui::Theme::Dark), false),
            (DesktopTheme::System, None, false),
        ] {
            let input = egui::RawInput {
                system_theme: system,
                ..Default::default()
            };
            let rect = egui::Rect::from_min_size(egui::pos2(7., 9.), egui::vec2(32., 32.));
            let mut out = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx();
                sync_theme(ctx, preference);
                ctx.layer_painter(egui::LayerId::background())
                    .rect_filled(rect, 0., DLG_BG);
            });
            out.textures_delta.clear();
            let painted = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.rect == rect => Some(r.fill),
                    _ => None,
                })
                .unwrap();
            assert_eq!(
                ctx.theme(),
                if dark { egui::Theme::Dark } else { egui::Theme::Light }
            );
            assert_eq!(
                painted,
                if dark { dark_color(DLG_BG) } else { DLG_BG }
            );
        }
        let tex = egui::TextureId::User(21);
        let mut icon = egui::Shape::image(
            tex,
            egui::Rect::EVERYTHING,
            egui::Rect::EVERYTHING,
            Color32::WHITE,
        );
        dark_shape(&mut icon);
        let egui::Shape::Mesh(mesh) = icon else {
            panic!("expected textured mesh")
        };
        assert!(mesh.vertices.iter().all(|v| v.color == Color32::WHITE));
    }

    /// Linux winit reports no system theme even inside a portal-aware
    /// desktop, so the app injects the portal value itself. The injected
    /// value must drive both the native-theme command and the dark color
    /// transform exactly like a winit-reported theme does.
    #[cfg(all(unix, not(target_os = "macos")))]
    #[test]
    fn portal_dark_preference_changes_surfaces() {
        use super::*;
        let ctx = egui::Context::default();
        apply(&ctx);
        for (portal, want) in [
            (Some(egui::Theme::Dark), dark_color(DLG_BG)),
            (Some(egui::Theme::Light), DLG_BG),
        ] {
            set_portal_system_theme(&ctx, portal);
            let rect = egui::Rect::from_min_size(egui::pos2(3., 4.), egui::vec2(9., 8.));
            let mut out = ctx.run_ui(egui::RawInput::default(), |ui| {
                let ctx = ui.ctx();
                sync_theme(ctx, DesktopTheme::System);
                ctx.layer_painter(egui::LayerId::background())
                    .rect_filled(rect, 0., DLG_BG);
            });
            out.textures_delta.clear();
            let painted = out
                .shapes
                .iter()
                .find_map(|s| match &s.shape {
                    egui::Shape::Rect(r) if r.rect == rect => Some(r.fill),
                    _ => None,
                })
                .unwrap();
            assert_eq!(painted, want);
        }
    }

    #[test]
    fn concurrent_renderers_keep_their_own_dialog_metrics() {
        let ready = std::sync::Barrier::new(2);
        std::thread::scope(|threads| {
            for native in [1.0, 2.0] {
                let ready = &ready;
                threads.spawn(move || {
                    let ctx = egui::Context::default();
                    let mut input = egui::RawInput::default();
                    input
                        .viewports
                        .get_mut(&egui::ViewportId::ROOT)
                        .unwrap()
                        .native_pixels_per_point = Some(native);
                    let mut output = ctx.run_ui(input, |ui| ensure_du_scales(ui.ctx()));
                    output.textures_delta.clear();
                    ready.wait();
                    assert_eq!(native_scale(), native);
                    assert_eq!(dlg_font_px(), dlg_font_pt(native));
                });
            }
        });
    }

    #[test]
    fn theme_applies_light() {
        let ctx = eframe::egui::Context::default();
        apply(&ctx);
        for theme in [eframe::egui::Theme::Dark, eframe::egui::Theme::Light] {
            let v = ctx.style_of(theme).visuals.clone();
            assert_eq!(v.window_fill, DLG_BG);
            assert_eq!(v.panel_fill, DLG_BG);
        }
    }
}
