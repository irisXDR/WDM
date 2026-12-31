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

//! Main toolbar layout, commands, and artwork.

use wdm::appcore::AppCore;

use crate::cmd::{self, Cmd, SelSummary};
use crate::shell::ShellState;

use crate::win32m::{self, Geo};
use crate::wintext::{self, Face};
use eframe::egui::Color32;

use wdm::model::ToolbarSkin;

pub(crate) const BUILTIN_SKINS: &[(&str, ToolbarSkin)] = &[
    ("Standard", ToolbarSkin::Standard),
    ("Classic", ToolbarSkin::Classic),
    ("Slate", ToolbarSkin::Slate),
    ("High contrast", ToolbarSkin::HighContrast),
];

/// Load a horizontal PNG strip in canonical command order.
pub(crate) fn skin_icons(skin: &ToolbarSkin) -> Result<Vec<egui::ImageSource<'static>>, String> {
    match skin {
        ToolbarSkin::Standard => Ok(vec![]),
        ToolbarSkin::Classic => strip_icons(include_bytes!("../../../res/toolbar-classic.png")),
        ToolbarSkin::Slate => recolor_icons(
            "slate",
            |lightness| lightness,
            [25, 39, 57],
            [202, 220, 233],
        ),
        ToolbarSkin::HighContrast => recolor_icons(
            "high-contrast",
            |lightness| lightness.saturating_sub(224) * 8,
            [15, 22, 31],
            [247, 250, 253],
        ),
        ToolbarSkin::Png(path) => strip_icons(&read_skin_png(path)?),
    }
}

fn recolor_icons(
    name: &str,
    curve: impl Fn(u8) -> u8,
    shadow: [u8; 3],
    highlight: [u8; 3],
) -> Result<Vec<egui::ImageSource<'static>>, String> {
    TOOLBAR
        .iter()
        .enumerate()
        .map(|(index, button)| {
            let egui::ImageSource::Bytes { bytes, .. } = &button.icon else {
                return Err("Missing toolbar image.".into());
            };
            let mut image =
                image::load_from_memory_with_format(bytes.as_ref(), image::ImageFormat::Png)
                    .map_err(|e| e.to_string())?
                    .into_rgba8();
            for pixel in image.pixels_mut() {
                let [r, g, b, alpha] = pixel.0.map(u16::from);
                let gray = ((54 * r + 183 * g + 19 * b) / 256) as u8;
                let mix = u16::from(curve(gray));
                for channel in 0..3 {
                    pixel[channel] = ((u16::from(shadow[channel]) * (255 - mix)
                        + u16::from(highlight[channel]) * mix)
                        / 255) as u8;
                }
                pixel[3] = alpha as u8;
            }
            png_source(&image, format!("bytes://wdm-toolbar/{name}/{index}.png"))
        })
        .collect()
}

fn png_source(image: &image::RgbaImage, uri: String) -> Result<egui::ImageSource<'static>, String> {
    let mut encoded = std::io::Cursor::new(Vec::new());
    image
        .write_to(&mut encoded, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    Ok(egui::ImageSource::Bytes {
        uri: uri.into(),
        bytes: encoded.into_inner().into(),
    })
}

pub(crate) fn read_skin_png(path: &std::path::Path) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    let mut bytes = vec![];
    std::fs::File::open(path)
        .map_err(|e| e.to_string())?
        .take(4 * 1024 * 1024 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| e.to_string())?;
    if bytes.len() > 4 * 1024 * 1024 {
        return Err("Toolbar images must be 4 MiB or smaller.".into());
    }
    Ok(bytes)
}

pub(crate) fn strip_icons(data: &[u8]) -> Result<Vec<egui::ImageSource<'static>>, String> {
    use std::hash::{Hash, Hasher};
    use std::io::Cursor;
    let (w, h) = image::ImageReader::with_format(Cursor::new(data), image::ImageFormat::Png)
        .into_dimensions()
        .map_err(|e| e.to_string())?;
    if h == 0 || h > 256 || ![TOOLBAR.len() as u32, 12].contains(&(w / h)) || w % h != 0 {
        return Err(
            "Choose a horizontal PNG strip with 11 or 12 square icons, up to 256 pixels per icon."
                .into(),
        );
    }
    let img = image::load_from_memory_with_format(data, image::ImageFormat::Png)
        .map_err(|e| e.to_string())?;
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    data.hash(&mut hash);
    let key = hash.finish();
    (0..TOOLBAR.len())
        .map(|index| {
            let tile = img.crop_imm(index as u32 * h, 0, h, h).into_rgba8();
            png_source(&tile, format!("bytes://wdm-toolbar/{key}/{index}.png"))
        })
        .collect()
}

pub struct TbDef {
    pub cmd: Cmd,
    /// The Win32 resource name, recorded in the golden file.
    pub res: &'static str,
    pub icon: egui::ImageSource<'static>,
    pub label: &'static str,
    pub sep_after: bool,
    pub dropdown: bool,
}

/// The toolbar, in order: cmd, res, label, separator-after, dropdown.
pub const TOOLBAR: &[TbDef] = &[
    TbDef {
        cmd: Cmd::AddUrl,
        res: "TB_ADD",
        icon: egui::include_image!("../../../res/icons/add.png"),
        label: "Add URL",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::DownloadNow,
        res: "TB_RESUME",
        icon: egui::include_image!("../../../res/icons/resume.png"),
        label: "Resume",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::StopDl,
        res: "TB_STOP",
        icon: egui::include_image!("../../../res/icons/stop.png"),
        label: "Stop",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::StopAll,
        res: "TB_STOPALL",
        icon: egui::include_image!("../../../res/icons/stopall.png"),
        label: "Stop All",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::RemoveItem,
        res: "TB_DELETE",
        icon: egui::include_image!("../../../res/icons/delete.png"),
        label: "Delete",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::DelCompleted,
        res: "TB_DELDONE",
        icon: egui::include_image!("../../../res/icons/deldone.png"),
        label: "Delete Completed",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::Options,
        res: "TB_OPTIONS",
        icon: egui::include_image!("../../../res/icons/options.png"),
        label: "Options",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::SchedulerDlg,
        res: "TB_SCHED",
        icon: egui::include_image!("../../../res/icons/scheduler.png"),
        label: "Scheduler",
        sep_after: false,
        dropdown: false,
    },
    TbDef {
        cmd: Cmd::StartQueue,
        res: "TB_STARTQ",
        icon: egui::include_image!("../../../res/icons/startq.png"),
        label: "Start Queue",
        sep_after: false,
        dropdown: true,
    },
    TbDef {
        cmd: Cmd::StopQueue,
        res: "TB_STOPQ",
        icon: egui::include_image!("../../../res/icons/stopq.png"),
        label: "Stop Queue",
        sep_after: false,
        dropdown: true,
    },
    TbDef {
        cmd: Cmd::Grabber,
        res: "TB_GRABBER",
        icon: egui::include_image!("../../../res/icons/grabber.png"),
        label: "Grabber",
        sep_after: false,
        dropdown: false,
    },
];

/// Golden serialization: `cmd | res | label | sep-after | dropdown`.
pub fn serialize() -> String {
    let mut s = String::new();
    for t in TOOLBAR {
        s.push_str(&format!(
            "{} | {} | {} | {} | {}\n",
            cmd::cmd_tag(&t.cmd),
            t.res,
            t.label,
            t.sep_after,
            t.dropdown
        ));
    }
    s
}

pub const TB_H_SMALL: f32 = 36.0;

/// One laid-out toolbar slot.
#[derive(Clone, Copy, Debug)]
pub struct Slot {
    /// `TOOLBAR` index; `None` = separator.
    pub idx: Option<usize>,
    pub rect: egui::Rect,
    /// Width the icon/label centre in (dropdown buttons exclude the arrow).
    pub content_w: f32,
    /// Dropdown split x (absolute), for BTNS_DROPDOWN buttons.
    pub split: Option<f32>,
}

/// ToolbarWindow32 metrics, measured at 144 dpi (TB_SETBUTTONWIDTH min 44
/// is raw px, everything else scales): button = DrawText width + 11,
/// dropdown button = text + 42 with its split 26px from the right and
/// icon/label centred in `width - 23`; separators 8px with the etched line
/// at +2; buttons 75px tall, icon at y+7, label right under it.
struct TbMetrics {
    /// Minimum large-button width and the separate drop-down arrow area.
    large_min_w: f32,
    fixed_dd: f32,
    /// Label cell top (large buttons sit the label under a 42px icon).
    label_y: f32,
    pad: f32,
    dd_extra: f32,
    dd_split: f32,
    dd_content: f32,
    sep: f32,
    icon: f32,
    icon_y: f32,
}

fn tb_metrics(s: f32, large: bool) -> TbMetrics {
    TbMetrics {
        large_min_w: (59.34 * s).round(),
        fixed_dd: (16.0 * s).round(),
        label_y: if large {
            (30.67 * s).round()
        } else {
            (4.67 * s).round() + (16.0 * s).round() + 1.0
        },
        pad: (7.34 * s).round(),
        dd_extra: (20.67 * s).round(),
        dd_split: (17.34 * s).round(),
        dd_content: (15.34 * s).round(),
        sep: (5.34 * s).round(),
        icon: (if large { 28.0 } else { 16.0 } * s).round(),
        icon_y: (if large { 2.0 } else { 4.67 } * s).round(),
    }
}

fn label_face(g: &Geo) -> Face {
    crate::tree::chrome_face(g)
}

/// Lay out the toolbar row (hidden buttons skipped, separators kept —
/// TB_HIDEBUTTON only touches the buttons).
pub fn layout(ctx: &egui::Context, g: &Geo, st: &wdm::model::Settings) -> Vec<Slot> {
    let s = g.s;
    let m = tb_metrics(s, st.toolbar_large);
    let face = label_face(g);
    let cell = wintext::height(ctx, &face);
    let btn_h = (m.label_y + cell + (4.0 * s).round()).max(m.icon_y + m.icon + 1.0);
    let mut x = g.tb.min.x;
    let y = g.tb.min.y + 2.0;
    let mut out = Vec::new();
    for id in crate::list::norm_col_order(&st.toolbar_order, TOOLBAR.len()) {
        let i = id as usize;
        let t = &TOOLBAR[i];
        if st.toolbar_show.get(i).copied().unwrap_or(true) {
            let tw = wintext::width(
                ctx,
                &face,
                crate::language::text(st.desktop_language, t.label),
            );
            let (w, content_w, split) = if st.toolbar_large {
                let content_w = (tw + m.pad).ceil().max(m.large_min_w);
                if t.dropdown {
                    (content_w + m.fixed_dd, content_w, Some(x + content_w))
                } else {
                    (content_w, content_w, None)
                }
            } else if t.dropdown {
                let w = tw + m.pad + m.dd_extra;
                (w, w - m.dd_content, Some(x + w - m.dd_split))
            } else {
                let w = (tw + m.pad).max(44.0);
                (w, w, None)
            };
            out.push(Slot {
                idx: Some(i),
                rect: egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, btn_h)),
                content_w,
                split,
            });
            x += w;
        }
        if t.sep_after {
            out.push(Slot {
                idx: None,
                rect: egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(m.sep, btn_h)),
                content_w: m.sep,
                split: None,
            });
            x += m.sep;
        }
    }
    out
}

/// Width the toolbar row needs so every visible slot fits without the
/// overflow chevron — measured with the live fonts at scale `s`, so
/// DPI and the label language both count. Used for the first-run
/// window size: a fresh user must see Grabber and the queue buttons,
/// not a » chevron.
pub fn natural_width(ctx: &egui::Context, s: f32, st: &wdm::model::Settings) -> f32 {
    let probe = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(8192.0, 640.0));
    let g = crate::win32m::geo(ctx, probe, s, st);
    let slots = layout(ctx, &g, st);
    slots
        .last()
        .map(|sl| sl.rect.max.x + (8.0 * s).round())
        .unwrap_or(1020.0)
}

fn overflow_button(g: &Geo) -> egui::Rect {
    egui::Rect::from_min_max(
        egui::pos2(
            (g.tb.max.x - g.tb.height() * 0.65).max(g.tb.min.x),
            g.tb.min.y + 2.0,
        ),
        g.tb.max - egui::vec2(1.0, 1.0),
    )
}

fn overflow_start(slots: &[Slot], g: &Geo) -> usize {
    if slots.last().is_none_or(|s| s.rect.max.x <= g.tb.max.x) {
        return slots.len();
    }
    let edge = overflow_button(g).min.x;
    slots
        .iter()
        .position(|s| s.rect.max.x > edge)
        .unwrap_or(slots.len())
}

fn button_enabled(index: usize, sum: &SelSummary) -> bool {
    match index {
        1 => sum.resumable,
        2 => sum.stoppable,
        4 => sum.any,
        _ => true,
    }
}

pub(crate) fn overflow_nodes(
    ctx: &egui::Context,
    g: &Geo,
    st: &wdm::model::Settings,
    sum: &SelSummary,
) -> Vec<crate::menus::Node> {
    use crate::menus::Node;
    let slots = layout(ctx, g, st);
    slots[overflow_start(&slots, g)..]
        .iter()
        .filter_map(|s| s.idx)
        .map(|i| {
            let button = &TOOLBAR[i];
            if button.dropdown {
                Node::Sub {
                    label: button.label.into(),
                    children: vec![if button.cmd == Cmd::StartQueue {
                        Node::DynStart
                    } else {
                        Node::DynStop
                    }],
                }
            } else {
                Node::Fixed {
                    label: button.label.into(),
                    cmd: button.cmd,
                    enabled: button_enabled(i, sum),
                }
            }
        })
        .collect()
}

const HOT_FILL: Color32 = Color32::from_rgb(0xE5, 0xF3, 0xFF);
const HOT_LINE: Color32 = Color32::from_rgb(0xCC, 0xE8, 0xFF);
const DOWN_FILL: Color32 = Color32::from_rgb(0xCC, 0xE8, 0xFF);
const DOWN_LINE: Color32 = Color32::from_rgb(0x99, 0xD1, 0xFF);
const DD_FILL: Color32 = Color32::from_rgb(0xD8, 0xE6, 0xF2);
const DD_LINE: Color32 = Color32::from_rgb(0xC0, 0xDC, 0xF3);
const SEP_DARK: Color32 = Color32::from_rgb(0x84, 0x84, 0x84);
const SEP_LIGHT: Color32 = Color32::from_rgb(0xF5, 0xF5, 0xF5);
/// Disabled labels are drawn flat #A0A0A0 (no ClearType).
const TEXT_DIS: Color32 = Color32::from_rgb(0xA0, 0xA0, 0xA0);
const ARROW: Color32 = Color32::from_rgb(0x01, 0x01, 0x01);

/// The toolbar row. Only Resume/Stop/Delete are selection-gated
/// (app.rs sends TB_ENABLEBUTTON for indices 1/2/4 — DownloadNow,
/// StopDl, RemoveItem); the rest are always enabled.
pub fn draw(ui: &mut egui::Ui, g: &Geo, sh: &mut ShellState, core: &mut AppCore, sum: &SelSummary) {
    if sh.toolbar_skin.0 != core.settings.toolbar_skin {
        for image in &sh.toolbar_skin.1 {
            crate::icons::forget(ui.ctx(), image);
        }
        let images = skin_icons(&core.settings.toolbar_skin).unwrap_or_else(|e| {
            core.emit(wdm::appcore::Effect::Tip(format!(
                "Could not load the toolbar skin. {e}"
            )));
            vec![]
        });
        sh.toolbar_skin = (core.settings.toolbar_skin.clone(), images);
    }

    let ctx = ui.ctx().clone();
    let s = g.s;
    let m = tb_metrics(s, core.settings.toolbar_large);
    let face = label_face(g);
    let p = ui.painter_at(g.tb);
    p.rect_filled(g.tb, 0.0, win32m::FACE);
    win32m::hline(
        &p,
        g.tb.min.x,
        g.tb.max.x,
        g.tb.min.y,
        Color32::from_rgb(0xA0, 0xA0, 0xA0),
    );
    win32m::hline(&p, g.tb.min.x, g.tb.max.x, g.tb.min.y + 1.0, Color32::WHITE);
    // Register the band's context menu before individual buttons so
    // the buttons keep their clicks.
    let band = ui.interact(g.tb, ui.scope_id().with("tb_band"), egui::Sense::click());
    let mut menu_at = band
        .secondary_clicked()
        .then(|| ctx.input(|i| i.pointer.interact_pos()))
        .flatten();
    let slots = layout(&ctx, g, &core.settings);
    let visible = overflow_start(&slots, g);
    let reduced = crate::motion::reduced(&ctx);
    for slot in &slots[..visible] {
        let r = slot.rect;
        let Some(i) = slot.idx else {
            let x = r.min.x + (1.34 * s).round();
            let (y0, y1) = (r.min.y + (1.34 * s).round(), r.max.y - (0.67 * s).round());
            win32m::vline(&p, x, y0, y1, SEP_DARK);
            win32m::vline(&p, x + 1.0, y0, y1, SEP_LIGHT);
            continue;
        };
        let t = &TOOLBAR[i];
        let en = button_enabled(i, sum);
        let resp = ui.interact(r, ui.scope_id().with(("tb", i)), egui::Sense::click());
        if resp.secondary_clicked() {
            menu_at = ctx.input(|i| i.pointer.interact_pos());
        }
        let down = en && resp.is_pointer_button_down_on();
        let hot = ctx.animate_bool_with_time_and_easing(
            resp.id.with("hot"),
            en && (resp.hovered() || down),
            if reduced || !en || down { 0.0 } else { crate::motion::FAST },
            crate::motion::ease_out,
        );
        // ClearType caches include the background; bound transition textures.
        let hot = (hot * 6.0).round() / 6.0;
        let mut label_bg = win32m::FACE;
        if hot > 0.0 {
            let (fill, line) = if t.dropdown {
                (DD_FILL, DD_LINE)
            } else if down {
                (DOWN_FILL, DOWN_LINE)
            } else {
                (HOT_FILL, HOT_LINE)
            };
            label_bg = win32m::FACE.lerp_to_gamma(fill, hot);
            let line = win32m::FACE.lerp_to_gamma(line, hot);
            p.rect_filled(r, 2.0, label_bg);
            p.rect_stroke(r, 2.0, egui::Stroke::new(1.0, line), egui::StrokeKind::Inside);
            if let Some(sx) = slot.split {
                win32m::vline(&p, sx, r.min.y, r.max.y, line);
            }
        }
        let ix = r.min.x + ((slot.content_w - m.icon) / 2.0).floor();
        let icon_mode = if en {
            crate::icons::Mode::Normal
        } else if matches!(
            core.settings.toolbar_skin,
            ToolbarSkin::Slate | ToolbarSkin::HighContrast
        ) {
            let [r, g, b, _] = win32m::FACE.to_array();
            crate::icons::Mode::Blend([r, g, b], 57)
        } else {
            crate::icons::Mode::Disabled
        };
        crate::icons::paint_mode(
            &p,
            sh.toolbar_skin.1.get(i).unwrap_or(&t.icon),
            egui::pos2(ix, r.min.y + m.icon_y),
            m.icon as u32,
            icon_mode,
        );
        let full_label = crate::language::text(core.settings.desktop_language, t.label);
        let tw = wintext::width(&ctx, &face, full_label);
        let tx = r.min.x + ((slot.content_w - tw) / 2.0).floor();
        let ty = r.min.y + m.label_y;
        let lp = ui.painter_at(egui::Rect::from_min_max(
            egui::pos2(r.min.x + 1.0, r.min.y),
            egui::pos2(slot.split.unwrap_or(r.max.x - 1.0), r.max.y - 1.0),
        ));
        wintext::paint_aa(
            &lp,
            &face,
            egui::pos2(tx, ty),
            full_label,
            if en { win32m::TEXT } else { TEXT_DIS },
            label_bg,
            if en {
                wintext::Aa::ClearType
            } else {
                wintext::Aa::None
            },
        );
        if let Some(sx) = slot.split {
            // 11x6 solid arrow, 8px into the arrow part, its top 2px
            // above the button's mid-height (144dpi).
            let aw = (7.34 * s).round();
            let ah = ((aw + 1.0) / 2.0).floor();
            let ax = sx + (5.34 * s).round();
            let ay = r.min.y + (r.height() / 2.0).floor() - (1.34 * s).round();
            for row in 0..ah as i32 {
                let inset = row as f32;
                win32m::fill(
                    &p,
                    egui::Rect::from_min_max(
                        egui::pos2(ax + inset, ay + row as f32),
                        egui::pos2(ax + aw - inset, ay + row as f32 + 1.0),
                    ),
                    ARROW,
                );
            }
        }
        if resp.clicked() && en {
            let on_arrow = slot
                .split
                .zip(resp.interact_pointer_pos())
                .is_some_and(|(sx, pp)| pp.x >= sx);
            if on_arrow {
                // TBN_DROPDOWN: track_popup at the button's bottom-left.
                sh.tb_drop = if sh.tb_drop.map(|d| d.0) == Some(i) {
                    None
                } else {
                    Some((i, egui::pos2(r.min.x, r.max.y)))
                };
                sh.tb_drop_state = Default::default();
            } else {
                cmd::dispatch(sh, core, t.cmd);
            }
        }
    }
    if let Some(pos) = menu_at {
        sh.ctx_open = Some(pos);
        sh.ctx_state = Default::default();
        sh.ctx_kind = crate::menus::CtxKind::Toolbar;
    }
    if visible < slots.len() {
        let r = overflow_button(g);
        let resp = ui.interact(r, ui.scope_id().with("tb_overflow"), egui::Sense::click());
        if resp.hovered() || resp.has_focus() {
            p.rect_filled(r, 2.0, HOT_FILL);
        }
        p.text(
            r.center(),
            egui::Align2::CENTER_CENTER,
            "»",
            crate::theme::ui_font(),
            win32m::TEXT,
        );
        if resp.on_hover_text("More toolbar commands").clicked() {
            sh.menu_open = None;
            sh.tb_drop = None;
            sh.ctx_open = Some(r.left_bottom());
            sh.ctx_state = Default::default();
            sh.ctx_kind = crate::menus::CtxKind::ToolbarOverflow;
        }
    }
}

/// The Start/Stop Queue drop-down: "Start <queue>" or "Stop <queue>" per
/// queue, greyed when it would do nothing.
pub fn draw_dropdown(ctx: &egui::Context, g: &Geo, sh: &mut ShellState, core: &mut AppCore) {
    let Some((i, pos)) = sh.tb_drop else {
        return;
    };
    let start = TOOLBAR[i].cmd == Cmd::StartQueue;
    let (entries, acts) = dropdown_entries(core, start);
    let mut st = std::mem::take(&mut sh.tb_drop_state);
    let res = crate::winmenu::show(ctx, g, ("tbdrop", i), pos, &entries, &mut st, None);
    sh.tb_drop_state = st;
    match res {
        Some(Some(id)) => {
            sh.tb_drop = None;
            if let Some(c) = acts.get(id).copied() {
                cmd::dispatch(sh, core, c);
            }
        }
        Some(None) => sh.tb_drop = None,
        None => {}
    }
}

/// The Start/Stop Queue drop-down's rows and the command each picks.
pub fn dropdown_entries(core: &AppCore, start: bool) -> (Vec<crate::winmenu::Entry>, Vec<Cmd>) {
    use crate::winmenu::Entry;
    let mut acts = Vec::new();
    let mut entries = Vec::new();
    for q in &core.queues {
        let label = crate::language::queue_action(core.settings.desktop_language, start, &q.name);
        entries.push(Entry::Item {
            text: label.replace('&', "&&"),
            accel: String::new(),
            enabled: q.running != start,
            checked: false,
            id: acts.len(),
        });
        acts.push(if start {
            Cmd::QueueStartQ(q.id)
        } else {
            Cmd::QueueStopQ(q.id)
        });
    }
    (entries, acts)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_palettes_keep_icon_shapes_and_have_distinct_colors() {
        let rgba = |icon: &egui::ImageSource<'_>| {
            let egui::ImageSource::Bytes { bytes, .. } = icon else {
                panic!("missing toolbar icon")
            };
            image::load_from_memory(bytes).unwrap().into_rgba8()
        };
        let slate = skin_icons(&ToolbarSkin::Slate).unwrap();
        let high_contrast = skin_icons(&ToolbarSkin::HighContrast).unwrap();
        assert_eq!(slate.len(), TOOLBAR.len());
        assert_eq!(high_contrast.len(), TOOLBAR.len());
        for (index, button) in TOOLBAR.iter().enumerate() {
            let original = rgba(&button.icon);
            let slate = rgba(&slate[index]);
            let high_contrast = rgba(&high_contrast[index]);
            assert_eq!(original.dimensions(), slate.dimensions());
            assert_eq!(original.dimensions(), high_contrast.dimensions());
            assert_ne!(original, slate);
            assert_ne!(slate, high_contrast);
            for ((original, slate), high_contrast) in original
                .pixels()
                .zip(slate.pixels())
                .zip(high_contrast.pixels())
            {
                assert_eq!(original[3], slate[3]);
                assert_eq!(original[3], high_contrast[3]);
            }
        }
    }

    #[test]
    fn large_buttons_leave_room_for_the_full_label_at_each_scale() {
        let ctx = egui::Context::default();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for &(language, _) in crate::language::CHOICES {
                let settings = wdm::model::Settings {
                    desktop_language: language,
                    toolbar_large: true,
                    ..Default::default()
                };
                for scale in [1.0, 1.25, 1.5, 2.0] {
                    let view =
                        egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(2400.0, 700.0));
                    let geo = win32m::geo(ui.ctx(), view, scale, &settings);
                    let font = label_face(&geo);
                    for slot in layout(ui.ctx(), &geo, &settings) {
                        let Some(index) = slot.idx else { continue };
                        let label = crate::language::text(language, TOOLBAR[index].label);
                        assert!(
                            slot.content_w >= wintext::width(ui.ctx(), &font, label) + 2.0,
                            "{language:?} at {scale}: {label}"
                        );
                    }
                }
            }
        });
        out.textures_delta.clear();
    }

    #[test]
    fn classic_skin_has_one_square_icon_per_command() {
        let icons = skin_icons(&ToolbarSkin::Classic).unwrap();
        assert_eq!(icons.len(), TOOLBAR.len());
        for (index, icon) in icons.into_iter().enumerate() {
            let egui::ImageSource::Bytes { bytes, .. } = icon else {
                panic!("missing icon")
            };
            let rgba = image::load_from_memory(&bytes).unwrap().to_rgba8();
            assert_eq!(rgba.dimensions(), (24, 24));
            assert!(rgba.pixels().any(|p| p.0[3] > 0));
            assert!(
                rgba.enumerate_pixels().all(|(x, y, pixel)| {
                    (x > 0 && x + 1 < rgba.width() && y > 0 && y + 1 < rgba.height())
                        || pixel.0[3] == 0
                }),
                "Classic toolbar icon {index} touches its tile boundary"
            );
        }
    }

    #[test]
    fn natural_width_fits_every_slot_without_overflow() {
        let ctx = egui::Context::default();
        let settings = wdm::model::Settings::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let mut prev = 0.0;
            for scale in [1.0, 1.5] {
                let need = natural_width(ui.ctx(), scale, &settings);
                assert!(need > prev, "width must grow with scale: {prev} -> {need}");
                prev = need;
                let view = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(need, 640.0));
                let g = win32m::geo(ui.ctx(), view, scale, &settings);
                let slots = layout(ui.ctx(), &g, &settings);
                assert_eq!(
                    overflow_start(&slots, &g),
                    slots.len(),
                    "scale {scale}: natural width {need} still overflows"
                );
            }
        });
        output.textures_delta.clear();
    }

    #[test]
    fn narrow_toolbar_keeps_every_command_reachable() {
        let ctx = egui::Context::default();
        let settings = wdm::model::Settings::default();
        let mut output = ctx.run_ui(Default::default(), |ui| {
            let view = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(340.0, 280.0));
            let g = win32m::geo(ui.ctx(), view, 1.0, &settings);
            let slots = layout(ui.ctx(), &g, &settings);
            let visible = overflow_start(&slots, &g);
            let overflow = overflow_nodes(ui.ctx(), &g, &settings, &SelSummary::default());
            assert!(!overflow.is_empty());
            assert!(slots[..visible]
                .iter()
                .all(|s| s.rect.max.x <= overflow_button(&g).min.x));
            assert_eq!(
                slots[..visible].iter().filter(|s| s.idx.is_some()).count() + overflow.len(),
                TOOLBAR.len()
            );
            assert!(overflow
                .iter()
                .any(|n| matches!(n, crate::menus::Node::Sub { .. })));
        });
        output.textures_delta.clear();
    }
}
