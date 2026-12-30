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

//! WDM desktop application and shared egui dialog runtime.

pub mod app;
mod caption;
pub mod cmd;
pub mod dev;
#[cfg(debug_assertions)]
pub mod devdlg;
pub mod dialogs;
pub mod dlgrt;
pub mod drop_target;
pub mod effects;
pub mod guitrace;
pub mod icons;
mod language;
pub mod list;
pub mod menubar;
pub mod menus;
mod motion;
pub mod ole_drop;
pub mod scroll;
pub mod shell;
pub mod startup;
pub mod status;
pub mod templates;
pub mod theme;
pub mod toolbar;
pub mod tray;
pub mod tree;
pub mod win32m;
pub mod winmenu;
pub mod wintext;

pub use app::run;
