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

//! H5 parity — for every PORTED dialog (a row in `dialogs::registry()`):
//!   * the manifest's `wired` control ids are a subset of the union of
//!     the ported logics' WIRED (a missing one means the port dropped a
//!     control path the Win32 code handles);
//!   * every WIRED id is a control the template actually has (spawned
//!     runtime controls — D147/0xA000+, D191/0xB100, D332/0xC100 — are
//!     deliberately not in WIRED).
//!
//! Rows with other statuses (UNREFERENCED, DISABLED_NEVER_ENABLED, ...)
//! are informational. The manifest is CRLF on Windows checkouts —
//! normalise before parsing (lead's CI finding on 086533f).

use std::collections::{HashMap, HashSet};

use wdm_ui::dialogs;
use wdm_ui::templates;

fn manifest() -> Vec<(u32, i32, String)> {
    let raw = include_str!("data/wdm-control-wiring.txt");
    let raw = raw.replace("\r\n", "\n");
    raw.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .skip(1) // header
        .map(|l| {
            let f: Vec<&str> = l.split('\t').collect();
            (
                f[0].trim().parse::<u32>().unwrap(),
                f[3].trim().parse::<i32>().unwrap(),
                f[5].trim().to_string(),
            )
        })
        .collect()
}

#[test]
fn ported_wired_covers_manifest_and_is_real() {
    let rows = manifest();
    let mut wired_by_id: HashMap<u32, HashSet<i32>> = HashMap::new();
    let mut manifest_ids: HashSet<u32> = HashSet::new();
    for (dlg, ctl, status) in &rows {
        manifest_ids.insert(*dlg);
        if status == "wired" {
            wired_by_id.entry(*dlg).or_default().insert(*ctl);
        }
    }

    let mut ported: HashMap<u32, HashSet<i32>> = HashMap::new();
    for (id, name, wired) in dialogs::registry() {
        let tpl =
            templates::by_id(*id).unwrap_or_else(|| panic!("{name}: no template for id {id}"));
        let ids: HashSet<i32> = tpl.ctls.iter().map(|c| c.id).collect();
        for c in *wired {
            assert!(
                ids.contains(c),
                "{name}: WIRED {c} is not a control of template {id}"
            );
        }
        ported.entry(*id).or_default().extend(wired.iter().copied());
    }

    for (id, need) in &wired_by_id {
        let Some(have) = ported.get(id) else {
            continue; // not ported in this batch — informational below
        };
        for c in need {
            assert!(
                have.contains(c),
                "dialog {id}: manifest marks {c} wired but no ported logic covers it"
            );
        }
    }

    let mut unported: Vec<u32> = wired_by_id
        .keys()
        .copied()
        .filter(|id| !ported.contains_key(id))
        .collect();
    unported.sort();
    let unknown: Vec<u32> = manifest_ids
        .iter()
        .copied()
        .filter(|id| !wired_by_id.contains_key(id))
        .collect();
    eprintln!("manifest ids with wired rows not yet ported: {unported:?}");
    eprintln!("manifest ids with no wired rows at all: {unknown:?}");
}
