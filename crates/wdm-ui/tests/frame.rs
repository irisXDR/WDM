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

//! Keep the Windows frame metrics stable: subsystem version 5.02
//! avoids an extra SM_CXPADDEDBORDER on captioned windows.

#[cfg(all(windows, target_env = "msvc", target_arch = "x86_64"))]
#[test]
fn exe_declares_legacy_subsystem_version() {
    let b = std::fs::read(env!("CARGO_BIN_EXE_wdm")).unwrap();
    let pe = u32::from_le_bytes(b[0x3c..0x40].try_into().unwrap()) as usize;
    assert_eq!(&b[pe..pe + 4], b"PE\0\0");
    // Optional header: Major/MinorSubsystemVersion at +48/+50 (same
    // offsets in PE32 and PE32+).
    let opt = pe + 24;
    let major = u16::from_le_bytes(b[opt + 48..opt + 50].try_into().unwrap());
    let minor = u16::from_le_bytes(b[opt + 50..opt + 52].try_into().unwrap());
    assert_eq!((major, minor), (5, 2));
}
