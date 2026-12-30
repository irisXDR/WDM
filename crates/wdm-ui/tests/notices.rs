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

//! Power countdowns (D150 / D292), the
//! capture-cancel offer (D302), the takeover notice (D305),
//! the exit notice (D352) and the one-field inputs
//! (D341 / D349). MemPersist + RecordingPlatform: nothing powers off,
//! no real data dir.

use std::sync::Arc;

use wdm::appcore::{AppCore, Effect, MemPersist, NullPlatform, RecordingPlatform};
use wdm::engine::Engine;
use wdm::model::{Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::dialogs::notices::{self as n, PowerCountdown};
use wdm_ui::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};
use wdm_ui::effects;
use wdm_ui::shell::ShellState;

fn core_with(platform: Box<dyn wdm::appcore::Platform>) -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_notices_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    st.file_types = vec!["zip".into()];
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        st,
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        platform,
        Box::new(Arc::new(MemPersist::new())),
    )
}

fn core() -> AppCore {
    core_with(Box::new(NullPlatform))
}

fn cmd(id: i32) -> DEvent {
    DEvent::cmd(id)
}

fn has_exit(core: &mut AppCore) -> bool {
    core.take_effects()
        .iter()
        .any(|e| matches!(e, Effect::Exit))
}

#[test]
fn contact_support_opens_an_editable_local_report() {
    let platform = Arc::new(RecordingPlatform::new(0));
    let mut core = core_with(Box::new(platform.clone()));
    let mut shell = ShellState::new(Box::new(NullPlatform));
    wdm_ui::cmd::dispatch(&mut shell, &mut core, wdm_ui::cmd::Cmd::ContactSupport);
    let dialog = shell.dlgs.top().unwrap();
    assert_eq!(dialog.title, "Report a problem");
    assert!(dialog.ctx.txt(101).starts_with("WDM "));
    let uid = dialog.uid;
    shell
        .dlgs
        .stack_test_mut(uid)
        .set_txt(101, "Details to copy into my issue");
    shell.dlgs.send_event(uid, cmd(102), &mut core);
    assert_eq!(
        platform.recorded(),
        ["open_url:https://github.com/irisXDR/WDM/issues"]
    );
    assert_eq!(
        shell.dlgs.top().unwrap().ctx.txt(101),
        "Details to copy into my issue"
    );
}

#[test]
fn shutdown_countdown_now_cancel_and_expiry() {
    let rec = Arc::new(RecordingPlatform::new(0));
    let mut core = core_with(Box::new(rec.clone()));
    let text = "Web Download Manager has finished queue processing. According to scheduler settings your computer will hibernate.";

    let mut c = PowerCountdown::new(3, false, false, text.into());
    let mut d = DlgCtx::new(&wdm::layouts::D150);
    c.init(&mut d, &mut core);
    assert_eq!(d.txt(1263), text);
    assert_eq!(d.txt(1170), "Hibernate now");
    assert_eq!(n::countdown_face(3).0, "Hibernate");
    assert!(matches!(c.event(&mut d, &mut core, cmd(1170)), Act::Close));
    assert_eq!(rec.recorded(), vec!["suspend:true"]);

    // Cancel keeps the computer on; with "exit when done" WDM exits.
    let mut c = PowerCountdown::new(0, true, true, text.into());
    let mut d = DlgCtx::new(&wdm::layouts::D150);
    c.init(&mut d, &mut core);
    assert_eq!(d.txt(1170), "Shut down now");
    core.take_effects();
    assert!(matches!(c.event(&mut d, &mut core, cmd(2)), Act::Close));
    assert_eq!(
        rec.recorded(),
        vec!["suspend:true"],
        "cancel: no power action"
    );
    assert!(has_exit(&mut core));

    // Running out performs it (forced shut down), after saving.
    let mut c = PowerCountdown::new(0, true, false, text.into()).with_secs(0);
    let mut d = DlgCtx::new(&wdm::layouts::D150);
    c.init(&mut d, &mut core);
    assert!(matches!(c.tick(&mut d, &mut core), Act::Close));
    assert_eq!(rec.recorded(), vec!["suspend:true", "shutdown:true"]);
    assert!(!has_exit(&mut core), "no exit unless asked");
}

#[test]
fn reboot_countdown_counts_and_stops() {
    let rec = Arc::new(RecordingPlatform::new(0));
    let mut core = core_with(Box::new(rec.clone()));
    let mut c = PowerCountdown::new(1, false, false, String::new());
    let mut d = DlgCtx::new(&wdm::layouts::D292);
    c.init(&mut d, &mut core);
    assert_eq!(d.txt(1628), "Rebooting in 15 seconds");
    assert!(
        matches!(c.tick(&mut d, &mut core), Act::None),
        "still counting"
    );
    assert!(matches!(c.event(&mut d, &mut core, cmd(1627)), Act::Close));
    assert!(rec.recorded().is_empty(), "Stop: no restart");
    let mut c = PowerCountdown::new(1, false, false, String::new());
    c.init(&mut d, &mut core);
    assert!(matches!(c.event(&mut d, &mut core, cmd(1)), Act::Close));
    assert_eq!(rec.recorded(), vec!["restart:false"]);
}

#[test]
fn power_effect_opens_the_right_countdown() {
    let mut core = core();
    let mut sh = ShellState::new(Box::new(NullPlatform));
    effects::apply(
        &mut sh,
        &mut core,
        vec![Effect::PowerCountdown {
            action: 2,
            force: false,
            exit_after: false,
            text: "t".into(),
        }],
    );
    let top = sh.dlgs.top().unwrap();
    assert_eq!((top.tpl.id, top.title.as_str()), (150, "Sleep mode"));
    effects::apply(
        &mut sh,
        &mut core,
        vec![Effect::PowerCountdown {
            action: 1,
            force: false,
            exit_after: false,
            text: "t".into(),
        }],
    );
    let top = sh.dlgs.top().unwrap();
    assert_eq!(
        (top.tpl.id, top.title.as_str()),
        (292, "Rebooting computer")
    );
}

fn intercepted_add(core: &mut AppCore, url: &str) {
    core.handle_command(&serde_json::json!({
        "cmd": "add", "url": url, "intercepted": true, "dialog": true,
    }));
}

#[test]
fn second_cancel_of_a_captured_download_offers_exceptions() {
    let mut core = core();
    let mut sh = ShellState::new(Box::new(NullPlatform));
    for (i, url) in ["http://files.test/a.zip", "http://files.test/b.zip"]
        .iter()
        .enumerate()
    {
        intercepted_add(&mut core, url);
        let fx = core.take_effects();
        effects::apply(&mut sh, &mut core, fx);
        assert!(
            sh.dlgs.nth_title(1).is_none(),
            "capture opens only Download File Info"
        );
        let top = sh.dlgs.top().unwrap();
        let uid = top.uid;
        assert_eq!(top.tpl.id, 130, "the add dialog is on top");
        sh.dlgs.send_event(uid, cmd(2), &mut core);
        if i == 0 {
            assert!(
                sh.dlgs.top().is_none(),
                "first cancel just closes the add dialog"
            );
        } else {
            let top = sh.dlgs.top().unwrap();
            assert_eq!(top.tpl.id, 302, "second cancel offers D302");
            assert_eq!(top.title, "Cancelling an automatically started download");
            assert_eq!(top.ctx.txt(1668), "files.test");
            assert_eq!(top.ctx.txt(1669), "http://files.test/b.zip");
            assert!(top.ctx.chk(1653) && !top.ctx.chk(1652));
            let uid = top.uid;
            let d = sh.dlgs.stack_test_mut(uid);
            d.set_chk(1652, true);
            d.set_chk(1653, false);
            d.set_chk(1654, true);
            sh.dlgs.send_event(uid, cmd(1), &mut core);
            assert_ne!(sh.dlgs.top().map(|t| t.tpl.id), Some(302), "OK closed it");
        }
    }
    assert_eq!(core.settings.dont_take_over, vec!["files.test"]);
    assert!(core.settings.addr_exceptions.is_empty());
    assert!(core.settings.notices.cancel_prompt_off);
    let v = core.handle_command(&serde_json::json!({
        "cmd": "add", "url": "http://files.test/c.zip", "intercepted": true,
    }));
    assert_eq!(v["excluded"], true, "{v}");
}

#[test]
fn takeover_notice_text_and_dont_show() {
    let mut core = core();
    let mut sh = ShellState::new(Box::new(NullPlatform));
    core.handle_command(&serde_json::json!({
        "cmd": "takeover_failed", "url": "https://v.test/1.zip", "reason": "The browser kept the download.",
    }));
    let fx = core.take_effects();
    effects::apply(&mut sh, &mut core, fx);
    let top = sh.dlgs.top().unwrap();
    assert_eq!(top.tpl.id, 305);
    assert!(top.ctx.txt(1671).contains("https://v.test/1.zip"));
    let uid = top.uid;
    sh.dlgs.stack_test_mut(uid).set_chk(1654, true);
    sh.dlgs.send_event(uid, cmd(1), &mut core);
    assert!(sh.dlgs.top().is_none(), "OK closed it");
    assert!(core.settings.notices.takeover_notice_off);
}

#[test]
fn exit_shows_saving_settings_then_exits() {
    let mut core = core();
    let mut sh = ShellState::new(Box::new(NullPlatform));
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::Exit);
    let top = sh.dlgs.top().unwrap();
    assert_eq!((top.tpl.id, top.title.as_str()), (352, "Exit WDM"));
    assert_eq!(top.ctx.txt(1752), "Saving settings...");
    // A second Exit doesn't stack another notice.
    wdm_ui::cmd::dispatch(&mut sh, &mut core, wdm_ui::cmd::Cmd::Exit);
    assert!(sh.dlgs.nth_title(1).is_none());
    sh.dlgs.tick_top(&mut core);
    assert!(!has_exit(&mut core), "rendered once before saving");
    sh.dlgs.tick_top(&mut core);
    let fx = core.take_effects();
    assert!(fx.iter().any(|e| matches!(e, Effect::Exit)));
    effects::apply(&mut sh, &mut core, fx);
    assert!(sh.exit_requested);
}

#[test]
fn address_exceptions_dialog_edits_the_address_list() {
    let mut core = core();
    core.settings.dont_take_over = vec!["ads.test".into()];
    let mut x = wdm_ui::dialogs::Exceptions::new();
    let mut d = DlgCtx::new(&wdm::layouts::D303);
    x.init(&mut d, &mut core);
    assert_eq!(d.lv_count(1657), 0, "sites live on the File Types page");
    let Act::Open { logic, tpl, .. } = x.event(&mut d, &mut core, cmd(1423)) else {
        panic!("Add opens the prompt");
    };
    let mut p = logic;
    let mut pd = DlgCtx::new(tpl);
    p.init(&mut pd, &mut core);
    pd.set_txt(1660, " http://files.test/b* ");
    p.event(&mut pd, &mut core, cmd(1));
    x.tick(&mut d, &mut core);
    assert_eq!(d.lv_count(1657), 1);
    assert_eq!(core.settings.addr_exceptions, vec!["http://files.test/b*"]);
    assert_eq!(core.settings.dont_take_over, vec!["ads.test"]);
    assert!(core.addr_excluded("http://files.test/b2.zip"));
}

#[test]
fn one_field_inputs() {
    let mut core = core();
    let got = std::rc::Rc::new(std::cell::RefCell::new(String::new()));
    let g = got.clone();
    let mut i = n::Input::file_type(move |_, v| *g.borrow_mut() = v);
    let mut d = DlgCtx::new(&wdm::layouts::D341);
    i.init(&mut d, &mut core);
    d.set_txt(1730, "mkv");
    assert!(matches!(i.event(&mut d, &mut core, cmd(1)), Act::Close));
    assert_eq!(*got.borrow(), "mkv");
    let g = got.clone();
    let mut i = n::Input::site(move |_, v| *g.borrow_mut() = v);
    let mut d = DlgCtx::new(&wdm::layouts::D349);
    i.init(&mut d, &mut core);
    d.set_txt(1750, "x.test");
    assert!(matches!(i.event(&mut d, &mut core, cmd(2)), Act::Close));
    assert_eq!(*got.borrow(), "mkv", "Cancel hands nothing over");
}
