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

//! Control style flags interpreted by the dialog runtime.

// --- shared window styles ---
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_DISABLED: u32 = 0x0800_0000;
pub const WS_BORDER: u32 = 0x0080_0000;
pub const WS_GROUP: u32 = 0x0002_0000;
pub const WS_THICKFRAME: u32 = 0x0004_0000;
pub const WS_VSCROLL: u32 = 0x0020_0000;
pub const WS_HSCROLL: u32 = 0x0010_0000;

pub const ES_MULTILINE: u32 = 0x0004;
pub const ES_PASSWORD: u32 = 0x0020;
pub const ES_AUTOHSCROLL: u32 = 0x0080;
pub const ES_READONLY: u32 = 0x0800;

pub const SS_NOPREFIX: u32 = 0x0080;
pub const SS_LEFTNOWORDWRAP: u32 = 0x000C;
pub const SS_ETCHEDHORZ: u32 = 0x0010;
/// Sunken-edge static (file-path fields render like read-only edits).
pub const SS_SUNKEN: u32 = 0x1000;
pub const SS_ICON: u32 = 0x0003;
pub const SS_BITMAP: u32 = 0x000E;

// --- combo (CBS_*) — low 2 bits are the style ---
pub const CBS_SIMPLE: u32 = 0x0001;
pub const CBS_DROPDOWN: u32 = 0x0002;
pub const CBS_DROPDOWNLIST: u32 = 0x0003;

// --- list box ---
pub const LBS_NOTIFY: u32 = 0x0001;

// --- list view (LVS_*) window styles (in `Ctl::st` low word) ---
/// Header row never drawn even with columns inserted.
pub const LVS_NOCOLUMNHEADER: u32 = 0x4000;
/// Selection stays visible (button-face grey) while the list is unfocused.
pub const LVS_SHOWSELALWAYS: u32 = 0x0008;
/// Items sorted on column-0 text (the RC `LVS_SORTASCENDING` bit).
pub const LVS_SORTASCENDING: u32 = 0x0010;
pub const LVS_SORTDESCENDING: u32 = 0x0020;

// --- list view extended styles (LVM_SETEXTENDEDLISTVIEWSTYLE; not in `Ctl::st`) ---
pub const LVS_EX_CHECKBOXES: usize = 0x0004;
pub const LVS_EX_FULLROWSELECT: usize = 0x0020;
pub const LVS_EX_DOUBLEBUFFER: usize = 0x10000;

// --- progress bar ---
pub const PBS_MARQUEE: u32 = 0x0008;

// --- tab control ---
pub const TCS_MULTILINE: u32 = 0x0200;

// --- up-down (UDS_*) ---
/// Position changes write the buddy edit's text (previous control in
/// tab order), on arrow clicks and UDM_SETPOS/SETRANGE clamps.
pub const UDS_SETBUDDYINT: u32 = 0x0002;
pub const UDS_AUTOBUDDY: u32 = 0x0010;
/// Dock the up-down inside the buddy's right or left edge (the buddy
/// shrinks to make room).
pub const UDS_ALIGNRIGHT: u32 = 0x0004;
pub const UDS_ALIGNLEFT: u32 = 0x0008;

// --- status derived from the style word ---

/// Template-authored visibility, honoured verbatim (several controls are
/// born hidden for runtime-toggled state variants).
pub fn visible(st: u32) -> bool {
    st & WS_VISIBLE != 0
}

pub fn disabled(st: u32) -> bool {
    st & WS_DISABLED != 0
}

/// New radio/auto-radio group boundary (like Win32 dlg-group walking).
pub fn group_start(st: u32) -> bool {
    st & WS_GROUP != 0
}

pub fn resizable(st: u32) -> bool {
    st & WS_THICKFRAME != 0
}

pub fn password(st: u32) -> bool {
    st & ES_PASSWORD != 0
}

pub fn multiline(st: u32) -> bool {
    st & ES_MULTILINE != 0
}

/// BS_MULTILINE on buttons/checks/radios: the caption wraps to the control
/// rect instead of clipping.
pub const BS_MULTILINE: u32 = 0x2000;

pub fn btn_multiline(st: u32) -> bool {
    st & BS_MULTILINE != 0
}

/// `&` is literal text, not a mnemonic marker (SS_NOPREFIX).
pub fn noprefix(st: u32) -> bool {
    st & SS_NOPREFIX != 0
}

/// Single-line captions that must not wrap (SS_LEFTNOWORDWRAP).
pub fn nowrap(st: u32) -> bool {
    st & 0x0F == SS_LEFTNOWORDWRAP
}

/// Combo style from the low 2 bits.
pub fn combo_style(st: u32) -> u32 {
    st & 0x3
}
