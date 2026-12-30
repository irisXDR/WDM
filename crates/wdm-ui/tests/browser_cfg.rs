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

//! Options → General's browser-integration dialogs (Keys, menu items,
//! download panels): edits land in the Options working copy, reach
//! settings only on Options Apply, and Cancel discards them in place.

use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::dialogs::browser_cfg as bc;
use wdm_ui::dialogs::options::{self, pg, Options, SysOps};
use wdm_ui::dlgrt::{Act, CtlOps, DEvent, DialogLogic, DlgCtx};

fn core() -> AppCore {
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        Settings::default(),
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(MemPersist::new()),
    )
}

fn cmd(scope: usize, id: i32) -> DEvent {
    DEvent::Cmd { scope, id }
}

/// Options open on General, plus its context.
fn options(core: &mut AppCore) -> (Options, DlgCtx) {
    let mut o = Options::with_ops(0, SysOps::silent());
    let mut d = DlgCtx::new(&options::OPTS);
    o.init(&mut d, core);
    (o, d)
}

/// Press a General button and return the child it opens, initialised.
fn child(
    o: &mut Options,
    d: &mut DlgCtx,
    core: &mut AppCore,
    id: i32,
) -> (Box<dyn DialogLogic>, DlgCtx, String) {
    let act = o.event(d, core, cmd(Options::page_scope(pg::GENERAL), id));
    let Act::Open {
        tpl,
        title,
        logic: mut c,
        ..
    } = act
    else {
        panic!("General {id} should open a dialog");
    };
    let mut cd = DlgCtx::new(tpl);
    c.init(&mut cd, core);
    (c, cd, title)
}

#[test]
fn browser_setup_shows_instructions_for_the_selected_browser() {
    let mut core = core();
    let (mut options, mut parent) = options(&mut core);
    let (mut setup, mut dialog, title) = child(&mut options, &mut parent, &mut core, 0x9520);
    assert_eq!(title, "Browser extension setup");
    assert!(dialog.txt(102).contains("chrome://extensions"));
    for (row, hint) in [
        (1, "edge://extensions"),
        (2, "about:debugging"),
        (3, "extension manager"),
    ] {
        dialog.combo_sel(101, row);
        setup.event(
            &mut dialog,
            &mut core,
            DEvent::Notify {
                scope: 0,
                id: 101,
                code: wdm_ui::dlgrt::CBN_SELCHANGE,
            },
        );
        assert!(dialog.txt(102).contains(hint));
    }
    assert!(matches!(
        setup.event(&mut dialog, &mut core, cmd(0, 1)),
        Act::Close
    ));
}

#[test]
fn keys_edit_commits_on_options_apply_only() {
    let mut core = core();
    let (mut o, mut d) = options(&mut core);
    let (mut k, mut kd, title) = child(&mut o, &mut d, &mut core, 1367);
    assert_eq!(title, "Using special keys");
    assert!(kd.chk(1361) && kd.chk(1362) && !kd.chk(1363));
    assert!(kd.chk(1067) && kd.chk(1252) && kd.chk(1366) && kd.chk(1753));
    assert!(kd.txt(1754).starts_with("Note 2:\nSometimes"));
    // Unchecking "prevent" disables its key boxes.
    kd.set_chk(1361, false);
    k.event(&mut kd, &mut core, cmd(0, 1361));
    assert!(!kd.is_enabled(1362) && !kd.is_enabled(1835));
    kd.set_chk(1373, true);
    assert!(matches!(k.event(&mut kd, &mut core, cmd(0, 1)), Act::Close));
    o.tick(&mut d, &mut core);
    assert!(!o.wc.browser.keys.prevent && o.wc.browser.keys.force_ctrl);
    assert!(core.settings.browser.keys.prevent, "not saved before Apply");
    o.event(&mut d, &mut core, cmd(0, options::APPLY));
    assert!(!core.settings.browser.keys.prevent);
    assert!(core.settings.browser.keys.force_ctrl);
}

#[test]
fn options_cancel_drops_browser_edits() {
    let mut core = core();
    let (mut o, mut d) = options(&mut core);
    let (mut m, mut md, title) = child(&mut o, &mut d, &mut core, 1688);
    assert_eq!(
        title,
        "Customize WDM menu items in context menu of browsers"
    );
    md.at(Options::page_scope(0)).set_chk(1691, false); // Chrome page
    m.event(&mut md, &mut core, cmd(0, bc::OK));
    o.tick(&mut d, &mut core);
    assert!(!o.wc.browser.menus.chrome_download_with);
    o.event(&mut d, &mut core, cmd(0, options::CANCEL));
    assert!(core.settings.browser.menus.chrome_download_with);
    // The in-place discard also resets the working copy and the footer.
    assert!(o.wc.browser.menus.chrome_download_with);
    assert!(d.is_enabled(options::OK));
}

#[test]
fn menus_sheet_maps_both_browser_pages() {
    let mut core = core();
    let (mut o, mut d) = options(&mut core);
    let (mut m, mut md, _) = child(&mut o, &mut d, &mut core, 1688);
    // Scopes 1 and 2 are the Chrome and Firefox pages, in add order.
    md.at(1).set_chk(1693, false);
    md.at(2).set_chk(1691, false);
    m.event(&mut md, &mut core, cmd(0, bc::OK));
    o.tick(&mut d, &mut core);
    let mn = &o.wc.browser.menus;
    assert!(mn.chrome_download_with && !mn.chrome_all_links);
    assert!(!mn.firefox_download_with && mn.firefox_all_links);
}

#[test]
fn panels_sheet_types_children_and_selection() {
    let mut core = core();
    let (mut o, mut d) = options(&mut core);
    let (mut p, mut pd, title) = child(&mut o, &mut d, &mut core, 1721);
    assert_eq!(title, "Customize WDM Download panels in browsers");
    let (p0, p1) = (1, 2);
    let n = core.settings.browser.panel.types.len() as i32;
    assert_eq!(pd.at(p0).lv_count(1023), n);
    assert!(pd.at(p0).txt(1725).starts_with("Note: If you uncheck"));

    // Clear All, then add "mkv" through the prompt child.
    p.event(&mut pd, &mut core, cmd(p0, 1743));
    assert!((0..n).all(|i| !pd.at(p0).lv_checked(1023, i)));
    let Act::Open {
        tpl,
        logic: mut add,
        ..
    } = p.event(&mut pd, &mut core, cmd(p0, 1423))
    else {
        panic!("Add opens D341");
    };
    assert_eq!(tpl.id, 341);
    let mut ad = DlgCtx::new(tpl);
    add.init(&mut ad, &mut core);
    ad.set_txt(1730, ".MKV");
    add.event(&mut ad, &mut core, DEvent::cmd(1));
    p.tick(&mut pd, &mut core);

    // Minimum size for the selected (first) row.
    pd.at(p0).lv_set_sel(1023, 0);
    let Act::Open {
        tpl, logic: mut ms, ..
    } = p.event(&mut pd, &mut core, cmd(p0, 1822))
    else {
        panic!("Minimum size opens D488");
    };
    assert_eq!(tpl.id, 488);
    let mut msd = DlgCtx::new(tpl);
    ms.init(&mut msd, &mut core);
    msd.set_txt(1660, "512");
    ms.event(&mut msd, &mut core, DEvent::cmd(1));
    p.tick(&mut pd, &mut core);
    assert_eq!(pd.at(p0).lv_text(1023, 0, 1), "512 KB");

    // Exceptions.
    let Act::Open {
        tpl, logic: mut ex, ..
    } = p.event(&mut pd, &mut core, cmd(p0, 1787))
    else {
        panic!("Exceptions opens D370");
    };
    assert_eq!(tpl.id, 370);
    let mut exd = DlgCtx::new(tpl);
    ex.init(&mut exd, &mut core);
    exd.set_txt(1031, "Example.com  *.cdn.net");
    ex.event(&mut exd, &mut core, DEvent::cmd(1));

    // Selected links: sites only, add one.
    pd.at(p1).set_chk(1744, false);
    pd.at(p1).set_chk(1746, true);
    p.event(&mut pd, &mut core, cmd(p1, 1746));
    assert!(pd.at(p1).is_enabled(1747));
    let Act::Open {
        tpl,
        logic: mut site,
        ..
    } = p.event(&mut pd, &mut core, cmd(p1, 1423))
    else {
        panic!("Add site opens D349");
    };
    assert_eq!(tpl.id, 349);
    let mut sd = DlgCtx::new(tpl);
    site.init(&mut sd, &mut core);
    sd.set_txt(1750, "Files.Example.org");
    site.event(&mut sd, &mut core, DEvent::cmd(1));
    p.tick(&mut pd, &mut core);
    assert_eq!(pd.at(p1).lv_count(1747), 1);

    pd.at(p0).set_chk(1717, false);
    pd.at(p0).set_chk(1718, true);
    p.event(&mut pd, &mut core, cmd(0, bc::OK));
    o.tick(&mut d, &mut core);
    let pc = &o.wc.browser.panel;
    assert!(pc.mini);
    assert_eq!(pc.types[0].min_kb, 512);
    let mkv = pc.types.iter().find(|t| t.ext == "mkv").expect("mkv added");
    assert!(mkv.on);
    assert_eq!(
        pc.types.iter().filter(|t| t.on).count(),
        1,
        "Clear All kept"
    );
    assert_eq!(pc.exceptions, ["example.com", "*.cdn.net"]);
    assert_eq!(pc.sel_mode, 2);
    assert_eq!(pc.sel_sites, ["files.example.org"]);
    o.event(&mut d, &mut core, cmd(0, options::APPLY));
    assert_eq!(core.settings.browser.panel, o.wc.browser.panel);
}

#[test]
fn direct_keys_saves_settings() {
    let mut core = core();
    let mut k = bc::KeysDlg::new_direct();
    let mut kd = DlgCtx::new(&wdm::layouts::D229);
    k.init(&mut kd, &mut core);
    kd.set_chk(1753, false);
    k.event(&mut kd, &mut core, cmd(0, 1));
    assert!(!core.settings.browser.keys.skip_pages);
}
