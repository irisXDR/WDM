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

//! Dialog runtime core: `DlgCtx` holds per-open-dialog control state and
//! exposes every `dlgb::` helper, keyed by control id, with the same
//! semantics and return conventions (combo_cur/lv_sel/list_sel return -1
//! for "none"; tv handles are nonzero isizes). Property sheets add page
//! templates as numbered scopes: control ids collide across pages, so
//! events carry the scope.

pub mod fit;
mod pbglow;
pub mod render;
pub mod style;
pub mod wctl;

use eframe::egui;
#[cfg(target_os = "macos")]
use std::cell::RefCell;
use std::collections::HashMap;
use wdm::appcore::AppCore;
use wdm::layouts::{Ctl, Dlg, K};

// ---------------------------------------------------------------- events

pub const EN_CHANGE: i32 = 0x0300;
pub const CBN_SELCHANGE: i32 = 1;
pub const CBN_EDITCHANGE: i32 = 5;
pub const LBN_SELCHANGE: i32 = 1;
pub const LBN_DBLCLK: i32 = 2;
pub const NM_CLICK: i32 = -2;
pub const NM_DBLCLK: i32 = -3;
pub const NM_RCLICK: i32 = -5;
pub const LVN_ITEMCHANGED: i32 = -101;
pub const LVN_COLUMNCLICK: i32 = -108;
pub const TVN_SELCHANGEDA: i32 = -402;
pub const TVN_SELCHANGEDW: i32 = -451;
pub const TCN_SELCHANGE: i32 = -551;
pub const UDN_DELTAPOS: i32 = -722;

/// What a control did this frame. `Cmd`: button/checkbox/radio click and
/// the synthetic IDOK(1)/IDCANCEL(2) (close X, Esc => 2; Enter => the
/// DefPush control). `Notify`: the Win32 notification codes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DEvent {
    Cmd { scope: usize, id: i32 },
    Notify { scope: usize, id: i32, code: i32 },
}

impl DEvent {
    pub fn cmd(id: i32) -> Self {
        DEvent::Cmd { scope: 0, id }
    }
}

// ---------------------------------------------------------------- state

/// Portable date/time for the DateTime controls (no chrono). `dtp_set` and
/// `dtp_get` exchange it; the renderer edits it as validated text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct LocalDateTime {
    pub y: i32,
    pub mo: u32,
    pub d: u32,
    pub h: u32,
    pub mi: u32,
    pub s: u32,
}

impl LocalDateTime {
    /// The local wall clock now: a SysDateTimePick32 shows local time at
    /// creation when nothing was set into it.
    pub fn local_now() -> Self {
        let secs = wdm::util::now_ts();
        let local = secs as i64 + wdm::platform::sys::local_offset_secs(secs);
        let days = local.div_euclid(86_400);
        let tod = local.rem_euclid(86_400) as u32;
        // days→civil (Hinnant), epoch 1970-01-01.
        let z = days + 719_468;
        let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
        let doe = (z - era * 146_097) as u32;
        let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
        let y = yoe as i64 + era * 400;
        let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
        let mp = (5 * doy + 2) / 153;
        let d = doy - (153 * mp + 2) / 5 + 1;
        let mo = if mp < 10 { mp + 3 } else { mp - 9 };
        let y = if mo <= 2 { y + 1 } else { y };
        LocalDateTime {
            y: y as i32,
            mo,
            d,
            h: tod / 3600,
            mi: (tod % 3600) / 60,
            s: tod % 60,
        }
    }
}

/// One tree node; `TvItem` handles are `index + 1` (0 = none/root marker).
#[derive(Clone, Debug)]
pub struct TvNode {
    pub parent: Option<usize>,
    pub text: String,
    pub data: isize,
    pub img: i32,
    pub expanded: bool,
}

/// A nonzero handle into a Tree's node list.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TvItem(pub isize);

/// Per-kind control payload beyond the universal `text` field (window
/// text: the caption for statics/buttons, the content for edits).
#[derive(Clone, Debug)]
pub enum Extra {
    None,
    ReadOnlyText,
    Check(bool),
    /// Radio group computed from WS_GROUP runs in template order.
    Radio {
        checked: bool,
        group: u32,
    },
    Combo {
        items: Vec<String>,
        sel: i32,
    },
    List {
        items: Vec<String>,
        sel: i32,
    },
    Lv {
        cols: Vec<(String, i32)>,
        rows: Vec<Vec<String>>,
        sel: i32,
        checks: Vec<bool>,
        checkboxes: bool,
    },
    Tree {
        nodes: Vec<TvNode>,
        sel: isize,
        images: bool,
    },
    Tabs {
        items: Vec<String>,
        sel: i32,
        /// Multiline row count measured at render time with the real
        /// dialog font (comctl32 lays tabs out by text extent). 0 until
        /// the first painted frame; `tab_display_rect` falls back to the
        /// estimate before that.
        rows: i32,
    },
    Progress {
        pos: i32,
        lo: i32,
        hi: i32,
        marquee: bool,
    },
    /// Spin (UpDown) and Track share range+position semantics.
    Spin {
        lo: i32,
        hi: i32,
        pos: i32,
    },
    DateTime(LocalDateTime),
    /// The OwnerDraw segment strip: (start, len, done) chunks of `total`.
    Seg {
        total: u64,
        segs: Vec<(u64, u64, u64)>,
    },
}

/// Control state. `visible`/`enabled` seed from the template style bits
/// (WS_VISIBLE, WS_DISABLED).
#[derive(Clone, Debug)]
pub struct CtlState {
    pub text: String,
    pub visible: bool,
    pub enabled: bool,
    pub extra: Extra,
    cue: crate::motion::Cue,
}

impl CtlState {
    fn new(c: &Ctl, group: u32) -> Self {
        let extra = match c.k {
            K::Check | K::AutoCheck | K::State3 | K::AutoCheck3 => Extra::Check(false),
            K::Radio | K::AutoRadio => Extra::Radio {
                checked: false,
                group,
            },
            K::ComboSimple | K::ComboEdit | K::ComboList | K::ComboEx => Extra::Combo {
                items: vec![],
                sel: -1,
            },
            K::ListBox => Extra::List {
                items: vec![],
                sel: -1,
            },
            K::LvReport | K::LvList | K::LvIcon | K::LvSmall => Extra::Lv {
                cols: vec![],
                rows: vec![],
                sel: -1,
                checks: vec![],
                checkboxes: false,
            },
            K::Tree => Extra::Tree {
                nodes: vec![],
                sel: 0,
                images: false,
            },
            K::Tabs => Extra::Tabs {
                items: vec![],
                sel: -1,
                rows: 0,
            },
            K::Progress => Extra::Progress {
                pos: 0,
                lo: 0,
                hi: 100,
                marquee: c.st & style::PBS_MARQUEE != 0,
            },
            K::Spin | K::Track | K::Scroll => Extra::Spin {
                lo: 0,
                hi: 100,
                pos: 0,
            },
            // SysDateTimePick32 seeds itself with local now.
            K::DateTime => Extra::DateTime(LocalDateTime::local_now()),
            K::OwnerDraw => Extra::Seg {
                total: 0,
                segs: vec![],
            },
            _ => Extra::None,
        };
        CtlState {
            // Glyph-only check/radio (w<=24du) get no caption: the text
            // lives in a sibling static.
            text: if is_glyph_only(c) {
                String::new()
            } else {
                c.t.into()
            },
            visible: style::visible(c.st),
            enabled: !style::disabled(c.st),
            extra,
            cue: Default::default(),
        }
    }
}

/// True for check/radio boxes narrow enough to be glyph-only.
fn is_glyph_only(c: &Ctl) -> bool {
    matches!(
        c.k,
        K::Check | K::AutoCheck | K::Radio | K::State3 | K::AutoCheck3 | K::AutoRadio
    ) && c.w <= 24
}

/// ES_UPPERCASE conversion. Windows CharUpper maps each character to one
/// character, so Unicode expansions (ß->SS, ligatures) never happen: the
/// char survives when its uppercase would be multi-char.
pub(crate) fn es_upper(s: &str) -> String {
    s.chars()
        .map(|c| {
            let mut it = c.to_uppercase();
            match (it.next(), it.next()) {
                (Some(u), None) => u,
                _ => c,
            }
        })
        .collect()
}

/// State-map key for a template control. `id == -1` is IDC_STATIC, reused
/// by every label/separator/icon; Win32 gives each its own HWND while
/// keeping it unaddressable by id. Keying by -1 alone collapsed them into
/// one last-write-wins state (D141's "Max. retries on error" rendered
/// empty because a later EtchedH owned the slot), so negative ids key by
/// index instead: independent, still unaddressable by id.
pub(crate) fn state_key(id: i32, idx: usize) -> i32 {
    if id < 0 {
        i32::MIN + idx as i32
    } else {
        id
    }
}

/// A runtime picture on an SS_ICON static (`set_icon_image`).
pub(crate) struct IconImage {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
    pub tex: Option<egui::TextureHandle>,
}

/// A static image control's decoded texture, owned by the dialog so it
/// dies with it: `Scaled` is the resampled-icon path (SS_ICON with a
/// requested side), `Native` the raw bitmap at its own size.
pub(crate) enum StaticImage {
    Scaled(egui::TextureHandle),
    Native(egui::TextureHandle),
}

/// A page scope: its own template and control map. Scope 0 is the main
/// template; scopes 1.. are property-sheet pages hosted in a Tabs
/// control's display rect.
struct Scope {
    tpl: &'static Dlg,
    ctls: HashMap<i32, CtlState>,
    /// Controls created at runtime by `spawn_ctl` (raw_mk equivalents).
    spawned: Vec<Ctl>,
    /// `move_ctl` rect overrides in dialog units (SetWindowPos).
    moved: HashMap<i32, (i32, i32, i32, i32)>,
    /// `spawn_ctl_px` rects in client pixels, for coordinates that sum
    /// separately rounded `du_y` terms.
    px_rects: HashMap<i32, (i32, i32, i32, i32)>,
    /// `set_icon_image` pictures: (w, h, RGBA) plus the lazily uploaded
    /// texture.
    images: HashMap<i32, IconImage>,
    /// Static `#` image textures: the requested side (Some only for
    /// K::Icon) plus the decoded texture, freed with the dialog.
    static_images: HashMap<i32, (Option<u32>, StaticImage)>,
    /// A property-sheet page: laid out in the sheet font's units, not the
    /// dialog font's.
    sheet: bool,
    /// Drawn at this client-pixel origin instead of a tab's display rect
    /// (wizard pages).
    origin_px: Option<(i32, i32)>,
    /// Which Tabs control in scope 0 hosts this page (for layout).
    tab: i32,
    /// The renderer scales the page's fitted rects by (display_w/tpl_w,
    /// display_h/tpl_h) instead of merely translating them into the
    /// display rect.
    stretch: bool,
    shown: bool,
}

impl Scope {
    fn build(tpl: &'static Dlg, tab: i32, shown: bool, stretch: bool) -> Scope {
        let mut group = 0u32;
        let mut ctls = HashMap::with_capacity(tpl.ctls.len());
        for (ci, c) in tpl.ctls.iter().enumerate() {
            // WS_GROUP on the FIRST member opens a new group: radio groups
            // are runs between WS_GROUP markers.
            if style::group_start(c.st) {
                group += 1;
            }
            ctls.insert(state_key(c.id, ci), CtlState::new(c, group));
        }
        Scope {
            tpl,
            ctls,
            spawned: vec![],
            moved: HashMap::new(),
            px_rects: HashMap::new(),
            images: HashMap::new(),
            static_images: HashMap::new(),
            origin_px: None,
            tab,
            stretch,
            sheet: false,
            shown,
        }
    }
}

/// One button of a runtime toolbar (`DlgCtx::set_toolbar`): an icon with
/// a tooltip; a click sends `DEvent::Cmd { id: cmd }`.
#[derive(Clone)]
pub struct TbButton {
    pub cmd: i32,
    pub icon: Option<egui::ImageSource<'static>>,
    pub tip: String,
    pub enabled: bool,
    /// A separator instead of a button.
    pub sep: bool,
}

impl TbButton {
    pub fn new(cmd: i32, icon: egui::ImageSource<'static>, tip: &str) -> Self {
        TbButton {
            cmd,
            icon: Some(icon),
            tip: tip.into(),
            enabled: true,
            sep: false,
        }
    }

    pub fn sep() -> Self {
        TbButton {
            cmd: 0,
            icon: None,
            tip: String::new(),
            enabled: false,
            sep: true,
        }
    }
}

/// A menu-bar title and its drop-down (`DlgCtx::set_menubar`). Item ids
/// are sent as `DEvent::Cmd` when picked.
#[derive(Clone)]
pub struct MenuTitle {
    pub text: String,
    pub entries: Vec<crate::winmenu::Entry>,
}

/// Per-control scroll position, keyed (scope, control id) and persistent
/// across frames like the Win32 control's own nPos. Vertical offsets are
/// item-granular and always whole (the wheel's sub-row fractions collect
/// in `vrem`); horizontal offsets are pixels. `sel_seen` is the selection
/// last painted: a selection changed WITHOUT the renderer (a programmatic
/// LB_SETCURSEL / TVM_SELECTITEM) scrolls into view for listboxes and
/// treeviews, matching Win32; listviews don't.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct CtlScroll {
    /// Top row/line in whole units.
    pub v: f32,
    /// Horizontal offset in pixels.
    pub x: f32,
    /// Fractional vertical wheel carry (slow trackpads).
    pub vrem: f32,
    /// The selection the renderer last saw (None until first paint).
    pub sel_seen: Option<i64>,
}

pub(crate) const ROW_DROPPED: i32 = -6100;

#[derive(Clone, Copy)]
pub(crate) struct DragRow {
    dialog: u64,
    item: u64,
}

#[derive(Default)]
pub(crate) struct DraggableRows {
    pub ids: Vec<u64>,
    pub selected: std::collections::HashSet<u64>,
    anchor: Option<u64>,
}

impl DraggableRows {
    pub fn selected_ids(&self) -> Vec<u64> {
        self.ids
            .iter()
            .copied()
            .filter(|id| self.selected.contains(id))
            .collect()
    }

    fn select(&mut self, index: usize, modifiers: egui::Modifiers) {
        let Some(&id) = self.ids.get(index) else {
            self.selected.clear();
            self.anchor = None;
            return;
        };
        let toggle = modifiers.command || modifiers.ctrl;
        if !toggle {
            self.selected.clear();
        }
        if modifiers.shift {
            let start = self
                .anchor
                .and_then(|id| self.ids.iter().position(|x| *x == id))
                .unwrap_or(index);
            self.selected
                .extend(&self.ids[start.min(index)..=start.max(index)]);
            self.anchor = Some(self.ids[start]);
        } else {
            if !(toggle && self.selected.remove(&id)) {
                self.selected.insert(id);
            }
            self.anchor = Some(id);
        }
    }
}

pub struct DlgCtx {
    /// Stable item IDs supplied by dialogs that enable row dragging.
    pub(crate) draggable_rows: HashMap<(usize, i32), DraggableRows>,
    pub(crate) tree_drop_targets: HashMap<(usize, i32), Vec<(TvItem, u64)>>,
    pub(crate) row_drop: Option<(u64, u64)>,
    uid: u64,
    scopes: Vec<Scope>,
    /// Scope indices in page order (as `add_page` was called).
    pages: Vec<usize>,
    /// dlgb::open's `extra_h` — extra dialog-unit height appended below
    /// the template client area (D191's URL listbox, D147's check rows).
    extra_h_px: f32,
    extra_h_du: i32,
    /// Extra client width in px and the template's offset inside the
    /// client (`set_client_pad`). Used to center the transfer template.
    extra_w_px: f32,
    content_off_px: (f32, f32),
    /// WM_SETFONT overrides, keyed (scope, control id) — controls not
    /// listed draw in the dialog font.
    fonts: HashMap<(usize, i32), wctl::FontSpec>,
    /// Per-control scroll positions, keyed (scope, control id).
    scrolls: HashMap<(usize, i32), CtlScroll>,
    /// `dlgb::allow_minimize`: WS_MINIMIZEBOX back on (transfer window).
    minimize_box: bool,
    pub(crate) start_minimized: bool,
    pub(crate) raise: bool,
    /// `set_title` writes here; the manager drains it into
    /// `OpenDialog.title` after event/tick.
    pending_title: Option<String>,
    /// Pending `set_focus` request (consumed by the control's next paint).
    init_focus: Option<Option<(usize, i32)>>,
    toolbars: HashMap<(usize, i32), Vec<TbButton>>,
    menubar: Vec<MenuTitle>,
    /// Open menu-bar title + the popup's state.
    pub(crate) menu_open: Option<usize>,
    pub(crate) menu_shown: Option<usize>,
    pub(crate) menu_st: crate::winmenu::State,
    /// An open context menu (position, entries) and its state.
    pub(crate) popup: Option<(egui::Pos2, Vec<crate::winmenu::Entry>)>,
    pub(crate) popup_st: crate::winmenu::State,
    popup_pos: Option<egui::Pos2>,
}

impl DlgCtx {
    pub fn new(tpl: &'static Dlg) -> Self {
        Self::with_uid(tpl, 0)
    }

    pub fn with_uid(tpl: &'static Dlg, uid: u64) -> Self {
        DlgCtx {
            uid,
            scopes: vec![Scope::build(tpl, 0, true, false)],
            pages: vec![],
            extra_h_px: 0.0,
            extra_h_du: 0,
            extra_w_px: 0.0,
            content_off_px: (0.0, 0.0),
            fonts: HashMap::new(),
            scrolls: HashMap::new(),
            draggable_rows: HashMap::new(),
            tree_drop_targets: HashMap::new(),
            row_drop: None,
            minimize_box: false,
            start_minimized: false,
            raise: false,
            pending_title: None,
            init_focus: None,
            toolbars: HashMap::new(),
            menubar: vec![],
            menu_open: None,
            menu_shown: None,
            menu_st: Default::default(),
            popup: None,
            popup_st: Default::default(),
            popup_pos: None,
        }
    }

    pub fn uid(&self) -> u64 {
        self.uid
    }

    pub fn template(&self) -> &'static Dlg {
        self.scopes[0].tpl
    }

    /// Template of `scope` (0 = the dialog, 1.. = pages).
    pub(crate) fn scope_tpl(&self, scope: usize) -> Option<&'static Dlg> {
        self.scopes.get(scope).map(|s| s.tpl)
    }

    /// Host `tpl` as a page inside the `tab` control's display rect.
    /// Returns the new scope index (>= 1). Created hidden; `select_page`
    /// shows one at a time.
    pub fn add_page(&mut self, tab: i32, tpl: &'static Dlg) -> usize {
        self.add_page_ex(tab, tpl, false)
    }

    /// `add_page` plus fill_sc stretch: the page's fitted rects are scaled
    /// by (display_w/du_x(tpl.w), display_h/du_y(tpl.h)) so the page FILLS
    /// the tab display rect (the Options property sheet's layout).
    pub fn add_page_stretched(&mut self, tab: i32, tpl: &'static Dlg) -> usize {
        self.add_page_ex(tab, tpl, true)
    }

    /// A property-sheet page the way comctl32 hosts it: placed unscaled at
    /// the tab's display rect, its template mapped with the sheet font's
    /// base units (MS Shell Dlg, 2.25 x 2.5 px/du at 144 dpi).
    pub fn add_sheet_page(&mut self, tab: i32, tpl: &'static Dlg) -> usize {
        let idx = self.add_page_ex(tab, tpl, false);
        self.scopes[idx].sheet = true;
        idx
    }

    /// Is `scope` a property-sheet page (`add_sheet_page`)?
    pub(crate) fn is_sheet(&self, scope: usize) -> bool {
        self.scopes.get(scope).is_some_and(|s| s.sheet)
    }

    fn add_page_ex(&mut self, tab: i32, tpl: &'static Dlg, stretch: bool) -> usize {
        self.scopes.push(Scope::build(tpl, tab, false, stretch));
        let idx = self.scopes.len() - 1;
        self.pages.push(idx);
        idx
    }

    /// Show `pages[idx]` and hide the rest. `idx` counts pages in add
    /// order; out of range hides all.
    pub fn select_page(&mut self, idx: usize) {
        for (i, &s) in self.pages.iter().enumerate() {
            self.scopes[s].shown = i == idx;
        }
    }

    /// Which page is currently shown (add-order index), if any.
    pub fn current_page(&self) -> Option<usize> {
        self.pages.iter().position(|&s| self.scopes[s].shown)
    }

    /// All (scope, template, shown) triples — the renderer walks these.
    pub(crate) fn scopes(&self) -> impl Iterator<Item = (usize, &'static Dlg, bool)> + '_ {
        self.scopes
            .iter()
            .enumerate()
            .map(|(i, s)| (i, s.tpl, s.shown))
    }

    /// Extra PIXELS appended below the template client area.
    pub fn set_extra_h(&mut self, px: f32) {
        self.extra_h_px = px;
        self.extra_h_du = 0;
    }

    /// Keep template-relative growth in dialog units until the viewport DPI is known.
    pub fn set_extra_h_du(&mut self, du: i32) {
        self.extra_h_du = du;
        self.extra_h_px = 0.0;
    }

    /// Pad the client beyond the template: `extra_w_px` more width, the
    /// template drawn at (`off_x`, `off_y`) px inside it. Spawned and moved
    /// controls stay in client px (not offset).
    pub fn set_client_pad(&mut self, extra_w_px: f32, off_x: f32, off_y: f32) {
        self.extra_w_px = extra_w_px;
        self.content_off_px = (off_x, off_y);
    }

    /// The WM_SETFONT override for a control, if any (`CtlOps::set_font`).
    pub(crate) fn font_of(&self, scope: usize, id: i32) -> Option<wctl::FontSpec> {
        self.fonts.get(&(scope, id)).copied()
    }

    /// The control's scroll position (0,0 when never scrolled).
    pub(crate) fn scroll_of(&self, scope: usize, id: i32) -> CtlScroll {
        self.scrolls.get(&(scope, id)).copied().unwrap_or_default()
    }

    /// Mutable access to the control's scroll position; the renderer writes
    /// back what wheel, scrollbar, keys or ensure-visible changed.
    pub(crate) fn scroll_mut(&mut self, scope: usize, id: i32) -> &mut CtlScroll {
        self.scrolls.entry((scope, id)).or_default()
    }

    /// The control's (vertical, horizontal) scroll offsets, vertical in
    /// whole items/lines and horizontal in px. Testhook for headless tests.
    #[doc(hidden)]
    pub fn ctl_scroll_pos(&self, scope: usize, id: i32) -> (f32, f32) {
        let s = self.scroll_of(scope, id);
        (s.v, s.x)
    }

    /// Extra client width in pixels (`set_client_pad`), 0 by default.
    pub fn extra_w_px(&self) -> f32 {
        self.extra_w_px
    }

    /// Template offset inside the client (`set_client_pad`).
    pub fn content_off_px(&self) -> egui::Vec2 {
        egui::vec2(self.content_off_px.0, self.content_off_px.1)
    }

    /// The transfer window regains WS_MINIMIZEBOX (minimize plus a
    /// disabled maximize, like the Win32 window).
    pub fn allow_minimize(&mut self) {
        self.minimize_box = true;
    }

    pub(crate) fn minimize_box(&self) -> bool {
        self.minimize_box
    }

    /// Set the dialog's own caption (the transfer tick writes "N%
    /// filename" each frame). Drained into `OpenDialog.title`.
    pub fn set_title(&mut self, v: &str) {
        self.pending_title = Some(v.to_string());
    }

    /// The title `set_title` asked for, not yet applied.
    pub fn pending_title(&self) -> Option<&str> {
        self.pending_title.as_deref()
    }

    pub(crate) fn take_title(&mut self) -> Option<String> {
        self.pending_title.take()
    }

    /// Extra client height in pixels (`set_extra_h`), 0 by default.
    pub fn extra_h_px(&self) -> f32 {
        self.extra_h_px + du_px_y(self.extra_h_du) as f32
    }

    /// Create a control at runtime that isn't in the template (raw_mk).
    /// `st` is the Win32 style word, interpreted like template controls.
    /// The control gets id-keyed state and renders after the template
    /// controls in `scope`.
    pub fn spawn_ctl(
        &mut self,
        scope: usize,
        k: K,
        id: i32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        st: u32,
    ) {
        let g = self.scopes[scope]
            .ctls
            .values()
            .filter_map(|s| match s.extra {
                Extra::Radio { group, .. } => Some(group),
                _ => None,
            })
            .max()
            .unwrap_or(0)
            + 1;
        let c = Ctl {
            k,
            id,
            x,
            y,
            w,
            h,
            t: "",
            st,
        };
        self.scopes[scope].ctls.insert(id, CtlState::new(&c, g));
        self.scopes[scope].spawned.push(c);
    }

    /// `spawn_ctl` with the rect in client pixels, for coordinates that add
    /// separately rounded `du_x`/`du_y` terms (no single dialog-unit value
    /// reproduces them).
    #[allow(clippy::too_many_arguments)]
    pub fn spawn_ctl_px(
        &mut self,
        scope: usize,
        k: K,
        id: i32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        st: u32,
    ) {
        self.spawn_ctl(scope, k, id, 0, 0, 0, 0, st);
        self.scopes[scope].px_rects.insert(id, (x, y, w, h));
    }

    /// STM_SETICON with a runtime icon (such as a file-type icon):
    /// `rgba` as drawn, `w`x`h` device px, shown at real size, centred and
    /// clipped to the control.
    pub fn set_icon_image(&mut self, id: i32, w: u32, h: u32, rgba: Vec<u8>) {
        if rgba.len() == (w * h * 4) as usize {
            self.scopes[0].images.insert(
                id,
                IconImage {
                    w,
                    h,
                    rgba,
                    tex: None,
                },
            );
        }
    }

    /// The `set_icon_image` picture of a control, uploading it once.
    pub(crate) fn icon_image_tex(
        &mut self,
        ctx: &egui::Context,
        scope: usize,
        id: i32,
    ) -> Option<(egui::TextureHandle, u32, u32)> {
        let uid = self.uid;
        let img = self.scopes.get_mut(scope)?.images.get_mut(&id)?;
        if img.tex.is_none() {
            img.tex = Some(ctx.load_texture(
                format!("dlg-icon-{uid}-{scope}-{id}"),
                egui::ColorImage::from_rgba_unmultiplied(
                    [img.w as usize, img.h as usize],
                    &img.rgba,
                ),
                egui::TextureOptions::NEAREST,
            ));
        }
        Some((img.tex.clone()?, img.w, img.h))
    }

    /// Pixel rect of a `spawn_ctl_px` control.
    pub(crate) fn px_rect(&self, scope: usize, id: i32) -> Option<(i32, i32, i32, i32)> {
        self.scopes[scope].px_rects.get(&id).copied()
    }

    /// SetWindowPos: override a control's rect in dialog units.
    pub fn move_ctl(&mut self, scope: usize, id: i32, x: i32, y: i32, w: i32, h: i32) {
        let page = &mut self.scopes[scope];
        if let Some(c) = page.spawned.iter_mut().find(|c| c.id == id) {
            (c.x, c.y, c.w, c.h) = (x, y, w, h);
            page.px_rects.remove(&id);
        } else {
            page.moved.insert(id, (x, y, w, h));
        }
    }

    /// Spawned controls for a scope (render order).
    pub(crate) fn spawned_ctls(&self, scope: usize) -> &[Ctl] {
        &self.scopes[scope].spawned
    }

    /// `move_ctl` rect override for a control, in dialog units.
    pub(crate) fn moved_rect(&self, scope: usize, id: i32) -> Option<(i32, i32, i32, i32)> {
        self.scopes[scope].moved.get(&id).copied()
    }

    /// View with every accessor bound to `scope` (for page handlers).
    pub fn at(&mut self, scope: usize) -> ScopeView<'_> {
        ScopeView { ctx: self, scope }
    }

    // ---- raw control access used by every accessor ----

    /// Set focus to a control. Dialog windows have no DefDlgProc, so
    /// nothing has focus unless the dialog code asks.
    pub fn set_focus(&mut self, id: i32) {
        self.init_focus = Some(Some((0, id)));
    }

    /// Whether this control holds the dialog's Win32-style focus. Win32
    /// keeps the focus control while inactive; egui drops widget focus with
    /// the OS window's, so the dialog tracks it and re-asserts it.
    pub(crate) fn take_init_focus(&mut self, scope: usize, key: i32) -> bool {
        self.init_focus == Some(Some((scope, key)))
    }

    /// Focus moved to this control (egui granted it).
    pub(crate) fn note_focus(&mut self, scope: usize, key: i32) {
        self.init_focus = Some(Some((scope, key)));
    }

    /// Focus left the tracked control (a click elsewhere).
    pub(crate) fn clear_init_focus(&mut self) {
        self.init_focus = None;
    }

    pub(crate) fn ctl(&self, scope: usize, id: i32) -> Option<&CtlState> {
        self.scopes.get(scope).and_then(|s| s.ctls.get(&id))
    }

    pub(crate) fn ctl_mut(&mut self, scope: usize, id: i32) -> Option<&mut CtlState> {
        self.scopes.get_mut(scope).and_then(|s| s.ctls.get_mut(&id))
    }

    pub(crate) fn ctl_def(&self, scope: usize, id: i32) -> Option<&Ctl> {
        self.scopes.get(scope).and_then(|s| {
            s.tpl
                .ctls
                .iter()
                .chain(s.spawned.iter())
                .find(|c| c.id == id)
        })
    }

    /// Which Tabs control (in scope 0) hosts a page scope.
    pub(crate) fn page_tab(&self, scope: usize) -> i32 {
        self.scopes.get(scope).map(|s| s.tab).unwrap_or(0)
    }

    /// A page placed at client px (`x`, `y`), the wizard's way of hosting a
    /// child dialog without a tab strip.
    pub fn add_placed_page(&mut self, tpl: &'static Dlg, x: i32, y: i32) -> usize {
        let idx = self.add_page_ex(0, tpl, false);
        self.scopes[idx].origin_px = Some((x, y));
        idx
    }

    pub(crate) fn page_origin(&self, scope: usize) -> Option<(i32, i32)> {
        self.scopes.get(scope).and_then(|s| s.origin_px)
    }

    /// Buttons of the toolbar control `id` (spawned as `K::Toolbar`).
    pub fn set_toolbar(&mut self, scope: usize, id: i32, buttons: Vec<TbButton>) {
        self.toolbars.insert((scope, id), buttons);
    }

    pub(crate) fn toolbar(&self, scope: usize, id: i32) -> Option<&Vec<TbButton>> {
        self.toolbars.get(&(scope, id))
    }

    /// Enable / disable the toolbar button sending `cmd`.
    pub fn toolbar_enable(&mut self, cmd: i32, on: bool) {
        for b in self.toolbars.values_mut().flatten() {
            if b.cmd == cmd && !b.sep {
                b.enabled = on;
            }
        }
    }

    /// The dialog's menu bar, drawn above the client like a Win32 menu.
    pub fn set_menubar(&mut self, m: Vec<MenuTitle>) {
        self.menubar = m;
    }

    pub(crate) fn menubar(&self) -> &[MenuTitle] {
        &self.menubar
    }

    /// Open a popup at the last right-click; a pick arrives as
    /// `DEvent::Cmd { id }`.
    pub fn open_popup(&mut self, entries: Vec<crate::winmenu::Entry>) {
        let pos = self.popup_pos.unwrap_or(egui::pos2(100.0, 100.0));
        self.popup = Some((pos, entries));
        self.popup_st = Default::default();
    }

    pub(crate) fn note_popup_pos(&mut self, p: Option<egui::Pos2>) {
        if p.is_some() {
            self.popup_pos = p;
        }
    }

    /// Height of the menu bar band (SM_CYMENU), 0 without one.
    pub fn menubar_h(&self) -> f32 {
        if self.menubar.is_empty() {
            0.0
        } else {
            crate::win32m::Sys::get(crate::theme::native_scale()).menu_h
        }
    }

    /// Whether a page renders stretched into its tab's display rect.
    pub(crate) fn page_stretch(&self, scope: usize) -> bool {
        self.scopes.get(scope).map(|s| s.stretch).unwrap_or(false)
    }

    // Scope-prefixed wrappers the renderer uses: CtlOps is the public
    // API, these avoid re-binding a ScopeView per call.
    pub(crate) fn txt_s(&self, scope: usize, id: i32) -> String {
        self.ctl(scope, id)
            .map(|x| x.text.clone())
            .unwrap_or_default()
    }
    pub(crate) fn chk_at(&self, scope: usize, id: i32) -> bool {
        match self.ctl(scope, id).map(|x| &x.extra) {
            Some(Extra::Check(v)) => *v,
            Some(Extra::Radio { checked, .. }) => *checked,
            _ => false,
        }
    }
    pub(crate) fn set_chk_at(&mut self, scope: usize, id: i32, v: bool) {
        self.at(scope).set_chk(id, v);
    }
    pub(crate) fn combo_sel_at(&mut self, scope: usize, id: i32, i: i32) {
        self.at(scope).combo_sel(id, i);
    }
    pub(crate) fn list_set_sel_at(&mut self, scope: usize, id: i32, i: i32) {
        self.at(scope).list_set_sel(id, i);
    }
    pub(crate) fn lv_checked_at(&self, scope: usize, id: i32, row: i32) -> bool {
        match self.ctl(scope, id).map(|x| &x.extra) {
            Some(Extra::Lv { checks, .. }) => {
                checks.get(row.max(0) as usize).copied().unwrap_or(false)
            }
            _ => false,
        }
    }
    pub(crate) fn lv_check_at(&mut self, scope: usize, id: i32, row: i32, v: bool) {
        self.at(scope).lv_check(id, row, v);
    }
    pub(crate) fn focus_lv_row(&mut self, scope: usize, id: i32, index: i32) {
        if let Some(Extra::Lv { sel, rows, .. }) = self.ctl_mut(scope, id).map(|x| &mut x.extra) {
            *sel = if (index as usize) < rows.len() {
                index
            } else {
                -1
            };
        }
    }

    fn select_lv_row(&mut self, scope: usize, id: i32, index: i32, modifiers: egui::Modifiers) {
        if let Some(rows) = self.draggable_rows.get_mut(&(scope, id)) {
            rows.select(index as usize, modifiers);
        }
        self.focus_lv_row(scope, id, index);
    }
    pub(crate) fn tv_select_at(&mut self, scope: usize, id: i32, item: TvItem) {
        self.at(scope).tv_select(id, item);
    }
    pub(crate) fn ud_pos_at(&self, scope: usize, id: i32) -> i32 {
        match self.ctl(scope, id).map(|x| &x.extra) {
            Some(Extra::Spin { pos, .. }) => *pos,
            _ => 0,
        }
    }

    /// UDS_AUTOBUDDY target: with AUTOBUDDY|SETBUDDYINT comctl32 writes each
    /// new position into the previous window in tab order, always the edit
    /// the spin is glued to here. None for a bare spin.
    pub(crate) fn spin_buddy(&self, scope: usize, spin_id: i32) -> Option<i32> {
        let s = self.scopes.get(scope)?;
        let st = self
            .ctl_def(scope, spin_id)
            .map(|c| c.st)
            .or_else(|| s.spawned.iter().find(|c| c.id == spin_id).map(|c| c.st))?;
        let both = style::UDS_AUTOBUDDY | style::UDS_SETBUDDYINT;
        if st & both != both {
            return None;
        }
        // Tab order is template order then spawned order. Walk backwards
        // from the spin to the first edit.
        let mut prev: Option<i32> = None;
        for c in s.tpl.ctls.iter().chain(s.spawned.iter()) {
            if c.id == spin_id {
                return prev;
            }
            if matches!(c.k, K::Edit | K::EditRead | K::EditPass | K::EditMulti) {
                prev = Some(c.id);
            }
        }
        None
    }

    /// Template index an aligned UDS_AUTOBUDDY spin docks into: the previous
    /// window in z-order. None for bare or unaligned spins.
    pub(crate) fn docked_buddy_idx(tpl: &Dlg, spin_idx: usize) -> Option<usize> {
        let c = tpl.ctls.get(spin_idx)?;
        let align = style::UDS_ALIGNRIGHT | style::UDS_ALIGNLEFT;
        if !matches!(c.k, K::Spin) || c.st & style::UDS_AUTOBUDDY == 0 || c.st & align == 0 {
            return None;
        }
        spin_idx.checked_sub(1)
    }

    /// Write the spin's current position into its AUTOBUDDY edit (comctl32's
    /// SetWindowText under UDS_SETBUDDYINT). Returns the buddy id when it
    /// wrote one; callers may raise EN_CHANGE.
    pub(crate) fn spin_sync_buddy(&mut self, scope: usize, spin_id: i32) -> Option<i32> {
        let buddy = self.spin_buddy(scope, spin_id)?;
        let pos = self.ud_pos_at(scope, spin_id);
        if let Some(x) = self.ctl_mut(scope, buddy) {
            x.text = pos.to_string();
        }
        Some(buddy)
    }

    /// Same-group radio siblings of `id` — used by the AutoRadio click.
    pub(crate) fn uncheck_radio_group(&mut self, scope: usize, id: i32) {
        let Some(g) = self.ctl(scope, id).and_then(|c| match &c.extra {
            Extra::Radio { group, .. } => Some(*group),
            _ => None,
        }) else {
            return;
        };
        if let Some(sc) = self.scopes.get_mut(scope) {
            for (cid, c) in sc.ctls.iter_mut() {
                if *cid != id {
                    if let Extra::Radio { checked, group: cg } = &mut c.extra {
                        if *cg == g {
                            *checked = false;
                        }
                    }
                }
            }
        }
    }
}

/// Scope-bound accessor view: every `CtlOps` method operates in `scope`
/// instead of 0.
pub struct ScopeView<'a> {
    ctx: &'a mut DlgCtx,
    scope: usize,
}

// ---------------------------------------------------------------- ops

/// Every dlgb helper, keyed by control id, for `DlgCtx` (scope 0) and
/// `ScopeView` (the bound scope). Missing ids behave like a null HWND:
/// reads return the empty/-1 default, writes are ignored.
pub trait CtlOps {
    #[doc(hidden)]
    fn __ro(&self) -> (&DlgCtx, usize);
    #[doc(hidden)]
    fn __ops(&mut self) -> (&mut DlgCtx, usize);

    // ----- WM_SETFONT -----
    /// Draw this control in `face` instead of the dialog font.
    fn set_font(&mut self, id: i32, font: wctl::FontSpec) {
        let (c, s) = self.__ops();
        c.fonts.insert((s, id), font);
    }

    // ----- window text (Get/SetWindowText) -----
    fn txt(&self, id: i32) -> String {
        let (c, s) = self.__ro();
        c.ctl(s, id).map(|x| x.text.clone()).unwrap_or_default()
    }
    fn set_txt(&mut self, id: i32, v: &str) {
        let (c, s) = self.__ops();
        // ES_UPPERCASE on an edit converts even WM_SETTEXT's string, e.g.
        // the File-types list shows shouted extensions.
        let upper = c.ctl_def(s, id).is_some_and(|d| {
            matches!(d.k, K::Edit | K::EditRead | K::EditPass | K::EditMulti) && d.st & 0x8 != 0
        });
        if let Some(x) = c.ctl_mut(s, id) {
            x.text = if upper { es_upper(v) } else { v.to_string() };
        }
    }

    // ----- buttons -----
    fn chk(&self, id: i32) -> bool {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Check(v)) => *v,
            Some(Extra::Radio { checked, .. }) => *checked,
            _ => false,
        }
    }
    /// BM_SETCHECK sets this control only; radio siblings are NOT
    /// auto-unchecked (that happens on a user click, like AutoRadio).
    fn set_chk(&mut self, id: i32, v: bool) {
        let (c, s) = self.__ops();
        if let Some(x) = c.ctl_mut(s, id) {
            match &mut x.extra {
                Extra::Check(b) => *b = v,
                Extra::Radio { checked, .. } => *checked = v,
                _ => {}
            }
        }
    }

    // ----- enable / show -----
    fn enable(&mut self, id: i32, v: bool) {
        let (c, s) = self.__ops();
        if let Some(x) = c.ctl_mut(s, id) {
            x.enabled = v;
        }
    }
    fn is_enabled(&self, id: i32) -> bool {
        let (c, s) = self.__ro();
        c.ctl(s, id).map(|x| x.enabled).unwrap_or(false)
    }
    fn show(&mut self, id: i32, v: bool) {
        let (c, s) = self.__ops();
        if let Some(x) = c.ctl_mut(s, id) {
            x.visible = v;
        }
    }
    fn is_visible(&self, id: i32) -> bool {
        let (c, s) = self.__ro();
        c.ctl(s, id).map(|x| x.visible).unwrap_or(false)
    }

    // ----- combo box (cb_* aliases kept: both names are used) -----
    fn combo_add(&mut self, id: i32, v: &str) {
        let (c, s) = self.__ops();
        if let Some(Extra::Combo { items, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            items.push(v.to_string());
        }
    }
    fn cb_add(&mut self, id: i32, v: &str) {
        self.combo_add(id, v)
    }
    fn combo_sel(&mut self, id: i32, i: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Combo { sel, items, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *sel = if i >= 0 && (i as usize) < items.len() {
                i
            } else {
                -1
            };
        }
        // CB_SETCURSEL also copies the item into the edit field.
        let sel = self.combo_cur(id);
        if sel >= 0 {
            let t = self.combo_item_text(id, sel);
            self.set_txt(id, &t);
        }
    }
    fn cb_sel(&mut self, id: i32, i: i32) {
        self.combo_sel(id, i)
    }
    fn combo_cur(&self, id: i32) -> i32 {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Combo { sel, .. }) => *sel,
            _ => -1,
        }
    }
    /// Item text by index (helper for renderers; "" out of range).
    fn combo_item_text(&self, id: i32, i: i32) -> String {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Combo { items, .. }) => {
                items.get(i.max(0) as usize).cloned().unwrap_or_default()
            }
            _ => String::new(),
        }
    }
    /// Exact-match select, else ADD the string then select it
    /// (CBS_DROPDOWNLIST ignores typed text either way).
    fn combo_select_text(&mut self, id: i32, v: &str) {
        let idx = {
            let (c, s) = self.__ops();
            match c.ctl_mut(s, id).map(|x| &mut x.extra) {
                Some(Extra::Combo { items, sel }) => {
                    let i = items.iter().position(|x| x == v);
                    match i {
                        Some(i) => *sel = i as i32,
                        None => {
                            items.push(v.to_string());
                            *sel = items.len() as i32 - 1;
                        }
                    }
                    *sel
                }
                _ => -1,
            }
        };
        if idx >= 0 {
            let t = self.combo_item_text(id, idx);
            self.set_txt(id, &t);
        }
    }
    fn combo_clear(&mut self, id: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Combo { items, sel }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            items.clear();
            *sel = -1;
        }
        self.set_txt(id, "");
    }

    // ----- list box -----
    fn list_add(&mut self, id: i32, v: &str) {
        let (c, s) = self.__ops();
        if let Some(Extra::List { items, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            items.push(v.to_string());
        }
    }
    fn list_sel(&self, id: i32) -> i32 {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::List { sel, .. }) => *sel,
            _ => -1,
        }
    }
    fn list_set_sel(&mut self, id: i32, i: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::List { sel, items }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *sel = if i >= 0 && (i as usize) < items.len() {
                i
            } else {
                -1
            };
        }
    }
    fn list_del(&mut self, id: i32, i: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::List { items, sel }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            if i >= 0 && (i as usize) < items.len() {
                items.remove(i as usize);
                if *sel == i {
                    *sel = -1;
                } else if *sel > i {
                    *sel -= 1;
                }
            }
        }
    }
    /// Item text; "" for a bad index (LB_ERR guard).
    fn list_txt(&self, id: i32, i: i32) -> String {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::List { items, .. }) => {
                items.get(i.max(0) as usize).cloned().unwrap_or_default()
            }
            _ => String::new(),
        }
    }
    fn list_count(&self, id: i32) -> i32 {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::List { items, .. }) => items.len() as i32,
            _ => 0,
        }
    }

    // ----- progress bar -----
    fn pb_set(&mut self, id: i32, pos: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Progress { pos: p, lo, hi, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra)
        {
            *p = pos.clamp(*lo, *hi);
        }
    }
    fn pb_range(&mut self, id: i32, lo: i32, hi: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Progress {
            lo: l, hi: h, pos, ..
        }) = c.ctl_mut(s, id).map(|x| &mut x.extra)
        {
            *l = lo;
            *h = hi;
            *pos = (*pos).clamp(lo, hi);
        }
    }
    fn pb_marquee(&mut self, id: i32, on: bool) {
        let (c, s) = self.__ops();
        if let Some(Extra::Progress { marquee, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *marquee = on;
        }
    }

    // ----- list view -----
    /// LVM_INSERTCOLUMN at index i.
    fn lv_col(&mut self, id: i32, i: i32, text: &str, width: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Lv { cols, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            let i = i.max(0) as usize;
            if i <= cols.len() {
                cols.insert(i, (text.to_string(), width));
            } else {
                cols.push((text.to_string(), width));
            }
        }
    }
    /// LVM_INSERTITEM at `row`.
    fn lv_row(&mut self, id: i32, row: i32, texts: &[&str]) {
        let (c, s) = self.__ops();
        if let Some(Extra::Lv { rows, checks, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            let v: Vec<String> = texts.iter().map(|t| t.to_string()).collect();
            let at = (row.max(0) as usize).min(rows.len());
            rows.insert(at, v);
            checks.insert(at, false);
        }
    }
    /// LVM_SETITEM on an existing row.
    fn lv_set_row(&mut self, id: i32, row: i32, texts: &[&str]) {
        let (c, s) = self.__ops();
        if let Some(Extra::Lv { rows, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            if let Some(r) = rows.get_mut(row.max(0) as usize) {
                *r = texts.iter().map(|t| t.to_string()).collect();
            }
        }
    }
    fn lv_count(&self, id: i32) -> i32 {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Lv { rows, .. }) => rows.len() as i32,
            _ => 0,
        }
    }
    fn lv_sel(&self, id: i32) -> i32 {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Lv { sel, .. }) => *sel,
            _ => -1,
        }
    }
    fn lv_set_sel(&mut self, id: i32, i: i32) {
        let (c, s) = self.__ops();
        c.select_lv_row(s, id, i, egui::Modifiers::NONE);
    }
    fn lv_clear(&mut self, id: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Lv {
            rows, sel, checks, ..
        }) = c.ctl_mut(s, id).map(|x| &mut x.extra)
        {
            rows.clear();
            checks.clear();
            *sel = -1;
        }
    }
    /// Cell text; "" for a bad row/col.
    fn lv_text(&self, id: i32, row: i32, col: i32) -> String {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Lv { rows, .. }) => rows
                .get(row.max(0) as usize)
                .and_then(|r| r.get(col.max(0) as usize))
                .cloned()
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
    /// LVS_EX_CHECKBOXES as a state flag so ported code reads the same way.
    fn lv_checkboxes(&mut self, id: i32, on: bool) {
        let (c, s) = self.__ops();
        if let Some(Extra::Lv { checkboxes, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *checkboxes = on;
        }
    }
    fn lv_check(&mut self, id: i32, row: i32, on: bool) {
        let (c, s) = self.__ops();
        if let Some(Extra::Lv { checks, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            if let Some(v) = checks.get_mut(row.max(0) as usize) {
                *v = on;
            }
        }
    }
    fn lv_checked(&self, id: i32, row: i32) -> bool {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Lv { checks, .. }) => {
                checks.get(row.max(0) as usize).copied().unwrap_or(false)
            }
            _ => false,
        }
    }
    /// Image lists and double buffering are renderer details: accepted and
    /// ignored.
    fn lv_set_image_list(&mut self, _id: i32, _himl: isize, _which: usize) {}
    fn lv_double_buffer(&mut self, _id: i32) {}

    // ----- tree view (handles are index+1, 0 = none) -----
    fn tv_add(&mut self, id: i32, parent: Option<TvItem>, text: &str, data: isize) -> TvItem {
        let (c, s) = self.__ops();
        match c.ctl_mut(s, id).map(|x| &mut x.extra) {
            Some(Extra::Tree { nodes, .. }) => {
                let p = parent
                    .map(|TvItem(h)| (h - 1).max(0) as usize)
                    .filter(|&i| i < nodes.len());
                nodes.push(TvNode {
                    parent: p,
                    text: text.to_string(),
                    data,
                    img: -1,
                    expanded: false,
                });
                TvItem(nodes.len() as isize)
            }
            _ => TvItem(0),
        }
    }
    /// 0 = none (null HTREEITEM), like dlgb::tv_sel.
    fn tv_sel(&self, id: i32) -> isize {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Tree { sel, .. }) => *sel,
            _ => 0,
        }
    }
    fn tv_param(&self, id: i32, item: TvItem) -> isize {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Tree { nodes, .. }) => nodes
                .get((item.0 - 1).max(0) as usize)
                .map(|n| n.data)
                .unwrap_or(0),
            _ => 0,
        }
    }
    /// Text of a tree item ("" for a bad handle).
    fn tv_text(&self, id: i32, item: TvItem) -> String {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Tree { nodes, .. }) => nodes
                .get((item.0 - 1).max(0) as usize)
                .map(|n| n.text.clone())
                .unwrap_or_default(),
            _ => String::new(),
        }
    }
    fn tv_count(&self, id: i32) -> usize {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Tree { nodes, .. }) => nodes.len(),
            _ => 0,
        }
    }
    fn tv_expand(&mut self, id: i32, item: TvItem) {
        let (c, s) = self.__ops();
        if let Some(Extra::Tree { nodes, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            if let Some(n) = nodes.get_mut((item.0 - 1).max(0) as usize) {
                n.expanded = true;
            }
        }
    }
    fn tv_del_all(&mut self, id: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Tree { nodes, sel, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            nodes.clear();
            *sel = 0;
        }
    }
    fn tv_select(&mut self, id: i32, item: TvItem) {
        let (c, s) = self.__ops();
        if let Some(Extra::Tree { sel, nodes, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            let i = (item.0 - 1).max(0) as usize;
            *sel = if i < nodes.len() { item.0 } else { 0 };
        }
    }
    fn tv_set_image_list(&mut self, id: i32, _himl: isize) {
        let (c, s) = self.__ops();
        if let Some(Extra::Tree { images, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *images = true;
        }
    }
    fn tv_image(&mut self, id: i32, item: TvItem, img: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Tree { nodes, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            if let Some(n) = nodes.get_mut((item.0 - 1).max(0) as usize) {
                n.img = img;
            }
        }
    }

    // ----- tab control -----
    /// dlgb::tab_add — TCM_INSERTITEM at end; returns the new index.
    fn tab_add(&mut self, id: i32, text: &str) -> i32 {
        let (c, s) = self.__ops();
        match c.ctl_mut(s, id).map(|x| &mut x.extra) {
            Some(Extra::Tabs { items, sel, rows }) => {
                items.push(text.to_string());
                if *sel < 0 {
                    *sel = 0;
                }
                *rows = 0;
                items.len() as i32 - 1
            }
            _ => -1,
        }
    }
    fn tab_sel(&self, id: i32) -> i32 {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Tabs { sel, .. }) => *sel,
            _ => -1,
        }
    }
    /// TCM_DELETEITEM (transfer's "Hide tab"): removes the item and clamps
    /// the selection onto a survivor. Fires no TCN_SELCHANGE, matching Win32.
    fn tab_del(&mut self, id: i32, i: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Tabs { items, sel, rows }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            if i >= 0 && (i as usize) < items.len() {
                items.remove(i as usize);
                *rows = 0;
                *sel = if items.is_empty() {
                    -1
                } else {
                    (*sel).min(items.len() as i32 - 1)
                };
            }
        }
    }
    /// TCM_SETCURSEL. Like Win32 it fires NO TCN_SELCHANGE; the caller
    /// pairs it with `select_page(i)` when the shown page should follow.
    fn tab_set_sel(&mut self, id: i32, i: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Tabs { items, sel, .. }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *sel = if items.is_empty() {
                -1
            } else {
                i.clamp(0, items.len() as i32 - 1)
            };
        }
    }
    /// The page area inside the tab control: the control rect minus the
    /// item strip (~20px per row) and a 4px frame, in client px.
    fn tab_display_rect(&self, id: i32) -> (i32, i32, i32, i32) {
        let (c, s) = self.__ro();
        let Some(def) = c.ctl_def(s, id) else {
            return (0, 0, 0, 0);
        };
        let x = crate::dlgrt::du_px_x(def.x);
        let y = crate::dlgrt::du_px_y(def.y);
        let w = crate::dlgrt::du_px_x(def.w);
        let h = crate::dlgrt::du_px_y(def.h);
        // comctl32 AdjustRect pushes the page area down one row per
        // TCS_MULTILINE wrap. The render-measured count wins; the estimate
        // stands in until the first painted frame.
        let rows = match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Tabs { items, rows, .. }) if *rows > 0 => *rows,
            Some(Extra::Tabs { items, .. }) => tab_row_count(def, items, w as f32),
            _ => 1,
        };
        // TCM_ADJUSTRECT: 4px in from each side, rows + 4px from the top.
        let strip = (tab_row_h() * rows) + 4;
        (x + 4, y + strip, (w - 8).max(0), (h - strip - 4).max(0))
    }

    // ----- up-down (Spin) -----
    fn ud_range(&mut self, id: i32, lo: i32, hi: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Spin { lo: l, hi: h, pos }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *l = lo;
            *h = hi;
            *pos = (*pos).clamp(lo, hi);
        }
        // No buddy write: UDM_SETRANGE clamps silently, keeping the
        // buddy's own text. Only UDM_SETPOS and arrow clicks update it.
    }
    fn ud_pos(&self, id: i32) -> i32 {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::Spin { pos, .. }) => *pos,
            _ => 0,
        }
    }
    fn ud_set(&mut self, id: i32, v: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Spin { lo, hi, pos }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *pos = v.clamp(*lo, *hi);
        }
        // UDM_SETPOS refreshes an AUTOBUDDY|SETBUDDYINT buddy too.
        let _ = c.spin_sync_buddy(s, id);
    }

    // ----- date-time picker -----
    fn dtp_set(&mut self, id: i32, v: &LocalDateTime) {
        let (c, s) = self.__ops();
        if let Some(ctl) = c.ctl_mut(s, id) {
            if let Extra::DateTime(d) = &mut ctl.extra {
                *d = *v;
                ctl.text.clear();
            }
        }
    }
    fn dtp_get(&self, id: i32) -> LocalDateTime {
        let (c, s) = self.__ro();
        match c.ctl(s, id).map(|x| &x.extra) {
            Some(Extra::DateTime(d)) => *d,
            _ => LocalDateTime::default(),
        }
    }

    // ----- owner-draw segment strip -----
    /// dlgb::seg_update(h, total, &[(start, len, done)]).
    fn seg_update(&mut self, id: i32, total: u64, segs: &[(u64, u64, u64)]) {
        let (c, s) = self.__ops();
        if let Some(Extra::Seg { total: t, segs: v }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *t = total;
            *v = segs.to_vec();
        }
    }
    fn seg_clear(&mut self, id: i32) {
        let (c, s) = self.__ops();
        if let Some(Extra::Seg { total, segs }) = c.ctl_mut(s, id).map(|x| &mut x.extra) {
            *total = 0;
            segs.clear();
        }
    }
}

impl CtlOps for DlgCtx {
    fn __ro(&self) -> (&DlgCtx, usize) {
        (self, 0)
    }
    fn __ops(&mut self) -> (&mut DlgCtx, usize) {
        (self, 0)
    }
}

impl CtlOps for ScopeView<'_> {
    fn __ro(&self) -> (&DlgCtx, usize) {
        (self.ctx, self.scope)
    }
    fn __ops(&mut self) -> (&mut DlgCtx, usize) {
        (self.ctx, self.scope)
    }
}

// ---------------------------------------------------------------- logic

/// What an event wants the manager to do.
pub enum Act {
    None,
    Close,
    /// Open another dialog, pushed on top.
    Open {
        tpl: &'static Dlg,
        title: String,
        modal: bool,
        logic: Box<dyn DialogLogic>,
    },
    /// Destroy this dialog, THEN open another (Start/Download Later close
    /// D130 before the queue picker or archive list appears).
    CloseThenOpen {
        tpl: &'static Dlg,
        title: String,
        modal: bool,
        logic: Box<dyn DialogLogic>,
    },
}

/// Dialog behaviour, one impl per ported dialog. `init` runs once after the
/// control state is built (populate from AppCore); `event` handles a
/// DEvent; `tick` runs every frame for live updates (progress dialog).
pub trait DialogLogic {
    fn init(&mut self, d: &mut DlgCtx, core: &mut AppCore);
    fn event(&mut self, d: &mut DlgCtx, core: &mut AppCore, ev: DEvent) -> Act;
    fn transfer_id(&self) -> Option<u64> {
        None
    }
    /// The intercepted URL an add-dialog is open for, when it is one.
    /// Dedupe keys off this: a retry storm raises the open dialog rather
    /// than stacking copies.
    fn add_url(&self) -> Option<&str> {
        None
    }
    /// Poll while idle for asynchronous results or time-dependent controls.
    fn polls_while_idle(&self) -> bool {
        false
    }
    fn tick(&mut self, _d: &mut DlgCtx, _core: &mut AppCore) -> Act {
        Act::None
    }
}

/// Gallery/no-op logic — opens a template with no behaviour behind it.
pub struct NullLogic;
impl DialogLogic for NullLogic {
    fn init(&mut self, _d: &mut DlgCtx, _core: &mut AppCore) {}
    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, _ev: DEvent) -> Act {
        Act::None
    }
}

// ---------------------------------------------------------------- manager

/// One open dialog: template + title + its control state + behaviour.
pub struct OpenDialog {
    pub uid: u64,
    pub tpl: &'static Dlg,
    pub title: String,
    pub modal: bool,
    pub ctx: DlgCtx,
    pub logic: Box<dyn DialogLogic>,
    /// Fitted control rects in dialog-space px, keyed (scope, ctl id),
    /// computed once and also used by the overlap test.
    pub fitted: HashMap<(usize, i32), egui::Rect>,
    /// Window position — caption drags update it; first frame centers.
    pub pos: Option<egui::Pos2>,
    /// The legacy shell's client padding: content at (4,2)du inside a
    /// (w+10)x(h+12)du client. `open` leaves padding disabled; only
    /// `open_edge` callers can opt in.
    pub edge_margins: bool,
    /// Events a deferred-viewport callback produced since the last pass
    /// (macOS native-window path: the 'static callback queues them here).
    pub events: Vec<DEvent>,
    /// macOS: deferred windows open at floating level so they come up
    /// front, staying floating only while the app is active (like Win32
    /// owned windows).
    #[cfg(target_os = "macos")]
    pub level_float: bool,
}

#[cfg(target_os = "macos")]
thread_local! {
    /// uid -> dialog pointer for the 'static deferred-viewport paint
    /// callbacks (which must be `Send + Sync`, so they carry only the uid).
    /// Entries exist exactly while the dialog is on the stack: registered
    /// in `open_edge`, removed on every drop path. The callback runs only
    /// on this UI thread, never re-entrantly inside a `&mut OpenDialog` the
    /// manager holds, so the dereference in render::render_native is sound.
    static VP_DLGS: RefCell<HashMap<u64, *mut OpenDialog>> = RefCell::new(HashMap::new());
}

#[cfg(target_os = "macos")]
pub(crate) fn vp_lookup(uid: u64) -> Option<*mut OpenDialog> {
    VP_DLGS.with(|m| m.borrow().get(&uid).copied())
}

#[cfg(target_os = "macos")]
fn vp_unregister(uid: u64) {
    VP_DLGS.with(|m| m.borrow_mut().remove(&uid));
}

/// Stack of open dialogs: modal ones render in egui::Modal (blocking input
/// behind), non-modal in egui::Window. Only the top dialog is interactive,
/// matching Win32 modal stacking.
#[derive(Default)]
pub struct DialogManager {
    /// Boxed so a dialog's address is stable across Vec growth (the
    /// deferred-viewport registry keys off it).
    stack: Vec<Box<OpenDialog>>,
    next_uid: u64,
}

impl DialogManager {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(
        &mut self,
        tpl: &'static Dlg,
        title: &str,
        modal: bool,
        logic: Box<dyn DialogLogic>,
        core: &mut AppCore,
    ) -> u64 {
        self.open_edge(tpl, title, modal, false, logic, core)
    }

    /// `edge_margins=true` reproduces the legacy shell's padded client
    /// ((w+10)x(h+12)du, content at (4,2)du); otherwise the client fits the template.
    pub fn open_edge(
        &mut self,
        tpl: &'static Dlg,
        title: &str,
        modal: bool,
        edge_margins: bool,
        mut logic: Box<dyn DialogLogic>,
        core: &mut AppCore,
    ) -> u64 {
        self.next_uid += 1;
        let uid = self.next_uid;
        let mut ctx = DlgCtx::with_uid(tpl, uid);
        logic.init(&mut ctx, core);
        let d = Box::new(OpenDialog {
            uid,
            tpl,
            title: title.to_string(),
            modal,
            ctx,
            logic,
            fitted: HashMap::new(),
            pos: None,
            edge_margins,
            events: vec![],
            #[cfg(target_os = "macos")]
            level_float: true,
        });
        #[cfg(target_os = "macos")]
        let d = {
            let mut d = d;
            VP_DLGS.with(|m| m.borrow_mut().insert(uid, &mut *d as *mut _));
            d
        };
        self.stack.push(d);
        uid
    }

    pub fn any_open(&self) -> bool {
        !self.stack.is_empty()
    }

    /// Test support: mutable ctx access for driving control state the way
    /// a render pass and click would.
    #[doc(hidden)]
    pub fn stack_test_mut(&mut self, uid: u64) -> &mut DlgCtx {
        let pos = self
            .stack
            .iter()
            .position(|d| d.uid == uid)
            .expect("dialog is open");
        &mut self.stack[pos].ctx
    }

    /// Test support — title of the stack's nth dialog.
    #[doc(hidden)]
    pub fn nth_title(&self, i: usize) -> Option<String> {
        self.stack.get(i).map(|d| d.title.clone())
    }

    pub fn top(&self) -> Option<&OpenDialog> {
        self.stack.last().map(|d| &**d)
    }

    pub(crate) fn needs_poll(&self) -> bool {
        self.stack.iter().any(|d| d.logic.polls_while_idle())
    }

    pub fn blocking_modal(&self) -> Option<&OpenDialog> {
        self.stack.iter().rev().find(|d| d.modal).map(Box::as_ref)
    }

    pub(crate) fn root_keyboard_available(&self, ctx: &egui::Context) -> bool {
        ctx.input(|i| i.viewport().focused.unwrap_or(i.focused))
            && self.blocking_modal().is_none()
            && (!ctx.embed_viewports() || !self.any_open())
    }

    /// Is a dialog on template `id` open?
    pub fn is_open(&self, id: u32) -> bool {
        self.stack.iter().any(|d| d.tpl.id == id)
    }

    /// Chromium re-issues an intercepted navigation several times before
    /// giving up, and every retry re-hijacks. One dialog per URL at a
    /// time: a retry for an already-open URL raises it instead of adding
    /// a copy. True when such a dialog was open.
    /// First open dialog with this template id — dev/test hook support.
    pub fn find_tpl_uid(&self, id: u32) -> Option<u64> {
        self.stack.iter().find(|d| d.tpl.id == id).map(|d| d.uid)
    }

    pub fn raise_add_url(&mut self, url: &str) -> bool {
        let norm = wdm::util::normalize_url(url);
        let pos = self
            .stack
            .iter()
            .rposition(|d| {
                d.logic
                    .add_url()
                    .is_some_and(|u| wdm::util::normalize_url(u) == norm)
            });
        let Some(pos) = pos else { return false };
        self.stack[pos].ctx.raise = true;
        true
    }

    /// Mark the topmost open dialog on any of template `ids` to raise and
    /// focus on its next render pass; true when one was open. Single-
    /// instance commands (Site Grabber) use this instead of opening a
    /// duplicate window.
    pub fn raise_tpl(&mut self, ids: &[u32]) -> bool {
        self.raise_target(ids).is_some()
    }

    /// A modal above the requested window owns input until it closes.
    pub(crate) fn raise_target(&mut self, ids: &[u32]) -> Option<u32> {
        let pos = self.stack.iter().rposition(|d| ids.contains(&d.tpl.id))?;
        let above = &mut self.stack[pos..];
        let target = above.iter().rposition(|d| d.modal).unwrap_or(0);
        let d = &mut above[target];
        d.ctx.raise = true;
        Some(d.tpl.id)
    }

    pub fn has_transfer(&self, id: u64) -> bool {
        self.stack.iter().any(|d| d.logic.transfer_id() == Some(id))
    }

    /// Test support: run the top dialog's `tick` once, as `show` does after
    /// rendering it; returns its Act.
    #[doc(hidden)]
    pub fn tick_top(&mut self, core: &mut AppCore) -> Act {
        match self.stack.last_mut() {
            Some(d) => d.logic.tick(&mut d.ctx, core),
            None => Act::None,
        }
    }

    /// Inject a DEvent at the top dialog (tests + synthetic IDOK/IDCANCEL).
    /// Returns the Act the logic produced.
    pub fn send_event(&mut self, uid: u64, ev: DEvent, core: &mut AppCore) -> Act {
        if let DEvent::Cmd { id, .. } = &ev {
            crate::guitrace::cp(&format!("dlgrt: dispatch Cmd {id} to uid {uid}"));
        }
        let Some(pos) = self.stack.iter().position(|d| d.uid == uid) else {
            return Act::None;
        };
        let act = {
            let d = &mut self.stack[pos];
            let a = d.logic.event(&mut d.ctx, core, ev);
            if let Some(t) = d.ctx.take_title() {
                d.title = t;
            }
            a
        };
        // WM_CLOSE always destroys the dialog: an unhandled X/Esc
        // (synthesized Cmd 2 with no Cancel arm) still closes. Logics that
        // need close semantics (auth_closed, dup_link's drop) handle Cmd 2.
        let act = match (ev, act) {
            (DEvent::Cmd { scope: 0, id: 2 }, Act::None) => Act::Close,
            (_, a) => a,
        };
        self.apply_act(pos, act, core)
    }

    fn apply_act(&mut self, pos: usize, act: Act, core: &mut AppCore) -> Act {
        match act {
            Act::Close => {
                crate::guitrace::cp(&format!("dlgrt: closing uid {}", self.stack[pos].uid));
                let closed = self.stack.remove(pos);
                #[cfg(target_os = "macos")]
                vp_unregister(closed.uid);
                drop(closed);
                Act::None
            }
            Act::Open {
                tpl,
                title,
                modal,
                logic,
            } => {
                self.open(tpl, &title, modal, logic, core);
                Act::None
            }
            Act::CloseThenOpen {
                tpl,
                title,
                modal,
                logic,
            } => {
                let closed = self.stack.remove(pos);
                #[cfg(target_os = "macos")]
                vp_unregister(closed.uid);
                self.open(tpl, &title, modal, logic, core);
                drop(closed);
                Act::None
            }
            Act::None => Act::None,
        }
    }

    /// Render the stack and route the produced DEvents into each dialog's
    /// logic. Called once per frame.
    pub fn show(&mut self, ctx: &egui::Context, core: &mut AppCore) {
        // Live-length loop: a dialog that closes mid-iteration shrinks the
        // stack. Dialogs opened mid-iteration are queued in `pending` and
        // pushed after the loop; rendering them in the same frame would
        // feed them the closing Enter press (auto-accepting e.g. PickQueue).
        let mut pending: Vec<Act> = vec![];
        let key_owner = if ctx.embed_viewports() {
            let front = ctx.top_layer_id().map(|layer| layer.id);
            // Include modeless children opened by a modal; only dialogs
            // below that modal are blocked. A new window gets first input.
            let start = self.stack.iter().rposition(|d| d.modal).unwrap_or(0);
            let active = &self.stack[start..];
            active
                .iter()
                .rfind(|d| d.ctx.raise)
                .or_else(|| active.last().filter(|d| d.pos.is_none()))
                .or_else(|| {
                    active
                        .iter()
                        .rfind(|d| Some(egui::Id::unique(("wdm_dlg", d.uid))) == front)
                })
                .or_else(|| active.last())
                .map(|d| d.uid)
        } else {
            None
        };
        let mut i = 0;
        while i < self.stack.len() {
            // Only a MODAL dialog disables the windows under it; a modeless
            // one (the grabber's statistics) leaves its owner usable.
            let blocker = self.stack[i + 1..].iter().rfind(|d| d.modal).map(|d| d.uid);
            // Split borrow: take the dialog out, render, put back.
            let mut d = self.stack.remove(i);
            let had_menu = d.ctx.menu_open.is_some() || d.ctx.popup.is_some();
            crate::guitrace::cp(&format!("dlgrt: render uid {} tpl {} enter", d.uid, d.tpl.id));
            let mut events = render::render_frame(ctx, &mut d, blocker);
            crate::guitrace::cp(&format!("dlgrt: render uid {} done", d.uid));
            if blocker.is_some() {
                // A deferred viewport can have queued clicks before a child
                // opened.
                events.clear();
            }
            // Esc / Enter / Alt+mnemonic on the top dialog: embedded mode
            // injects them on the parent ctx; the native path reads them
            // inside the dialog's own viewport.
            if key_owner == Some(d.uid) && !had_menu {
                render::synth_keys(ctx, &mut d.ctx, &mut events);
            }
            // Input is dispatched after painting; show the handler's
            // changes even for a static dialog with no periodic tick.
            if !events.is_empty() {
                ctx.request_repaint();
            }
            let mut close = false;
            for ev in events {
                let act = d.logic.event(&mut d.ctx, core, ev);
                // WM_CLOSE always destroys the dialog: an unhandled
                // Cancel/X/Esc (Cmd 2 with no arm) still closes, the same
                // default send_event applies.
                let act = match (ev, act) {
                    (DEvent::Cmd { scope: 0, id: 2 }, Act::None) => Act::Close,
                    (_, a) => a,
                };
                match act {
                    Act::Close => close = true,
                    a @ Act::Open { .. } => pending.push(a),
                    // The dialog is removed BEFORE the new one is pushed,
                    // like dlgb's open_dialog(destroy).
                    a @ Act::CloseThenOpen { .. } => {
                        close = true;
                        pending.push(a);
                    }
                    Act::None => {}
                }
            }
            match d.logic.tick(&mut d.ctx, core) {
                Act::Close => close = true,
                a @ Act::Open { .. } => pending.push(a),
                a @ Act::CloseThenOpen { .. } => {
                    close = true;
                    pending.push(a);
                }
                Act::None => {}
            }
            // The transfer tick's "N% filename" caption each frame.
            if let Some(t) = d.ctx.take_title() {
                d.title = t;
            }
            if !close {
                self.stack.insert(i, d);
                i += 1;
            } else {
                #[cfg(target_os = "macos")]
                vp_unregister(d.uid);
            }
            // Closed: the next dialog shifted into slot i — revisit i.
        }
        // Open after the render pass so new dialogs get no input from this
        // frame.
        for a in pending {
            match a {
                Act::Open {
                    tpl,
                    title,
                    modal,
                    logic,
                }
                | Act::CloseThenOpen {
                    tpl,
                    title,
                    modal,
                    logic,
                } => {
                    self.open(tpl, &title, modal, logic, core);
                }
                _ => {}
            }
        }
    }
}

/// Dialog units -> egui points, using the loaded dialog font's base units
/// (theme::apply stores them; Tahoma 8pt's 5x13 base is the fallback).
/// pixels_per_point does the HiDPI scaling on top.
pub fn du_px_x(v: i32) -> i32 {
    (v as f32 * crate::theme::du_sx()).round() as i32
}
pub fn du_px_y(v: i32) -> i32 {
    (v as f32 * crate::theme::du_sy()).round() as i32
}
/// Dialog units of a property-sheet page (MS Shell Dlg base units).
pub fn du_sheet_px_x(v: i32) -> i32 {
    (v as f32 * crate::theme::du_sx_sheet()).round() as i32
}
pub fn du_sheet_px_y(v: i32) -> i32 {
    (v as f32 * crate::theme::du_sy_sheet()).round() as i32
}

/// `&x` mnemonic char → egui key (letters/digits only).
pub(crate) fn key_of(c: char) -> Option<egui::Key> {
    use egui::Key::*;
    Some(match c.to_ascii_uppercase() {
        'A' => A,
        'B' => B,
        'C' => C,
        'D' => D,
        'E' => E,
        'F' => F,
        'G' => G,
        'H' => H,
        'I' => I,
        'J' => J,
        'K' => K,
        'L' => L,
        'M' => M,
        'N' => N,
        'O' => O,
        'P' => P,
        'Q' => Q,
        'R' => R,
        'S' => S,
        'T' => T,
        'U' => U,
        'V' => V,
        'W' => W,
        'X' => X,
        'Y' => Y,
        'Z' => Z,
        '0' => Num0,
        '1' => Num1,
        '2' => Num2,
        '3' => Num3,
        '4' => Num4,
        '5' => Num5,
        '6' => Num6,
        '7' => Num7,
        '8' => Num8,
        '9' => Num9,
        _ => return None,
    })
}

/// Content size of a dialog in egui points.
pub fn dialog_size(tpl: &Dlg) -> egui::Vec2 {
    egui::vec2(du_px_x(tpl.w) as f32, du_px_y(tpl.h) as f32)
}

/// Height of one tab-header row in px: comctl32 sizes it to the dialog
/// font (24px at Tahoma -16, i.e. font_px x 1.5).
pub(crate) fn tab_row_h() -> i32 {
    (crate::theme::dlg_font_px() * 1.5).round().max(1.0) as i32
}

/// An item's drawn width: the text extent plus ~0.75 font px of padding
/// (extent+12 at Tahoma -16). The char estimate covers callers that run
/// before a galley pass exists; GDI extents average ~0.46 font px/char.
pub(crate) fn tab_nat_w_est(text: &str) -> f32 {
    let fp = crate::theme::dlg_font_px();
    text.chars().count() as f32 * (fp * 0.46) + fp * 0.75
}

/// Pack items into TCS_MULTILINE rows by their DRAWN (natural) widths;
/// `nat_ws[i]` = extent + padding, `strip_w` = the strip's inner width.
/// comctl32's two passes, verified against a live SysTabControl32:
/// - row count N = ceil(sum(nat) / inner);
/// - each row fills until its cumulative width passes total/N
///   (equal-width balancing);
/// - a single row draws at natural widths, while N>1 justifies every row
///   to the strip with equal slack per item.
pub(crate) fn tab_rows_w(nat_ws: &[f32], strip_w: f32) -> Vec<Vec<usize>> {
    let total: f32 = nat_ws.iter().sum();
    let n = ((total / strip_w).ceil() as usize)
        .max(1)
        .min(nat_ws.len().max(1));
    if n <= 1 {
        return vec![(0..nat_ws.len()).collect()];
    }
    let target = total / n as f32;
    let mut rows: Vec<Vec<usize>> = vec![vec![]];
    let mut cum = 0.0f32;
    for (i, &w) in nat_ws.iter().enumerate() {
        rows.last_mut().unwrap().push(i);
        cum += w;
        if cum > target && rows.len() < n {
            rows.push(vec![]);
            cum = 0.0;
        }
    }
    rows
}

/// TCS_MULTILINE row packing: item indices grouped into rows, each at its
/// natural text width, wrapped at the strip's right edge (comctl32's
/// TCIF_TEXT packing). Only used with TCS_MULTILINE; otherwise one row.
pub(crate) fn tab_rows(items: &[String], strip_w: f32) -> Vec<Vec<usize>> {
    let ws: Vec<f32> = items.iter().map(|t| tab_nat_w_est(t)).collect();
    tab_rows_w(&ws, strip_w - 4.0)
}

/// Rows a tab strip occupies: 1 unless TCS_MULTILINE and the items wrap at
/// `strip_w`.
pub(crate) fn tab_row_count(def: &Ctl, items: &[String], strip_w: f32) -> i32 {
    if def.st & style::TCS_MULTILINE == 0 {
        return 1;
    }
    tab_rows(items, strip_w).len().max(1) as i32
}

#[cfg(test)]
mod tests;
