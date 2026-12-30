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

//! Scrolling input shared by the shell and in-dialog controls: wheel
//! translation, fractional row accumulation and the interactive half of
//! a Win32 scrollbar (arrow cells, track paging, thumb drag). Painting
//! stays in `win32m::scrollbar*`; this module only computes input.

use eframe::egui;

/// Rows per wheel detent — the SPI_GETWHEELSCROLLLINES default.
pub const WHEEL_LINES: f32 = 3.0;

/// A quick tap can be pressed and released between paints. Dispatch its press
/// in event order, with the modifiers that were active at that moment.
pub(crate) fn pressed_keys(ctx: &egui::Context) -> Vec<(egui::Key, egui::Modifiers)> {
    ctx.input(|i| {
        i.events
            .iter()
            .filter_map(|event| match event {
                egui::Event::Key {
                    key,
                    pressed: true,
                    modifiers,
                    ..
                } => Some((*key, *modifiers)),
                _ => None,
            })
            .collect()
    })
}

/// One frame's wheel input in control units. `rows`: positive scrolls the
/// content up (the view moves down); `px`: positive moves the view right.
/// Both fractional.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Wheel {
    pub rows: f32,
    pub px: f32,
}

/// Sum this frame's `Event::MouseWheel` events when the pointer is inside
/// `rect` on layer `layer`. Hit-testing goes through `layer_id_at` on
/// purpose, NEVER widget hover: a hover-only widget loses the hover search
/// to any click/drag widget registered after it (rows overlay the body), so
/// hover-gated wheels never fire. `layer` should be the caller's own
/// `ui.layer_id()`; a popup or modal above the control zeroes it.
///
/// Line unit: `WHEEL_LINES` rows per detent (px columns at `row_px` each).
/// Page unit: `page_rows` per detent. Point unit (trackpad, points == px
/// under the ppp pin): direct. Shift without Ctrl/Command turns the
/// vertical component sideways; any event with Ctrl or Command is ignored.
pub fn wheel(
    ctx: &egui::Context,
    layer: egui::LayerId,
    rect: egui::Rect,
    row_px: f32,
    page_rows: f32,
) -> Wheel {
    let mut out = Wheel::default();
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else {
        return out;
    };
    if !rect.contains(pos) {
        return out;
    }
    if let Some(l) = ctx.layer_id_at(pos) {
        if l != layer {
            return out;
        }
    }
    ctx.input(|i| {
        for e in &i.events {
            let egui::Event::MouseWheel {
                unit,
                delta,
                modifiers,
                ..
            } = e
            else {
                continue;
            };
            if modifiers.ctrl || modifiers.command {
                continue;
            }
            let shift = modifiers.shift;
            match unit {
                egui::MouseWheelUnit::Line => {
                    if shift {
                        out.px += -delta.y * WHEEL_LINES * row_px;
                    } else {
                        out.rows += -delta.y * WHEEL_LINES;
                    }
                    out.px += -delta.x * WHEEL_LINES * row_px;
                }
                egui::MouseWheelUnit::Page => {
                    if shift {
                        out.px += -delta.y * page_rows * row_px;
                    } else {
                        out.rows += -delta.y * page_rows;
                    }
                    out.px += -delta.x * page_rows * row_px;
                }
                egui::MouseWheelUnit::Point => {
                    if shift {
                        out.px += -delta.y;
                    } else {
                        out.rows += -delta.y / row_px;
                    }
                    out.px += -delta.x;
                }
            }
        }
    });
    out
}

/// Fractional row accumulator: adds to `*rem`, returns the whole part and
/// keeps the fraction, so slow trackpad motion still scrolls once it adds
/// up to a row. Callers reset `*rem` when a clamp stops the movement.
pub fn take_whole(rem: &mut f32, add: f32) -> i32 {
    *rem += add;
    let w = rem.trunc() as i32;
    *rem -= w as f32;
    w
}

/// Interactive half of `win32m::scrollbar`: same rect, no painting
/// (callers repaint with the new offset). `total`/`page`/`offset`/`line`
/// use the caller's scroll units (items or px); `snap` rounds for
/// item-counted bars. Returns `Some(new_offset)`, clamped to
/// `0..=total-page`, only when the user changed it this frame.
///
/// Arrow cells (first/last `arrow` px): press = +/-line, held > 0.4 s
/// repeats every 0.05 s while over the cell. Track outside the thumb:
/// press = +/-page, same repeat, stopping once the thumb reaches the
/// pointer. Thumb: drag, tracking even off the bar, grab offset kept in
/// egui temp data.
#[allow(clippy::too_many_arguments)]
pub fn bar(
    ui: &mut egui::Ui,
    id: egui::Id,
    r: egui::Rect,
    horizontal: bool,
    arrow: f32,
    total: f32,
    page: f32,
    offset: f32,
    line: f32,
    snap: bool,
    edit: bool,
) -> Option<f32> {
    if total <= page || total <= 0.0 {
        return None;
    }
    let ctx = ui.ctx().clone();
    let geo = crate::win32m::bar_geo(r, horizontal, arrow, total, page, offset, edit)?;
    let range = (total - page).max(0.0);
    let finish = |v: f32| {
        let v = v.clamp(0.0, range);
        if snap {
            v.round()
        } else {
            v
        }
    };
    let axis = |p: egui::Pos2| if horizontal { p.x } else { p.y };
    // The track covers the whole bar; the thumb registers after it so it
    // wins where they overlap.
    let track_resp = ui.interact(r, id.with("track"), egui::Sense::click());
    let thumb_resp = ui.interact(geo.thumb, id.with("thumb"), egui::Sense::drag());

    // ---- thumb drag ---------------------------------------------------
    let grab_id = id.with("grab");
    if thumb_resp.drag_started() {
        if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
            let start = axis(geo.thumb.min);
            ctx.data_mut(|d| d.insert_temp(grab_id, axis(p) - start));
        }
    }
    if thumb_resp.dragged() {
        if let Some(p) = ctx.input(|i| i.pointer.interact_pos()) {
            let grab = ctx.data(|d| d.get_temp::<f32>(grab_id)).unwrap_or(0.0);
            let start = axis(p) - grab;
            let frac = if geo.span > 0.0 {
                (start - axis(geo.track.min)) / geo.span
            } else {
                0.0
            };
            return Some(finish(frac * range));
        }
    }
    if thumb_resp.drag_stopped() {
        ctx.data_mut(|d| d.remove::<f32>(grab_id));
    }

    // ---- arrow cells + track, with hold-repeat ------------------------
    let now = ctx.input(|i| i.time);
    let down = ctx.input(|i| i.pointer.primary_down());
    let pressed = ctx.input(|i| i.pointer.primary_pressed());
    let pos = ctx.input(|i| i.pointer.hover_pos());
    // Zone key: 0 = up/left arrow, 1 = down/right arrow, 2 = track before
    // the thumb, 3 = after it. The step sign encodes direction: the first
    // cell scrolls up/left, the last down/right; paging moves the thumb
    // TOWARDS the pointer.
    let zone_of = |p: egui::Pos2| -> Option<(u8, f32)> {
        if geo.first.contains(p) {
            Some((0, -line))
        } else if geo.last.contains(p) {
            Some((1, line))
        } else if geo.track.contains(p) && !geo.thumb.contains(p) {
            if axis(p) < axis(geo.thumb.min) {
                Some((2, -page))
            } else {
                Some((3, page))
            }
        } else {
            None
        }
    };
    // A zone press must BEGIN on the bar: `primary_pressed` is the edge of
    // the physical press and `contains_pointer` is layer-aware, so dragging
    // in with the button already down never starts a press. While held the
    // repeat runs only in the zone that started it: sliding out pauses,
    // sliding back resumes, and no other zone fires from this press.
    let st_id = id.with("zone");
    let mut st: Option<(u8, f64, f64)> = ctx.data(|d| d.get_temp::<(u8, f64, f64)>(st_id));
    let cur = pos.and_then(zone_of);
    // A press inside the thumb kills any track repeat.
    let over_thumb = pos.is_some_and(|p| geo.thumb.contains(p));
    let mut fired: Option<f32> = None;
    if !down {
        if st.is_some() {
            ctx.data_mut(|d| d.remove::<(u8, f64, f64)>(st_id));
            st = None;
        }
    } else if pressed {
        // The START of a press is layer-aware; once started the press owns
        // the bar (Win32 capture), so the continuation tracks raw position.
        if track_resp.contains_pointer() {
            if let Some((key, step)) = cur {
                st = Some((key, now, now));
                fired = Some(offset + step);
            }
        }
    } else if let Some((k, t0, last)) = st {
        // Repeat only while the pointer stays in the starting zone; track
        // zones go dead once the thumb reaches the pointer.
        let live = match cur {
            Some((key, _)) if key == k => !(k >= 2 && over_thumb),
            _ => false,
        };
        if live
            && now - t0 > 0.4 && now - last >= 0.05 {
                let step = cur.map(|(_, step)| step).unwrap_or(0.0);
                st = Some((k, t0, now));
                fired = Some(offset + step);
            }
    }
    if st.is_some() && down {
        // While a press is active the next repeat is at most 50 ms out:
        // pace it on EVERY frame, firing ones included.
        ctx.request_repaint_after(std::time::Duration::from_millis(50));
    }
    if let Some(sv) = st {
        ctx.data_mut(|d| d.insert_temp(st_id, sv));
    }
    fired.map(finish)
}
