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

//! Port of `dlgb::fit_rects`. The Win32 code intends to grow a
//! caption-bearing control whose text would clip, but it measures with
//! `GetTextExtentPoint32W(dc, text, -1, ..)`: a count of -1 is rejected,
//! the size stays 0, and no control is ever widened. The live dialogs
//! therefore keep every template rect as authored, and so does this port
//! (widening here moved wrap points and hit areas away from the reference
//! shell's).

use eframe::egui;
use wdm::layouts::Dlg;

/// The caption text Win32 would draw: `<`/`>` markup is stripped and `&`
/// (the mnemonic marker) is removed.
pub fn drawn_caption(t: &str) -> String {
    let mut out = String::new();
    let mut tag = false;
    for ch in t.chars() {
        match ch {
            '<' => tag = true,
            '>' => tag = false,
            _ if !tag => out.push(ch),
            _ => {}
        }
    }
    out.trim().replace('&', "").trim().to_string()
}

/// Fitted control rects in dialog-space points, parallel to `Dlg::ctls`;
/// `None` where the control is not created (x<0, y<-10, w<=0 or h<=0).
/// `sheet` selects MS Shell Dlg units for a property-sheet page.
pub fn fit_rects_units(
    ctx: &egui::Context,
    tpl: &Dlg,
    font: egui::FontId,
    sheet: bool,
) -> Vec<Option<egui::Rect>> {
    let _ = (ctx, font);
    let mut rects: Vec<Option<egui::Rect>> = Vec::with_capacity(tpl.ctls.len());
    for c in tpl.ctls {
        if c.x < 0 || c.y < -10 || c.w <= 0 || c.h <= 0 {
            rects.push(None);
            continue;
        }
        rects.push(Some(unit_rect(c.x, c.y, c.w, c.h, sheet)));
    }
    rects
}

pub(super) fn unit_rect(x: i32, y: i32, w: i32, h: i32, sheet: bool) -> egui::Rect {
    let (dx, dy): (fn(i32) -> i32, fn(i32) -> i32) = if sheet {
        (super::du_sheet_px_x, super::du_sheet_px_y)
    } else {
        (super::du_px_x, super::du_px_y)
    };
    egui::Rect::from_min_max(
        egui::pos2(dx(x) as f32, dy(y) as f32),
        egui::pos2(dx(x + w) as f32, dy(y + h) as f32),
    )
}
