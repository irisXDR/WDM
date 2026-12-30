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

//! Portable download engine, application state, and platform services for WDM.

pub mod appcore;
pub mod authrelay;
pub mod cookies;
pub mod crypt;
pub mod dash;
pub mod digest;
pub mod engine;
pub mod intercept;
pub mod ftp;
pub mod grabber;
pub mod model;
pub mod mpegts;
pub mod net;
pub mod ntlm;
pub mod pac;
pub mod platform;
pub mod sites;
pub mod store;
pub mod subs;
pub mod util;
pub mod youtube;

pub mod isom;
pub mod layouts;
pub mod mkv;
pub mod quota;
pub mod zip_preview;
