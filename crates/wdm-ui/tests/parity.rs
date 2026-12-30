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

//! The parity gate — the egui shell must cover every user-reachable
//! surface the Win32 shell had. If a command, effect, or dialog is
//! ever un-ported, or a new one lands without a real implementation,
//! this suite fails — "not ported yet" is not a ship state.

use std::path::PathBuf;
use std::sync::Arc;

use wdm::appcore::{AppCore, Effect, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{DLState, DownloadItem, Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::cmd::{self, Cmd, SelSummary};
use wdm_ui::menus::{self, Node};
use wdm_ui::shell::{ShellState, StubWin};
use wdm_ui::templates;
use wdm_ui::toolbar::TOOLBAR;

fn test_core(items: Vec<DownloadItem>, persist: Arc<MemPersist>) -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_test_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    let _ = std::fs::create_dir_all(&st.download_dir);
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        st,
        items,
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(persist),
    )
}

fn item(id: u64, url: &str, state: DLState) -> DownloadItem {
    let mut it = DownloadItem::new(
        id,
        url.to_string(),
        PathBuf::from(r"C:\dl"),
        "General".into(),
    );
    it.state = state;
    it.status = state.text().to_string();
    it
}

fn shell() -> ShellState {
    ShellState::new(Box::new(NullPlatform))
}

/// Stubs are only ever "not ported yet" escape hatches — the gate
/// treats any presence as a hole (real notices like the clipboard
/// tip and OS-toast fallback are also StubWins but carry different
/// titles; only the "not ported" marker fails parity).
fn no_unported(sh: &ShellState) -> bool {
    sh.stubs
        .iter()
        .all(|s: &StubWin| !s.title.contains("not ported"))
}

/// Every command every menu and the toolbar can reach must dispatch
/// without falling into a stub. Import/Export's native file pickers
/// are excluded (rfd would block headless) — they are real code, not
/// stubs, exercised by the shell's export/import tests instead.
#[test]
fn every_menu_cmd_dispatches_real() {
    fn cmds(nodes: &[Node], out: &mut Vec<Cmd>) {
        for n in nodes {
            match n {
                Node::Item { cmd, .. } => out.push(*cmd),
                Node::Sub { children, .. } => cmds(children, out),
                Node::Sep => {}
                Node::Fixed { cmd, .. } => out.push(*cmd),
                Node::QueueMenu | Node::DynStart | Node::DynStop => {}
            }
        }
    }
    let mut all = vec![];
    cmds(&menus::menu_bar(), &mut all);
    cmds(&menus::ctx_menu(), &mut all);
    all.extend(TOOLBAR.iter().map(|t| t.cmd));
    all.sort_by_key(|c| format!("{c:?}"));
    all.dedup_by_key(|c| format!("{c:?}"));
    assert!(all.len() > 60, "menu table should reach 60+ cmds");

    const NATIVE_PICKERS: &[Cmd] = &[
        Cmd::ExportEf2,
        Cmd::ImportEf2,
        Cmd::ImportTxt,
        // Opens the native Save As picker (rfd blocks headless).
        Cmd::CtxMoveRename,
    ];
    for c in all {
        if NATIVE_PICKERS.contains(&c) {
            continue;
        }
        let persist = Arc::new(MemPersist::new());
        let mut core = test_core(
            vec![
                item(7, "http://x/a", DLState::Stopped),
                item(8, "http://x/b", DLState::Complete),
            ],
            persist,
        );
        let mut sh = shell();
        sh.sel_ids = vec![7, 8];
        cmd::dispatch(&mut sh, &mut core, c);
        assert!(no_unported(&sh), "cmd {c:?} produced a 'not ported' stub");
    }
}

/// Effect::Notify goes through Platform::notify — NullPlatform says
/// false so the in-app notice fires (not a "not ported" stub).
#[test]
fn every_effect_maps() {
    let persist = Arc::new(MemPersist::new());
    let mut core = test_core(vec![item(7, "http://x/f", DLState::Complete)], persist);
    let mut sh = shell();
    sh.sel_ids = vec![7];
    let all: Vec<Effect> = vec![
        Effect::ListChanged,
        Effect::RowChanged(7),
        Effect::TreeChanged,
        Effect::StatusChanged,
        Effect::SelectRow(7),
        Effect::ShowWindow,
        Effect::Notify {
            title: "t".into(),
            text: "b".into(),
        },
        Effect::Tip("t".into()),
        Effect::ShowAddDialog(Default::default()),
        Effect::ShowGrabList {
            descriptions: Default::default(),
            urls: vec!["http://x".into()],
            referer: None,
            page: None,
            meta: Default::default(),
        },
        Effect::SchedulerQueue {
            tab: 0,
            queue: None,
        },
        Effect::ShowProgress(7),
        Effect::DupPrompt {
            add: wdm::appcore::DupAdd {
                url: "http://x".into(),
                referer: None,
                start: true,
                filename: None,
                save_dir: None,
                desc: None,
                auto_name: false,
                checksum: None,
                meta: Default::default(),
                ..Default::default()
            },
            exist_id: 7,
        },
        Effect::NameMismatch {
            id: 7,
            current: "a".into(),
            server: "b".into(),
        },
        Effect::DownloadComplete {
            id: 7,
            path: PathBuf::from("C:/dl/f"),
            force: false,
        },
        Effect::AuthPrompt {
            id: 7,
            req: wdm::engine::AuthReq {
                host: "h".into(),
                realm: "r".into(),
                proxy: false,
            },
            retry: false,
        },
        Effect::ConfirmDel { del_files: false },
        Effect::Exit,
    ];
    for e in all {
        wdm_ui::effects::apply(&mut sh, &mut core, vec![e]);
    }
    assert!(no_unported(&sh), "an Effect produced a 'not ported' stub");
}

/// The template partition — every layout id is either a registered
/// dialog, a dedicated open_* path, a hosted page, or the platform
/// drop target. The sets are pinned: a new template must land in one
/// consciously, and an un-ported dialog fails the registry arm.
#[test]
fn every_template_covered() {
    /// ids instantiated through `dialogs::logic_for` (dev gallery /
    /// property pages).
    const REGISTRY: &[u32] = &[
        100, 105, 130, 135, 137, 146, 147, 148, 191, 194, 204, 209, 226, 228, 280, 303, 310, 332,
        337, 345, 367, 369, 494, 229, 370, 488, 244, 245, 262, 268, 269, 270, 271, 302, 305,
        341, 349,
    ];
    /// ids opened by a dedicated `open_*` with real logic.
    const DIRECT: &[u32] = &[
        103, 241, 279, 286, 298, 308, 338, 391, 506, 239, 284, 150, 292, 352,
    ];
    /// Page templates hosted inside a parent (Options, Scheduler,
    /// Transfer, the browser panel / menu-item sheets) — never opened
    /// standalone.
    const HOSTED: &[u32] = &[
        139, 140, 141, 143, 145, 195, 291, 294, 306, 307, 363, 364, 365, 334, 335, 340, 348, 257,
        259, 264, 240,
    ];
    /// The drop target — a real always-on-top viewport, not a dialog.
    const PLATFORM: &[u32] = &[187];

    let mut seen = std::collections::HashSet::new();
    for tpl in templates::ALL {
        let hit = [REGISTRY, DIRECT, HOSTED, PLATFORM]
            .iter()
            .filter(|set| set.contains(&tpl.id))
            .count();
        assert!(
            hit > 0,
            "template {} ({}) is in no parity set",
            tpl.id,
            tpl.cap
        );
        assert!(
            seen.insert(tpl.id),
            "template {} in two parity sets",
            tpl.id
        );
    }
    let total = REGISTRY.len() + DIRECT.len() + HOSTED.len() + PLATFORM.len();
    assert_eq!(seen.len(), total, "a parity set names a dead id");
    assert_eq!(seen.len(), templates::ALL.len(), "templates uncovered");

    // REGISTRY rows must actually instantiate through logic_for.
    for id in REGISTRY {
        assert!(
            wdm_ui::dialogs::logic_for(*id).is_some(),
            "registry parity row {id} has no logic"
        );
    }
}

/// A dispatched menu command leaves the shell able to render — the
/// enabled/checked evaluators accept every cmd without panicking.
#[test]
fn check_and_enabled_tables_total() {
    let st = Settings::default();
    let sum = SelSummary::default();
    fn cmds(nodes: &[Node], out: &mut Vec<Cmd>) {
        for n in nodes {
            match n {
                Node::Item { cmd, .. } => out.push(*cmd),
                Node::Sub { children, .. } => cmds(children, out),
                _ => {}
            }
        }
    }
    let mut all = vec![];
    cmds(&menus::menu_bar(), &mut all);
    cmds(&menus::ctx_menu(), &mut all);
    for c in all {
        let _ = cmd::checked(&c, &st, false, true);
        let _ = cmd::enabled(&c, &sum);
    }
}
