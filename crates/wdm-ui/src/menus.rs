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

//! Desktop menu model and popup rendering.

use std::borrow::Cow;

use wdm::appcore::AppCore;
use wdm::model::DesktopTheme;

use crate::cmd::{self, Cmd, SelSummary};
use crate::shell::ShellState;

#[derive(Clone)]
pub enum Node {
    Item {
        label: Cow<'static, str>,
        cmd: Cmd,
    },
    /// An item whose enabled state depends on what was right-clicked
    /// (a tree node), not on the list selection.
    Fixed {
        label: Cow<'static, str>,
        cmd: Cmd,
        enabled: bool,
    },
    Sep,
    Sub {
        label: Cow<'static, str>,
        children: Vec<Node>,
    },
    /// The list-menu queue submenu reads "Move to queue" when a selected
    /// download already sits in a queue, else "Add to queue"; one item per
    /// queue, then "Create new queue". Finished downloads can't go back
    /// into the main queue.
    QueueMenu,
    /// Downloads > Start/Stop queue: one "Start <queue>" or
    /// "Stop <queue>" item per live queue.
    DynStart,
    DynStop,
}

fn item(label: &'static str, cmd: Cmd) -> Node {
    Node::Item {
        label: Cow::Borrowed(label),
        cmd,
    }
}

fn sub(label: &'static str, children: Vec<Node>) -> Node {
    Node::Sub {
        label: Cow::Borrowed(label),
        children,
    }
}

pub fn menu_bar() -> Vec<Node> {
    vec![
        sub(
            "&Tasks",
            vec![
                item("&Add new download", Cmd::AddUrl),
                item("Add &batch download", Cmd::AddBatch),
                item("Add batch download from &clipboard", Cmd::AddBatchClip),
                item("Run site &grabber", Cmd::Grabber),
                Node::Sep,
                item("Show &drop target", Cmd::DropTarget),
                Node::Sep,
                sub(
                    "E&xport",
                    vec![
                        item("To WDM export &file", Cmd::ExportEf2),
                        item("To &text file", Cmd::ExportTxt),
                    ],
                ),
                sub(
                    "&Import",
                    vec![
                        item("&From WDM export file", Cmd::ImportEf2),
                        item("From &text file", Cmd::ImportTxt),
                    ],
                ),
                Node::Sep,
                item("&Exit", Cmd::Exit),
            ],
        ),
        sub(
            "&File",
            vec![
                item("&Stop Download", Cmd::StopDl),
                item("&Remove", Cmd::RemoveItem),
                item("&Download Now", Cmd::DownloadNow),
                item("R&edownload", Cmd::Redownload),
            ],
        ),
        sub(
            "&Downloads",
            vec![
                item("&Pause All", Cmd::PauseAll),
                item("&Stop All", Cmd::StopAll),
                Node::Sep,
                item("&Delete All Completed", Cmd::DelCompleted),
                Node::Sep,
                item("Find (Ctrl-F)", Cmd::Find),
                item("Find Next (F3)", Cmd::FindNext),
                Node::Sep,
                item("S&cheduler", Cmd::SchedulerDlg),
                sub("Start &queue", vec![Node::DynStart]),
                sub("S&top queue", vec![Node::DynStop]),
                Node::Sep,
                sub(
                    "Speed &Limiter",
                    vec![
                        item("Turn o&n", Cmd::LimOn),
                        item("Turn of&f", Cmd::LimOff),
                        Node::Sep,
                        item("S&ettings...", Cmd::LimSettings),
                    ],
                ),
                item("Download &limits...", Cmd::LimitsDlg),
                Node::Sep,
                item("&Options", Cmd::Options),
            ],
        ),
        sub(
            "&View",
            vec![
                // Caption flips live (hide_cats_label); serialized here as
                // the default "Hide".
                item("Hide &categories", Cmd::HideCats),
                sub(
                    "&Arrange files",
                    vec![
                        item("By &Order Of Addition", Cmd::Sort(0)),
                        item("By &File Name", Cmd::Sort(1)),
                        item("By &Size", Cmd::Sort(2)),
                        item("By St&atus", Cmd::Sort(3)),
                        item("By &Time Left", Cmd::Sort(4)),
                        item("By Transfer &Rate", Cmd::Sort(5)),
                        item("By &Last Try Date", Cmd::Sort(6)),
                        item("By &Description", Cmd::Sort(7)),
                        item("By Save &Path", Cmd::Sort(8)),
                        item("By R&eferer", Cmd::Sort(9)),
                        item("By Parent &Web Page", Cmd::Sort(10)),
                    ],
                ),
                sub("&Toolbar", toolbar_items(true)),
                sub(
                    "&WDM tray icon",
                    vec![
                        item("&3D style", Cmd::Tray3D),
                        item("&Classic style", Cmd::TrayClassic),
                        Node::Sep,
                        item("S&how", Cmd::TrayShow),
                        item("Do&n't show", Cmd::TrayHide),
                    ],
                ),
                sub(
                    "The&mes",
                    vec![
                        item("Light mode", Cmd::Theme(DesktopTheme::Light)),
                        item("Dark mode", Cmd::Theme(DesktopTheme::Dark)),
                        item("Follow system the&me", Cmd::Theme(DesktopTheme::System)),
                    ],
                ),
                item("Reduce mot&ion", Cmd::ReduceMotion),
                sub(
                    "&Language",
                    crate::language::CHOICES
                        .iter()
                        .map(|&(language, name)| item(name, Cmd::Language(language)))
                        .collect(),
                ),
                item("C&ustomize URL List...", Cmd::Columns),
                sub(
                    "Font",
                    vec![
                        item("Choose Font...", Cmd::FontChoose),
                        item("Reset to default Font", Cmd::FontReset),
                    ],
                ),
            ],
        ),
        sub(
            "&Help",
            vec![
                item("H&elp contents", Cmd::HelpContents),
                item("Download &tutorial", Cmd::Tutorials),
                item("&Scheduler help", Cmd::SchedulerHelp),
                item("Site &Grabber help", Cmd::GrabberHelp),
                item("Tip of the &Day...", Cmd::Tip),
                Node::Sep,
                item("WDM &Home Page", Cmd::ProjectPage),
                item("&Contact WDM Support", Cmd::ContactSupport),
                item("&Support WDM on Ko-fi", Cmd::HomePage),
                item("&GitHub Sponsors", Cmd::Support),
                Node::Sep,
                item("Check for &updates...", Cmd::CheckUpdates),
                item("Media rule catalog...", Cmd::MediaRuleCatalog),
                Node::Sep,
                item("&About WDM", Cmd::About),
            ],
        ),
    ]
}

/// View > Toolbar (mnemonics, Large first) and the toolbar's own
/// right-click menu (no mnemonics, Small first).
fn toolbar_items(menubar: bool) -> Vec<Node> {
    let mut items = if menubar {
        vec![
            item("&Customize...", Cmd::ToolbarCust),
            Node::Sep,
            item("&Large Buttons", Cmd::TbLarge),
            item("&Small Buttons", Cmd::TbSmall),
        ]
    } else {
        vec![
            item("Customize...", Cmd::ToolbarCust),
            Node::Sep,
            item("Small Buttons", Cmd::TbSmall),
            item("Large Buttons", Cmd::TbLarge),
        ]
    };
    items.push(sub(
        "Artwork",
        crate::toolbar::BUILTIN_SKINS
            .iter()
            .enumerate()
            .map(|(i, (label, _))| item(label, Cmd::TbSkin(i)))
            .collect(),
    ));
    items
}

/// Download-list context menu; command availability comes from `cmd::RULES`.
pub fn ctx_menu() -> Vec<Node> {
    vec![
        item("Open", Cmd::CtxOpen),
        item("Open with...", Cmd::CtxOpenWith),
        item("Open folder", Cmd::CtxOpenFolder),
        Node::Sep,
        item("Move/Rename (Ctrl-M)", Cmd::CtxMoveRename),
        Node::Sep,
        item("Redownload", Cmd::CtxReDl),
        Node::Sep,
        item("Resume Download", Cmd::CtxDownload),
        item("Stop Download", Cmd::CtxStop),
        Node::Sep,
        item("Refresh download address", Cmd::RefreshAddr),
        Node::Sep,
        item("Remove", Cmd::CtxRemove),
        Node::Sep,
        Node::QueueMenu,
        item("Delete from queue", Cmd::CtxDelFromQueue),
        Node::Sep,
        sub(
            "On Double click",
            vec![
                item("Open", Cmd::DblOpen),
                item("Properties", Cmd::DblProps),
            ],
        ),
        Node::Sep,
        item("Properties", Cmd::CtxProps),
    ]
}

/// What a right-click on the category tree hit.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TreeHit {
    /// All Downloads / Unfinished / Finished.
    Root,
    /// A category child (index into `settings.categories`).
    Category(usize),
    /// The "Queues" root.
    QueuesRoot,
    Queue(u64),
    /// Grabber projects and their children have no context menu.
    Grabber,
}

fn fixed(label: &'static str, cmd: Cmd, enabled: bool) -> Node {
    Node::Fixed {
        label: Cow::Borrowed(label),
        cmd,
        enabled,
    }
}

/// Category tree context menus: categories get
/// Browse / Properties / Add category / Delete (only "Add category"
/// on the three roots); queues get Start now / Stop / Edit queue /
/// Schedule / Delete / Create new queue. Grabber projects: none.
pub fn tree_menu(core: &AppCore, hit: TreeHit) -> Vec<Node> {
    match hit {
        TreeHit::Root | TreeHit::Category(_) => {
            let (i, on) = match hit {
                TreeHit::Category(i) => (i, true),
                _ => (0, false),
            };
            let deletable = on
                && core
                    .settings
                    .categories
                    .get(i)
                    .is_some_and(|c| c.name != "General");
            vec![
                fixed("Browse", Cmd::CatBrowse(i), on),
                fixed("Properties", Cmd::CatProps(i), on),
                Node::Sep,
                fixed("Add category", Cmd::CatAdd, true),
                fixed("Delete", Cmd::CatDelete(i), deletable),
            ]
        }
        TreeHit::QueuesRoot | TreeHit::Queue(_) => {
            let q = match hit {
                TreeHit::Queue(q) => core.queues.iter().find(|x| x.id == q),
                _ => None,
            };
            let id = q.map(|q| q.id).unwrap_or(0);
            let running = q.is_some_and(|q| q.running);
            vec![
                fixed("Start now", Cmd::QueueStartQ(id), q.is_some() && !running),
                fixed("Stop", Cmd::QueueStopQ(id), running),
                Node::Sep,
                fixed("Edit queue", Cmd::QueueEdit(id), q.is_some()),
                fixed("Schedule", Cmd::QueueSched(id), q.is_some()),
                Node::Sep,
                fixed("Delete", Cmd::QueueDelete(id), id > 1),
                Node::Sep,
                fixed("Create new queue", Cmd::QueueCreate, true),
            ]
        }
        TreeHit::Grabber => vec![],
    }
}

/// The Columns dialog is accessible from the list header or View menu.
pub fn header_menu() -> Vec<Node> {
    vec![item("Columns...", Cmd::Columns)]
}

pub fn toolbar_menu() -> Vec<Node> {
    toolbar_items(false)
}

/// Which right-click menu is open.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub enum CtxKind {
    #[default]
    List,
    Tree(TreeHit),
    Header,
    Toolbar,
    ToolbarOverflow,
}

/// The node list for the open right-click menu.
pub fn popup_nodes(core: &AppCore, kind: CtxKind) -> Vec<Node> {
    match kind {
        CtxKind::List => ctx_menu(),
        CtxKind::Tree(hit) => tree_menu(core, hit),
        CtxKind::Header => header_menu(),
        CtxKind::Toolbar => toolbar_menu(),
        CtxKind::ToolbarOverflow => Vec::new(),
    }
}

/// `QueueMenu`'s label and target queues for the selection.
pub fn queue_menu_for(core: &AppCore, ids: &[u64]) -> (&'static str, Vec<(u64, String)>) {
    let sel: Vec<_> = core.items.iter().filter(|i| ids.contains(&i.id)).collect();
    let label = if sel.iter().any(|i| i.queue.is_some()) {
        "Move to queue"
    } else {
        "Add to queue"
    };
    if sel.is_empty() {
        return (label, vec![]);
    }
    let all_done = sel.iter().all(|i| i.state == wdm::model::DLState::Complete);
    let targets = core
        .queues
        .iter()
        // Already home for every selected download: nothing to move.
        .filter(|q| !sel.iter().all(|i| i.queue == Some(q.id)))
        // Finished downloads can join synchronization queues, not the main queue.
        .filter(|q| !(all_done && q.id == 1))
        .map(|q| (q.id, q.name.clone()))
        .collect();
    (label, targets)
}

// ------------------------------------------------------------ serialize

/// Golden-file form — identical to extract_win32_shell_tables.py's
/// output: `menu <label>` / `item <label> | <CmdTag>` / `submenu
/// <label>` / `sep` / `dynamic QueueAssign(q.id) per live queue`,
/// two-space indent per level. `&` and `\t` stay literal.
/// `top_word` is `menu` for the menubar (golden: `menu &Tasks`, its
/// items unindented) and `submenu` for the ctx menu's queue sub
/// (`submenu Add to &queue`, its children indented one level).
pub fn serialize(nodes: &[Node], top_word: &str) -> String {
    let mut s = String::new();
    for n in nodes {
        if let Node::Sub { label, children } = n {
            s.push_str(&format!("{top_word} {label}\n"));
            let d = if top_word == "menu" { 0 } else { 1 };
            for c in children {
                ser_node(c, d, &mut s);
            }
        } else {
            ser_node(n, 0, &mut s);
        }
    }
    s
}

fn ser_node(n: &Node, depth: usize, out: &mut String) {
    let ind = "  ".repeat(depth);
    match n {
        Node::Item { label, cmd } => {
            // The golden keeps the Rust-literal escape (`\t` = 2 chars).
            let label = label.replace('\t', "\\t");
            out.push_str(&format!("{ind}item {label} | {}\n", cmd::cmd_tag(cmd)));
        }
        Node::Sep => out.push_str(&format!("{ind}sep\n")),
        Node::Sub { label, children } => {
            out.push_str(&format!("{ind}submenu {label}\n"));
            for c in children {
                ser_node(c, depth + 1, out);
            }
        }
        Node::Fixed { label, cmd, .. } => {
            out.push_str(&format!("{ind}item {label} | {}\n", cmd::cmd_tag(cmd)));
        }
        // The golden tables record the RULE, not live queue names — the
        // runtime expands them per popup.
        Node::QueueMenu => {
            out.push_str(&format!(
                "{ind}dynamic-submenu \"Move to queue\" if a selected item is queued else \"Add to queue\"\n"
            ));
            out.push_str(&format!(
                "{ind}  dynamic QueueAssign(q.id) per queue the selection can move to\n"
            ));
            out.push_str(&format!("{ind}  item Create new queue | CtxQueueCreate\n"));
        }
        Node::DynStart => {
            out.push_str(&format!(
                "{ind}dynamic \"Start <queue>\" QueueStartQ(q.id) per live queue\n"
            ));
        }
        Node::DynStop => {
            out.push_str(&format!(
                "{ind}dynamic \"Stop <queue>\" QueueStopQ(q.id) per live queue\n"
            ));
        }
    }
}

// ------------------------------------------------------------ drawing

/// `"&Find\tCtrl+F"` → ("Find", "Ctrl+F") — `&` marks the mnemonic
/// (rendered as the following char underlined by Windows; egui shows
/// the plain text), `\t` splits the accelerator column.
pub fn split_label(label: &str) -> (String, String) {
    let (text, accel) = match label.split_once('\t') {
        Some((t, a)) => (t, a.to_string()),
        None => (label, String::new()),
    };
    (crate::winmenu::strip(text), accel)
}

fn visible_headings(headings: &[(String, f32)], width: f32, overflow: f32) -> usize {
    if headings.iter().map(|(_, w)| w).sum::<f32>() <= width {
        return headings.len();
    }
    let mut used = overflow;
    headings
        .iter()
        .take_while(|(_, w)| {
            used += w;
            used <= width
        })
        .count()
}

#[cfg(test)]
#[test]
fn clipped_menu_bar_reserves_a_reachable_overflow() {
    let headings = vec![
        ("Tasks".into(), 50.0),
        ("File".into(), 40.0),
        ("View".into(), 60.0),
    ];
    assert_eq!(visible_headings(&headings, 150.0, 24.0), 3);
    assert_eq!(visible_headings(&headings, 110.0, 24.0), 1);
    assert_eq!(visible_headings(&headings, 32.0, 24.0), 0);
}

/// Menu-bar strip — the Win32 menu bar (legacy non-client area) drawn
/// at its live metrics: SM_CYMENU band (white, then a #F2F2F2 and a
/// #F0F0F0 bottom row at 144 dpi), item = DrawText width + 22px with
/// the text centred, hot item #F5F5F5 (the line under it darkens to
/// #E8E8E8). Popups open below the item; while one is open, hovering
/// another item switches to it like TrackPopupMenu's menu loop.
pub fn draw(
    ui: &mut egui::Ui,
    g: &crate::win32m::Geo,
    sh: &mut ShellState,
    core: &mut AppCore,
    sum: &SelSummary,
) {
    let ctx = ui.ctx().clone();
    let s = g.s;
    let r = g.menu;
    if r.height() <= 0.0 {
        return;
    }
    let p = ui.painter_at(r);
    let white_h = (r.height() - 2.0).max(0.0);
    p.rect_filled(
        egui::Rect::from_min_size(r.min, egui::vec2(r.width(), white_h)),
        0.0,
        egui::Color32::WHITE,
    );
    const LINE: egui::Color32 = egui::Color32::from_rgb(0xF2, 0xF2, 0xF2);
    const LINE_HOT: egui::Color32 = egui::Color32::from_rgb(0xE8, 0xE8, 0xE8);
    const HOT: egui::Color32 = egui::Color32::from_rgb(0xF5, 0xF5, 0xF5);
    const PUSHED: egui::Color32 = egui::Color32::from_rgb(0xF9, 0xF9, 0xF9);
    const LINE_PUSHED: egui::Color32 = egui::Color32::from_rgb(0xEC, 0xEC, 0xEC);
    crate::win32m::hline(&p, r.min.x, r.max.x, r.min.y + white_h, LINE);
    crate::win32m::hline(
        &p,
        r.min.x,
        r.max.x,
        r.min.y + white_h + 1.0,
        crate::win32m::FACE,
    );
    let face = crate::wintext::Face::segoe(g.sys.menu_em);
    let cell = crate::wintext::height(&ctx, &face);
    let pad = (7.34 * s).round();
    let ty = r.min.y + ((white_h - cell) / 2.0).ceil();
    let mut x = r.min.x;
    let tops = menu_bar();
    let tr = |s| crate::language::text(core.settings.desktop_language, s);
    if sh.dlgs.root_keyboard_available(&ctx) {
        let opened = ctx.input(|i| {
            if i.modifiers.alt && !i.modifiers.ctrl {
                tops.iter().position(|top| {
                    matches!(top, Node::Sub { label, .. } if crate::dlgrt::render::mnemonic(tr(label))
                        .and_then(crate::dlgrt::key_of)
                        .is_some_and(|k| i.key_pressed(k)))
                })
            } else if i.key_pressed(egui::Key::F10) {
                Some(0)
            } else if sh.menu_state.path.is_empty() && i.key_pressed(egui::Key::ArrowLeft) {
                sh.menu_open
                    .map(|index| (index + tops.len() - 1) % tops.len())
            } else {
                None
            }
        });
        if let Some(index) = opened {
            sh.ctx_open = None;
            sh.tb_drop = None;
            sh.menu_open = Some(index);
            sh.menu_kb = true;
        }
    }
    let dev = dev_open_menu();
    let headings: Vec<_> = tops
        .iter()
        .filter_map(|top| {
            let Node::Sub { label, .. } = top else {
                return None;
            };
            let text = split_label(tr(label)).0;
            let width = crate::wintext::width(&ctx, &face, &text) + 2.0 * pad;
            Some((text, width))
        })
        .collect();
    let overflow = "»";
    let overflow_width = (crate::wintext::width(&ctx, &face, overflow) + 2.0 * pad).min(r.width());
    let count = visible_headings(&headings, r.width(), overflow_width);
    let mut item_rects = Vec::new();
    let overflow_index = tops.len();
    if !dev.is_empty() && sh.menu_open.is_none() && !sh.dev_menu_done {
        if let Some(index) = headings.iter().position(|(text, _)| text == &dev) {
            sh.dev_menu_done = true;
            sh.menu_open = Some(index);
            sh.menu_kb = true;
        }
    }
    let extra =
        (count < headings.len()).then_some((overflow_index, (overflow.to_owned(), overflow_width)));
    for (k, (text, width)) in headings
        .iter()
        .take(count)
        .cloned()
        .enumerate()
        .chain(extra)
    {
        let ir = egui::Rect::from_min_size(egui::pos2(x, r.min.y), egui::vec2(width, white_h));
        let resp = ui.interact(ir, ui.scope_id().with(("menubar", k)), egui::Sense::click());
        if k == overflow_index {
            resp.clone().on_hover_text(tr("More menus"));
        }
        if resp.clicked() {
            sh.menu_open = if sh.menu_open == Some(k) {
                None
            } else {
                Some(k)
            };
        } else if resp.hovered()
            && sh.menu_open.is_some()
            && sh.menu_open != Some(k)
            && !(k == overflow_index && sh.menu_open.is_some_and(|i| i >= count))
            && (!(sh.menu_kb || sh.menu_state.kb)
                || ctx.input(|i| i.pointer.delta() != egui::Vec2::ZERO))
        {
            sh.menu_open = Some(k);
        }
        // Hover = #F5F5F5 over a #E8E8E8 line; the item whose popup
        // is open ("pushed") = #F9F9F9 over #ECECEC.
        let open = sh.menu_open == Some(k)
            || (k == overflow_index && sh.menu_open.is_some_and(|index| index >= count));
        let hot = resp.hovered() || open;
        let item_bg = if open { PUSHED } else { HOT };
        if hot {
            crate::win32m::fill(&p, ir, item_bg);
            crate::win32m::hline(
                &p,
                ir.min.x,
                ir.max.x,
                r.min.y + white_h,
                if open { LINE_PUSHED } else { LINE_HOT },
            );
        }
        crate::wintext::paint_on(
            &ui.painter_at(ir),
            &face,
            egui::pos2(ir.min.x + pad, ty),
            &text,
            crate::win32m::TEXT,
            if hot { item_bg } else { egui::Color32::WHITE },
        );
        item_rects.push((k, ir));
        x += ir.width();
    }
    // The open popup: top-left on the band's last row under the item,
    // where the Win32 menu window lands.
    if sh.menu_open != sh.menu_shown || sh.menu_kb {
        sh.menu_shown = sh.menu_open;
        sh.menu_state = crate::winmenu::State {
            kb: sh.menu_kb,
            ..Default::default()
        };
        sh.menu_kb = false;
    }
    if let Some(k) = sh.menu_open {
        let anchor = if k >= count { overflow_index } else { k };
        let Some(&(_, ir)) = item_rects.iter().find(|(i, _)| *i == anchor) else {
            sh.menu_open = None;
            return;
        };
        let mut acts = Vec::new();
        let entries = if k == overflow_index {
            headings[count..]
                .iter()
                .enumerate()
                .map(|(offset, (text, _))| crate::winmenu::Entry::Item {
                    text: text.clone(),
                    accel: String::new(),
                    enabled: true,
                    checked: false,
                    id: count + offset,
                })
                .collect()
        } else if let Node::Sub { children, .. } = &tops[k] {
            build_entries(children, sh, core, sum, &mut acts)
        } else {
            return;
        };
        let mut st = std::mem::take(&mut sh.menu_state);
        let res = crate::winmenu::show(
            &ctx,
            g,
            ("bar", k),
            egui::pos2(ir.min.x, r.max.y - 1.0),
            &entries,
            &mut st,
            Some(r),
        );
        sh.menu_state = st;
        match res {
            Some(Some(id)) if k == overflow_index => {
                sh.menu_open = Some(id);
                sh.menu_kb = sh.menu_state.kb;
                ctx.request_repaint();
            }
            Some(Some(id)) => {
                sh.menu_open = None;
                if let Some(c) = acts.get(id).copied() {
                    cmd::dispatch(sh, core, c);
                }
            }
            Some(None) => sh.menu_open = None,
            None => {}
        }
    }
}

/// Resolve a node list into popup entries for the live state; each leaf's
/// `id` indexes `acts` (the command it dispatches).
pub fn build_entries(
    nodes: &[Node],
    sh: &ShellState,
    core: &AppCore,
    sum: &SelSummary,
    acts: &mut Vec<Cmd>,
) -> Vec<crate::winmenu::Entry> {
    use crate::winmenu::Entry;
    let lang = core.settings.desktop_language;
    let mut out = Vec::new();
    for n in nodes {
        match n {
            Node::Item { label, cmd } => {
                // HideCats relabels to the action it will perform.
                let label = if *cmd == Cmd::HideCats {
                    Cow::Borrowed(cmd::hide_cats_label(core.settings.categories_visible))
                } else {
                    label.clone()
                };
                // Keep the `&` mnemonic: the popup draws it, underlined only
                // with keyboard cues on.
                let (text, accel) = match label.split_once('\t') {
                    Some((t, a)) => (t.to_string(), a.to_string()),
                    None => (label.to_string(), String::new()),
                };
                out.push(Entry::Item {
                    text: crate::language::text(lang, &text).to_owned(),
                    accel,
                    enabled: cmd::enabled(cmd, sum).unwrap_or(true),
                    checked: cmd::checked(cmd, &core.settings, sh.drop_open, sh.tray_vis)
                        == Some(true),
                    id: acts.len(),
                });
                acts.push(*cmd);
            }
            Node::Fixed {
                label,
                cmd,
                enabled,
            } => {
                out.push(Entry::Item {
                    text: crate::language::text(lang, label).to_owned(),
                    accel: String::new(),
                    enabled: *enabled,
                    checked: false,
                    id: acts.len(),
                });
                acts.push(*cmd);
            }
            Node::Sep => out.push(Entry::Sep),
            Node::Sub { label, children } => {
                out.push(Entry::Sub {
                    text: crate::language::text(lang, label).to_owned(),
                    enabled: true,
                    children: build_entries(children, sh, core, sum, acts),
                });
            }
            Node::QueueMenu => {
                let (label, targets) = queue_menu_for(core, &sh.sel_ids);
                let mut children = Vec::new();
                for (qid, name) in &targets {
                    children.push(Entry::Item {
                        // Queue names are user text: escape any '&'.
                        text: name.replace('&', "&&"),
                        accel: String::new(),
                        enabled: true,
                        checked: false,
                        id: acts.len(),
                    });
                    acts.push(Cmd::QueueAssign(*qid));
                }
                // An empty selection gets an empty submenu.
                if sum.any {
                    children.push(Entry::Item {
                        text: crate::language::text(lang, "Create new queue").into(),
                        accel: String::new(),
                        enabled: true,
                        checked: false,
                        id: acts.len(),
                    });
                    acts.push(Cmd::CtxQueueCreate);
                }
                out.push(Entry::Sub {
                    text: crate::language::text(lang, label).into(),
                    enabled: true,
                    children,
                });
            }
            Node::DynStart | Node::DynStop => {
                let start = matches!(n, Node::DynStart);
                for q in &core.queues {
                    let label = crate::language::queue_action(lang, start, &q.name);
                    out.push(Entry::Item {
                        text: label.replace('&', "&&"),
                        accel: String::new(),
                        enabled: q.running != start,
                        checked: false,
                        id: acts.len(),
                    });
                    acts.push(if start {
                        Cmd::QueueStartQ(q.id)
                    } else {
                        Cmd::QueueStopQ(q.id)
                    });
                }
            }
        }
    }
    out
}

/// The list's right-click menu (TrackPopupMenu at the cursor).
pub fn draw_ctx_popup(
    ctx: &egui::Context,
    g: &crate::win32m::Geo,
    sh: &mut ShellState,
    core: &mut AppCore,
    sum: &SelSummary,
) {
    let Some(pos) = sh.ctx_open else {
        return;
    };
    let mut acts = Vec::new();
    let nodes = if sh.ctx_kind == CtxKind::ToolbarOverflow {
        crate::toolbar::overflow_nodes(ctx, g, &core.settings, sum)
    } else {
        popup_nodes(core, sh.ctx_kind)
    };
    if nodes.is_empty() {
        sh.ctx_open = None;
        return;
    }
    let entries = build_entries(&nodes, sh, core, sum, &mut acts);
    let mut st = std::mem::take(&mut sh.ctx_state);
    let res = crate::winmenu::show(ctx, g, "ctx", pos, &entries, &mut st, None);
    sh.ctx_state = st;
    match res {
        Some(Some(id)) => {
            sh.ctx_open = None;
            if let Some(c) = acts.get(id).copied() {
                cmd::dispatch(sh, core, c);
            }
        }
        Some(None) => sh.ctx_open = None,
        None => {}
    }
}

#[cfg(debug_assertions)]
fn dev_open_menu() -> String {
    std::env::var("WDM_DEV_OPEN_MENU").unwrap_or_default()
}

#[cfg(not(debug_assertions))]
fn dev_open_menu() -> String {
    String::new()
}
