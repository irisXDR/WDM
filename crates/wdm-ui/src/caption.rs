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

//! The branded main caption, painted in egui on every platform. Windows
//! keeps the native frame and system actions through
//! `wdm::platform::caption`; macOS keeps native traffic lights over the
//! full-size content view; Linux/FreeBSD use egui client decorations whose
//! gestures winit forwards to the compositor or window manager.
use egui::{pos2, vec2, Color32, ColorImage, FontId, Rect, TextureHandle, TextureOptions};
#[cfg(windows)]
use raw_window_handle::{HasWindowHandle, RawWindowHandle};
#[cfg(windows)]
use wdm::platform::caption::{Button, CaptionFrame};

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
#[derive(Clone, Copy, PartialEq, Eq)]
enum Button {
    Minimize,
    Maximize,
    Close,
}

#[cfg(any(target_os = "linux", target_os = "freebsd"))]
impl Button {
    const ALL: [Self; 3] = [Self::Minimize, Self::Maximize, Self::Close];
}

/// Apply the platform's caption integration to the root viewport builder.
pub(crate) fn configure(viewport: egui::ViewportBuilder) -> egui::ViewportBuilder {
    #[cfg(target_os = "macos")]
    let viewport = viewport
        .with_fullsize_content_view(true)
        .with_title_shown(false)
        .with_titlebar_shown(false);
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    let viewport = viewport.with_decorations(false);
    viewport
}

fn fill(paint: &egui::Painter, rect: Rect, color: Color32) {
    // A white brush keeps explicitly themed fills out of the classic palette pass.
    let white = Rect::from_min_max(egui::epaint::WHITE_UV, egui::epaint::WHITE_UV);
    paint.add(egui::epaint::RectShape::filled(rect, 0.0, color)
        .with_texture(egui::TextureId::default(), white));
}

fn caption_ink(dark: bool, classic: bool) -> Color32 {
    Color32::from_gray(match (dark, classic) {
        (true, true) => 0x33,
        (true, false) => 0xdd,
        (false, _) => 0x55,
    })
}

fn load_art(ctx: &egui::Context, name: &str, png: &[u8]) -> Option<TextureHandle> {
    let art = image::load_from_memory(png).ok()?.to_rgba8();
    Some(ctx.load_texture(
        name,
        ColorImage::from_rgba_unmultiplied([art.width() as usize, art.height() as usize], &art),
        TextureOptions::LINEAR,
    ))
}

pub(crate) struct Caption {
    #[cfg(windows)]
    frame: CaptionFrame,
    #[cfg(not(target_os = "macos"))]
    icon: TextureHandle,
    wordmark: TextureHandle,
    subtitle_light: TextureHandle,
    subtitle_dark: TextureHandle,
}

impl Caption {
    #[cfg_attr(target_os = "macos", allow(unused_variables))]
    pub(crate) fn install(cc: &eframe::CreationContext<'_>, icon: egui::IconData) -> Option<Self> {
        // Decode the art before changing the native frame.
        let wordmark = load_art(&cc.egui_ctx, "caption wordmark", include_bytes!("../../../res/caption-wordmark.png"))?;
        let subtitle_light = load_art(&cc.egui_ctx, "caption subtitle light", include_bytes!("../../../res/caption-subtitle-light.png"))?;
        let subtitle_dark = load_art(&cc.egui_ctx, "caption subtitle dark", include_bytes!("../../../res/caption-subtitle-dark.png"))?;
        #[cfg(windows)]
        let frame = {
            let RawWindowHandle::Win32(handle) = cc.window_handle().ok()?.as_raw() else {
                return None;
            };
            if icon.width == 0 || icon.height == 0 {
                return None;
            }
            unsafe { CaptionFrame::install(handle.hwnd.get()) }?
        };
        #[cfg(not(target_os = "macos"))]
        let icon = cc.egui_ctx.load_texture(
            "caption icon",
            ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            ),
            TextureOptions::LINEAR,
        );
        Some(Self {
            #[cfg(windows)]
            frame,
            #[cfg(not(target_os = "macos"))]
            icon,
            wordmark,
            subtitle_light,
            subtitle_dark,
        })
    }

    fn scale(&self, ctx: &egui::Context) -> f32 {
        #[cfg(windows)]
        let native = self.frame.dpi() as f32 / 96.0;
        #[cfg(not(windows))]
        let native = ctx.native_pixels_per_point().unwrap_or(1.0);
        native / ctx.pixels_per_point()
    }

    pub(crate) fn height(&self, ctx: &egui::Context) -> f32 {
        #[cfg(windows)]
        {
            (self.frame.height_px() + self.frame.top_inset_px()) as f32 / ctx.pixels_per_point()
        }
        #[cfg(not(windows))]
        {
            #[cfg(target_os = "macos")]
            if ctx.input(|i| i.viewport().fullscreen == Some(true)) {
                return 0.0;
            }
            28.0 * self.scale(ctx)
        }
    }

    #[cfg_attr(windows, allow(unused_variables))]
    pub(crate) fn paint(&self, ui: &egui::Ui, mut view: Rect, allow_input: bool) -> Rect {
        #[cfg(windows)]
        let ppp = ui.ctx().pixels_per_point();
        let scale = self.scale(ui.ctx());
        let height = self.height(ui.ctx()).min(view.height());
        let bar = Rect::from_min_size(view.min, vec2(view.width(), height));
        let row_top = bar.top();
        #[cfg(windows)]
        let row_top = (row_top + self.frame.top_inset_px() as f32 / ppp).min(bar.bottom());
        if bar.is_positive() {
            let dark = crate::theme::uses_dark(ui.ctx());
            let classic = crate::theme::has_classic_palette(ui.ctx());
            let text = caption_ink(dark, classic);
            let background = if dark { Color32::from_gray(0x20) } else { Color32::WHITE };
            #[cfg(windows)]
            let button_width = self.frame.button_width_px() as f32 / ppp;
            #[cfg(any(target_os = "linux", target_os = "freebsd"))]
            let button_width = 46.0 * scale;
            #[cfg(not(target_os = "macos"))]
            let buttons_left = bar.right() - 3.0 * button_width;
            #[cfg(target_os = "macos")]
            let buttons_left = bar.right();
            fill(ui.painter(), bar, background);
            let paint = ui.painter().with_clip_rect(Rect::from_min_max(
                bar.min,
                pos2(buttons_left.max(bar.left()), bar.bottom()),
            ));
            let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
            let y = (row_top + bar.bottom()) / 2.0;
            #[cfg(not(target_os = "macos"))]
            let x = {
                let icon_x = bar.left() + 10.0 * scale;
                paint.image(
                    self.icon.id(),
                    Rect::from_center_size(pos2(icon_x + 8.0 * scale, y), vec2(16.0, 16.0) * scale),
                    uv,
                    Color32::WHITE,
                );
                icon_x + 24.0 * scale
            };
            #[cfg(target_os = "macos")]
            let x = bar.left() + 78.0 * scale;
            let word_size = vec2(13.0 * 184.0 / 78.0, 13.0) * scale;
            paint.image(
                self.wordmark.id(),
                Rect::from_min_size(pos2(x, y - word_size.y / 2.0), word_size),
                uv,
                Color32::WHITE,
            );
            let subtitle = if dark { &self.subtitle_dark } else { &self.subtitle_light };
            let subtitle_size = subtitle.resolution_vec2() * (scale / 4.0);
            let subtitle_x = x + word_size.x + 3.5 * scale;
            let available = buttons_left - subtitle_x - 4.0 * scale;
            if available >= subtitle_size.x {
                paint.image(
                    subtitle.id(),
                    Rect::from_min_size(pos2(subtitle_x, y - subtitle_size.y / 2.0), subtitle_size),
                    uv,
                    Color32::WHITE,
                );
            } else if available > 0.0 {
                // Keep the caption legible when there's no room for the full artwork.
                let mut job = egui::text::LayoutJob::simple(
                    "- Web Download Manager".to_owned(),
                    FontId::proportional(12.0 * scale),
                    text,
                    available,
                );
                job.wrap.max_rows = 1;
                job.wrap.break_anywhere = true;
                let label = paint.layout_job(job);
                paint.galley(pos2(subtitle_x, y - label.size().y / 2.0), label, text);
            }
            #[cfg(not(windows))]
            if allow_input && buttons_left > x {
                let drag = ui.interact(
                    Rect::from_min_max(pos2(x, bar.top()), pos2(buttons_left, bar.bottom())),
                    ui.scope_id().with("caption-drag"),
                    egui::Sense::click_and_drag(),
                );
                if drag.double_clicked() {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::Maximized(
                        !ui.input(|i| i.viewport().maximized.unwrap_or(false)),
                    ));
                } else if drag.drag_started_by(egui::PointerButton::Primary) {
                    ui.ctx().send_viewport_cmd(egui::ViewportCommand::StartDrag);
                }
            }
            #[cfg(not(target_os = "macos"))]
            {
                #[cfg(windows)]
                let (hover, down, maximized) = self.frame.button_state();
                for (i, button) in Button::ALL.into_iter().enumerate() {
                    let rect = Rect::from_min_size(
                        pos2(buttons_left + i as f32 * button_width, row_top),
                        vec2(button_width, bar.bottom() - row_top),
                    );
                    let paint = ui.painter();
                    #[cfg(windows)]
                    let (hovered, pressed) = (hover == Some(button), down == hover);
                    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                    let maximized = ui.input(|i| i.viewport().maximized.unwrap_or(false));
                    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
                    let (hovered, pressed) = if allow_input {
                        let response = ui.interact(
                            rect,
                            ui.scope_id().with(("caption-button", i)),
                            egui::Sense::click(),
                        );
                        let (label, command) = match button {
                            Button::Minimize => ("Minimize", egui::ViewportCommand::Minimized(true)),
                            Button::Maximize if maximized => {
                                ("Restore", egui::ViewportCommand::Maximized(false))
                            }
                            Button::Maximize => ("Maximize", egui::ViewportCommand::Maximized(true)),
                            Button::Close => ("Close", egui::ViewportCommand::Close),
                        };
                        response.widget_info(|| {
                            egui::WidgetInfo::labeled(egui::Role::Button, true, label)
                        });
                        if response.clicked() {
                            ui.ctx().send_viewport_cmd(command);
                        }
                        (response.hovered(), response.is_pointer_button_down_on())
                    } else {
                        (false, false)
                    };
                    let mut ink = text;
                    if hovered {
                        let over = if button == Button::Close {
                            ink = if dark && classic { Color32::BLACK } else { Color32::WHITE };
                            if pressed {
                                Color32::from_rgb(0xb7, 0x13, 0x20)
                            } else {
                                Color32::from_rgb(0xc4, 0x2b, 0x1c)
                            }
                        } else {
                            Color32::from_gray(match (dark, pressed) {
                                (true, true) => 0x5a,
                                (true, false) => 0x4a,
                                (false, true) => 0xd8,
                                (false, false) => 0xe9,
                            })
                        };
                        fill(paint, rect, over);
                    }
                    let center = rect.center();
                    let pt = |x: f32, y: f32| center + vec2(x, y) * scale;
                    let stroke = egui::Stroke::new(scale, ink);
                    match button {
                        Button::Minimize => {
                            paint.line_segment([pt(-5.0, 0.0), pt(5.0, 0.0)], stroke);
                        }
                        Button::Maximize if maximized => {
                            paint.line(
                                [
                                    pt(-2.0, -3.0),
                                    pt(-2.0, -5.0),
                                    pt(5.0, -5.0),
                                    pt(5.0, 2.0),
                                    pt(3.0, 2.0),
                                ]
                                .to_vec(),
                                stroke,
                            );
                            paint.rect_stroke(
                                Rect::from_min_max(pt(-5.0, -3.0), pt(3.0, 5.0)),
                                0.0,
                                stroke,
                                egui::StrokeKind::Middle,
                            );
                        }
                        Button::Maximize => {
                            paint.rect_stroke(
                                Rect::from_min_max(pt(-5.0, -5.0), pt(5.0, 5.0)),
                                0.0,
                                stroke,
                                egui::StrokeKind::Middle,
                            );
                        }
                        Button::Close => {
                            paint.line_segment([pt(-5.0, -5.0), pt(5.0, 5.0)], stroke);
                            paint.line_segment([pt(-5.0, 5.0), pt(5.0, -5.0)], stroke);
                        }
                    }
                }
            }
        }
        view.min.y = bar.bottom();
        view
    }

    /// Thin client-side resize grips around the frameless window edge.
    /// Registered after the body so the strips win over content hits.
    #[cfg(any(target_os = "linux", target_os = "freebsd"))]
    pub(crate) fn resize_edges(&self, ui: &egui::Ui) {
        if ui.input(|i| {
            i.viewport().maximized.unwrap_or(false) || i.viewport().fullscreen == Some(true)
        }) {
            return;
        }
        use egui::viewport::ResizeDirection as RD;
        use egui::CursorIcon as CI;
        let scale = self.scale(ui.ctx());
        let edge = 4.0 * scale;
        let view = ui.max_rect();
        if view.width() < 2.0 * edge || view.height() < 2.0 * edge {
            return;
        }
        let (l, t, r, b) = (view.left(), view.top(), view.right(), view.bottom());
        let corner = edge;
        let zones: [(RD, CI, Rect); 8] = [
            (RD::NorthWest, CI::ResizeNwSe, Rect::from_min_max(pos2(l, t), pos2(l + corner, t + corner))),
            (RD::NorthEast, CI::ResizeNeSw, Rect::from_min_max(pos2(r - corner, t), pos2(r, t + corner))),
            (RD::SouthWest, CI::ResizeNeSw, Rect::from_min_max(pos2(l, b - corner), pos2(l + corner, b))),
            (RD::SouthEast, CI::ResizeNwSe, Rect::from_min_max(pos2(r - corner, b - corner), pos2(r, b))),
            (RD::North, CI::ResizeVertical, Rect::from_min_max(pos2(l + corner, t), pos2(r - corner, t + edge))),
            (RD::South, CI::ResizeVertical, Rect::from_min_max(pos2(l + corner, b - edge), pos2(r - corner, b))),
            (RD::West, CI::ResizeHorizontal, Rect::from_min_max(pos2(l, t + corner), pos2(l + edge, b - corner))),
            (RD::East, CI::ResizeHorizontal, Rect::from_min_max(pos2(r - edge, t + corner), pos2(r, b - corner))),
        ];
        for (direction, cursor, rect) in zones {
            let response = ui
                .interact(
                    rect,
                    ui.scope_id().with(("caption-resize", direction as u8)),
                    egui::Sense::drag(),
                )
                .on_hover_cursor(cursor);
            if response.drag_started_by(egui::PointerButton::Primary) {
                ui.ctx().send_viewport_cmd(egui::ViewportCommand::BeginResize(direction));
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    /// The classic palette must not invert the explicitly themed caption
    /// surfaces: brushed fills pass through untouched, source inks are
    /// transformed exactly once, and unbrushed rects still invert.
    #[test]
    fn classic_dark_keeps_brushed_caption_fill_and_lightens_ink_once() {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        assert!(crate::theme::has_classic_palette(&ctx));
        let input = egui::RawInput {
            system_theme: Some(egui::Theme::Dark),
            ..Default::default()
        };
        let bar = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 30.0));
        let plain = Rect::from_min_size(pos2(0.0, 40.0), vec2(20.0, 10.0));
        let line = [pos2(4.0, 4.0), pos2(12.0, 4.0)];
        let mut out = ctx.run_ui(input, |ui| {
            crate::theme::sync_theme(ui.ctx(), wdm::model::DesktopTheme::System);
            fill(ui.painter(), bar, Color32::from_gray(0x20));
            ui.painter().rect_filled(plain, 0.0, Color32::WHITE);
            ui.painter().line_segment(
                line,
                egui::Stroke::new(1.0, caption_ink(true, true)),
            );
        });
        out.textures_delta.clear();
        let bar_fill = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect == bar => Some(r.fill),
                _ => None,
            })
            .expect("brushed bar rect emitted");
        assert_eq!(bar_fill, Color32::from_gray(0x20));
        let stroke = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::LineSegment { stroke, .. } => Some(stroke.color),
                _ => None,
            })
            .expect("line segment emitted");
        assert!(stroke.r() >= 180, "ink should be light after one transform: {stroke:?}");
        let plain_fill = out
            .shapes
            .iter()
            .find_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.rect == plain => Some(r.fill),
                _ => None,
            })
            .expect("unbrushed sibling rect emitted");
        assert_eq!(plain_fill, Color32::from_gray(31));
    }
}
