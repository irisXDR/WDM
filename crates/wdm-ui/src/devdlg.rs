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

//! `WDM_DEV_OPEN_DLG=<name>[:arg]`: open one dialog in the real app on the
//! first frame, with the same names, arguments and sample data as the old
//! Win32 `--dlg` switch. Debug builds only.

use wdm::appcore::AppCore;
use wdm::model::{self, DownloadItem};

use crate::dialogs;
use crate::shell::ShellState;

/// A fake in-flight download for dialog previews.
pub fn sample_item() -> DownloadItem {
    let mut it = DownloadItem::new(
        u64::MAX,
        "https://cdn02.thehyperx.de/download/1HvYrtoCl".into(),
        std::env::temp_dir(),
        "General".into(),
    );
    it.filename = "1HvYrtoCl".into();
    it.total = Some(3_470_000_000);
    it.downloaded = 1_180_000_000;
    it.resumable = true;
    it.state = model::DLState::Downloading;
    it.status = "Receiving data...".into();
    it.added = 0;
    it.last_try = None;
    it.tries = 1;
    it.speed = 11_670_000;
    let n = 8u64;
    let per = it.total.unwrap() / n;
    let phases = [
        model::seg_phase::DONE,
        model::seg_phase::RECEIVING,
        model::seg_phase::RECEIVING,
        model::seg_phase::SEND_GET,
        model::seg_phase::RECEIVING,
        model::seg_phase::WAIT_RESP,
        model::seg_phase::RECEIVING,
        model::seg_phase::CONNECT,
    ];
    for i in 0..n {
        let s = i * per;
        it.segments.push(model::Segment {
            start: s,
            end: if i == n - 1 {
                it.total.unwrap()
            } else {
                s + per
            },
            pos: s + per * (30 + i * 7 % 55) / 100,
            phase: phases[i as usize],
        });
    }
    it
}

fn push_sample(core: &mut AppCore) {
    if !core.items.iter().any(|i| i.id == u64::MAX) {
        core.items.push(sample_item());
    }
}

/// Open `spec` (`name` or `name:arg`). Unknown names are ignored.
pub fn open(sh: &mut ShellState, core: &mut AppCore, spec: &str) {
    let (name, arg) = spec.split_once(':').unwrap_or((spec, ""));
    let num = arg.parse::<usize>().ok();
    match name {
        "about" => crate::effects::open_about(sh, core),
        "add_url" => dialogs::open_add_url(
            sh,
            core,
            Some(wdm::appcore::NewDownload {
                url: "https://example.com/packages/wdm-1.0.0-setup.exe".into(),
                referer: None,
                filename: None,
                start: true,
                meta: wdm::appcore::AddMeta::default(),
                ..Default::default()
            }),
        ),
        "enter_address" => dialogs::open_enter_address(sh, core),
        "batch" => dialogs::open_batch(sh, core),
        "grabber" => dialogs::grabber::open_grabber(sh, core),
        // The grabber window with sample results, or a wizard step
        // (`grabber_step:<1-4>`, `<n>a` = Advanced open).
        "grabber_window" => {
            let logic = dialogs::grabber::explorer_demo(core);
            sh.dlgs.open(
                &wdm::layouts::D241,
                "WDM Site Grabber",
                false,
                Box::new(logic),
                core,
            );
        }
        "grabber_step" => {
            let logic = dialogs::grabber::wizard_at(core, arg);
            sh.dlgs.open(
                &wdm::layouts::D239,
                "WDM Site Grabber",
                false,
                Box::new(logic),
                core,
            );
        }
        "find" => dialogs::open_find(sh, core),
        "scheduler" => dialogs::open_scheduler(sh, core, num.unwrap_or(0), None),
        "speed_limiter" => crate::effects::open_speed_limiter(sh, core),
        "options" => dialogs::open_options(sh, core, num.unwrap_or(0)),
        "columns" => dialogs::open_columns(sh, core),
        "toolbar_customize" => dialogs::open_toolbar_customize(sh, core),
        "url_list" => dialogs::open_url_list(sh, core),
        "export_list" => dialogs::open_export_list(sh, core),
        "help" => dialogs::open_help(sh, core),
        "tip_of_day" => dialogs::open_tip_of_day(sh, core),
        "properties" => {
            push_sample(core);
            sh.dlgs.open(
                &wdm::layouts::D135,
                "File Properties",
                false,
                Box::new(dialogs::Properties::new(
                    u64::MAX,
                    std::rc::Rc::new(|_| None),
                )),
                core,
            );
        }
        "download_complete" => {
            core.settings.show_complete_dialog = true;
            push_sample(core);
            dialogs::open_download_complete(
                sh,
                core,
                u64::MAX,
                std::env::temp_dir().join("1HvYrtoCl.bin"),
                false,
            );
        }
        "transfer" => {
            push_sample(core);
            sh.dlgs.open(
                &wdm::layouts::D103,
                "Download progress",
                false,
                Box::new(dialogs::Transfer::new(u64::MAX, num.unwrap_or(0))),
                core,
            );
        }
        "name_mismatch" => {
            push_sample(core);
            dialogs::open_name_mismatch(sh, core, u64::MAX, "report_final.zip", "setup.exe");
        }
        "confirm_del" => {
            push_sample(core);
            sh.sel_ids = vec![u64::MAX];
            dialogs::open_confirm_del(sh, core, arg == "files");
        }
        "prompt" => {
            dialogs::open_prompt(sh, core, "WDM", "Enter a value:", "sample text", |_, _| {})
        }
        "max_conn" => crate::effects::open_max_conn(sh, core),
        "dup_link" => {
            push_sample(core);
            dialogs::open_dup_link(
                sh,
                core,
                wdm::appcore::DupAdd {
                    url: "https://example.com/packages/wdm-1.0.0-setup.exe".into(),
                    referer: None,
                    start: true,
                    filename: None,
                    save_dir: None,
                    desc: None,
                    auto_name: true,
                    checksum: None,
                    meta: Default::default(),
                    ..Default::default()
                },
                u64::MAX,
            );
        }
        "auth_dlg" => {
            push_sample(core);
            if core.settings.site_logins.is_empty() {
                core.settings.site_logins.push(model::SiteLogin {
                    host: "files.example.com".into(),
                    user: "demo".into(),
                    pass: "secret".into(),
                    path: "/".into(),
                });
            }
            dialogs::open_auth(
                sh,
                core,
                u64::MAX,
                wdm::engine::AuthReq {
                    host: "files.example.com".into(),
                    realm: "wdm-test".into(),
                    proxy: arg == "proxy",
                },
                arg == "retry",
            );
        }
        "customize_progress" => dialogs::open_customize_progress(sh, core),
        "queues_info" => dialogs::open_queues_info(sh, core),
        "pick_queue" => dialogs::open_pick_queue(sh, core, "Add to queue", |_, _, _| {}),
        "item_speed" => {
            push_sample(core);
            dialogs::open_item_speed_limit(sh, core, u64::MAX);
        }
        "font" => dialogs::open_font(sh, core),
        // Options -> General's browser-integration sheets.
        "browser_menus" => {
            sh.dlgs.open(
                &dialogs::browser_cfg::MENUS,
                dialogs::browser_cfg::MENUS.cap,
                false,
                Box::new(dialogs::browser_cfg::MenusDlg::new_direct()),
                core,
            );
        }
        "browser_panels" => {
            sh.dlgs.open(
                &dialogs::browser_cfg::PANELS,
                dialogs::browser_cfg::PANELS.cap,
                false,
                Box::new(dialogs::browser_cfg::PanelsDlg::new_direct()),
                core,
            );
        }
        // Any ported template with its own logic: `tpl:369` etc.
        "tpl" => {
            let id = num.unwrap_or(0) as u32;
            match (wdm::layouts::get(id), dialogs::logic_for(id)) {
                (Some(tpl), Some(logic)) => {
                    sh.dlgs.open(tpl, tpl.cap, false, logic, core);
                }
                _ => eprintln!("WDM_DEV_OPEN_DLG: no ported template {id}"),
            }
        }
        _ => eprintln!("WDM_DEV_OPEN_DLG: unknown dialog '{name}'"),
    }
}
