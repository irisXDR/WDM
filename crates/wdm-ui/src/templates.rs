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

//! Registry of every dialog template as one slice, so the gallery and
//! `--show-dialog` can look them up by id.
//!
//! `layouts.rs` carries 74 statics: 73 numeric `D<n>` templates plus
//! `D130Z`, the zoom variant of D130. Tests re-derive the ID set from the
//! layouts source. D228 uses its desktop template from
//! `dialogs::grab_list` instead of the Win32 layout.

use wdm::layouts::{self, Dlg};

/// Every template in `layouts.rs`, in file order.
pub const ALL: &[&Dlg] = &[
    &layouts::D100,
    &layouts::D103,
    &layouts::D391,
    &layouts::D105,
    &layouts::D130,
    &layouts::D130Z,
    &layouts::D135,
    &layouts::D139,
    &layouts::D140,
    &layouts::D141,
    &layouts::D143,
    &layouts::D145,
    &layouts::D146,
    &layouts::D147,
    &layouts::D148,
    &layouts::D187,
    &layouts::D191,
    &layouts::D195,
    &layouts::D204,
    &layouts::D209,
    &layouts::D226,
    &crate::dialogs::grab_list::LAYOUT,
    &layouts::D241,
    &layouts::D279,
    &layouts::D280,
    &layouts::D286,
    &layouts::D291,
    &layouts::D294,
    &layouts::D298,
    &layouts::D303,
    &layouts::D306,
    &layouts::D307,
    &layouts::D308,
    &layouts::D310,
    &layouts::D332,
    &layouts::D337,
    &layouts::D194,
    &layouts::D338,
    &layouts::D345,
    &layouts::D363,
    &layouts::D364,
    &layouts::D365,
    &layouts::D367,
    &layouts::D369,
    &layouts::D494,
    &layouts::D506,
    &layouts::D229,
    &layouts::D340,
    &layouts::D348,
    &layouts::D370,
    &layouts::D488,
    &layouts::D334,
    &layouts::D335,
    &layouts::D239,
    &layouts::D257,
    &layouts::D259,
    &layouts::D264,
    &layouts::D240,
    &layouts::D244,
    &layouts::D245,
    &layouts::D262,
    &layouts::D268,
    &layouts::D269,
    &layouts::D270,
    &layouts::D271,
    &layouts::D284,
    &layouts::D150,
    &layouts::D292,
    &layouts::D302,
    &layouts::D305,
    &layouts::D341,
    &layouts::D349,
    &layouts::D352,
];

/// Template by dialog id, including the desktop help window.
pub fn by_id(id: u32) -> Option<&'static Dlg> {
    ALL.iter()
        .copied()
        .chain(std::iter::once(&crate::dialogs::HELP_TOPIC))
        .find(|d| d.id == id)
}
