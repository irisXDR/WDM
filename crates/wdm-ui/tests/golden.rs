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

//! Regression fixtures for the egui shell's menus, toolbar, columns, and command rules.
//! Set WDM_BLESS=1 to regenerate the tables after a deliberate change.

use wdm::model::Settings;
use wdm_ui::{cmd, list, menus, toolbar};

fn data(name: &str) -> std::path::PathBuf {
    std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("data")
        .join(name)
}

#[track_caller]
fn check(got: String, name: &str) {
    if std::env::var_os("WDM_BLESS").is_some() {
        std::fs::write(data(name), &got).unwrap();
        return;
    }
    assert_eq!(got, golden(name));
}

fn golden(name: &str) -> String {
    let p = data(name);
    // Windows checkouts may convert LF to CRLF (core.autocrlf); the tables
    // are generated with LF.
    std::fs::read_to_string(&p)
        .unwrap_or_else(|e| panic!("{p:?}: {e}"))
        .replace("\r\n", "\n")
}

#[test]
fn menus_equal_golden() {
    check(
        menus::serialize(&menus::menu_bar(), "menu"),
        "ref_menus.txt",
    );
}

#[test]
fn theme_choices_are_mutually_exclusive() {
    use wdm::model::DesktopTheme::{Dark, Light, System};
    let mut settings = Settings::default();
    for selected in [Light, Dark, System] {
        settings.desktop_theme = selected;
        for choice in [Light, Dark, System] {
            assert_eq!(
                cmd::checked(&cmd::Cmd::Theme(choice), &settings, false, true),
                Some(choice == selected)
            );
        }
    }
}

#[test]
fn ctx_menu_equal_golden() {
    check(
        menus::serialize(&menus::ctx_menu(), "submenu"),
        "ref_ctx_menu.txt",
    );
}

#[test]
fn toolbar_equal_golden() {
    check(toolbar::serialize(), "ref_toolbar.txt");
}

#[test]
fn columns_equal_golden() {
    check(list::serialize(&Settings::default()), "ref_columns.txt");
}

#[test]
fn cmd_rules_equal_golden() {
    check(cmd::serialize_rules(), "ref_cmd_rules.txt");
}

#[test]
fn checks_equal_golden() {
    check(cmd::serialize_checks(), "ref_checks.txt");
}

#[test]
fn accels_equal_golden() {
    check(cmd::serialize_accels(), "ref_accels.txt");
}
