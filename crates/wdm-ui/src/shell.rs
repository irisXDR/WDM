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

//! Desktop window, selection, clipboard, and dialog state.

use std::path::Path;

use wdm::appcore::{AppCore, FindOpts, NullPlatform, Platform, Sel};

use crate::dlgrt::DialogManager;

/// A native egui window for a notice or font picker.
pub struct StubWin {
    pub title: String,
    pub body: StubBody,
    pub open: bool,
}

pub enum StubBody {
    /// One text block + a Close button.
    Info(String),
    /// "Choose Font..." — the real picker (dialogs::font).
    Font(crate::dialogs::font::FontPick),
}

/// UI-side state: the shell half of what the Win32 `App` struct held.
pub struct ShellState {
    pub(crate) native_events: Option<crate::tray::NativeEvents>,
    /// Which tree slice the list shows.
    pub sel: Sel,
    /// Selected item ids (row order of the click — NOT sorted).
    pub sel_ids: Vec<u64>,
    /// Shift-click anchor (the id clicked last WITHOUT ctrl/shift).
    pub anchor: Option<u64>,
    /// Ask `list` to scroll this id into view next frame.
    pub scroll_to: Option<u64>,
    /// Open template-based dialogs.
    pub dlgs: DialogManager,
    pub(crate) grabber_session:
        std::rc::Weak<std::cell::RefCell<crate::dialogs::grabber::GrabSession>>,
    /// Open notices and font pickers.
    pub stubs: Vec<StubWin>,
    /// Last find needle and options (Find/FindNext). Shared cells so the
    /// Find dialog, which only sees `DlgCtx` and `AppCore`, writes back.
    pub find_needle: std::rc::Rc<std::cell::RefCell<String>>,
    pub find_opts: std::rc::Rc<std::cell::Cell<FindOpts>>,
    /// The session-only last pick in D298 (0 numbered / 1 overwrite /
    /// 2 reuse), shared with the DupLink dialog.
    pub dup_sel: std::rc::Rc<std::cell::Cell<u8>>,
    /// Category-tree expansion by root index. First build: only "All
    /// Downloads" open.
    pub tree_open: [bool; 5],
    /// Win32 focus model: the selected tree node paints blue only while
    /// the tree holds focus, grey otherwise. Starts false.
    pub tree_focused: bool,
    /// Clipboard-monitor dedupe: the last text read.
    pub clip_text: Option<String>,
    /// Next clipboard write, drained by the frame into ctx.copy_text.
    pub clipboard_out: Option<String>,
    /// Tray icon registered (View > WDM tray icon).
    pub tray_vis: bool,
    pub(crate) toolbar_skin: (wdm::model::ToolbarSkin, Vec<egui::ImageSource<'static>>),
    /// The tray icon: `None` until the first frame builds it (lazy, so
    /// headless `ShellState::new` never touches the OS), `Some(None)`
    /// after a failed build (no StatusNotifier host).
    pub tray: Option<Option<crate::tray::Tray>>,
    /// Floating drop-target stub window open.
    pub drop_open: bool,
    /// OLE drop-target channel and hover flag; `ole_drop::drain` moves
    /// queued URL/text/file drops into the core. Inert off Windows.
    pub ole: crate::ole_drop::State,
    /// Where the drop target's right-click menu floats: the stub viewport
    /// is too small to host it.
    pub drop_menu: Option<egui::Pos2>,
    /// Whether the drop-menu viewport has held OS focus yet, so "lost
    /// focus => dismiss" doesn't fire on the first frames.
    pub drop_menu_had_focus: bool,
    /// Close-after-save requested (Effect::Exit seen).
    pub exit_requested: bool,
    /// A real quit is in flight: the close-request interceptor must NOT
    /// turn it into a tray-minimize.
    pub quit_pending: bool,
    /// Effect::ShowWindow seen; the frame turns it into Focus plus
    /// Minimized(false).
    pub show_window: bool,
    /// The viewport is minimized (IsIconic), refreshed each frame; a tray
    /// click restores.
    pub minimized: bool,
    /// The macOS app menu bar. None off-macOS or after a failed init; the
    /// in-window bar always renders.
    pub menubar: Option<crate::menubar::MacMenu>,
    /// (rect, maximized) captured from the viewport each frame, written
    /// into `settings.window`/`win_max` by `persist_window` before every
    /// save.
    pub win_rect: Option<((i32, i32, i32, i32), bool)>,
    /// OS services for open_path/open_folder/open_url, the same trait
    /// AppCore uses: SystemPlatform in the app, NullPlatform in tests.
    pub platform: Box<dyn Platform>,
    /// Clipboard handle; None when the OS clipboard is unavailable
    /// (headless). Polling reads text only.
    pub clipboard: Option<arboard::Clipboard>,
    /// Clipboard-read seam for headless tests: the next paste reads it once
    /// instead of the real clipboard.
    pub clipboard_in: Option<String>,
    /// Frames painted since start; the WDM_SHOT hook waits for the window
    /// to settle.
    pub shot_frames: u32,
    /// First-frame window geometry applied. ViewportBuilder sizes go through
    /// winit logical units at monitor scale, so the saved rect is set with
    /// ViewportCommands after the ppp pin instead.
    pub geo_applied: bool,
    /// Frames spent waiting for the initial outer rect to include window
    /// decorations. Undecorated/compositor-corner cases use this as a
    /// bounded grace period rather than blocking startup forever.
    pub geo_wait_frames: u32,
    /// WDM_DEV_OPEN_DLG handled.
    pub dev_opened: bool,
    /// Tree vertical scroll (content px, item-granular).
    pub tree_scroll: f32,
    /// List: top visible row index (LVM_GETTOPINDEX) and horizontal scroll
    /// offset in px.
    pub list_top: usize,
    pub list_scroll_x: f32,
    /// Fractional wheel remainders (list rows, tree rows): slow trackpad
    /// motion still adds up to a row via `scroll::take_whole`.
    pub list_wheel_rem: f32,
    pub tree_wheel_rem: f32,
    /// The listview's focused item (LVIS_FOCUSED, the last clicked row);
    /// gets the dotted focus rectangle while the list has focus.
    pub list_focus: Option<u64>,
    /// The previous rebuild's row count and tree selection, for the
    /// viewport rules, plus the one-shot "scroll to latest" first tick.
    pub list_prev_rows: usize,
    pub list_prev_sel: Option<Sel>,
    pub list_scroll_end_once: bool,
    /// Column being resized by a header-divider drag: (column, width at
    /// drag start, pointer x at drag start).
    pub col_drag: Option<(usize, f32, f32)>,
    /// Open top-level menu-bar index.
    pub menu_open: Option<usize>,
    /// The menu-bar popup the state below belongs to.
    pub menu_shown: Option<usize>,
    pub menu_state: crate::winmenu::State,
    /// The next menu-bar popup opens in keyboard mode.
    pub menu_kb: bool,
    pub dev_menu_done: bool,
    /// List context menu: its screen anchor while open.
    pub ctx_open: Option<egui::Pos2>,
    pub ctx_state: crate::winmenu::State,
    /// Which right-click menu `ctx_open` shows (list, tree node, column
    /// header, toolbar).
    pub ctx_kind: crate::menus::CtxKind,
    /// Toolbar queue drop-down: (toolbar index, anchor) while open.
    pub tb_drop: Option<(usize, egui::Pos2)>,
    pub tb_drop_state: crate::winmenu::State,
}

impl Default for ShellState {
    fn default() -> Self {
        ShellState::new(Box::new(NullPlatform))
    }
}

impl ShellState {
    pub fn new(platform: Box<dyn Platform>) -> Self {
        ShellState {
            sel: Sel::All,
            sel_ids: vec![],
            anchor: None,
            scroll_to: None,
            native_events: None,
            dlgs: DialogManager::new(),
            grabber_session: Default::default(),
            stubs: vec![],
            find_needle: std::rc::Rc::new(std::cell::RefCell::new(String::new())),
            find_opts: std::rc::Rc::new(std::cell::Cell::new(FindOpts::default())),
            dup_sel: std::rc::Rc::new(std::cell::Cell::new(0)),
            tree_open: [true, false, false, false, false],
            tree_focused: false,
            clip_text: None,
            clipboard_out: None,
            tray_vis: true,
            toolbar_skin: Default::default(),
            tray: None,
            drop_open: false,
            ole: crate::ole_drop::State::new(),
            drop_menu: None,
            drop_menu_had_focus: false,
            exit_requested: false,
            quit_pending: false,
            show_window: false,
            minimized: false,
            menubar: None,
            win_rect: None,
            platform,
            clipboard: arboard::Clipboard::new().ok(),
            clipboard_in: None,
            shot_frames: 0,
            geo_applied: false,
            geo_wait_frames: 0,
            dev_opened: false,
            tree_scroll: 0.0,
            list_top: 0,
            list_scroll_x: 0.0,
            list_wheel_rem: 0.0,
            tree_wheel_rem: 0.0,
            list_focus: None,
            list_prev_rows: 0,
            list_prev_sel: None,
            list_scroll_end_once: true,
            col_drag: None,
            menu_open: None,
            menu_shown: None,
            menu_state: Default::default(),
            menu_kb: false,
            dev_menu_done: false,
            ctx_open: None,
            ctx_state: Default::default(),
            ctx_kind: Default::default(),
            tb_drop: None,
            tb_drop_state: Default::default(),
        }
    }

    /// One clipboard text read: the `clipboard_in` test seam wins, else the
    /// real clipboard (`None` or error gives "").
    pub fn clipboard_text(&mut self) -> String {
        if let Some(t) = self.clipboard_in.take() {
            return t;
        }
        self.clipboard
            .as_mut()
            .and_then(|c| c.get_text().ok())
            .unwrap_or_default()
    }

    /// Clipboard URL list -> `add_urls_from_text` import-dedup, a tip, and
    /// the optional "queue panel on closing batch dialogs" Scheduler open.
    pub fn add_batch_clipboard(&mut self, core: &mut AppCore) {
        let text = self.clipboard_text();
        let n = core.batch_saves(|c| c.add_urls_from_text(&text));
        self.tip(
            core,
            format!("Added {} download(s) from clipboard to the queue.", n),
        );
        if n > 0 && core.settings.queue_panel_batch {
            let q = core.settings.download_later_queue;
            core.emit(wdm::appcore::Effect::SchedulerQueue {
                tab: 1,
                queue: Some(q),
            });
        }
    }

    /// The real D147-backed notice; the text is never lost.
    pub fn tip(&mut self, core: &mut AppCore, text: impl Into<String>) {
        crate::dialogs::open_tip(self, core, text);
    }

    /// Gated on settings: no selection is a no-op, confirm off acts
    /// immediately, otherwise open the confirm dialog.
    pub fn remove_or_confirm(&mut self, core: &mut AppCore, del_files: bool) {
        if self.sel_ids.is_empty() {
            return;
        }
        if core.settings.confirm_delete {
            crate::dialogs::open_confirm_del(self, core, del_files);
        } else if del_files {
            core.delete_files(&self.sel_ids);
        } else {
            core.remove_ids(&self.sel_ids, false);
        }
    }

    /// Tasks > Show drop target toggle, through `drop_target::toggle` so
    /// the persisted flag stays in step.
    pub fn toggle_drop_target(&mut self, core: &mut wdm::appcore::AppCore) {
        crate::drop_target::toggle(self, core);
    }

    /// Export the list through a native save dialog: the WDM export file
    /// skips the format picker, the text export goes through
    /// dlg::export_list in dispatch.
    pub fn export_via_dialog(&mut self, core: &mut AppCore, ef2: bool) {
        let (filter_name, ext) = if ef2 {
            ("WDM export file", "wdmx")
        } else {
            ("Text file", "txt")
        };
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Export download list")
            .add_filter(filter_name, &[ext])
            .set_file_name(if ef2 {
                "downloads.wdmx"
            } else {
                "downloads.txt"
            })
            .save_file()
        {
            let text = core.export_text(ef2);
            match std::fs::write(&path, text) {
                Ok(()) => self.tip(core, format!("Exported to {}", path.display())),
                Err(e) => self.tip(core, format!("Export failed: {e}")),
            }
        }
    }

    /// Import a list through a native open dialog.
    pub fn import_via_dialog(&mut self, core: &mut AppCore, ef2: bool) {
        let (filter_name, ext) = if ef2 {
            ("WDM export file", "wdmx")
        } else {
            ("Text file", "txt")
        };
        if let Some(path) = rfd::FileDialog::new()
            .set_title("Import download list")
            .add_filter(filter_name, &[ext])
            .pick_file()
        {
            match std::fs::read_to_string(&path) {
                Ok(text) => {
                    let n = core.import_text(&text, ef2);
                    self.tip(core, format!("Imported {n} download(s)"));
                }
                Err(e) => self.tip(core, format!("Import failed: {e}")),
            }
        }
    }

    /// The clipboard monitor, polled per repaint: changed text containing
    /// URLs is queued. Dedupes by text, since GetClipboardSequenceNumber is
    /// not portable.
    pub fn poll_clipboard(&mut self, core: &mut AppCore) {
        if !core.settings.monitor_clipboard {
            self.clip_text = None;
            return;
        }
        let Some(text) = self
            .clipboard_in
            .take()
            .or_else(|| self.clipboard.as_mut().and_then(|c| c.get_text().ok()))
        else {
            return;
        };
        let changed = self.clip_text.as_ref().is_some_and(|prev| *prev != text);
        self.clip_text = Some(text);
        if changed {
            core.capture_clipboard(self.clip_text.as_deref().unwrap_or_default());
        }
    }

    /// OS services routed through the injected Platform.
    pub fn open_url(&mut self, url: &str) {
        self.platform.open_url(url);
    }
    pub fn open_path(&mut self, p: &Path) {
        self.platform.open_path(p);
    }
    pub fn open_folder(&mut self, p: &Path) {
        self.platform.open_folder(p);
    }
    pub fn open_with(&mut self, p: &Path) {
        self.platform.open_with(p);
    }

    /// Save the last normal window bounds and the maximized state.
    pub fn persist_window(&mut self, core: &mut AppCore) {
        if let Some((rect, max)) = self.win_rect {
            core.settings.window = Some(rect);
            core.settings.win_max = max;
        }
    }

    /// Record normal window bounds, without overwriting them while
    /// minimized or maximized.
    pub fn note_window_rect(&mut self, ctx: &egui::Context) {
        let info = ctx.input(|i| i.viewport().clone());
        let max = info.maximized.unwrap_or(false);
        let min = info.minimized.unwrap_or(false);
        if let Some(r) = info.outer_rect {
            let rect = if max || min {
                self.win_rect.map(|(r, _)| r).unwrap_or((
                    r.min.x as i32,
                    r.min.y as i32,
                    r.width() as i32,
                    r.height() as i32,
                ))
            } else {
                (
                    r.min.x as i32,
                    r.min.y as i32,
                    r.width() as i32,
                    r.height() as i32,
                )
            };
            self.win_rect = Some((rect, max));
        }
    }
}

/// Startup geometry waits until outer-rect measurements include a window
/// frame. Wayland/X11 compositors can report the undecorated size for the
/// first frames; applying a saved outer rect with a zero frame then grows
/// the window by the real frame on every restart. If no frame appears
/// within the grace period, proceed with the measurements we have.
pub(crate) fn window_frame_ready(
    outer: Option<egui::Rect>,
    inner: Option<egui::Rect>,
    grace_frames: u32,
) -> bool {
    const GRACE_LIMIT: u32 = 45;
    let (Some(outer), Some(inner)) = (outer, inner) else {
        return false;
    };
    outer.width() - inner.width() > 0.5
        || outer.height() - inner.height() > 0.5
        || grace_frames >= GRACE_LIMIT
}

#[cfg(test)]
mod tests {
    use super::window_frame_ready;

    fn rect(x: f32, y: f32, w: f32, h: f32) -> egui::Rect {
        egui::Rect::from_min_size(egui::pos2(x, y), egui::vec2(w, h))
    }

    #[test]
    fn frame_metrics_wait_for_decorations_but_have_a_bound() {
        let undecorated = rect(60.0, 40.0, 1020.0, 640.0);
        assert!(!window_frame_ready(
            Some(undecorated),
            Some(undecorated),
            0
        ));
        assert!(!window_frame_ready(
            Some(undecorated),
            Some(undecorated),
            44
        ));
        assert!(window_frame_ready(
            Some(undecorated),
            Some(undecorated),
            45
        ));
        assert!(!window_frame_ready(None, Some(undecorated), 100));
    }

    #[test]
    fn decorated_frame_metrics_are_ready_immediately() {
        // KWin on X11 adds a 61 px top frame here; the width is unchanged.
        let outer = rect(60.0, 40.0, 1020.0, 701.0);
        let inner = rect(60.0, 101.0, 1020.0, 640.0);
        assert!(window_frame_ready(Some(outer), Some(inner), 0));
    }
}
