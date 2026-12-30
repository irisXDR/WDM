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

fn main() {
    copy_extension();
}

/// Copy extension/ next to the binary so the browser-integration installer
/// can register it.
fn copy_extension() {
    let src = std::path::Path::new("extension");
    if !src.is_dir() {
        return;
    }
    // OUT_DIR is <target>/<profile>/build/<package>/out, including for
    // cross builds and projects using CARGO_TARGET_DIR.
    let out = std::path::PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let profile = out.ancestors().nth(3).unwrap();
    let dst = profile.join("extension");
    let _ = std::fs::create_dir_all(&dst);
    copy_dir(src, &dst);
    // packed .crx for registry-based auto-install (tools/pack_crx.py)
    let crx = std::path::Path::new("dist").join("wdm_ext.crx");
    let deployed = profile.join("wdm_ext.crx");
    if crx.is_file() {
        std::fs::copy(crx, deployed).expect("copy signed browser extension");
    } else if deployed.is_file() {
        std::fs::remove_file(deployed)
            .expect("remove obsolete browser extension from build output");
    }
}

fn copy_dir(src: &std::path::Path, dst: &std::path::Path) {
    let _ = std::fs::create_dir_all(dst);
    if let Ok(rd) = std::fs::read_dir(src) {
        for e in rd.flatten() {
            let p = e.path();
            let d = dst.join(e.file_name());
            if p.is_dir() {
                copy_dir(&p, &d);
            } else {
                let _ = std::fs::copy(&p, &d);
            }
        }
    }
}
