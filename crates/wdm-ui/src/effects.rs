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

//! Dispatches AppCore effects to desktop dialogs, notifications and windows.

use wdm::appcore::{AppCore, Effect};
use wdm::platform;

use crate::dialogs;
use crate::shell::{ShellState, StubBody, StubWin};

/// The real About dialog (D100), platform opener wired in.
pub fn open_about(sh: &mut ShellState, core: &mut AppCore) {
    sh.dlgs.open(
        &wdm::layouts::D100,
        "About Web Download Manager",
        false,
        Box::new(dialogs::About {
            open_url: platform::sys::open_url,
        }),
        core,
    );
}

/// The real Speed Limiter dialog (D337).
pub fn open_speed_limiter(sh: &mut ShellState, core: &mut AppCore) {
    sh.dlgs.open(
        &wdm::layouts::D337,
        "Speed Limiter settings",
        false,
        Box::new(dialogs::SpeedLimiter),
        core,
    );
}

/// Open the connection-limit editor directly in the debug gallery.
#[cfg(debug_assertions)]
pub fn open_max_conn(sh: &mut ShellState, core: &mut AppCore) {
    sh.dlgs.open(
        &wdm::layouts::D226,
        "Max. connections number for a server",
        false,
        Box::new(dialogs::SiteConnDlg::new_direct()),
        core,
    );
}

/// Drain `core.take_effects()` into shell actions, once per frame in
/// effect order.
pub fn apply(sh: &mut ShellState, core: &mut AppCore, effects: Vec<Effect>) {
    for e in effects {
        apply_one(sh, core, e);
    }
}

fn apply_one(sh: &mut ShellState, core: &mut AppCore, e: Effect) {
    match e {
        // Pure view effects: the list and tree read the core every frame,
        // so only the selection needs cleaning up.
        Effect::ListChanged | Effect::RowChanged(_) | Effect::TreeChanged => {
            sh.sel_ids
                .retain(|id| core.items.iter().any(|i| i.id == *id));
        }
        Effect::StatusChanged => {}
        Effect::SelectRow(id) => {
            if core
                .item(id)
                .is_some_and(|it| !core.item_visible(sh.sel, it))
            {
                sh.sel = wdm::appcore::Sel::All;
            }
            sh.anchor = Some(id);
            sh.sel_ids = vec![id];
            sh.scroll_to = Some(id);
        }
        Effect::ShowWindow => {
            core.window_visible = true;
            sh.show_window = true;
        }
        Effect::Exit => {
            sh.persist_window(core);
            sh.exit_requested = true;
        }
        // Notifications go through the platform seam; a false answer
        // (NullPlatform, headless, no dbus) falls back to the stub notice.
        Effect::Notify { title, text } => {
            let toasted = sh.platform.notify(&title, &text);
            if !toasted {
                sh.stubs.push(StubWin {
                    title: title.to_string(),
                    body: StubBody::Info(text),
                    open: true,
                });
            }
        }
        Effect::UpdateAvailable {
            version,
            signed_installer,
        } => {
            let message = if signed_installer {
                "WDM {version} is available. Download the signed Windows installer?"
            } else {
                "WDM {version} is available. Open the release downloads?"
            };
            let text = crate::language::text(core.settings.desktop_language, message)
                .replace("{version}", &version);
            dialogs::open_question(sh, core, &text, move |core, yes| {
                if yes {
                    if signed_installer {
                        core.download_signed_update(&version);
                    } else {
                        core.platform()
                            .open_url("https://github.com/irisXDR/WDM/releases/latest");
                    }
                }
            });
        }
        Effect::UpdateReady(version) => {
            let text = crate::language::text(
                core.settings.desktop_language,
                "The WDM {version} installer has been verified. Run it now?",
            )
            .replace("{version}", &version);
            dialogs::open_question(sh, core, &text, move |core, yes| {
                core.install_signed_update(&version, yes);
            });
        }
        Effect::Tip(text) => dialogs::open_tip(sh, core, text),
        // Dialogs: real logic where ported, else a labelled stub of the
        // real template.
        Effect::ShowAddDialog(nd) => dialogs::open_add_url(sh, core, Some(nd)),
        Effect::ShowGrabList {
            urls,
            descriptions,
            referer,
            page,
            meta,
        } => dialogs::open_grab_list(sh, core, urls, descriptions, referer, page, meta),
        // The Scheduler window (D308) on a tab with the queue preselected.
        Effect::SchedulerQueue { tab, queue } => dialogs::open_scheduler(sh, core, tab, queue),
        Effect::ShowProgress(id) => {
            crate::guitrace::cp("effects: ShowProgress enter");
            if core.item(id).is_some() && !sh.dlgs.has_transfer(id) {
                crate::guitrace::cp("effects: ShowProgress opening D103");
                sh.dlgs.open(
                    &wdm::layouts::D103,
                    "Download progress",
                    false,
                    Box::new(dialogs::Transfer::new(id, 0)),
                    core,
                );
            }
        }
        Effect::DupPrompt { add, exist_id } => dialogs::open_dup_link(sh, core, add, exist_id),
        Effect::NameMismatch {
            id,
            current,
            server,
        } => dialogs::open_name_mismatch(sh, core, id, &current, &server),
        Effect::DownloadComplete { id, path, force } => {
            dialogs::open_download_complete(sh, core, id, path, force)
        }
        Effect::AuthPrompt { id, req, retry } => dialogs::open_auth(sh, core, id, req, retry),
        Effect::ConfirmDel { del_files } => dialogs::open_confirm_del(sh, core, del_files),
        Effect::M3uPrompt { id, text, urls } => {
            dialogs::open_question(sh, core, &text, move |c, yes| c.m3u_answer(id, urls, yes))
        }
        Effect::RestartPrompt { id, text } => {
            dialogs::open_question(sh, core, &text, move |c, yes| c.restart_answer(id, yes))
        }
        Effect::PowerCountdown {
            action,
            force,
            exit_after,
            text,
        } => dialogs::notices::open_power_countdown(sh, core, action, force, exit_after, text),
        Effect::TakeoverFailed(text) => dialogs::open_takeover_notice(sh, core, text),
    }
}

/// Render notice windows and the font picker.
pub fn draw_stubs(ctx: &egui::Context, sh: &mut ShellState, core: &mut AppCore) {
    let mut removed: Vec<usize> = vec![];
    for (i, s) in sh.stubs.iter_mut().enumerate() {
        let mut open = s.open;
        let title = s.title.clone();
        let mut close = false;
        egui::Window::new(&title)
            .id(egui::Id::unique(("stub", i, &title)))
            .collapsible(false)
            .resizable(false)
            .open(&mut open)
            .show(ctx, |ui| match &mut s.body {
                StubBody::Info(text) => {
                    ui.label(text.clone());
                    ui.add_space(6.0);
                    if ui.button("Close").clicked() {
                        close = true;
                    }
                }
                StubBody::Font(pick) => {
                    use crate::dialogs::font::Act as FAct;
                    match crate::dialogs::font::draw(ui, pick) {
                        FAct::Keep => {}
                        FAct::Close => close = true,
                        FAct::Commit {
                            name,
                            pt,
                            style,
                            script,
                        } => {
                            // Persist then apply; a failed face lookup keeps
                            // the old typeface but the name still saves.
                            core.settings.font_name = name.clone();
                            core.settings.font_size_pt = pt;
                            core.settings.font_style = style;
                            core.settings.font_script = script;
                            crate::theme::apply_ui_font(
                                ctx,
                                &name,
                                &core.settings.font_style,
                                pt as f32,
                            );
                            core.save_state();
                            close = true;
                        }
                    }
                }
            });
        s.open = open && !close;
        if !s.open {
            removed.push(i);
        }
    }
    for i in removed.into_iter().rev() {
        sh.stubs.remove(i);
    }
}
