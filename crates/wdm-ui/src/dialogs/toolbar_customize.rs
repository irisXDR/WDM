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

//! Customize toolbar (D147 variant) — dlg.rs `toolbar_customize`
//! (4780-4846): a checkbox per TOOLBAR button (raw_mk'd BS_AUTOCHECKBOX
//! rows → `spawn_ctl` AutoCheck; ids 0xA000+i aren't template controls
//! so they stay out of WIRED), OK writes `settings.toolbar_show`.
//!
//! Rows carry the button's own label ("Add URL", "Resume"…). The Win32
//! shell printed `format!("{:?}", c)` of its Cmd enum, so users saw
//! code names like "AddUrl" / "StopDl". egui reads toolbar_show live at
//! render (apply_toolbar_visibility is a no-op).

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use crate::toolbar::{BUILTIN_SKINS, TOOLBAR};
use wdm::appcore::AppCore;
use wdm::layouts::K;
use wdm::model::ToolbarSkin;

pub const TEMPLATE: u32 = 147;
pub const WIRED: &[i32] = &[1203, 1088, 1051, 1163, 1202];

/// raw_mk's first checkbox id — 0xA000 + button index.
pub const CHECK_BASE: i32 = 0xA000;

const SKIN: i32 = 0xb100;
const BROWSE: i32 = 0xb101;

const UP: i32 = CHECK_BASE + 100;
const DOWN: i32 = CHECK_BASE + 200;

#[derive(Default)]
pub struct ToolbarCustomize {
    order: Vec<i32>,
    artwork: Vec<std::path::PathBuf>,
}

impl ToolbarCustomize {
    fn artwork_choices(&mut self, d: &mut DlgCtx, core: &AppCore, selected: &ToolbarSkin) {
        self.artwork = core.toolbar_artwork();
        let choice = if let ToolbarSkin::Png(path) = selected {
            let index = self
                .artwork
                .iter()
                .position(|candidate| candidate == path)
                .unwrap_or_else(|| {
                    self.artwork.push(path.clone());
                    self.artwork.len() - 1
                });
            index + BUILTIN_SKINS.len()
        } else {
            BUILTIN_SKINS
                .iter()
                .position(|(_, skin)| skin == selected)
                .unwrap_or(0)
        };
        d.combo_clear(SKIN);
        for (title, _) in BUILTIN_SKINS {
            d.combo_add(
                SKIN,
                crate::language::text(core.settings.desktop_language, title),
            );
        }
        for path in &self.artwork {
            d.combo_add(
                SKIN,
                &path.file_stem().unwrap_or_default().to_string_lossy(),
            );
        }
        d.combo_sel(SKIN, choice as i32);
    }

    fn arrange(&self, d: &mut DlgCtx) {
        for (row, &id) in self.order.iter().enumerate() {
            let y = 6 + row as i32 * 14;
            d.move_ctl(0, CHECK_BASE + id, 14, y, 112, 12);
            d.move_ctl(0, UP + id, 128, y, 31, 13);
            d.move_ctl(0, DOWN + id, 163, y, 40, 13);
            d.enable(UP + id, row > 0);
            d.enable(DOWN + id, row + 1 < self.order.len());
        }
    }
}

impl DialogLogic for ToolbarCustomize {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        d.set_title("Customize Toolbar");
        self.order = crate::list::norm_col_order(&core.settings.toolbar_order, TOOLBAR.len());
        let n = TOOLBAR.len() as i32;
        d.show(1203, false);
        d.show(1088, false);
        d.show(1051, false);
        d.set_txt(1163, "OK");
        d.set_txt(1202, "Cancel");
        // Win32 bug (dlg.rs:4792-4816): the check rows spawn from y=6du
        // but the template's 1163/1202 stay at y=37du — rows 2-4 paint
        // over the buttons (the spawned HWNDs are created last → on
        // top). Move the buttons under the rows and size the extra height
        // to cover the button band too.
        let y = 6 + n * 14 + 4;
        d.spawn_ctl(0, K::Text, SKIN - 1, 14, y + 2, 39, 10, 0x50020000);
        d.set_txt(
            SKIN - 1,
            crate::language::text(core.settings.desktop_language, "Artwork"),
        );
        d.spawn_ctl(0, K::ComboList, SKIN, 54, y, 88, 53, 0x50010003);
        self.artwork_choices(d, core, &core.settings.toolbar_skin);
        d.spawn_ctl(0, K::Push, BROWSE, 147, y, 54, 14, 0x50010000);
        d.set_txt(BROWSE, "Import...");
        let btn_y = y + 20;
        d.move_ctl(0, 1163, 18, btn_y, 50, 14);
        d.move_ctl(0, 1202, 144, btn_y, 50, 14);
        d.set_extra_h_du(btn_y + 18 - d.template().h);
        for (i, t) in TOOLBAR.iter().enumerate() {
            d.spawn_ctl(
                0,
                K::AutoCheck,
                CHECK_BASE + i as i32,
                0,
                0,
                112,
                12,
                0x50010000,
            );
            for (base, label) in [(UP, "Up"), (DOWN, "Down")] {
                d.spawn_ctl(0, K::Push, base + i as i32, 0, 0, 31, 13, 0x50010000);
                d.set_txt(base + i as i32, label);
            }
            d.set_txt(CHECK_BASE + i as i32, t.label);
            d.set_chk(
                CHECK_BASE + i as i32,
                core.settings.toolbar_show.get(i).copied().unwrap_or(true),
            );
        }
        self.arrange(d);
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                BROWSE => {
                    if let Some(path) = rfd::FileDialog::new()
                        .set_title("Import toolbar artwork")
                        .add_filter("PNG toolbar strip", &["png"])
                        .pick_file()
                    {
                        let result = crate::toolbar::read_skin_png(&path).and_then(|bytes| {
                            crate::toolbar::strip_icons(&bytes)?;
                            let title = path.file_stem().unwrap_or_default().to_string_lossy();
                            core.install_toolbar_artwork(&title, &bytes)
                        });
                        match result {
                            Ok(installed) => {
                                self.artwork_choices(d, core, &ToolbarSkin::Png(installed))
                            }
                            Err(e) => core.emit(wdm::appcore::Effect::Tip(e)),
                        }
                    }
                }
                1163 => {
                    let index = d.combo_cur(SKIN).max(0) as usize;
                    let skin = if let Some((_, skin)) = BUILTIN_SKINS.get(index) {
                        skin.clone()
                    } else {
                        let Some(path) = self.artwork.get(index - BUILTIN_SKINS.len()) else {
                            return Act::None;
                        };
                        ToolbarSkin::Png(path.clone())
                    };
                    if skin != core.settings.toolbar_skin {
                        if let Err(error) = crate::toolbar::skin_icons(&skin) {
                            core.emit(wdm::appcore::Effect::Tip(error));
                            return Act::None;
                        }
                    }
                    core.settings.toolbar_skin = skin;
                    core.settings.toolbar_order.clone_from(&self.order);
                    core.settings.toolbar_show = (0..TOOLBAR.len())
                        .map(|i| d.chk(CHECK_BASE + i as i32))
                        .collect();
                    core.save_state();
                    return Act::Close;
                }
                1202 => return Act::Close,
                _ => {
                    let (index, step) = if id >= DOWN {
                        (id - DOWN, 1)
                    } else {
                        (id - UP, -1)
                    };
                    if let Some(from) = self.order.iter().position(|&i| i == index) {
                        let to = from as i32 + step;
                        if (0..self.order.len() as i32).contains(&to) {
                            self.order.swap(from, to as usize);
                            self.arrange(d);
                        }
                    }
                }
            }
        }
        Act::None
    }
}
