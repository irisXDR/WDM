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

//! Dialog controllers, their entry points, and the control-wiring test registry.

pub mod about;
pub mod add_url;
pub mod adv_proxy;
pub mod auth_dlg;
pub mod batch;
pub mod browser_cfg;
pub mod categories;
pub mod columns;
pub mod confirm_del;
pub mod confirm_stop;
pub mod customize_progress;
pub mod download_complete;
pub mod download_limits;
pub mod dup_link;
pub mod enter_address;
pub mod exceptions;
pub mod export_list;
pub mod find;
pub mod font;
pub mod grab_list;
pub mod grabber;
pub mod grabber_dlgs;
pub mod name_mismatch;
pub mod notices;
pub mod options;
pub mod pick_queue;
pub mod prompt;
pub mod properties;
pub mod queues_info;
pub mod scheduler;
pub mod site_conn;
pub mod site_login;
pub mod speed_limiter;
pub mod tips;
pub mod toolbar_customize;
pub mod transfer;
pub mod url_list;
pub mod virus;

pub use about::About;
pub use add_url::{AddUrl, ZipList};
pub use adv_proxy::AdvProxy;
pub use auth_dlg::AuthDlg;
pub use batch::Batch;
pub use categories::CategoriesDlg;
pub use columns::Columns;
pub use confirm_del::ConfirmDel;
pub use confirm_stop::ConfirmStop;
pub use customize_progress::CustomizeProgress;
pub use download_complete::DownloadComplete;
pub use download_limits::{DownloadLimits, ItemSpeedLimit};
pub use dup_link::DupLink;
pub use enter_address::EnterAddress;
pub use exceptions::Exceptions;
pub use export_list::ExportList;
pub use find::Find;
pub use font::open_font;
pub use grab_list::GrabList;
pub use grabber::{open_grabber, GrabExplorer, GrabWizard};
pub use name_mismatch::{NameMismatch, Question};
pub use options::Options;
pub use pick_queue::PickQueue;
pub use prompt::Prompt;
pub use properties::Properties;
pub use queues_info::QueuesInfo;
pub use scheduler::{open_scheduler, Scheduler};
pub use site_conn::SiteConnDlg;
pub use site_login::SiteLoginDlg;
pub use speed_limiter::SpeedLimiter;
pub use tips::{HelpTopic, Tip, TipOfDay, HELP_TOPIC};
pub use toolbar_customize::ToolbarCustomize;
pub use transfer::Transfer;
pub use url_list::UrlList;
pub use virus::Virus;

use std::path::PathBuf;

use wdm::appcore::{AppCore, DupAdd, NewDownload};
use wdm::engine::AuthReq;

use crate::shell::ShellState;

/// (template id, logic name, WIRED) for every ported logic;
/// `tests/parity_dialogs.rs` unions WIRED per template id.
pub fn registry() -> &'static [(u32, &'static str, &'static [i32])] {
    &[
        (100, "about", about::WIRED),
        (105, "tip_of_day", tips::TOD_WIRED),
        (tips::HELP_TOPIC_ID, "help", &[1005, 1079]),
        (130, "add_url", add_url::WIRED),
        (137, "zip_list", add_url::ZIP_WIRED),
        // Options: one logic, eight page templates, WIRED per page.
        (139, "options_general", options::WIRED_GENERAL),
        (140, "options_proxy", options::WIRED_PROXY),
        (141, "options_conn", options::WIRED_CONN),
        (143, "options_saveto", options::WIRED_SAVETO),
        (145, "options_logins", options::WIRED_LOGINS),
        (195, "options_sounds", options::WIRED_SOUNDS),
        (291, "options_downloads", options::WIRED_DOWNLOADS),
        (294, "options_filetypes", options::WIRED_FILETYPES),
        (147, "tip", tips::TIP_WIRED),
        (147, "toolbar_customize", toolbar_customize::WIRED),
        (148, "enter_address", enter_address::WIRED),
        (191, "url_list", url_list::WIRED),
        (191, "export_list", export_list::WIRED),
        (194, "download_limits", download_limits::LIMITS_WIRED),
        (209, "columns", columns::WIRED),
        (228, "grab_list", grab_list::WIRED),
        (279, "auth_dlg", auth_dlg::WIRED),
        (280, "batch", batch::WIRED),
        (286, "download_complete", download_complete::WIRED),
        (298, "dup_link", dup_link::WIRED),
        (310, "prompt", prompt::WIRED),
        (332, "queues_info", queues_info::WIRED),
        (337, "speed_limiter", speed_limiter::WIRED),
        (337, "item_speed_limit", download_limits::ITEM_WIRED),
        (338, "confirm_del", confirm_del::WIRED),
        (338, "confirm_stop", confirm_stop::WIRED),
        (345, "pick_queue", pick_queue::WIRED),
        (367, "customize_progress", customize_progress::WIRED),
        (146, "site_login", site_login::WIRED),
        (204, "categories", categories::WIRED),
        (226, "site_conn", site_conn::WIRED),
        (103, "transfer", transfer::WIRED),
        (135, "properties", properties::WIRED),
        (303, "exceptions", exceptions::WIRED),
        (369, "adv_proxy", adv_proxy::WIRED),
        (494, "virus", virus::WIRED),
        (391, "name_mismatch", name_mismatch::WIRED),
        (391, "question", name_mismatch::WIRED),
        (506, "find", find::WIRED),
        (308, "scheduler", scheduler::WIRED),
        (241, "grabber", grabber::WIRED),
        // Site Grabber wizard + helper dialogs.
        (239, "grabber_wizard", grabber::WIZ_WIRED),
        (257, "grabber_step1", grabber::STEP1_WIRED),
        (259, "grabber_step2", grabber::STEP2_WIRED),
        (264, "grabber_step3", grabber::STEP3_WIRED),
        (240, "grabber_step4", grabber::STEP4_WIRED),
        (244, "grabber_filters", grabber_dlgs::FILTERS_WIRED),
        (245, "grabber_filter", grabber_dlgs::FILTER_WIRED),
        (262, "grabber_settings", grabber_dlgs::SETTINGS_WIRED),
        (268, "grabber_template", grabber_dlgs::TEMPLATE_WIRED),
        (269, "grabber_save", grabber_dlgs::SAVE_WIRED),
        (270, "grabber_load", grabber_dlgs::LOAD_WIRED),
        (271, "grabber_stats", grabber_dlgs::STATS_WIRED),
        (284, "grabber_schedule", grabber_dlgs::SCHEDULE_WIRED),
        // Options → General's browser-integration dialogs.
        (229, "keys", browser_cfg::KEYS_WIRED),
        (340, "panels_players", browser_cfg::PANEL_WIRED),
        (348, "panels_selection", browser_cfg::SEL_WIRED),
        (370, "panel_exceptions", browser_cfg::EXC_WIRED),
        (488, "panel_min_size", browser_cfg::MIN_WIRED),
        (334, "menus_chrome", browser_cfg::MENU_WIRED),
        (335, "menus_firefox", browser_cfg::MENU_WIRED),
        // Notices and input prompts.
        (150, "power_countdown", notices::COUNTDOWN_WIRED),
        (292, "reboot_countdown", notices::REBOOT_WIRED),
        (302, "capture_cancel", notices::CANCEL_WIRED),
        (305, "takeover_notice", notices::TAKEOVER_WIRED),
        (341, "add_file_type", notices::TYPE_WIRED),
        (349, "enter_site", notices::SITE_WIRED),
        (352, "exit_notice", notices::EXIT_WIRED),
    ]
}

fn open(
    sh: &mut ShellState,
    core: &mut AppCore,
    tpl: &'static wdm::layouts::Dlg,
    title: &str,
    logic: Box<dyn crate::dlgrt::DialogLogic>,
) {
    sh.dlgs.open(tpl, title, false, logic, core);
}

/// dlg::confirm_del — "Confirm deletion of downloads".
pub fn open_confirm_del(sh: &mut ShellState, core: &mut AppCore, del_files: bool) {
    let ids = sh.sel_ids.clone();
    open(
        sh,
        core,
        &wdm::layouts::D338,
        "Confirm deletion of downloads",
        Box::new(ConfirmDel::new(del_files, ids)),
    );
}

/// A stop confirmation on the D338 template;
/// `on_yes` runs the stop captured at open time.
pub fn open_confirm_stop(
    sh: &mut ShellState,
    core: &mut AppCore,
    count: usize,
    on_yes: impl Fn(&mut AppCore) + 'static,
) {
    let lang = core.settings.desktop_language;
    open(
        sh,
        core,
        &wdm::layouts::D338,
        crate::language::text(lang, "Stop downloads"),
        Box::new(ConfirmStop::new(count, on_yes)),
    );
}

/// dlg::prompt — generic single-input prompt.
pub fn open_prompt(
    sh: &mut ShellState,
    core: &mut AppCore,
    title: &str,
    label: &str,
    default: &str,
    on_ok: impl Fn(&mut AppCore, String) + 'static,
) {
    open(
        sh,
        core,
        &wdm::layouts::D310,
        title,
        Box::new(Prompt::new(label, default, on_ok)),
    );
}

#[cfg(debug_assertions)]
pub fn open_enter_address(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D148,
        "Enter new address to download",
        Box::new(EnterAddress),
    );
}

/// dlg::tip — one-message notice on the D147 template.
pub fn open_tip(sh: &mut ShellState, core: &mut AppCore, msg: impl Into<String>) {
    open(
        sh,
        core,
        &wdm::layouts::D147,
        "WDM",
        Box::new(Tip::new(msg)),
    );
}

/// dlg::tip_of_day — "Tip of the Day".
pub fn open_tip_of_day(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D105,
        "Tip of the Day",
        Box::new(TipOfDay::new()),
    );
}

pub fn open_help(sh: &mut ShellState, core: &mut AppCore) {
    open_help_topic(sh, core, HelpTopic::Contents);
}

pub fn open_help_topic(sh: &mut ShellState, core: &mut AppCore, topic: HelpTopic) {
    open(sh, core, &HELP_TOPIC, topic.title(), Box::new(topic));
}

/// dlg::name_mismatch — caption "WDM".
pub fn open_name_mismatch(sh: &mut ShellState, core: &mut AppCore, id: u64, cur: &str, srv: &str) {
    open(
        sh,
        core,
        &wdm::layouts::D391,
        "WDM",
        Box::new(NameMismatch::new(id, cur, srv)),
    );
}

/// A Yes/No question in the D391 template.
pub fn open_question(
    sh: &mut ShellState,
    core: &mut AppCore,
    text: &str,
    on_answer: impl FnOnce(&mut AppCore, bool) + 'static,
) {
    open(
        sh,
        core,
        &wdm::layouts::D391,
        "WDM",
        Box::new(Question::new(text, on_answer)),
    );
}

/// dlg::dup_link — "Duplicate download link".
pub fn open_dup_link(sh: &mut ShellState, core: &mut AppCore, add: DupAdd, exist_id: u64) {
    let sel = sh.dup_sel.clone();
    open(
        sh,
        core,
        &wdm::layouts::D298,
        "Duplicate download link",
        Box::new(DupLink::new(add, exist_id, sel)),
    );
}

/// dlg::auth_dlg — title from the AuthReq's proxy flag.
pub fn open_auth(sh: &mut ShellState, core: &mut AppCore, id: u64, req: AuthReq, retry: bool) {
    open(
        sh,
        core,
        &wdm::layouts::D279,
        AuthDlg::title(&req),
        Box::new(AuthDlg::new(id, req, retry)),
    );
}

/// dlg::download_limits — "Download limits".
pub fn open_download_limits(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D194,
        "Download limits",
        Box::new(DownloadLimits),
    );
}

/// dlg::item_speed_limit — "Download speed limit"; no-op if the item
/// vanished (Win32 early-returns before dlgb::open).
pub fn open_item_speed_limit(sh: &mut ShellState, core: &mut AppCore, id: u64) {
    if let Some(l) = ItemSpeedLimit::new(core, id) {
        open(
            sh,
            core,
            &wdm::layouts::D337,
            "Download speed limit",
            Box::new(l),
        );
    }
}

/// dlg::find — "Find file".
pub fn open_find(sh: &mut ShellState, core: &mut AppCore) {
    let (needle, opts, sel) = (sh.find_needle.clone(), sh.find_opts.clone(), sh.sel);
    open(
        sh,
        core,
        &wdm::layouts::D506,
        "Find file",
        Box::new(Find::new(needle, opts, sel)),
    );
}

#[cfg(debug_assertions)]
pub fn open_pick_queue(
    sh: &mut ShellState,
    core: &mut AppCore,
    title: &str,
    on_pick: impl Fn(&mut AppCore, u64, bool) + 'static,
) {
    open(
        sh,
        core,
        &wdm::layouts::D345,
        title,
        Box::new(PickQueue::new(on_pick)),
    );
}

#[cfg(debug_assertions)]
pub fn open_queues_info(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D332,
        "WDM Queues",
        Box::new(QueuesInfo),
    );
}

/// dlg::download_complete_opt — "Download complete"; `show` false =
/// Win32's early return (suppressed by settings, not forced).
pub fn open_download_complete(
    sh: &mut ShellState,
    core: &mut AppCore,
    id: u64,
    path: PathBuf,
    force: bool,
) {
    let l = DownloadComplete::new(core, id, path, force);
    if l.show {
        open(
            sh,
            core,
            &wdm::layouts::D286,
            "Download complete",
            Box::new(l),
        );
    }
}

/// dlg::url_list — "Customize URL List".
pub fn open_url_list(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D191,
        "Customize URL List",
        Box::new(UrlList),
    );
}

pub fn open_toolbar_customize(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D147,
        "Customize Toolbar",
        Box::new(ToolbarCustomize::default()),
    );
}

/// dlg::columns — "Columns".
pub fn open_columns(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D209,
        "Columns",
        Box::new(Columns::new()),
    );
}

/// "WDM - Web Download Manager Configuration", the eight-page property
/// sheet. `tab` preselects a page; open_sc geometry has no edge margins.
pub fn open_options(sh: &mut ShellState, core: &mut AppCore, tab: usize) {
    sh.dlgs.open_edge(
        &options::OPTS,
        "WDM - Web Download Manager Configuration",
        false,
        false,
        Box::new(Options::new(tab)),
        core,
    );
}

/// dlg::customize_progress — "Customize download progress dialog".
pub fn open_customize_progress(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D367,
        "Customize download progress dialog",
        Box::new(CustomizeProgress),
    );
}

/// dlg::export_list — "Export download list".
pub fn open_export_list(sh: &mut ShellState, core: &mut AppCore) {
    let ids = sh.sel_ids.clone();
    open(
        sh,
        core,
        &wdm::layouts::D191,
        "Export download list",
        Box::new(ExportList::new(ids)),
    );
}

/// "Download File Info" (D130). `preset` carries the extension/CLI add
/// context; `None` opens the manual form and checks the clipboard once.
pub fn open_add_url(sh: &mut ShellState, core: &mut AppCore, preset: Option<NewDownload>) {
    // One click, one dialog: interception retries re-deliver the same
    // URL while the first dialog is still unanswered.
    if let Some(p) = &preset {
        if sh.dlgs.raise_add_url(&p.url) {
            return;
        }
    }
    let preset_is_manual = preset.is_none();
    let mut logic = AddUrl::new(preset);
    if preset_is_manual {
        let text = sh.clipboard_text();
        if let Some(url) = wdm::appcore::add::clipboard_download_url(&text) {
            logic = logic.with_prefill_url(url);
        }
    }
    open(
        sh,
        core,
        &wdm::layouts::D130,
        "Download File Info",
        Box::new(logic),
    );
}

pub fn open_batch(sh: &mut ShellState, core: &mut AppCore) {
    open(
        sh,
        core,
        &wdm::layouts::D280,
        "Batch download",
        Box::new(Batch),
    );
}

/// dlg::grab_list — "Download All Links with WDM" (D228).
pub fn open_grab_list(
    sh: &mut ShellState,
    core: &mut AppCore,
    urls: Vec<String>,
    descriptions: std::collections::HashMap<String, String>,
    referer: Option<String>,
    page: Option<String>,
    meta: wdm::appcore::AddMeta,
) {
    open(
        sh,
        core,
        &grab_list::LAYOUT,
        "Download All Links with WDM",
        Box::new(GrabList::new(urls, referer, page, meta).with_descriptions(descriptions)),
    );
}
/// D305 "WDM could not take over the download".
pub fn open_takeover_notice(sh: &mut ShellState, core: &mut AppCore, text: String) {
    open(
        sh,
        core,
        &wdm::layouts::D305,
        "WDM could not take over the download",
        Box::new(notices::TakeoverNotice::new(text)),
    );
}

/// D352 "Exit WDM": "Saving settings..." while the core saves and exits.
pub fn open_exit(sh: &mut ShellState, core: &mut AppCore) {
    if sh.dlgs.is_open(352) {
        return;
    }
    sh.persist_window(core);
    open(
        sh,
        core,
        &wdm::layouts::D352,
        "Exit WDM",
        Box::new(notices::ExitDlg::default()),
    );
}

/// The ported dialogs the dev gallery opens without extra args;
/// `logic_for` and `registry()` are the parity test's two sources.
pub fn logic_for(id: u32) -> Option<Box<dyn crate::dlgrt::DialogLogic>> {
    match id {
        100 => Some(Box::new(About::default())),
        105 => Some(Box::new(TipOfDay::new())),
        130 => Some(Box::new(AddUrl::new(None))),
        137 => Some(Box::new(ZipList::new(String::new(), Ok(vec![])))),
        147 => Some(Box::new(ToolbarCustomize::default())),
        148 => Some(Box::new(EnterAddress)),
        191 => Some(Box::new(UrlList)),
        194 => Some(Box::new(DownloadLimits)),
        209 => Some(Box::new(Columns::new())),
        228 => Some(Box::new(GrabList::new(
            vec![],
            None,
            None,
            Default::default(),
        ))),
        280 => Some(Box::new(Batch)),
        310 => Some(Box::new(Prompt::new("Input", "", |_, _| {}))),
        332 => Some(Box::new(QueuesInfo)),
        337 => Some(Box::new(SpeedLimiter)),
        345 => Some(Box::new(PickQueue::new(|_, _, _| {}))),
        367 => Some(Box::new(CustomizeProgress)),
        146 => Some(Box::new(SiteLoginDlg::new_direct(None))),
        204 => Some(Box::new(CategoriesDlg::new_direct(
            usize::MAX,
            std::rc::Rc::new(|t| rfd::FileDialog::new().set_title(t).pick_folder()),
        ))),
        135 => Some(Box::new(Properties::new(0, std::rc::Rc::new(|_| None)))),
        226 => Some(Box::new(SiteConnDlg::new_direct())),
        303 => Some(Box::new(Exceptions::new())),
        369 => Some(Box::new(AdvProxy::new_direct())),
        229 => Some(Box::new(browser_cfg::KeysDlg::new_direct())),
        370 => Some(Box::new(browser_cfg::ExceptionsDlg::new_direct())),
        488 => Some(Box::new(browser_cfg::MinSizeDlg::new_direct())),
        244 => Some(Box::new(grabber_dlgs::FiltersDlg::new_direct(true))),
        245 => Some(Box::new(grabber_dlgs::FilterDlg::new_direct())),
        262 => Some(Box::new(grabber_dlgs::GrabSettings)),
        268 => Some(Box::new(grabber_dlgs::TemplateName::new_direct())),
        269 => Some(Box::new(grabber_dlgs::SaveProject::new_direct())),
        270 => Some(Box::new(grabber_dlgs::LoadProject::new_direct())),
        271 => Some(Box::new(grabber_dlgs::Stats::new_direct())),
        494 => Some(Box::new(Virus)),
        302 => Some(Box::new(notices::CaptureCancel::new(
            "example.com".into(),
            "https://example.com/file.zip".into(),
        ))),
        305 => Some(Box::new(notices::TakeoverNotice::new(String::new()))),
        341 => Some(Box::new(notices::Input::file_type(|_, _| {}))),
        349 => Some(Box::new(notices::Input::site(|_, _| {}))),
        _ => None,
    }
}
