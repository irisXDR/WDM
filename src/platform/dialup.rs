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

use std::ffi::OsString;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::ptr::{null, null_mut};

use crate::appcore::DialAttempt;
use winapi::um::winbase::CREATE_NO_WINDOW;

#[repr(C)]
#[derive(Clone)]
struct EntryName {
    size: u32,
    name: [u16; 257],
    flags: u32,
    phonebook: [u16; 261],
}

#[link(name = "rasapi32")]
extern "system" {
    fn RasEnumEntriesW(
        reserved: *const u16,
        phonebook: *const u16,
        entries: *mut EntryName,
        bytes: *mut u32,
        count: *mut u32,
    ) -> u32;
}

struct Profile {
    name: String,
    phonebook: PathBuf,
    shared: bool,
}

fn profiles_at(phonebook: Option<&Path>) -> Result<Vec<Profile>, String> {
    const BUFFER_TOO_SMALL: u32 = 603;
    let error = |code| format!("Could not list Windows dial-up and VPN profiles (error {code}).");
    let mut bytes = 0;
    let mut count = 0;
    let path = phonebook.map(|p| {
        p.as_os_str()
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<_>>()
    });
    let book = path.as_ref().map_or(null(), |p| p.as_ptr());
    let result = unsafe { RasEnumEntriesW(null(), book, null_mut(), &mut bytes, &mut count) };
    if result == 0 && count == 0 {
        return Ok(Vec::new());
    }
    if !matches!(result, 0 | BUFFER_TOO_SMALL) || bytes > 4 * 1024 * 1024 {
        return Err(error(result));
    }
    let size = std::mem::size_of::<EntryName>() as u32;
    let mut entries = vec![
        EntryName {
            size,
            name: [0; 257],
            flags: 0,
            phonebook: [0; 261]
        };
        (bytes.div_ceil(size).max(1)) as usize
    ];
    bytes = entries.len() as u32 * size;
    let result =
        unsafe { RasEnumEntriesW(null(), book, entries.as_mut_ptr(), &mut bytes, &mut count) };
    if result != 0 {
        return Err(error(result));
    }
    let mut profiles: Vec<_> = entries
        .into_iter()
        .take(count as usize)
        .filter_map(|entry| {
            let end = entry.name.iter().position(|&code| code == 0)?;
            let name = String::from_utf16(&entry.name[..end]).ok()?;
            let end = entry.phonebook.iter().position(|&code| code == 0)?;
            let phonebook = if end == 0 {
                phonebook?.to_path_buf()
            } else {
                PathBuf::from(OsString::from_wide(&entry.phonebook[..end]))
            };
            (valid_entry(&name) && phonebook.is_absolute()).then_some(Profile {
                name,
                phonebook,
                shared: entry.flags & 1 != 0,
            })
        })
        .collect();
    profiles.sort_by_key(|profile| (profile.name.to_lowercase(), profile.shared));
    profiles.dedup_by(|a, b| a.name.to_lowercase() == b.name.to_lowercase());
    Ok(profiles)
}

pub(super) fn entries() -> Result<Vec<String>, String> {
    profiles_at(None).map(|profiles| profiles.into_iter().map(|profile| profile.name).collect())
}

fn valid_entry(entry: &str) -> bool {
    !entry.is_empty()
        && entry.encode_utf16().count() <= 256
        && !entry.starts_with(['-', '/'])
        && !entry.chars().any(|c| c.is_control() || c == '"')
}

fn dial_command(entry: Option<&str>) -> Result<Command, String> {
    let mut command = Command::new(super::sys::windows_system_program("rasdial.exe")?);
    command
        .creation_flags(CREATE_NO_WINDOW)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    if let Some(entry) = entry {
        if !valid_entry(entry) {
            return Err("Invalid Windows dial-up or VPN profile name.".into());
        }
        command.arg(entry);
    }
    Ok(command)
}

pub(super) fn connect(entry: &str) -> Result<Connection, String> {
    let profile = profiles_at(None)?
        .into_iter()
        .find(|profile| profile.name == entry)
        .ok_or("The saved Windows dial-up or VPN profile was not found.")?;
    let mut phonebook = OsString::from("/phonebook:");
    phonebook.push(profile.phonebook);
    dial_command(Some(entry))?
        .arg(phonebook)
        .spawn()
        .map(Connection)
        .map_err(|e| e.to_string())
}

pub(super) fn disconnect(entry: Option<&str>) -> Result<(), String> {
    dial_command(entry)?
        .arg("/disconnect")
        .spawn()
        .map(|_| ())
        .map_err(|e| e.to_string())
}

pub(super) struct Connection(Child);

impl DialAttempt for Connection {
    fn poll(&mut self) -> Option<Result<(), String>> {
        match self.0.try_wait() {
            Ok(None) => None,
            Ok(Some(status)) if status.success() => Some(Ok(())),
            Ok(Some(status)) => Some(Err(format!("Windows dial-up failed ({status})."))),
            Err(error) => Some(Err(error.to_string())),
        }
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        if self.0.try_wait().ok().flatten().is_none() {
            let _ = self.0.kill();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dialup_profile_is_a_single_argument() {
        let command = dial_command(Some("Office VPN 日本")).unwrap();
        assert_eq!(command.get_args().collect::<Vec<_>>(), ["Office VPN 日本"]);
        assert!(command
            .get_program()
            .to_string_lossy()
            .ends_with("rasdial.exe"));
        assert!(dial_command(Some("/disconnect")).is_err());
        assert!(dial_command(Some("broken\"profile")).is_err());
    }

    #[test]
    fn ras_reads_entries_from_an_isolated_phonebook() {
        assert_eq!(std::mem::size_of::<EntryName>(), 1048);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("queues.pbk");
        std::fs::write(
            &path,
            b"[WDM Test VPN]\r\nEncoding=1\r\nPBVersion=6\r\nType=2\r\nMEDIA=rastapi\r\nPort=VPN2-0\r\nDevice=WAN Miniport (IKEv2)\r\nDEVICE=vpn\r\nPhoneNumber=127.0.0.1\r\n",
        )
        .unwrap();
        let profiles = profiles_at(Some(&path)).unwrap();
        assert_eq!(profiles.len(), 1);
        assert_eq!(profiles[0].name, "WDM Test VPN");
        assert_eq!(profiles[0].phonebook, path);
    }
}
