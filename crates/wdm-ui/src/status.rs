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

//! Main window status-bar layout and rendering.

use eframe::egui::{self, Color32, Pos2, Rect, Vec2};
use wdm::appcore::AppCore;

use crate::shell::ShellState;
use crate::win32m::{self, Geo};
use crate::wintext::{self, Face};

/// Status-bar part widths in raw pixels.
pub const PART_W: [f32; 3] = [200.0, 140.0, 90.0];
const LINE: Color32 = Color32::from_rgb(0xD7, 0xD7, 0xD7);
const GRIP: Color32 = Color32::from_rgb(0xBF, 0xBF, 0xBF);

/// Part right edges relative to the bar's left.
pub fn edges(total: f32) -> Vec<f32> {
    let sum: f32 = PART_W.iter().sum();
    let mut acc = total - sum;
    let mut v = vec![acc];
    for w in &PART_W[..PART_W.len() - 1] {
        acc += w;
        v.push(acc);
    }
    v.push(total);
    v
}

pub fn draw(ui: &mut egui::Ui, g: &Geo, sh: &ShellState, core: &AppCore) {
    let r = g.status;
    // The layout has no status bar: geo leaves it empty.
    if r.height() <= 0.0 {
        return;
    }
    let s = g.s;
    let p = ui.painter_at(g.client);
    p.rect_filled(r, 0.0, win32m::FACE);
    win32m::hline(&p, r.min.x, r.max.x, r.min.y, LINE);
    let face = Face::segoe(g.sys.default_em);
    let ctx = ui.ctx().clone();
    let cell = wintext::height(&ctx, &face);
    let ty = r.min.y + ((r.height() - cell) / 2.0).floor() + 1.0;
    let parts = core.status_text(sh.sel);
    // SBARS_SIZEGRIP hides itself on a maximized parent.
    let maxed = ctx.input(|i| i.viewport().maximized.unwrap_or(false));
    let e = edges(r.width());
    let mut left = 0.0f32;
    for (i, text) in parts.iter().enumerate() {
        let right = e.get(i).copied().unwrap_or(r.width());
        let part = Rect::from_min_max(
            Pos2::new(r.min.x + left, r.min.y),
            Pos2::new(r.min.x + right, r.max.y),
        );
        // Text inset: 2px into part 0, 4px into the rest (at 144dpi).
        let inset = if i == 0 {
            (1.34 * s).round()
        } else {
            (2.67 * s).round()
        };
        // The last part's text stops short of the size grip.
        let clip = if i + 1 == parts.len() && !maxed {
            Rect::from_min_max(
                part.min,
                Pos2::new(part.max.x - (16.67 * s).round(), part.max.y),
            )
        } else {
            part
        };
        // Keep the text bitmap off this part's separator column.
        let clip = Rect::from_min_max(
            clip.min,
            Pos2::new(clip.max.x.min(part.max.x - 1.0), clip.max.y),
        );
        let tp = ui.painter_at(clip.intersect(g.client));
        wintext::paint_on(
            &tp,
            &face,
            Pos2::new(part.min.x + inset, ty),
            text,
            win32m::TEXT,
            win32m::FACE,
        );
        if i + 1 < parts.len() {
            win32m::vline(
                &p,
                part.max.x - 1.0,
                r.min.y + (1.34 * s).round(),
                r.max.y - (0.67 * s).round(),
                LINE,
            );
        }
        left = right;
    }
    // Size grip, only while the window isn't maximized.
    if !maxed {
        let d = (2.0 * s).round(); // 3px dots at 144dpi
        let pitch = (2.67 * s).round(); // 4px
        let right = r.max.x - (1.34 * s).round(); // last dot column ends 2px in
        let bottom = r.max.y - (1.34 * s).round();
        for row in 0..3 {
            for col in 0..=row {
                let x = right - d - pitch * col as f32;
                let y = bottom - d - pitch * (2 - row) as f32;
                win32m::fill(
                    &p,
                    Rect::from_min_size(Pos2::new(x, y), Vec2::splat(d)),
                    GRIP,
                );
            }
        }
    }
}
