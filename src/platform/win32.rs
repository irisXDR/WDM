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

//! Windows-only shell and registry services, extracted from the
//! retired Win32 reference shell: ShellExecute open/reveal, wav sounds,
//! file type icons, and the registry writes behind autostart and
//! native-messaging host registration.

#![cfg(windows)]

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn shell_exec(op: &str, target: &str, params: Option<&str>) {
    use winapi::um::shellapi::ShellExecuteW;
    unsafe {
        let op = wide(op);
        let tgt = wide(target);
        let prm = params.map(wide);
        ShellExecuteW(
            std::ptr::null_mut(),
            op.as_ptr(),
            tgt.as_ptr(),
            prm.map(|p| p.as_ptr()).unwrap_or(std::ptr::null()),
            std::ptr::null(),
            winapi::um::winuser::SW_SHOWNORMAL,
        );
    }
}

pub fn open_url(url: &str) {
    shell_exec("open", url, None);
}

/// HICON for a file's shell type icon (SHGetFileInfo USEFILEATTRIBUTES —
/// the file needn't exist). Caller owns the handle (DestroyIcon).
pub fn file_type_icon(filename: &str) -> isize {
    use winapi::um::shellapi::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON};
    const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;
    const SHGFI_LARGEICON: u32 = 0x0;
    unsafe {
        let wn = wide(filename);
        let mut info: SHFILEINFOW = std::mem::zeroed();
        let r = SHGetFileInfoW(
            wn.as_ptr(),
            0x80, // FILE_ATTRIBUTE_NORMAL
            &mut info,
            std::mem::size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_USEFILEATTRIBUTES | SHGFI_LARGEICON,
        );
        if r == 0 || info.hIcon.is_null() {
            return 0;
        }
        info.hIcon as isize
    }
}

pub fn open_path(p: &Path) {
    shell_exec("open", &p.to_string_lossy(), None);
}

/// Open Explorer with the file selected.
pub fn open_folder(p: &Path) {
    if p.exists() {
        shell_exec(
            "open",
            "explorer.exe",
            Some(&format!("/select,\"{}\"", p.to_string_lossy())),
        );
    } else if let Some(dir) = p.parent() {
        open_path(dir);
    }
}


/// Every `play_sound` invocation is counted so tests can assert the
/// event triggers actually reach the player without needing audio out.
pub static SOUND_PLAYS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

#[link(name = "winmm")]
extern "system" {
    fn PlaySoundW(psz_sound: *const u16, hmod: *mut winapi::ctypes::c_void, fdw_sound: u32) -> i32;
}

const SND_ASYNC: u32 = 0x0001;
const SND_NODEFAULT: u32 = 0x0002;
const SND_FILENAME: u32 = 0x0002_0000;

/// Play a .wav file asynchronously. Returns false for empty paths and
/// missing/unreadable files (no default sound — silent by design).
pub fn play_sound(path: &str) -> bool {
    SOUND_PLAYS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = path.trim();
    if path.is_empty() || !std::path::Path::new(path).is_file() {
        return false;
    }
    let w = wide(path);
    unsafe {
        PlaySoundW(
            w.as_ptr(),
            std::ptr::null_mut(),
            SND_FILENAME | SND_ASYNC | SND_NODEFAULT,
        ) != 0
    }
}

/// The system asterisk beep — Sounds "Play" fallback for rows with no file.
pub fn beep() {
    unsafe {
        winapi::um::winuser::MessageBeep(winapi::um::winuser::MB_ICONASTERISK);
    }
}

pub const EXT_ID: &str = "gbkjljobngjhhhnbkaefkogkjclifkha";
/// The Chrome Web Store item's id, assigned by the store at first
/// upload — the store forbids the pinned key, so a store install can
/// never carry the CRX identity. Both must be accepted: the
/// registry-installed CRX keeps EXT_ID, store users bring EXT_ID_CWS.
pub const EXT_ID_CWS: &str = "iebehahadffajpchhejjmpcbbolemjph";
/// Every extension identity the native messaging host accepts.
pub const EXT_IDS: &[&str] = &[EXT_ID, EXT_ID_CWS];

/// Registered native-messaging host name in browser manifests.
const HOST_NAME: &str = "com.wdm.host";

fn reg_set(key_path: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
    use winapi::um::winreg::HKEY_CURRENT_USER;
    reg_set_in(HKEY_CURRENT_USER, key_path, value_name, data)
}

/// HKLM write — succeeds only when the app runs elevated (installer,
/// admin shell); silently declined otherwise. Some forks (Brave)
/// consult machine-level host registrations only.
fn reg_set_machine(key_path: &str, value_name: Option<&str>, data: &str) -> Result<(), String> {
    use winapi::um::winreg::HKEY_LOCAL_MACHINE;
    reg_set_in(HKEY_LOCAL_MACHINE, key_path, value_name, data)
}

fn reg_set_in(
    root: winapi::shared::minwindef::HKEY,
    key_path: &str,
    value_name: Option<&str>,
    data: &str,
) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::winnt::{KEY_WRITE, REG_SZ};
    use winapi::um::winreg::{RegCreateKeyExW, RegSetValueExW};
    let wide: Vec<u16> = std::ffi::OsStr::new(key_path)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let val: Vec<u16> = std::ffi::OsStr::new(data)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let vname: Vec<u16> = match value_name {
        Some(n) => std::ffi::OsStr::new(n)
            .encode_wide()
            .chain(Some(0))
            .collect(),
        None => vec![0],
    };
    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegCreateKeyExW(
            root,
            wide.as_ptr(),
            0,
            std::ptr::null_mut(),
            0,
            KEY_WRITE,
            std::ptr::null_mut(),
            &mut hkey,
            std::ptr::null_mut(),
        ) != 0
        {
            return Err(format!("Cannot create {}", key_path));
        }
        let r = RegSetValueExW(
            hkey,
            vname.as_ptr(),
            0,
            REG_SZ,
            val.as_ptr() as *const u8,
            (val.len() * 2) as u32,
        );
        winapi::um::winreg::RegCloseKey(hkey);
        if r != 0 {
            return Err(format!("Cannot write {}", key_path));
        }
    }
    Ok(())
}

/// Delete a value under HKCU\<key_path>; a missing key/value is fine.
fn reg_del_value(key_path: &str, value_name: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::winnt::KEY_SET_VALUE;
    use winapi::um::winreg::{RegDeleteValueW, RegOpenKeyExW, HKEY_CURRENT_USER};
    let wide: Vec<u16> = std::ffi::OsStr::new(key_path)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let vname: Vec<u16> = std::ffi::OsStr::new(value_name)
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            wide.as_ptr(),
            0,
            KEY_SET_VALUE,
            &mut hkey,
        ) != 0
        {
            return Ok(()); // key doesn't exist — nothing to delete
        }
        let _ = RegDeleteValueW(hkey, vname.as_ptr());
        winapi::um::winreg::RegCloseKey(hkey);
    }
    Ok(())
}

const RUN: &str = r"SOFTWARE\Microsoft\Windows\CurrentVersion\Run";
/// Machine-wide Run value written by the MSI's StartupRegistration
/// component — present for every user while the product is installed.
const MSI_STARTUP: &str = "WDM Startup";

/// The exact command line a startup registration should carry for this
/// exe: quoted path plus the mode flag.
fn startup_command(exe: &std::path::Path, flag: &str) -> String {
    format!("\"{}\" {flag}", exe.to_string_lossy())
}

/// True when the machine-wide Run key already starts THIS exe with
/// `--startup` — the MSI manages logon startup, so the per-user HKCU
/// entry would only double-launch. Absent key, unreadable value or a
/// different command all mean the legacy per-user path still applies.
fn msi_manages_startup(exe: &std::path::Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::winreg::{RegGetValueW, HKEY_LOCAL_MACHINE, RRF_RT_REG_SZ, RRF_SUBKEY_WOW6464KEY};
    let wide = |s: &str| {
        std::ffi::OsStr::new(s)
            .encode_wide()
            .chain(Some(0))
            .collect::<Vec<u16>>()
    };
    let sub = wide(RUN);
    let name = wide(MSI_STARTUP);
    let mut buf = [0u16; 32768];
    let mut size = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_LOCAL_MACHINE,
            sub.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_SZ | RRF_SUBKEY_WOW6464KEY,
            std::ptr::null_mut(),
            buf.as_mut_ptr() as winapi::shared::minwindef::LPVOID,
            &mut size,
        )
    };
    if rc != 0 || size < 2 {
        return false;
    }
    let len = (size as usize) / 2;
    if len > buf.len() {
        return false;
    }
    let text = String::from_utf16_lossy(&buf[..len])
        .trim_end_matches('\0')
        .to_string();
    text.eq_ignore_ascii_case(&startup_command(exe, "--startup"))
}

/// Options → General "Launch on startup". When the MSI already starts
/// this exe machine-wide (its `--startup` consults the persisted
/// preference per user), enabling only clears any legacy HKCU duplicate
/// — the machine registration is the one true launcher. Portable/zip
/// installs keep the per-user HKCU entry with `--minimized`. Unchecked
/// always removes the legacy per-user value; the machine hook itself is
/// gated by the `--startup` preference check at process start.
pub fn set_run_key(enable: bool) {
    if enable {
        if let Ok(exe) = std::env::current_exe() {
            if msi_manages_startup(&exe) {
                let _ = reg_del_value(RUN, "WDM");
            } else {
                // `--minimized`: a boot-launched download manager lives in
                // the tray, not on the screen. Manual
                // launches (no flag) still open the window.
                let _ = reg_set(RUN, Some("WDM"), &startup_command(&exe, "--minimized"));
            }
        }
    } else {
        let _ = reg_del_value(RUN, "WDM");
    }
}

/// Delete HKCU\<parent>\<sub> with its values. None of the keys we
/// touch carry subkeys, so RegDeleteKeyW suffices (values die with the
/// key). A missing parent/subkey is not an error — unregistration is
/// idempotent.
fn reg_del_key(parent: &str, sub: &str) -> Result<(), String> {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::winnt::DELETE;
    use winapi::um::winreg::{RegDeleteKeyW, RegOpenKeyExW, HKEY_CURRENT_USER};
    let pw: Vec<u16> = std::ffi::OsStr::new(parent)
        .encode_wide()
        .chain(Some(0))
        .collect();
    let sw: Vec<u16> = std::ffi::OsStr::new(sub)
        .encode_wide()
        .chain(Some(0))
        .collect();
    unsafe {
        let mut hkey = std::ptr::null_mut();
        if RegOpenKeyExW(HKEY_CURRENT_USER, pw.as_ptr(), 0, DELETE, &mut hkey) != 0 {
            return Ok(()); // parent absent — nothing registered
        }
        let _ = RegDeleteKeyW(hkey, sw.as_ptr());
        winapi::um::winreg::RegCloseKey(hkey);
    }
    Ok(())
}

/// Gecko extension id for the Firefox manifest's `allowed_extensions`
/// — must match `browser_specific_settings.gecko.id` in
/// extension/manifest.json.
const GECKO_ID: &str = "wdm@wdm.app";
/// Firefox reads its own registry root and its own manifest flavor.
const MOZILLA: &str = r"SOFTWARE\Mozilla";
/// Every vendor root a checkbox can register under — the sync pass
/// walks ALL of them, writing the enabled set and deleting the rest.
/// `Chromium` is also the vendor-neutral fallback most forks (Thorium,
/// Supermium, ungoogled-chromium, CentBrowser…) read when they kept
/// upstream's product name.
const CHROMIUM_VENDORS: &[&str] = &[
    r"SOFTWARE\Google\Chrome",
    r"SOFTWARE\Microsoft\Edge",
    // Brave has used both roots across versions — cover each.
    r"SOFTWARE\BraveSoftware\Brave-Browser",
    r"SOFTWARE\BraveSoftware\Brave",
    r"SOFTWARE\Vivaldi",
    r"SOFTWARE\Opera Software",
    r"SOFTWARE\Yandex\YandexBrowser",
    r"SOFTWARE\Naver\Naver Whale",
    r"SOFTWARE\Chromium",
];

/// Options → General browser list → enabled Chromium vendor roots.
/// "Add browser..." rows are exe file names — the vendor is sniffed
/// from the name (chrome→Google, edge→Microsoft, brave→BraveSoftware,
/// firefox→the Mozilla path below, anything else → the vendor-neutral
/// Chromium key other forks read).
fn vendor_keys(browsers: &[String]) -> Vec<&'static str> {
    let mut out = vec![];
    for name in browsers {
        match name.as_str() {
            // The generic bridge row registers EVERY Chromium vendor
            // root — any fork the user installs later finds the host
            // already there instead of needing another checkbox tick.
            "WDM Extension (Native Messaging)" => out.extend_from_slice(CHROMIUM_VENDORS),
            "Google Chrome" => out.push(r"SOFTWARE\Google\Chrome"),
            "Microsoft Edge" => out.push(r"SOFTWARE\Microsoft\Edge"),
            "Brave Browser" => out.push(r"SOFTWARE\BraveSoftware\Brave-Browser"),
            "Vivaldi" => out.push(r"SOFTWARE\Vivaldi"),
            "Opera" => out.push(r"SOFTWARE\Opera Software"),
            "Yandex Browser" => out.push(r"SOFTWARE\Yandex\YandexBrowser"),
            "Mozilla Firefox" => {} // Mozilla root — see wants_firefox
            _ => {
                let n = name.to_lowercase();
                if n.contains("chrome") {
                    out.push(r"SOFTWARE\Google\Chrome");
                } else if n.contains("edge") {
                    out.push(r"SOFTWARE\Microsoft\Edge");
                } else if n.contains("brave") {
                    out.push(r"SOFTWARE\BraveSoftware\Brave-Browser");
                } else if n.contains("vivaldi") {
                    out.push(r"SOFTWARE\Vivaldi");
                } else if n.contains("opera") {
                    out.push(r"SOFTWARE\Opera Software");
                } else if n.contains("yandex") {
                    out.push(r"SOFTWARE\Yandex\YandexBrowser");
                } else if n.contains("whale") {
                    out.push(r"SOFTWARE\Naver\Naver Whale");
                } else if !n.contains("firefox") && !n.contains("safari") {
                    out.push(r"SOFTWARE\Chromium");
                }
            }
        }
    }
    out.sort_unstable();
    out.dedup();
    out
}

/// Firefox checkbox (built-in row or a custom `*firefox*.exe` add).
fn wants_firefox(browsers: &[String]) -> bool {
    browsers
        .iter()
        .any(|b| b == "Mozilla Firefox" || b.to_lowercase().contains("firefox"))
}

/// Write the native-messaging manifests next to the exe, then sync the
/// HKCU registration to the enabled set: checked vendor roots get
/// `NativeMessagingHosts\com.wdm.host`, unchecked ones lose it — a
/// checkbox now means what it says in both directions.
/// Two manifest flavors: Chromium (`allowed_origins`) and Firefox
/// (`allowed_extensions` + a .bat launcher, since Firefox treats
/// `path` as a literal executable and never passes --native-host).
pub fn install_native_host(extension_ids: &[&str], browsers: &[String]) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    // SEC-4: beside the exe, or a per-user folder when that is
    // read-only (an MSI install in Program Files).
    let dir_buf = crate::platform::nm::host_files_dir(&exe);
    let dir = dir_buf.as_path();
    std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let manifest_path = dir.join("wdm_host.json");
    let origins: Vec<Value> = extension_ids
        .iter()
        .map(|id| json!(format!("chrome-extension://{}/", id)))
        .collect();
    // Chrome parses `path` as a command line on Windows — the bare exe
    // would launch the GUI with the extension origin as an unknown arg.
    // Quote the binary so paths containing spaces still parse.
    // `path` must be a plain filename, not "<exe>" --native-host:
    // several forks validate it as an existing file and a quoted path
    // with arguments fails that check, surfacing only "host not
    // found". `wdm_host.exe` is a hardlink to this binary — argv[0]
    // selects host mode. On filesystems that
    // don't hardlink (FAT32/exFAT) we fall back to a copy.
    let host_exe = dir.join("wdm_host.exe");
    let stale = !host_exe.is_file()
        || std::fs::metadata(&host_exe).map(|m| m.len()).ok()
            != std::fs::metadata(&exe).map(|m| m.len()).ok();
    if stale {
        let _ = std::fs::remove_file(&host_exe);
        if std::fs::hard_link(&exe, &host_exe).is_err() {
            let _ = std::fs::copy(&exe, &host_exe);
        }
    }
    let manifest = json!({
        "name": HOST_NAME,
        "description": "WDM native messaging host",
        "path": "wdm_host.exe",
        "type": "stdio",
        "allowed_origins": origins,
    });
    std::fs::write(
        &manifest_path,
        serde_json::to_string_pretty(&manifest).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    // Firefox flavor: allowed_extensions + the .bat shim that forwards
    // to `wdm.exe --native-host` (Firefox appends the origin as an arg;
    // pointing it straight at the exe would open the GUI instead).
    let ff_manifest_path = dir.join("wdm_host_ff.json");
    let ff_manifest = json!({
        "name": HOST_NAME,
        "description": "WDM native messaging host",
        "path": dir.join("wdm_host.bat").to_string_lossy(),
        "type": "stdio",
        "allowed_extensions": [GECKO_ID],
    });
    std::fs::write(
        &ff_manifest_path,
        serde_json::to_string_pretty(&ff_manifest).unwrap(),
    )
    .map_err(|e| e.to_string())?;
    std::fs::write(
        dir.join("wdm_host.bat"),
        format!(
            "@echo off\r\n\"{}\" --native-host %*\r\n",
            exe.to_string_lossy()
        ),
    )
    .map_err(|e| e.to_string())?;

    let mp = manifest_path.to_string_lossy();
    let ff_mp = ff_manifest_path.to_string_lossy();
    let enabled = vendor_keys(browsers);
    for v in CHROMIUM_VENDORS {
        if enabled.contains(v) {
            let _ = reg_set(
                &format!(r"{}\NativeMessagingHosts\{}", v, HOST_NAME),
                None,
                &mp,
            );
            // HKLM too, when we can — Brave-family lookups read the
            // machine hive only; denied writes are just skipped.
            let _ = reg_set_machine(
                &format!(r"{}\NativeMessagingHosts\{}", v, HOST_NAME),
                None,
                &mp,
            );
        } else {
            let _ = reg_del_key(&format!(r"{}\NativeMessagingHosts", v), HOST_NAME);
        }
    }
    if wants_firefox(browsers) {
        let _ = reg_set(
            &format!(r"{}\NativeMessagingHosts\{}", MOZILLA, HOST_NAME),
            None,
            &ff_mp,
        );
    } else {
        let _ = reg_del_key(&format!(r"{}\NativeMessagingHosts", MOZILLA), HOST_NAME);
    }
    Ok(())
}

/// Sync the packed .crx as an external extension across the enabled
/// Chromium vendors (HKCU\..\Extensions\<id> {path, version}). Unchecked vendors
/// lose the key. Stable channels only honour `path` when it points to
/// a signed .crx, not an unpacked dir.
pub fn install_extension(extension_id: &str, browsers: &[String]) -> Result<(), String> {
    let enabled = vendor_keys(browsers);
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let crx = exe.parent().unwrap().join("wdm_ext.crx");
    // The registry `version` must match the packed CRX — the manifest
    // travels in the binary so a bump can't desync the entry (B21).
    let ver = serde_json::from_str::<serde_json::Value>(include_str!("../../extension/manifest.json"))
        .ok()
        .and_then(|m| {
            m.get("version")
                .and_then(|v| v.as_str())
                .map(str::to_string)
        })
        .unwrap_or_else(|| "1.0.0".into());
    for v in CHROMIUM_VENDORS {
        if enabled.contains(v) {
            if !crx.exists() {
                return Err("wdm_ext.crx missing next to wdm.exe".into());
            }
            let key = format!(r"{}\Extensions\{}", v, extension_id);
            let _ = reg_set(&key, Some("path"), &crx.to_string_lossy());
            let _ = reg_set(&key, Some("version"), ver.as_str());
        } else {
            let _ = reg_del_key(&format!(r"{}\Extensions", v), extension_id);
        }
    }
    // Brave ignores the HKCU registry provider — it honours the bundled
    // external_extensions.json under Application\<version>\Extensions.
    // Unchecked → the entry is removed, not left behind.
    let brave = browsers
        .iter()
        .any(|b| b == "Brave Browser" || b.to_lowercase().contains("brave"));
    brave_external_extensions(extension_id, brave.then_some(&crx), &ver);
    Ok(())
}

/// Remove // and /* */ comments without touching string literals —
/// JSONC the way Chrome-family config files actually write it.
fn strip_json_comments(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_str = false;
    let mut esc = false;
    let mut it = s.chars().peekable();
    while let Some(c) = it.next() {
        if in_str {
            out.push(c);
            if esc {
                esc = false;
            } else if c == '\\' {
                esc = true;
            } else if c == '"' {
                in_str = false;
            }
            continue;
        }
        if c == '"' {
            in_str = true;
            out.push(c);
            continue;
        }
        if c == '/' && it.peek() == Some(&'/') {
            for c2 in it.by_ref() {
                if c2 == '\n' {
                    out.push('\n');
                    break;
                }
            }
            continue;
        }
        if c == '/' && it.peek() == Some(&'*') {
            it.next();
            let mut prev = ' ';
            for c2 in it.by_ref() {
                if prev == '*' && c2 == '/' {
                    break;
                }
                prev = c2;
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Merge `id -> {external_crx, external_version}` into Brave's
/// external_extensions.json (newest version dir wins). `crx` = None
/// removes the id — the uncheck path.
fn brave_external_extensions(extension_id: &str, crx: Option<&Path>, ver: &str) {
    let base = match std::env::var("LOCALAPPDATA") {
        Ok(v) => PathBuf::from(v).join(r"BraveSoftware\Brave-Browser\Application"),
        Err(_) => return,
    };
    let mut vers: Vec<PathBuf> = std::fs::read_dir(&base)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            p.is_dir()
                && p.file_name()
                    .map(|n| {
                        n.to_string_lossy()
                            .chars()
                            .next()
                            .is_some_and(|c| c.is_ascii_digit())
                    })
                    .unwrap_or(false)
        })
        .collect();
    // Lexical path sort puts "99.0.x" above "143.0.x" — compare parsed
    // version tuples so the newest Application dir actually wins.
    let ver_key = |p: &PathBuf| -> Vec<u64> {
        p.file_name()
            .map(|n| {
                n.to_string_lossy()
                    .split('.')
                    .map(|s| s.parse().unwrap_or(0))
                    .collect()
            })
            .unwrap_or_default()
    };
    // Brave reads the ROOT Application\Extensions\external_extensions.json
    // (verified live 2026-12: the version-dir file stays empty while a
    // root-file registration makes the extension appear). The version-dir
    // file is still updated when present — older Braves may read it —
    // but the root file is always written, creating it when absent:
    // registration must not silently no-op because Brave never shipped
    // a seed file.
    let mut targets: Vec<PathBuf> = vec![base.join("Extensions").join("external_extensions.json")];
    vers.sort_by_key(|a| ver_key(a));
    if let Some(dir) = vers.pop() {
        let vf = dir.join("Extensions").join("external_extensions.json");
        if vf.exists() {
            targets.push(vf);
        }
    }
    for f in targets {
        update_ext_registrations(&f, extension_id, crx, ver);
    }
}

fn update_ext_registrations(f: &Path, extension_id: &str, crx: Option<&Path>, ver: &str) {
    if let Some(parent) = f.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let text = std::fs::read_to_string(f).unwrap_or_default();
    // The file ships with // comments, but a naive split("//") also
    // cuts inside string values — the stock file legitimately contains
    // an "https://…" update_url. Stripping must respect quotes, and a
    // parse failure must abort the write entirely: serde's
    // unwrap_or_default() previously yielded an empty map that was
    // written back, DELETING every third-party extension Brave had
    // registered (WDM-015). An absent/empty file is the one exception:
    // it parses as an empty map so registration can be created.
    let stripped = strip_json_comments(&text);
    let mut map: serde_json::Map<String, Value> = if stripped.trim().is_empty() {
        serde_json::Map::new()
    } else {
        match serde_json::from_str(&stripped) {
            Ok(m) => m,
            Err(_) => return,
        }
    };
    match crx {
        Some(crx) => {
            map.insert(
                extension_id.into(),
                json!({
                    "external_crx": crx.to_string_lossy(),
                    "external_version": ver,
                }),
            );
        }
        None => {
            map.remove(extension_id);
        }
    }
    let _ = std::fs::write(
        f,
        serde_json::to_string_pretty(&Value::Object(map)).unwrap(),
    );
}

/// Everything browser-side: native host + extension registration, synced
/// to the browsers enabled in Options → General — checked vendors are
/// (re)written, unchecked ones are removed, all under HKCU. Idempotent;
/// run at startup and on Options apply so the checkbox state is the
/// truth. An empty list still writes the manifests (a browser toggled
/// on later finds them ready) but registers nothing.
pub fn install_all(browsers: &[String]) {
    if let Err(e) = install_native_host(EXT_IDS, browsers) {
        eprintln!("host install failed: {}", e);
    }
    if let Err(e) = install_extension(EXT_ID, browsers) {
        eprintln!("ext install failed: {}", e);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// The unit-testable half of checkbox⇄registry coverage: every
    /// built-in row and "Add browser..." exe maps to the vendor root the
    /// sync pass will (un)register.
    #[test]
    fn vendor_keys_map() {
        let v = vendor_keys(&names(&[
            "Google Chrome",
            "Microsoft Edge",
            "Brave Browser",
        ]));
        assert_eq!(
            v,
            vec![
                r"SOFTWARE\BraveSoftware\Brave-Browser",
                r"SOFTWARE\Google\Chrome",
                r"SOFTWARE\Microsoft\Edge"
            ]
        );
        // the generic bridge registers every Chromium vendor root;
        // Opera adds its own on top of that set (deduped, sorted)
        let v = vendor_keys(&names(&["Opera", "WDM Extension (Native Messaging)"]));
        let mut want: Vec<&str> = CHROMIUM_VENDORS.to_vec();
        want.sort_unstable();
        want.dedup();
        assert_eq!(v, want);
        // custom "Add browser..." exe names sniff the vendor
        let v = vendor_keys(&names(&["vivaldi.exe", "chrome_canary.exe"]));
        assert_eq!(v, vec![r"SOFTWARE\Google\Chrome", r"SOFTWARE\Vivaldi"]);
        // firefox/safari custom exes produce no Chromium vendor
        assert!(vendor_keys(&names(&["firefox.exe"])).is_empty());
        assert!(vendor_keys(&names(&["safari.exe"])).is_empty());
        // Mozilla Firefox is a separate root, not a Chromium vendor
        assert!(vendor_keys(&names(&["Mozilla Firefox"])).is_empty());
    }

    #[test]
    fn firefox_detection() {
        assert!(wants_firefox(&names(&["Mozilla Firefox"])));
        assert!(wants_firefox(&names(&["custom_firefox_esr.exe"])));
        assert!(!wants_firefox(&names(&["Google Chrome"])));
    }

    /// The default enabled set registers Chrome+Edge+Chromium+Mozilla —
    /// the four roots a live registry readback should show.
    #[test]
    fn default_set_roots() {
        let v = vendor_keys(&names(&[
            "Google Chrome",
            "Microsoft Edge",
            "Mozilla Firefox",
            "WDM Extension (Native Messaging)",
        ]));
        assert!(v.contains(&r"SOFTWARE\Google\Chrome"));
        assert!(v.contains(&r"SOFTWARE\Microsoft\Edge"));
        assert!(v.contains(&r"SOFTWARE\Chromium"));
    }
}
