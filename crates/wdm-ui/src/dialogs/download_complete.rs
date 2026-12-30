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

//! Download complete (D286). `force` bypasses `show_complete_dialog`:
//! the dup-reuse flow promises the dialog, so the global opt-out does
//! not apply there.
//!
//! OS actions go through `core.platform()`: Open -> open_path, Open with
//! -> open_with (rundll32 on Windows, folder-reveal elsewhere), Open
//! folder -> open_folder on the parent dir.

use std::path::PathBuf;

use crate::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm::appcore::{AppCore, FileKind};
use wdm::util;

pub const TEMPLATE: u32 = 286;
const FILE_ICON: i32 = 65535;
pub const WIRED: &[i32] = &[1301, 1603, 1040, 1607, 1079, 1164, 1639, 1606, FILE_ICON];

fn completion_icon(kind: FileKind) -> &'static [u8] {
    match kind {
        FileKind::Other => include_bytes!("../../../../res/icons/dlg/complete-generic.png"),
        FileKind::Doc => include_bytes!("../../../../res/icons/dlg/complete-document.png"),
        FileKind::Compressed => include_bytes!("../../../../res/icons/dlg/complete-archive.png"),
        FileKind::Program => include_bytes!("../../../../res/icons/dlg/complete-program.png"),
        FileKind::Audio => include_bytes!("../../../../res/icons/dlg/complete-audio.png"),
        FileKind::Video => include_bytes!("../../../../res/icons/dlg/complete-video.png"),
        FileKind::Image => include_bytes!("../../../../res/icons/dlg/complete-image.png"),
    }
}

pub struct DownloadComplete {
    id: u64,
    path: PathBuf,
    /// false when `show_complete_dialog` suppressed the open; the shell
    /// checks it before opening.
    pub show: bool,
}

impl DownloadComplete {
    pub fn new(core: &AppCore, id: u64, path: PathBuf, force: bool) -> Self {
        let show = force || core.settings.show_complete_dialog;
        DownloadComplete { id, path, show }
    }
}

impl DialogLogic for DownloadComplete {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore) {
        let (url, size) = core
            .items
            .iter()
            .find(|i| i.id == self.id)
            .map(|i| (i.url.clone(), i.total))
            .unwrap_or_default();
        let saved = &self.path;
        // Header: filename, then a human-readable size.
        let fname = saved
            .file_name()
            .map(|f| f.to_string_lossy().into_owned())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| util::filename_from_url(&url));
        // Classify the saved name, which can differ from the URL or list row.
        if let Some(ctl) = d.template().ctls.iter().find(|c| c.id == FILE_ICON) {
            let side = crate::dlgrt::du_px_x(ctl.w)
                .min(crate::dlgrt::du_px_y(ctl.h))
                .max(1) as u32;
            if let Ok(image) = image::load_from_memory(completion_icon(FileKind::for_filename(&fname))) {
                let side = side.min(image.width());
                let rgba = image
                    .resize_exact(side, side, image::imageops::FilterType::Triangle)
                    .into_rgba8();
                d.set_icon_image(FILE_ICON, rgba.width(), rgba.height(), rgba.into_raw());
            }
        }
        d.set_txt(
            1301,
            &match size {
                Some(s) => format!("{}\n{} downloaded successfully.", fname, util::fmt_bytes(s)),
                None => format!("{}\nDownloaded successfully.", fname),
            },
        );
        d.set_txt(1603, &url);
        d.set_txt(1040, &saved.to_string_lossy());
    }

    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act {
        if let DEvent::Cmd { id, .. } = ev {
            match id {
                1079 => return Act::Close,
                1164 => {
                    // ShellExecute, not `cmd /c start`: a `&` in the
                    // filename would break out into a second command.
                    core.platform().open_path(&self.path);
                    return Act::Close;
                }
                1639 => {
                    // rundll32 OpenAs_RunDLL on Windows; elsewhere a
                    // folder reveal.
                    core.platform().open_with(&self.path);
                }
                1606 => {
                    if let Some(dir) = self.path.parent() {
                        core.platform().open_folder(dir);
                    }
                    return Act::Close;
                }
                1607
                    if d.chk(1607) => {
                        core.settings.show_complete_dialog = false;
                        core.save_state();
                    }
                _ => {}
            }
        }
        Act::None
    }
}
