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

//! Verifies context-menu labels, order, separators, and enabled and
//! checked states against a captured third-party baseline.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{DLState, DownloadItem, Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::cmd::SelSummary;
use wdm_ui::menus::{self, CtxKind, TreeHit};
use wdm_ui::shell::ShellState;
use wdm_ui::winmenu::Entry;

fn spec() -> HashMap<String, Vec<String>> {
    let text = include_str!("data/ref_live_menus.txt");
    let mut out: HashMap<String, Vec<String>> = HashMap::new();
    let mut cur = String::new();
    for line in text.lines() {
        if line.starts_with('#') || line.is_empty() {
            continue;
        }
        if let Some(name) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            cur = name.to_string();
            out.entry(cur.clone()).or_default();
        } else {
            out.get_mut(&cur).unwrap().push(line.to_string());
        }
    }
    out
}

/// Entries in the spec's line format. A submenu with no rows reads like
/// a plain item; `&&` in user text is one `&`.
fn render(entries: &[Entry], ind: usize, out: &mut Vec<String>) {
    let pad = "  ".repeat(ind);
    for e in entries {
        match e {
            Entry::Sep => out.push(format!("{pad}-")),
            Entry::Item {
                text,
                enabled,
                checked,
                ..
            } => out.push(format!(
                "{pad}{}|{}|{}",
                text.replace("&&", "&"),
                *enabled as u8,
                *checked as u8
            )),
            Entry::Sub {
                text,
                enabled,
                children,
            } => {
                if children.is_empty() {
                    out.push(format!("{pad}{text}|{}|0", *enabled as u8));
                } else {
                    out.push(format!("{pad}{text}>"));
                    render(children, ind + 1, out);
                }
            }
        }
    }
}

/// The capture's situation: the main download queue (stopped) holding
/// one unfinished download, a finished download in no queue, and the
/// synchronization queue.
fn rig() -> (ShellState, AppCore) {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ref_menus_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    st.toolbar_large = true;
    let mk = |id, state: DLState| {
        let mut it = DownloadItem::new(
            id,
            format!("http://x/{id}.bin"),
            PathBuf::from(r"C:\dl"),
            "General".into(),
        );
        it.state = state;
        it
    };
    let mut part = mk(7, DLState::Stopped);
    part.queue = Some(1);
    let done = mk(8, DLState::Complete);
    let mut main = Queue::main();
    main.items = vec![7];
    let mut sync = Queue::main();
    sync.id = 2;
    sync.name = "Synchronization queue".into();
    let (tx, rx) = std::sync::mpsc::channel();
    let core = AppCore::new(
        st,
        vec![part, done],
        vec![main, sync],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(Arc::new(MemPersist::new())),
    );
    (ShellState::new(Box::new(NullPlatform)), core)
}

fn wdm_menu(sh: &mut ShellState, core: &AppCore, kind: CtxKind, sel: &[u64]) -> Vec<String> {
    sh.sel_ids = sel.to_vec();
    sh.ctx_kind = kind;
    let sum = SelSummary::of(&core.items, &sh.sel_ids);
    let mut acts = vec![];
    let nodes = menus::popup_nodes(core, kind);
    let entries = menus::build_entries(&nodes, sh, core, &sum, &mut acts);
    let mut out = vec![];
    render(&entries, 0, &mut out);
    out
}

#[track_caller]
fn same(name: &str, want: &[String], got: &[String]) {
    assert_eq!(
        got,
        want,
        "{name}: context menu differs from the baseline\nActual:\n{}\nExpected:\n{}",
        got.join("\n"),
        want.join("\n")
    );
}

#[test]
fn list_menus_match_reference() {
    let spec = spec();
    let (mut sh, core) = rig();
    for (name, sel) in [
        ("list_unfinished_one", vec![7]),
        ("list_finished_one", vec![8]),
        ("list_empty_area", vec![]),
    ] {
        let got = wdm_menu(&mut sh, &core, CtxKind::List, &sel);
        same(name, &spec[name], &got);
    }
}

#[test]
fn tree_menus_match_reference() {
    let spec = spec();
    let (mut sh, core) = rig();
    let zip = core
        .settings
        .categories
        .iter()
        .position(|c| c.name == "Compressed")
        .unwrap();
    for (name, hit) in [
        ("tree_all", TreeHit::Root),
        ("tree_child_compressed", TreeHit::Category(zip)),
        ("tree_queues", TreeHit::QueuesRoot),
        ("tree_child_main", TreeHit::Queue(1)),
    ] {
        let got = wdm_menu(&mut sh, &core, CtxKind::Tree(hit), &[]);
        same(name, &spec[name], &got);
    }
    assert!(menus::tree_menu(&core, TreeHit::Grabber).is_empty());
}

#[test]
fn header_and_toolbar_menus_match_reference() {
    let spec = spec();
    let (mut sh, core) = rig();
    same(
        "header",
        &spec["header"],
        &wdm_menu(&mut sh, &core, CtxKind::Header, &[]),
    );
    let toolbar = wdm_menu(&mut sh, &core, CtxKind::Toolbar, &[]);
    let (common, artwork) = toolbar.split_at(spec["toolbar"].len());
    same("toolbar", &spec["toolbar"], common);
    assert_eq!(
        artwork,
        [
            "Artwork>",
            "  Standard|1|1",
            "  Classic|1|0",
            "  Slate|1|0",
            "  High contrast|1|0",
        ]
    );
}

#[test]
fn queue_dropdowns_match_reference() {
    let spec = spec();
    let (_sh, core) = rig();
    for (name, start) in [("tb_start_queue", true), ("tb_stop_queue", false)] {
        let (entries, _) = wdm_ui::toolbar::dropdown_entries(&core, start);
        let mut got = vec![];
        render(&entries, 0, &mut got);
        same(name, &spec[name], &got);
    }
}
