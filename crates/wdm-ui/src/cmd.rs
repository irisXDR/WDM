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

//! Shared desktop commands, selection rules, and keyboard shortcuts.

use wdm::appcore::{AppCore, FindOpts};
use wdm::model::{DLState, DesktopLanguage, DesktopTheme, DownloadItem, QueueId, Settings};

/// Every desktop command. `Sort(i)` is the View > Arrange-files position
/// (0 = order of addition); the queue payloads are live queue ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Cmd {
    AddUrl,
    AddBatch,
    AddBatchClip,
    Grabber,
    DropTarget,
    ExportEf2,
    ExportTxt,
    ImportEf2,
    ImportTxt,
    Exit,
    StopDl,
    RemoveItem,
    DownloadNow,
    Redownload,
    PauseAll,
    StopAll,
    DelCompleted,
    Find,
    FindNext,
    SchedulerDlg,
    StartQueue,
    StopQueue,
    LimOn,
    LimOff,
    LimSettings,
    LimitsDlg,
    Options,
    HideCats,
    Sort(usize),
    ToolbarCust,
    TbLarge,
    TbSmall,
    TbSkin(usize),
    Theme(DesktopTheme),
    ReduceMotion,
    Language(DesktopLanguage),
    Tray3D,
    TrayClassic,
    TrayShow,
    TrayHide,
    UrlList,
    Columns,
    FontChoose,
    FontReset,
    HelpContents,
    Tutorials,
    SchedulerHelp,
    GrabberHelp,
    Tip,
    HomePage,
    Support,
    About,
    CtxDownload,
    CtxStop,
    CtxRemove,
    CtxReDl,
    EditQueues,
    CtxMoveTop,
    CtxMoveBottom,
    CtxOpen,
    CtxOpenFolder,
    CtxOpenPage,
    CtxCopyUrl,
    CtxCopyName,
    CtxProps,
    DelFile,
    CtxDelFile,
    CtxLater,
    CtxSched,
    RefreshAddr,
    QueueAssign(QueueId),
    QueueStartQ(QueueId),
    QueueStopQ(QueueId),
    SyncQueue,
    ShowProgress,
    CtxSpeedLimit,
    CtxOpenWith,
    CtxMoveRename,
    CtxDelFromQueue,
    DblOpen,
    DblProps,
    CtxQueueCreate,
    /// Tree queue nodes: Edit queue / Schedule / Delete / Create new.
    QueueEdit(QueueId),
    QueueSched(QueueId),
    QueueDelete(QueueId),
    QueueCreate,
    /// Tree category nodes (index into `settings.categories`): Browse,
    /// Properties, Add category, Delete.
    CatBrowse(usize),
    CatProps(usize),
    CatAdd,
    CatDelete(usize),
    /// Help menu links.
    ProjectPage,
    ContactSupport,
    CheckUpdates,
    MediaRuleCatalog,
    /// Tray ▸ "Restore".
    Restore,
}

/// Arrange-files position -> list column index. Position 0 is "order of
/// addition" (usize::MAX), not a table entry.
pub const SORT_KEYS: &[usize] = &[0, 2, 3, 4, 5, 6, 7, 9, 10, 11];

/// Every command once, parameterized variants with a representative
/// payload, for truth-table and coverage tests.
pub const EVERY: &[Cmd] = &[
    Cmd::AddUrl,
    Cmd::AddBatch,
    Cmd::AddBatchClip,
    Cmd::Grabber,
    Cmd::DropTarget,
    Cmd::ExportEf2,
    Cmd::ExportTxt,
    Cmd::ImportEf2,
    Cmd::ImportTxt,
    Cmd::Exit,
    Cmd::StopDl,
    Cmd::RemoveItem,
    Cmd::DownloadNow,
    Cmd::Redownload,
    Cmd::PauseAll,
    Cmd::StopAll,
    Cmd::DelCompleted,
    Cmd::Find,
    Cmd::FindNext,
    Cmd::SchedulerDlg,
    Cmd::StartQueue,
    Cmd::StopQueue,
    Cmd::LimOn,
    Cmd::LimOff,
    Cmd::LimSettings,
    Cmd::LimitsDlg,
    Cmd::Options,
    Cmd::HideCats,
    Cmd::Sort(0),
    Cmd::Sort(1),
    Cmd::ToolbarCust,
    Cmd::TbLarge,
    Cmd::TbSmall,
    Cmd::TbSkin(0),
    Cmd::Theme(DesktopTheme::Light),
    Cmd::ReduceMotion,
    Cmd::Language(DesktopLanguage::English),
    Cmd::Tray3D,
    Cmd::TrayClassic,
    Cmd::TrayShow,
    Cmd::TrayHide,
    Cmd::UrlList,
    Cmd::Columns,
    Cmd::FontChoose,
    Cmd::FontReset,
    Cmd::HelpContents,
    Cmd::Tutorials,
    Cmd::SchedulerHelp,
    Cmd::GrabberHelp,
    Cmd::Tip,
    Cmd::HomePage,
    Cmd::Support,
    Cmd::About,
    Cmd::CtxDownload,
    Cmd::CtxStop,
    Cmd::CtxRemove,
    Cmd::CtxReDl,
    Cmd::EditQueues,
    Cmd::CtxMoveTop,
    Cmd::CtxMoveBottom,
    Cmd::CtxOpen,
    Cmd::CtxOpenFolder,
    Cmd::CtxOpenPage,
    Cmd::CtxCopyUrl,
    Cmd::CtxCopyName,
    Cmd::CtxProps,
    Cmd::DelFile,
    Cmd::CtxDelFile,
    Cmd::CtxLater,
    Cmd::CtxSched,
    Cmd::RefreshAddr,
    Cmd::QueueAssign(1),
    Cmd::QueueStartQ(1),
    Cmd::QueueStopQ(1),
    Cmd::SyncQueue,
    Cmd::ShowProgress,
    Cmd::CtxSpeedLimit,
    Cmd::CtxOpenWith,
    Cmd::CtxMoveRename,
    Cmd::CtxDelFromQueue,
    Cmd::DblOpen,
    Cmd::DblProps,
    Cmd::CtxQueueCreate,
    Cmd::QueueEdit(1),
    Cmd::QueueSched(1),
    Cmd::QueueDelete(2),
    Cmd::QueueCreate,
    Cmd::CatBrowse(0),
    Cmd::CatProps(0),
    Cmd::CatAdd,
    Cmd::CatDelete(0),
    Cmd::ProjectPage,
    Cmd::ContactSupport,
    Cmd::CheckUpdates,
    Cmd::MediaRuleCatalog,
    Cmd::Restore,
];

/// Golden-file tag for a command — the name the extractor wrote.
pub fn cmd_tag(c: &Cmd) -> String {
    use Cmd::*;
    match c {
        Sort(i) => return format!("Sort({i})"),
        QueueAssign(q) => return format!("QueueAssign({q})"),
        QueueStartQ(q) => return format!("QueueStartQ({q})"),
        QueueStopQ(q) => return format!("QueueStopQ({q})"),
        QueueEdit(q) => return format!("QueueEdit({q})"),
        QueueSched(q) => return format!("QueueSched({q})"),
        QueueDelete(q) => return format!("QueueDelete({q})"),
        CatBrowse(i) => return format!("CatBrowse({i})"),
        CatProps(i) => return format!("CatProps({i})"),
        CatDelete(i) => return format!("CatDelete({i})"),
        _ => {}
    }
    format!("{c:?}")
}

// ------------------------------------------------------------ cmd state

/// The selection-derived predicates (items and selection -> resumable,
/// stoppable, openable, plus the any/page flags).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SelSummary {
    pub any: bool,
    pub resumable: bool,
    pub stoppable: bool,
    pub openable: bool,
    pub page: bool,
    /// Some selected download sits in a queue ("Delete from queue").
    pub in_queue: bool,
}

impl SelSummary {
    /// Complete => openable; Downloading/Resolving/Finishing/Queued =>
    /// stoppable; anything else => resumable; `page` when any selected item
    /// has a parent page.
    pub fn of(items: &[DownloadItem], ids: &[u64]) -> Self {
        let mut s = SelSummary {
            any: !ids.is_empty(),
            ..Default::default()
        };
        for it in items.iter().filter(|i| ids.contains(&i.id)) {
            match it.state {
                DLState::Complete => s.openable = true,
                DLState::Downloading
                | DLState::Resolving
                | DLState::Finishing
                | DLState::Queued => s.stoppable = true,
                _ => s.resumable = true,
            }
            if it.parent_page.is_some() {
                s.page = true;
            }
            if it.queue.is_some() {
                s.in_queue = true;
            }
        }
        s
    }
}

/// The selection predicates.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Pred {
    Any,
    Resumable,
    Stoppable,
    Openable,
    Page,
    /// Only resumable or stoppable downloads can refresh their address.
    Unfinished,
    InQueue,
}

impl Pred {
    pub fn name(self) -> &'static str {
        match self {
            Pred::Any => "any",
            Pred::Resumable => "resumable",
            Pred::Stoppable => "stoppable",
            Pred::Openable => "openable",
            Pred::Page => "page",
            Pred::Unfinished => "unfinished",
            Pred::InQueue => "in_queue",
        }
    }
    fn eval(self, s: &SelSummary) -> bool {
        match self {
            Pred::Any => s.any,
            Pred::Resumable => s.resumable,
            Pred::Stoppable => s.stoppable,
            Pred::Openable => s.openable,
            Pred::Page => s.page,
            Pred::Unfinished => s.resumable || s.stoppable,
            Pred::InQueue => s.in_queue,
        }
    }
}

/// Wildcard tag for payload commands in the rules table.
#[derive(Clone, Copy)]
pub enum RuleCmd {
    C(Cmd),
    QueueAssignAny,
}

/// The `rules` table; `enabled` and `serialize_rules` both read it so the
/// golden file can never drift from the behavior.
pub const RULES: &[(RuleCmd, Pred)] = &[
    (RuleCmd::C(Cmd::DownloadNow), Pred::Resumable),
    (RuleCmd::C(Cmd::CtxDownload), Pred::Resumable),
    (RuleCmd::C(Cmd::StopDl), Pred::Stoppable),
    (RuleCmd::C(Cmd::CtxStop), Pred::Stoppable),
    (RuleCmd::C(Cmd::CtxOpen), Pred::Openable),
    (RuleCmd::C(Cmd::CtxOpenWith), Pred::Openable),
    (RuleCmd::C(Cmd::CtxOpenFolder), Pred::Openable),
    (RuleCmd::C(Cmd::CtxOpenPage), Pred::Page),
    (RuleCmd::C(Cmd::RemoveItem), Pred::Any),
    (RuleCmd::C(Cmd::CtxRemove), Pred::Any),
    (RuleCmd::C(Cmd::DelFile), Pred::Any),
    (RuleCmd::C(Cmd::CtxDelFile), Pred::Any),
    (RuleCmd::C(Cmd::Redownload), Pred::Openable),
    (RuleCmd::C(Cmd::CtxReDl), Pred::Openable),
    (RuleCmd::C(Cmd::CtxLater), Pred::Any),
    (RuleCmd::C(Cmd::CtxSched), Pred::Any),
    (RuleCmd::C(Cmd::RefreshAddr), Pred::Unfinished),
    (RuleCmd::C(Cmd::CtxMoveTop), Pred::Any),
    (RuleCmd::C(Cmd::CtxMoveBottom), Pred::Any),
    (RuleCmd::C(Cmd::CtxCopyUrl), Pred::Any),
    (RuleCmd::C(Cmd::CtxCopyName), Pred::Any),
    (RuleCmd::C(Cmd::CtxProps), Pred::Any),
    (RuleCmd::C(Cmd::CtxSpeedLimit), Pred::Any),
    (RuleCmd::C(Cmd::CtxDelFromQueue), Pred::InQueue),
    (RuleCmd::QueueAssignAny, Pred::Any),
    (RuleCmd::C(Cmd::CtxQueueCreate), Pred::Any),
    (RuleCmd::C(Cmd::EditQueues), Pred::Any),
];

/// `Some(pred)` for the gated commands, `None` for always-enabled ones.
pub fn enabled(cmd: &Cmd, s: &SelSummary) -> Option<bool> {
    RULES
        .iter()
        .find(|(rc, _)| match rc {
            RuleCmd::C(c) => c == cmd,
            RuleCmd::QueueAssignAny => matches!(cmd, Cmd::QueueAssign(_)),
        })
        .map(|(_, p)| p.eval(s))
}

/// Golden serialization of the rules table plus the toolbar's three
/// TB_ENABLEBUTTON rules (indices 1/2/4: DownloadNow, StopDl, RemoveItem).
pub fn serialize_rules() -> String {
    let mut s = String::new();
    for (rc, p) in RULES {
        let tag = match rc {
            RuleCmd::C(c) => cmd_tag(c),
            RuleCmd::QueueAssignAny => "QueueAssign(*)".to_string(),
        };
        s.push_str(&format!("{} | {}\n", tag, p.name()));
    }
    s.push_str("toolbar[DownloadNow] | resumable\n");
    s.push_str("toolbar[StopDl] | stoppable\n");
    s.push_str("toolbar[RemoveItem] | any\n");
    s
}

/// One `sync_menu_checks` rule — the expression is evaluated against
/// (settings, drop-target-open, tray-visible).
#[derive(Clone, Copy)]
pub enum CheckSrc {
    DropTargetOpen,
    CatsHidden,
    ShowProgress,
    ToolbarLarge,
    NotToolbarLarge,
    LimiterOn,
    NotLimiterOn,
    Theme(DesktopTheme),
    ReduceMotion,
    TrayClassic,
    Tray3D,
    TrayVis,
    NotTrayVis,
    DblOpen,
    NotDblOpen,
}

impl CheckSrc {
    /// Golden-file expression text.
    pub fn expr(self) -> &'static str {
        match self {
            CheckSrc::DropTargetOpen => "drop_target_open",
            CheckSrc::CatsHidden => "!categories_visible",
            CheckSrc::ShowProgress => "show_progress",
            CheckSrc::ToolbarLarge => "toolbar_large",
            CheckSrc::NotToolbarLarge => "!toolbar_large",
            CheckSrc::LimiterOn => "limiter_on",
            CheckSrc::NotLimiterOn => "!limiter_on",
            CheckSrc::Theme(DesktopTheme::Light) => "desktop_theme=light",
            CheckSrc::Theme(DesktopTheme::Dark) => "desktop_theme=dark",
            CheckSrc::Theme(DesktopTheme::System) => "desktop_theme=system",
            CheckSrc::ReduceMotion => "reduce_motion",
            CheckSrc::TrayClassic => "tray_classic",
            CheckSrc::Tray3D => "!tray_classic",
            CheckSrc::TrayVis => "tray_visible",
            CheckSrc::NotTrayVis => "!tray_visible",
            CheckSrc::DblOpen => "dbl_click_open",
            CheckSrc::NotDblOpen => "!dbl_click_open",
        }
    }
    fn eval(self, st: &Settings, drop_open: bool, tray_vis: bool) -> bool {
        match self {
            CheckSrc::DropTargetOpen => drop_open,
            CheckSrc::CatsHidden => !st.categories_visible,
            CheckSrc::ShowProgress => st.show_progress,
            CheckSrc::ToolbarLarge => st.toolbar_large,
            CheckSrc::NotToolbarLarge => !st.toolbar_large,
            CheckSrc::LimiterOn => st.limiter_on,
            CheckSrc::NotLimiterOn => !st.limiter_on,
            CheckSrc::Theme(theme) => st.desktop_theme == theme,
            CheckSrc::ReduceMotion => st.reduce_motion,
            CheckSrc::TrayClassic => st.tray_classic,
            CheckSrc::Tray3D => !st.tray_classic,
            CheckSrc::TrayVis => tray_vis,
            CheckSrc::NotTrayVis => !tray_vis,
            CheckSrc::DblOpen => st.dbl_click_open,
            CheckSrc::NotDblOpen => !st.dbl_click_open,
        }
    }
}

/// The `sync_menu_checks` table — `checked` and `serialize_checks`
/// share it.
pub const CHECKS: &[(Cmd, CheckSrc)] = &[
    (Cmd::DropTarget, CheckSrc::DropTargetOpen),
    (Cmd::HideCats, CheckSrc::CatsHidden),
    (Cmd::ShowProgress, CheckSrc::ShowProgress),
    (Cmd::TbLarge, CheckSrc::ToolbarLarge),
    (Cmd::TbSmall, CheckSrc::NotToolbarLarge),
    (Cmd::LimOn, CheckSrc::LimiterOn),
    (Cmd::LimOff, CheckSrc::NotLimiterOn),
    (Cmd::Theme(DesktopTheme::Light), CheckSrc::Theme(DesktopTheme::Light)),
    (Cmd::Theme(DesktopTheme::Dark), CheckSrc::Theme(DesktopTheme::Dark)),
    (Cmd::Theme(DesktopTheme::System), CheckSrc::Theme(DesktopTheme::System)),
    (Cmd::ReduceMotion, CheckSrc::ReduceMotion),
    (Cmd::Tray3D, CheckSrc::Tray3D),
    (Cmd::TrayClassic, CheckSrc::TrayClassic),
    (Cmd::TrayShow, CheckSrc::TrayVis),
    (Cmd::TrayHide, CheckSrc::NotTrayVis),
    (Cmd::DblOpen, CheckSrc::DblOpen),
    (Cmd::DblProps, CheckSrc::NotDblOpen),
];

/// app.rs `sync_menu_checks` — `Some(v)` for the checkable commands.
/// `drop_open`/`tray_vis` are shell-side window state (the drop target
/// stub and the tray-icon toggle), matching `IsWindow`/`tray_vis` in
/// the original.
pub fn checked(cmd: &Cmd, st: &Settings, drop_open: bool, tray_vis: bool) -> Option<bool> {
    if let Cmd::Language(language) = cmd {
        return Some(st.desktop_language == *language);
    }
    if let Cmd::TbSkin(choice) = cmd {
        return crate::toolbar::BUILTIN_SKINS
            .get(*choice)
            .map(|(_, skin)| st.toolbar_skin == *skin);
    }
    CHECKS
        .iter()
        .find(|(c, _)| c == cmd)
        .map(|(_, s)| s.eval(st, drop_open, tray_vis))
}

/// Golden serialization of the checks table + the HideCats dynamic
/// caption rule (app.rs:4656-4677 — the label flips to the action it
/// will perform).
pub fn serialize_checks() -> String {
    let mut s = String::new();
    for (c, src) in CHECKS {
        s.push_str(&format!("{} | {}\n", cmd_tag(c), src.expr()));
    }
    for &(language, _) in crate::language::CHOICES {
        let tag = serde_json::to_value(language).unwrap();
        s.push_str(&format!(
            "{:?} | language={}\n",
            Cmd::Language(language),
            tag.as_str().unwrap()
        ));
    }
    for (choice, (_, skin)) in crate::toolbar::BUILTIN_SKINS.iter().enumerate() {
        s.push_str(&format!(
            "{:?} | toolbar_skin={skin:?}\n",
            Cmd::TbSkin(choice)
        ));
    }
    s.push_str(
        "dynamic-label HideCats: \"Hide &categories\" when categories_visible else \"Show &categories\"\n",
    );
    s
}

/// The dynamic HideCats caption — "the action it will perform"
/// (app.rs:4656-4677).
pub fn hide_cats_label(categories_visible: bool) -> &'static str {
    if categories_visible {
        "Hide &categories"
    } else {
        "Show &categories"
    }
}

// ------------------------------------------------------------ accel keys

/// Non-command accelerator actions — Ctrl+A selects all visible rows,
/// F5 rebuilds the list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Accel {
    Cmd(Cmd),
    SelectAll,
    Refresh,
}

/// One accelerator row — `accel_key` evaluates it; `serialize_accels`
/// prints the golden columns.
pub struct AccelDef {
    /// Golden key column ("Delete", "Ctrl+A", "F3"…).
    pub label: &'static str,
    pub key: egui::Key,
    /// `Some(true)` = `+ctrl` required, `Some(false)` = `-ctrl`
    /// forbidden, `None` = don't care.
    pub ctrl: Option<bool>,
    pub shift: Option<bool>,
    /// Only fires when `enter_ok` (the list/tree has focus).
    pub enter_ok: bool,
    /// Golden action column.
    pub action: &'static str,
    pub accel: Accel,
}

/// app.rs `accel_key` — the table it implements.
pub const ACCELS: &[AccelDef] = &[
    AccelDef {
        label: "Delete",
        key: egui::Key::Delete,
        ctrl: Some(false),
        shift: None,
        enter_ok: false,
        action: "Cmd::CtxRemove",
        accel: Accel::Cmd(Cmd::CtxRemove),
    },
    AccelDef {
        label: "Enter",
        key: egui::Key::Enter,
        ctrl: Some(false),
        shift: Some(false),
        enter_ok: true,
        action: "Cmd::CtxProps",
        accel: Accel::Cmd(Cmd::CtxProps),
    },
    AccelDef {
        label: "Ctrl+A",
        key: egui::Key::A,
        ctrl: Some(true),
        shift: Some(false),
        enter_ok: false,
        action: "SelectAll",
        accel: Accel::SelectAll,
    },
    AccelDef {
        label: "Ctrl+F",
        key: egui::Key::F,
        ctrl: Some(true),
        shift: Some(false),
        enter_ok: false,
        action: "Cmd::Find",
        accel: Accel::Cmd(Cmd::Find),
    },
    AccelDef {
        label: "F3",
        key: egui::Key::F3,
        ctrl: Some(false),
        shift: None,
        enter_ok: false,
        action: "Cmd::FindNext",
        accel: Accel::Cmd(Cmd::FindNext),
    },
    AccelDef {
        label: "F5",
        key: egui::Key::F5,
        ctrl: Some(false),
        shift: None,
        enter_ok: false,
        action: "RefreshList",
        accel: Accel::Refresh,
    },
    AccelDef {
        label: "Ctrl+M",
        key: egui::Key::M,
        ctrl: Some(true),
        shift: Some(false),
        enter_ok: false,
        action: "Cmd::CtxMoveRename",
        accel: Accel::Cmd(Cmd::CtxMoveRename),
    },
    AccelDef {
        label: "Ctrl+O",
        key: egui::Key::O,
        ctrl: Some(true),
        shift: Some(false),
        enter_ok: false,
        action: "Cmd::CtxOpen",
        accel: Accel::Cmd(Cmd::CtxOpen),
    },
    AccelDef {
        label: "Ctrl+Shift+O",
        key: egui::Key::O,
        ctrl: Some(true),
        shift: Some(true),
        enter_ok: false,
        action: "Cmd::CtxOpenFolder",
        accel: Accel::Cmd(Cmd::CtxOpenFolder),
    },
];

/// app.rs `accel_key`. `enter_ok` is "the list has focus" (the Win32
/// shell binds it to the list and the tree — Enter is only CtxProps on
/// the list, because the tree's Enter activates the node itself).
pub fn accel_key(key: egui::Key, ctrl: bool, shift: bool, enter_ok: bool) -> Option<Accel> {
    ACCELS
        .iter()
        .find(|a| {
            a.key == key
                && a.ctrl.map(|c| c == ctrl).unwrap_or(true)
                && a.shift.map(|s| s == shift).unwrap_or(true)
                && (!a.enter_ok || enter_ok)
        })
        .map(|a| a.accel)
}

/// Golden serialization — `# key | mods | list-only | action`.
pub fn serialize_accels() -> String {
    let mut s = String::from("# key | mods(+required -forbidden) | list-only(enter_ok) | action\n");
    for a in ACCELS {
        let mut mods = String::new();
        match a.ctrl {
            Some(true) => mods.push_str("+ctrl "),
            Some(false) => mods.push_str("-ctrl "),
            None => {}
        }
        match a.shift {
            Some(true) => mods.push_str("+shift "),
            Some(false) => mods.push_str("-shift "),
            None => {}
        }
        s.push_str(&format!(
            "{} | {} | {} | {}\n",
            a.label,
            mods.trim_end(),
            if a.enter_ok { "yes" } else { "no" },
            a.action
        ));
    }
    s
}

// ------------------------------------------------------------ dispatch

/// `App::dispatch` — every Cmd's behaviour, routed onto `ShellState`
/// and `AppCore` (what the Win32 shell did through RefCell borrows and
/// dlg:: calls). Dialog cmds go through `ShellState::open_named`.
pub fn dispatch(sh: &mut crate::shell::ShellState, core: &mut AppCore, cmd: Cmd) {
    match cmd {
        Cmd::AddUrl => crate::dialogs::open_add_url(sh, core, None),
        Cmd::AddBatch => crate::dialogs::open_batch(sh, core),
        Cmd::AddBatchClip => sh.add_batch_clipboard(core),
        Cmd::Grabber => crate::dialogs::open_grabber(sh, core),
        Cmd::DropTarget => sh.toggle_drop_target(core),
        Cmd::ExportEf2 => sh.export_via_dialog(core, true),
        Cmd::ExportTxt => crate::dialogs::open_export_list(sh, core),
        Cmd::ImportEf2 => sh.import_via_dialog(core, true),
        Cmd::ImportTxt => sh.import_via_dialog(core, false),
        Cmd::Exit => crate::dialogs::open_exit(sh, core),
        Cmd::StopDl | Cmd::CtxStop => {
            let ids = sh.sel_ids.clone();
            let count = core.stop_confirmation_count(&ids);
            if count > 0 {
                crate::dialogs::open_confirm_stop(sh, core, count, move |core| core.stop_ids(&ids));
            } else {
                core.stop_ids(&ids);
            }
        }
        Cmd::RemoveItem | Cmd::CtxRemove => sh.remove_or_confirm(core, false),
        Cmd::DownloadNow | Cmd::CtxDownload => core.start_ids(&sh.sel_ids),
        Cmd::Redownload | Cmd::CtxReDl => core.redownload(&sh.sel_ids),
        Cmd::PauseAll => core.pause_all(),
        Cmd::StopAll => {
            let ids: Vec<u64> = core.items.iter().map(|i| i.id).collect();
            let count = core.stop_confirmation_count(&ids);
            if count > 0 {
                crate::dialogs::open_confirm_stop(sh, core, count, |core| core.stop_all());
            } else {
                core.stop_all();
            }
        }
        Cmd::DelCompleted => core.remove_completed(),
        Cmd::DelFile | Cmd::CtxDelFile => sh.remove_or_confirm(core, true),
        Cmd::CtxLater => {
            let qid = core.settings.download_later_queue;
            core.assign_queue_from_ui(&sh.sel_ids, qid);
        }
        Cmd::CtxSched | Cmd::SchedulerDlg | Cmd::EditQueues => {
            crate::dialogs::open_scheduler(sh, core, 0, None)
        }
        Cmd::RefreshAddr => {
            if let Some((id, address)) = core
                .items
                .iter()
                .find(|it| sh.sel_ids.contains(&it.id) && it.state != DLState::Complete)
                .map(|it| (it.id, it.url.clone()))
            {
                crate::dialogs::open_prompt(
                    sh,
                    core,
                    "Refresh download address",
                    "New address for this download",
                    &address,
                    move |core, address| {
                        if let Err(err) = core.refresh_download_address(id, &address) {
                            core.emit(wdm::appcore::Effect::Tip(err));
                        }
                    },
                );
            }
        }
        Cmd::QueueAssign(q) => {
            core.assign_queue_from_ui(&sh.sel_ids, q);
        }
        Cmd::QueueStartQ(q) => core.queue_start(q),
        Cmd::QueueStopQ(q) => core.queue_stop(q),
        Cmd::SyncQueue => {
            let queue = core.ensure_synchronization_queue();
            core.queue_start(queue);
        }
        Cmd::ShowProgress => {
            core.settings.show_progress = !core.settings.show_progress;
            core.save_state();
        }
        Cmd::Find => crate::dialogs::open_find(sh, core),
        Cmd::FindNext => sh.find_next(core),
        Cmd::StartQueue => core.queue_start(1),
        Cmd::StopQueue => core.queue_stop(1),
        Cmd::LimOn => core.set_limiter(true),
        Cmd::LimOff => core.set_limiter(false),
        Cmd::LimSettings => crate::effects::open_speed_limiter(sh, core),
        Cmd::LimitsDlg => crate::dialogs::open_download_limits(sh, core),
        Cmd::Options => crate::dialogs::open_options(sh, core, 0),
        Cmd::HideCats => {
            core.settings.categories_visible = !core.settings.categories_visible;
            core.save_state();
        }
        Cmd::Sort(0) => core.sort_by(usize::MAX),
        Cmd::Sort(i) => core.sort_by(*SORT_KEYS.get(i - 1).unwrap_or(&0)),
        Cmd::ToolbarCust => crate::dialogs::open_toolbar_customize(sh, core),
        Cmd::TbSkin(choice) => {
            if let Some((_, skin)) = crate::toolbar::BUILTIN_SKINS.get(choice) {
                core.set_toolbar_skin(skin.clone());
            }
        }
        Cmd::UrlList => crate::dialogs::open_url_list(sh, core),
        Cmd::Columns => crate::dialogs::open_columns(sh, core),
        Cmd::TbLarge | Cmd::TbSmall => {
            let large = cmd == Cmd::TbLarge;
            if core.settings.toolbar_large != large {
                core.settings.toolbar_large = large;
                core.save_state();
            }
        }
        Cmd::Language(language) => core.set_desktop_language(language),
        Cmd::Theme(theme) => core.set_desktop_theme(theme),
        Cmd::ReduceMotion => core.set_reduce_motion(!core.settings.reduce_motion),
        Cmd::Tray3D | Cmd::TrayClassic => {
            let classic = cmd == Cmd::TrayClassic;
            if let Some(Some(tray)) = &sh.tray {
                if let Err(error) = tray.set_style(classic) {
                    core.emit(wdm::appcore::Effect::Tip(format!("Could not change the tray icon. {error}")));
                    return;
                }
            }
            core.settings.tray_classic = classic;
            core.save_state();
        }
        Cmd::TrayShow => {
            core.settings.tray_visible = true;
            core.save_state();
            sh.tray_vis = true;
            if let Some(Some(t)) = &sh.tray {
                t.set_visible(true);
            }
        }
        Cmd::TrayHide => {
            core.settings.tray_visible = false;
            core.save_state();
            sh.tray_vis = false;
            if let Some(Some(t)) = &sh.tray {
                t.set_visible(false);
            }
        }
        Cmd::CtxSpeedLimit => {
            if let Some(&id) = sh.sel_ids.first() {
                crate::dialogs::open_item_speed_limit(sh, core, id);
            }
        }
        Cmd::FontChoose => crate::dialogs::open_font(sh, core),
        Cmd::FontReset => {
            core.settings.font_name.clear();
            core.settings.font_style.clear();
            core.settings.font_script.clear();
            core.settings.font_size_pt = 0;
            crate::theme::set_ui_font(None, 0.0);
            core.save_state();
        }
        Cmd::Tutorials => {
            crate::dialogs::open_help_topic(sh, core, crate::dialogs::HelpTopic::Downloads)
        }
        Cmd::SchedulerHelp => {
            crate::dialogs::open_help_topic(sh, core, crate::dialogs::HelpTopic::Scheduler)
        }
        Cmd::GrabberHelp => {
            crate::dialogs::open_help_topic(sh, core, crate::dialogs::HelpTopic::Grabber)
        }
        Cmd::HelpContents => crate::dialogs::open_help(sh, core),
        Cmd::Tip => crate::dialogs::open_tip_of_day(sh, core),
        Cmd::HomePage => sh.open_url("https://ko-fi.com/irisxdr"),
        Cmd::Support => sh.open_url("https://github.com/sponsors/irisXDR"),
        Cmd::About => crate::effects::open_about(sh, core),
        Cmd::CtxMoveTop => core.move_in_queue(&sh.sel_ids, true),
        Cmd::CtxMoveBottom => core.move_in_queue(&sh.sel_ids, false),
        Cmd::CtxOpen => {
            if let Some(it) = first_sel(core, sh) {
                if it.state == DLState::Complete {
                    let p = it.save_path();
                    sh.open_path(&p);
                }
            }
        }
        Cmd::CtxOpenFolder => {
            if let Some(it) = first_sel(core, sh) {
                let p = it.save_path();
                sh.open_folder(&p);
            }
        }
        Cmd::CtxOpenPage => {
            if let Some(it) = first_sel(core, sh) {
                if let Some(p) = it.parent_page.clone() {
                    sh.open_url(&p);
                }
            }
        }
        Cmd::CtxCopyUrl => {
            if let Some(it) = first_sel(core, sh) {
                sh.clipboard_out = Some(it.url.clone());
            }
        }
        Cmd::CtxCopyName => {
            if let Some(it) = first_sel(core, sh) {
                sh.clipboard_out = Some(it.disp_name().to_string());
            }
        }
        Cmd::CtxOpenWith => {
            if let Some(it) = first_sel(core, sh) {
                if it.state == DLState::Complete {
                    let p = it.save_path();
                    sh.open_with(&p);
                }
            }
        }
        Cmd::CtxMoveRename => {
            if let Some(it) = first_sel(core, sh) {
                let (id, dir, name) = (it.id, it.save_dir.clone(), it.filename.clone());
                let picked = rfd::FileDialog::new()
                    .set_title("Move/Rename")
                    .set_directory(&dir)
                    .set_file_name(&name)
                    .save_file();
                if let Some(p) = picked {
                    if let Err(e) = core.move_rename(id, &p) {
                        sh.tip(core, format!("Cannot move the file: {e}"));
                    }
                }
            }
        }
        Cmd::CtxDelFromQueue => core.remove_from_queue(&sh.sel_ids),
        Cmd::DblOpen | Cmd::DblProps => {
            core.settings.dbl_click_open = cmd == Cmd::DblOpen;
            core.save_state();
        }
        Cmd::CtxQueueCreate | Cmd::QueueCreate => {
            // From the list menu, move the selection into the new queue.
            let ids = if cmd == Cmd::CtxQueueCreate {
                sh.sel_ids.clone()
            } else {
                vec![]
            };
            crate::dialogs::open_prompt(
                sh,
                core,
                "Enter queue name",
                "Enter a name for the new queue that will be displayed in the list of queues",
                "Additional download queue",
                move |core, name| {
                    if let Some(q) = core.create_queue(&name) {
                        if !ids.is_empty() {
                            core.assign_queue_from_ui(&ids, q);
                        }
                    }
                },
            );
        }
        Cmd::QueueEdit(q) => crate::dialogs::open_scheduler(sh, core, 1, Some(q)),
        Cmd::QueueSched(q) => crate::dialogs::open_scheduler(sh, core, 0, Some(q)),
        Cmd::QueueDelete(q) => {
            core.delete_queue(q);
        }
        Cmd::CatBrowse(i) => {
            if let Some(c) = core.settings.categories.get(i) {
                let d = c.dir_or(&core.settings.download_dir);
                sh.open_path(&d);
            }
        }
        Cmd::CatProps(_) | Cmd::CatAdd => {
            let edit = match cmd {
                Cmd::CatProps(i) => i,
                _ => usize::MAX,
            };
            sh.dlgs.open(
                &wdm::layouts::D204,
                "WDM categories",
                false,
                Box::new(crate::dialogs::CategoriesDlg::new_direct(
                    edit,
                    std::rc::Rc::new(|t| rfd::FileDialog::new().set_title(t).pick_folder()),
                )),
                core,
            );
        }
        Cmd::CatDelete(i) => {
            core.delete_category(i);
        }
        Cmd::ProjectPage => sh.open_url("https://github.com/irisXDR/WDM"),
        Cmd::ContactSupport => {
            use crate::dialogs::tips::{ReportProblem, SUPPORT_REPORT};
            sh.dlgs.open(
                &SUPPORT_REPORT,
                SUPPORT_REPORT.cap,
                false,
                Box::new(ReportProblem),
                core,
            );
        }
        Cmd::CheckUpdates => core.check_for_updates(),
        Cmd::MediaRuleCatalog => {
            let current = core.settings.media_catalog_url.clone();
            crate::dialogs::open_prompt(
                sh, core, "Media rule catalog", "HTTPS catalog URL (blank to turn off)",
                &current, |core, input| core.configure_media_catalog(&input),
            );
        }
        Cmd::Restore => {
            core.window_visible = true;
            sh.show_window = true;
        }
        Cmd::CtxProps => {
            if let Some(it) = first_sel(core, sh) {
                let id = it.id;
                sh.dlgs.open(
                    &wdm::layouts::D135,
                    "File Properties",
                    false,
                    Box::new(crate::dialogs::Properties::new(
                        id,
                        std::rc::Rc::new(|t| rfd::FileDialog::new().set_title(t).pick_folder()),
                    )),
                    core,
                );
            }
        }
    }
}

fn first_sel<'a>(core: &'a AppCore, sh: &ShellStateRef) -> Option<&'a DownloadItem> {
    let id = *sh.sel_ids.first()?;
    core.items.iter().find(|i| i.id == id)
}

type ShellStateRef = crate::shell::ShellState;

/// F3: continue the last find. Scans the visible rows after the first
/// selected row; a miss tips "Search complete" (no wrap), an empty needle
/// reopens the find dialog.
impl crate::shell::ShellState {
    pub fn find_next(&mut self, core: &mut AppCore) {
        if self.find_needle.borrow().is_empty() {
            crate::dialogs::open_find(self, core);
            return;
        }
        let visible: Vec<u64> = core.visible_items(self.sel).iter().map(|i| i.id).collect();
        let after = self
            .sel_ids
            .iter()
            .copied()
            .min_by_key(|id| visible.iter().position(|v| v == id).unwrap_or(usize::MAX));
        let opts: FindOpts = self.find_opts.get();
        let needle = self.find_needle.borrow().clone();
        match core.find_next(self.sel, after, &needle, &opts) {
            Some(id) => {
                self.sel_ids = vec![id];
                self.scroll_to = Some(id);
            }
            None => self.tip(core, "Search complete. No more matching downloads."),
        }
    }
}
