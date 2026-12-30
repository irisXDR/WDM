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

//! Per-OS system services behind one portable surface: time zone, disk
//! space, download quarantine marking, open/reveal/url, sounds, power
//! actions and the virus-scan spawn, with the same semantics on every OS.
//!
//! Spawned commands never go through a shell (`Command::new(prog)
//! .args(..)` everywhere), so a path or URL can't inject arguments.

use std::path::Path;
#[cfg(any(unix, test))]
use std::path::PathBuf;

/// The system "Animation effects" preference where the platform exposes
/// one (Windows here); other platforms keep the app's own opt-out only.
#[cfg(windows)]
pub fn system_reduces_motion() -> bool {
    use winapi::um::winuser::{SystemParametersInfoW, SPI_GETCLIENTAREAANIMATION};
    let mut enabled: winapi::shared::minwindef::BOOL = 1;
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            (&mut enabled as *mut winapi::shared::minwindef::BOOL).cast(),
            0,
        )
    };
    read != 0 && enabled == 0
}

/// Non-Windows platforms expose no shared animation preference here.
#[cfg(not(windows))]
pub fn system_reduces_motion() -> bool {
    false
}

/// UTC offset (DST included) at instant `ts`, seconds east of UTC.
/// Schedules compare wall-clock local time. On Windows the DST rule in
/// force at that instant applies; the offset is (local-as-UTC - UTC).
#[cfg(windows)]
pub fn local_offset_secs(ts: u64) -> i64 {
    crate::util::local_offset_secs(ts)
}

/// Unix: `localtime_r` fills `tm` in the zone in effect at `ts`;
/// `tm_gmtoff` is the seconds-east-of-UTC field (glibc and BSDs).
#[cfg(unix)]
pub fn local_offset_secs(ts: u64) -> i64 {
    unsafe {
        let t = ts as libc::time_t;
        let mut tm: libc::tm = std::mem::zeroed();
        if libc::localtime_r(&t, &mut tm).is_null() {
            return 0;
        }
        tm.tm_gmtoff as i64
    }
}

/// Free bytes on the volume holding `dir` (deepest existing ancestor),
/// or `None` when the platform can't tell. Never blocks a download.
#[cfg(windows)]
pub fn free_space(dir: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::fileapi::GetDiskFreeSpaceExW;
    use winapi::um::winnt::ULARGE_INTEGER;
    let mut d = dir;
    while !d.is_dir() {
        d = d.parent()?;
    }
    let wide: Vec<u16> = d.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut avail: ULARGE_INTEGER = unsafe { std::mem::zeroed() };
    if unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut avail,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        )
    } == 0
    {
        return None;
    }
    Some(unsafe { *avail.QuadPart() })
}

/// Unix: `statvfs`, where `f_bavail * f_frsize` is what an unprivileged
/// process may actually use (f_bfree overreports the root reserve).
#[cfg(unix)]
pub fn free_space(dir: &Path) -> Option<u64> {
    let mut d = dir;
    while !d.is_dir() {
        d = d.parent()?;
    }
    let c = std::ffi::CString::new(d.as_os_str().as_encoded_bytes()).ok()?;
    unsafe {
        let mut st: libc::statvfs = std::mem::zeroed();
        if libc::statvfs(c.as_ptr(), &mut st) != 0 {
            return None;
        }
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    }
}

/// The com.apple.quarantine xattr payload browsers stamp on downloads:
/// `0081;<unix time hex>;<agent>;`. Pure, unit-tested on every OS.
pub fn quarantine_xattr(now_secs: u64) -> String {
    format!("0081;{:x};WDM;", now_secs)
}

/// Mark a finished file as internet-sourced so the OS applies its download
/// protections: SmartScreen/Protected View on Windows (Mark-of-the-Web
/// ADS), Gatekeeper quarantine on macOS (xattr), nothing on Linux.
#[cfg(windows)]
pub fn quarantine(path: &Path, url: &str) {
    fn clean(s: &str) -> String {
        s.chars().filter(|c| !c.is_control()).take(2048).collect()
    }
    let scheme = url::Url::parse(url)
        .map(|u| u.scheme().to_string())
        .unwrap_or_else(|_| "http".into());
    let referrer = format!("{}://{}", scheme, crate::util::host_of(url));
    let content = format!(
        "[ZoneTransfer]\r\nZoneId=3\r\nReferrerUrl={}\r\nHostUrl={}\r\n",
        clean(&referrer),
        clean(url)
    );
    let mut ads = path.as_os_str().to_os_string();
    ads.push(":Zone.Identifier");
    let _ = std::fs::write(ads, content);
}

#[cfg(target_os = "macos")]
pub fn quarantine(path: &Path, _url: &str) {
    let name = std::ffi::CString::new("com.apple.quarantine").unwrap();
    let Some(p) = std::ffi::CString::new(path.as_os_str().as_encoded_bytes()).ok() else {
        return;
    };
    let v = quarantine_xattr(crate::util::now_ts());
    unsafe {
        libc::setxattr(
            p.as_ptr(),
            name.as_ptr(),
            v.as_ptr() as *const libc::c_void,
            v.len(),
            0,
            0,
        );
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
pub fn quarantine(_path: &Path, _url: &str) {}

/// A path made absolute so a relative name starting with `-` is never parsed
/// as an opener flag.
#[cfg(unix)]
fn absolute_arg(p: &Path) -> PathBuf {
    std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf())
}

/// Open a file with the OS default handler. Empty or nonexistent paths
/// no-op, so callers (and smoke tests) can fire unconditionally.
pub fn open_path(p: &Path) {
    if !p.exists() {
        return;
    }
    #[cfg(windows)]
    crate::platform::win32::open_path(p);
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open")
            .arg(absolute_arg(p))
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open")
            .arg(absolute_arg(p))
            .spawn();
    }
}

/// Reveal the file in the OS file manager. Missing paths reveal the parent
/// instead, so a queued download not yet on disk still opens its folder.
pub fn open_folder(p: &Path) {
    #[cfg(windows)]
    crate::platform::win32::open_folder(p);
    #[cfg(target_os = "macos")]
    {
        if p.exists() {
            let _ = std::process::Command::new("open")
                .arg("-R")
                .arg(absolute_arg(p))
                .spawn();
        } else if let Some(dir) = p.parent().filter(|d| d.is_dir()) {
            let _ = std::process::Command::new("open")
                .arg(absolute_arg(dir))
                .spawn();
        }
    }
    // Linux file managers have no portable "select" verb: open the dir.
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let dir = if p.is_dir() {
            p
        } else {
            p.parent().unwrap_or(p)
        };
        if dir.is_dir() {
            let _ = std::process::Command::new("xdg-open")
                .arg(absolute_arg(dir))
                .spawn();
        }
    }
}

/// "Open with..." for a finished download, the file-type picker. Windows
/// spawns `rundll32 shell32.dll,OpenAs_RunDLL`; with no portable unix
/// equivalent it asks the desktop to open the file (or reveals its
/// folder).
pub fn open_with(p: &Path) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("rundll32")
            .args(["shell32.dll,OpenAs_RunDLL", &p.to_string_lossy()])
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let path = absolute_arg(p);
        std::thread::spawn(move || {
            let result = (|| -> Result<(), Box<dyn std::error::Error>> {
                let file = std::fs::File::open(path)?;
                pollster::block_on(
                    ashpd::desktop::open_uri::OpenFileRequest::default()
                        .ask(true)
                        .send_file(&file),
                )?
                .response()?;
                Ok(())
            })();
            if let Err(error) = result {
                eprintln!("Open With: {error}");
            }
        });
    }
    #[cfg(target_os = "macos")]
    {
        // Pass the file as argv so quotes in its name stay literal.
        let _ = std::process::Command::new("/usr/bin/osascript")
            .args(["-e", "on run argv", "-e", "set appPath to POSIX path of (choose application as alias)",
                   "-e", r#"do shell script "/usr/bin/open -a " & quoted form of appPath & " " & quoted form of (item 1 of argv)"#, "-e", "end run", "--"])
            .arg(absolute_arg(p)).spawn();
    }
}

/// URL scheme gate for `open_url`: only http/https/ftp/mailto reach the OS
/// opener, on EVERY OS. ShellExecute would run a bare program path or
/// `file:` URI, and `open`/`xdg-open` interpret unknown schemes
/// inconsistently. Pure, table-tested.
pub fn is_openable_url(url: &str) -> bool {
    let u = url.trim();
    let Some(colon) = u.find(':') else {
        return false;
    };
    let scheme = &u[..colon];
    !scheme.is_empty()
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'))
        && matches!(
            scheme.to_ascii_lowercase().as_str(),
            "http" | "https" | "ftp" | "mailto"
        )
}

pub fn open_url(url: &str) {
    if !is_openable_url(url) {
        return;
    }
    #[cfg(windows)]
    crate::platform::win32::open_url(url);
    #[cfg(target_os = "macos")]
    {
        let _ = std::process::Command::new("open").arg(url).spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("xdg-open").arg(url).spawn();
    }
}

/// Play a .wav asynchronously; false for empty or missing paths (silent by
/// design). macOS uses `afplay`, Linux the first of `paplay`/`aplay` that
/// exists. On Windows this IS `win::play_sound`, counter included.
pub fn play_sound(path: &str) -> bool {
    #[cfg(windows)]
    {
        crate::platform::win32::play_sound(path)
    }
    #[cfg(unix)]
    {
        let path = path.trim();
        if path.is_empty() || !std::path::Path::new(path).is_file() {
            return false;
        }
        #[cfg(target_os = "macos")]
        {
            std::process::Command::new("afplay")
                .arg(path)
                .spawn()
                .is_ok()
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        {
            for prog in ["paplay", "aplay"] {
                if std::process::Command::new(prog).arg(path).spawn().is_ok() {
                    return true;
                }
            }
            false
        }
    }
}

/// Power off the machine. Windows `shutdown /s /t 30 [/f]` (the WDM-002
/// gate lives in the caller — `force` only ever adds `/f`); macOS asks
/// System Events (the only non-shell path); Linux `systemctl poweroff`.
pub fn shutdown(force: bool) {
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("shutdown");
        c.args(["/s", "/t", "30"]);
        if force {
            c.arg("/f");
        }
        let _ = c.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = force;
        let _ = std::process::Command::new("osascript")
            .args(["-e", "tell app \"System Events\" to shut down"])
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = force;
        let _ = std::process::Command::new("systemctl")
            .arg("poweroff")
            .spawn();
    }
}

/// Restart the machine. Windows `shutdown /r /t 30 [/f]`; macOS asks
/// System Events; Linux `systemctl reboot`. Companion of `shutdown`
/// (the D364 completion page offers both).
pub fn restart(force: bool) {
    #[cfg(windows)]
    {
        let mut c = std::process::Command::new("shutdown");
        c.args(["/r", "/t", "30"]);
        if force {
            c.arg("/f");
        }
        let _ = c.spawn();
    }
    #[cfg(target_os = "macos")]
    {
        let _ = force;
        let _ = std::process::Command::new("osascript")
            .args(["-e", "tell app \"System Events\" to restart"])
            .spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = force;
        let _ = std::process::Command::new("systemctl")
            .arg("reboot")
            .spawn();
    }
}

/// Suspend (`hibernate=false`) or hibernate. Windows SetSuspendState —
/// force=false so apps may veto (the completion-dialog force checkbox
/// stays a UI-side decision in dlg.rs); macOS `pmset sleepnow`; Linux
/// `systemctl suspend|hibernate`.
pub fn suspend(hibernate: bool) {
    #[cfg(windows)]
    {
        #[link(name = "powrprof")]
        extern "system" {
            fn SetSuspendState(hibernate: i32, force: i32, disable_wakeup: i32) -> i32;
        }
        unsafe {
            SetSuspendState(hibernate as i32, 0, 0);
        }
    }
    #[cfg(target_os = "macos")]
    {
        let _ = hibernate;
        let _ = std::process::Command::new("pmset").arg("sleepnow").spawn();
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let _ = std::process::Command::new("systemctl")
            .arg(if hibernate { "hibernate" } else { "suspend" })
            .spawn();
    }
}

/// Open the Windows phone book so the user can choose, edit or dial a saved connection.
#[cfg(windows)]
pub(super) fn windows_system_program(name: &str) -> Result<std::path::PathBuf, String> {
    use std::os::windows::ffi::OsStringExt;
    let mut dir = [0u16; 32768];
    let length =
        unsafe { winapi::um::sysinfoapi::GetSystemDirectoryW(dir.as_mut_ptr(), dir.len() as u32) }
            as usize;
    if length == 0 || length >= dir.len() {
        return Err("Could not locate the Windows system directory.".into());
    }
    Ok(std::path::PathBuf::from(std::ffi::OsString::from_wide(&dir[..length])).join(name))
}

#[cfg(windows)]
pub fn open_dialup_phonebook() -> Result<(), String> {
    std::process::Command::new(windows_system_program("rasphone.exe")?)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Could not open Windows Dial-up / VPN: {e}"))
}

/// Dial-up hang-up on queue drain (`rasdial /disconnect`); no modem
/// concept exists elsewhere — no-op.
pub fn hang_up() {
    #[cfg(windows)]
    let _ = super::dialup::disconnect(None);
}

/// Split a command line honoring double-quoted segments — AppCore
/// passes the already-expanded `%1`/`{file}` arg line, where the only
/// quoted element can be the save path itself. Pure — unit-tested.
pub fn split_args(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_q = false;
    for c in line.chars() {
        match c {
            '"' => in_q = !in_q,
            c if c.is_whitespace() && !in_q => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}



/// Read the macOS application appearance independently of a window override.
#[cfg(target_os = "macos")]
pub fn system_uses_dark() -> Option<bool> {
    use objc2::{runtime::NSObjectProtocol, sel, MainThreadMarker};
    use objc2_app_kit::{NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSApplication};
    use objc2_foundation::NSArray;

    let app = NSApplication::sharedApplication(MainThreadMarker::new()?);
    if !app.respondsToSelector(sel!(effectiveAppearance)) {
        return None;
    }
    // AppKit's named appearances are available with effectiveAppearance.
    let dark = unsafe { NSAppearanceNameDarkAqua };
    let light = unsafe { NSAppearanceNameAqua };
    app.effectiveAppearance()
        .bestMatchFromAppearancesWithNames(&NSArray::from_slice(&[light, dark]))
        .map(|name| &*name == dark)
}

/// Read the Windows app color preference, not the window's applied theme.
#[cfg(windows)]
pub fn system_uses_dark() -> Option<bool> {
    use std::{ptr::null_mut, sync::OnceLock};
    use winapi::um::winreg::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};

    static NAMES: OnceLock<(Vec<u16>, Vec<u16>)> = OnceLock::new();
    let (key, name) = NAMES.get_or_init(|| {
        let wide = |s: &str| s.encode_utf16().chain(Some(0)).collect::<Vec<_>>();
        (
            wide(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize"),
            wide("AppsUseLightTheme"),
        )
    });
    let mut light = 1u32;
    let mut size = std::mem::size_of_val(&light) as u32;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            key.as_ptr(),
            name.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut light as *mut u32).cast(),
            &mut size,
        )
    };
    (status == 0).then_some(light == 0)
}

/// Win32: switch the window's non-client frame between dark and light
/// chrome via the documented DwmSetWindowAttribute(USE_IMMERSIVE_DARK_MODE)
/// (attr 20; 19 on pre-20H1 builds). Neither winit's DarkMode_Explorer
/// theme nor the undocumented WCA-26 flip moves the caption on Win11
/// 22H2+ — this attribute is the one switch that does, in both directions,
/// but only when the frame is invalidated afterwards: without
/// SWP_FRAMECHANGED the visible caption keeps its old colors. No-op off
/// Windows or on failure — a missing dwmapi can't fault the process.
#[cfg(windows)]
pub fn set_caption_dark(hwnd: isize, dark: bool, refresh: bool) {
    use std::ffi::c_void;
    use std::sync::OnceLock;
    use winapi::um::libloaderapi::{GetProcAddress, LoadLibraryW};
    type SetAttr = unsafe extern "system" fn(isize, u32, *const c_void, u32) -> i32;
    static FNS: OnceLock<Option<SetAttr>> = OnceLock::new();
    let set_attr = *FNS.get_or_init(|| unsafe {
        let load = |dll: &str, sym: &'static [u8]| -> Option<usize> {
            let name: Vec<u16> = dll.encode_utf16().chain(Some(0)).collect();
            let m = LoadLibraryW(name.as_ptr());
            if m.is_null() {
                return None;
            }
            let p = GetProcAddress(m, sym.as_ptr().cast());
            (!p.is_null()).then_some(p as usize)
        };
        load("dwmapi.dll", b"DwmSetWindowAttribute\0").map(|p| std::mem::transmute::<usize, SetAttr>(p))
    });
    unsafe {
        let flag = i32::from(dark);
        if let Some(f) = set_attr {
            for attr in [20u32, 19] {
                f(hwnd, attr, &flag as *const i32 as *const c_void, 4);
            }
        }
        if refresh {
            use winapi::um::winuser::{SetWindowPos, SWP_FRAMECHANGED, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER};
            SetWindowPos(
                hwnd as winapi::shared::windef::HWND,
                std::ptr::null_mut(),
                0,
                0,
                0,
                0,
                SWP_NOSIZE | SWP_NOMOVE | SWP_NOZORDER | SWP_FRAMECHANGED,
            );
        }
    }
}

/// Pixel size to supply to the native tray icon backend.
pub fn tray_icon_pixels() -> u32 {
    #[cfg(windows)]
    {
        use winapi::um::winuser::{GetSystemMetrics, SM_CXSMICON};
        (unsafe { GetSystemMetrics(SM_CXSMICON) }).max(16) as u32
    }
    #[cfg(not(windows))]
    {
        48
    }
}

/// Straight-alpha RGBA for compositing on the current dialog background. Windows shell
/// icons can carry either an alpha channel or a monochrome mask. Rendering on two known
/// backgrounds handles both, including antialiased edges.
pub fn file_type_icon(filename: &str, size: Option<u32>) -> Option<(u32, u32, Vec<u8>)> {
    let (w, h, mut black) = file_type_icon_on(filename, size, [0; 3])?;
    let (ww, hh, white) = file_type_icon_on(filename, size, [255; 3])?;
    if (w, h) != (ww, hh) || black.len() != white.len() {
        return None;
    }
    for (dark, light) in black.as_chunks_mut::<4>().0.iter_mut().zip(white.as_chunks::<4>().0) {
        let transparency = (0..3)
            .map(|c| u16::from(light[c].saturating_sub(dark[c])))
            .sum::<u16>();
        let alpha = 255 - ((transparency + 1) / 3) as u8;
        dark[3] = alpha;
        if alpha != 0 {
            for channel in &mut dark[..3] {
                *channel = ((u16::from(*channel) * 255 + u16::from(alpha) / 2) / u16::from(alpha))
                    .min(255) as u8;
            }
        }
    }
    Some((w, h, black))
}

/// The shell's large type icon for `filename` (SHGetFileInfo with
/// USEFILEATTRIBUTES — the file needn't exist), CopyImage'd to
/// `size`x`size` when given and drawn with DrawIconEx at its real size
/// over the solid `bg` colour: exactly the pixels an SS_ICON static
/// shows after STM_SETICON + the dialog's settle pass. Returns
/// (w, h, RGBA, opaque). `None` when the shell has no icon for it, and
/// off Windows (no shell type-icon service there; the dialog keeps its
/// template image).
#[cfg(windows)]
pub fn file_type_icon_on(
    filename: &str,
    size: Option<u32>,
    bg: [u8; 3],
) -> Option<(u32, u32, Vec<u8>)> {
    use std::mem::{size_of, zeroed};
    use std::ptr::null_mut;
    use winapi::shared::windef::RECT;
    use winapi::um::shellapi::{SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON, SHGFI_LARGEICON};
    use winapi::um::wingdi::{
        CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC, DeleteObject, GdiFlush,
        GetObjectW, SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS,
        RGB,
    };
    use winapi::um::winuser::{
        CopyImage, DestroyIcon, DrawIconEx, FillRect, GetIconInfo, ICONINFO, IMAGE_ICON,
    };
    const DI_NORMAL: u32 = 0x3;
    const SHGFI_USEFILEATTRIBUTES: u32 = 0x10;
    unsafe {
        let wn: Vec<u16> = filename.encode_utf16().chain(Some(0)).collect();
        let mut info: SHFILEINFOW = zeroed();
        let r = SHGetFileInfoW(
            wn.as_ptr(),
            0x80, // FILE_ATTRIBUTE_NORMAL
            &mut info,
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_USEFILEATTRIBUTES | SHGFI_LARGEICON,
        );
        if r == 0 || info.hIcon.is_null() {
            return None;
        }
        let mut hi = info.hIcon;
        if let Some(n) = size.filter(|&n| n > 0) {
            let c = CopyImage(hi as *mut _, IMAGE_ICON, n as i32, n as i32, 0);
            if !c.is_null() {
                DestroyIcon(hi);
                hi = c as *mut _;
            }
        }
        let mut ii: ICONINFO = zeroed();
        if GetIconInfo(hi, &mut ii) == 0 {
            DestroyIcon(hi);
            return None;
        }
        let mono = ii.hbmColor.is_null();
        let mut bm: BITMAP = zeroed();
        GetObjectW(
            (if mono { ii.hbmMask } else { ii.hbmColor }) as *mut _,
            size_of::<BITMAP>() as i32,
            &mut bm as *mut BITMAP as *mut _,
        );
        if !ii.hbmColor.is_null() {
            DeleteObject(ii.hbmColor as *mut _);
        }
        if !ii.hbmMask.is_null() {
            DeleteObject(ii.hbmMask as *mut _);
        }
        let (w, h) = (bm.bmWidth, if mono { bm.bmHeight / 2 } else { bm.bmHeight });
        if w <= 0 || h <= 0 {
            DestroyIcon(hi);
            return None;
        }
        let dc = CreateCompatibleDC(null_mut());
        let mut bmi: BITMAPINFO = zeroed();
        bmi.bmiHeader = BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: w,
            biHeight: -h,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB,
            ..zeroed()
        };
        let mut bits: *mut winapi::ctypes::c_void = null_mut();
        let dib = CreateDIBSection(dc, &bmi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
        if dib.is_null() || bits.is_null() {
            DeleteDC(dc);
            DestroyIcon(hi);
            return None;
        }
        let old = SelectObject(dc, dib as *mut _);
        let brush = CreateSolidBrush(RGB(bg[0], bg[1], bg[2]));
        let rc = RECT {
            left: 0,
            top: 0,
            right: w,
            bottom: h,
        };
        FillRect(dc, &rc, brush);
        DeleteObject(brush as *mut _);
        DrawIconEx(dc, 0, 0, hi, w, h, 0, null_mut(), DI_NORMAL);
        GdiFlush();
        let n = (w * h) as usize;
        let src = std::slice::from_raw_parts(bits as *const u8, n * 4);
        let mut rgba = Vec::with_capacity(n * 4);
        for p in src.as_chunks::<4>().0 {
            rgba.extend_from_slice(&[p[2], p[1], p[0], 255]);
        }
        SelectObject(dc, old);
        DeleteObject(dib as *mut _);
        DeleteDC(dc);
        DestroyIcon(hi);
        Some((w as u32, h as u32, rgba))
    }
}

#[cfg(not(windows))]
pub fn file_type_icon_on(
    _filename: &str,
    _size: Option<u32>,
    _bg: [u8; 3],
) -> Option<(u32, u32, Vec<u8>)> {
    None
}

/// Virus-scan a finished file: spawn `cmd` with the (already
/// `%1`/`{file}`-expanded) arg line, wait up to 300 s on a worker, and
/// hand the outcome text to `done` — the same status strings app.rs's
/// start_virus_scan produced. No console window on Windows.
pub fn spawn_scan(cmd: &str, args: &str, _file: &Path, done: Box<dyn FnOnce(String) + Send>) {
    let argv = split_args(args);
    let mut c = std::process::Command::new(cmd);
    c.args(&argv);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        c.creation_flags(CREATE_NO_WINDOW);
    }
    match c.spawn() {
        // app.rs surfaces a spawn failure as a UI tip; the Platform
        // trait's only channel is `done`, so the same message text
        // lands on the item's status instead.
        Err(e) => {
            done(format!("Cannot start virus scanner \"{}\": {}", cmd, e));
        }
        Ok(mut child) => {
            std::thread::spawn(move || {
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(300);
                let status = loop {
                    match child.try_wait() {
                        Ok(Some(s)) => {
                            break if s.success() {
                                "Complete — scanned".to_string()
                            } else {
                                format!("Complete — scan exit {}", s.code().unwrap_or(-1))
                            };
                        }
                        Ok(None) if std::time::Instant::now() < deadline => {
                            std::thread::sleep(std::time::Duration::from_millis(250));
                        }
                        Ok(None) => {
                            let _ = child.kill();
                            break "Complete — scan timed out".to_string();
                        }
                        Err(_) => break "Complete — scan failed".to_string(),
                    }
                };
                done(status);
            });
        }
    }
}

/// Deepest existing ancestor of `dir` (or `dir` itself); never
/// canonicalizes. Used by `free_space` on both OSes — kept for tests.
#[cfg(test)]
pub(crate) fn deepest_existing(dir: &Path) -> Option<PathBuf> {
    let mut d = dir;
    while !d.is_dir() {
        d = d.parent()?;
    }
    Some(d.to_path_buf())
}

// ─── proxy auto-discovery (WPAD) ──────────────────────────────────────

/// The machine's DNS domain ("eu.corp.example"), for WPAD discovery.
#[cfg(windows)]
pub fn dns_domain() -> Option<String> {
    use winapi::um::sysinfoapi::{ComputerNameDnsDomain, GetComputerNameExW};
    let mut len = 0u32;
    unsafe {
        GetComputerNameExW(ComputerNameDnsDomain, std::ptr::null_mut(), &mut len);
        if len == 0 {
            return None;
        }
        let mut buf = vec![0u16; len as usize + 1];
        if GetComputerNameExW(ComputerNameDnsDomain, buf.as_mut_ptr(), &mut len) == 0 {
            return None;
        }
        let d = String::from_utf16_lossy(&buf[..len as usize]);
        (!d.trim().is_empty()).then(|| d.trim().to_string())
    }
}

/// The machine's DNS domain from resolv.conf (`domain`, else `search`).
#[cfg(unix)]
pub fn dns_domain() -> Option<String> {
    let conf = std::fs::read_to_string("/etc/resolv.conf").ok()?;
    crate::pac::resolv_domain(&conf)
}

/// Windows' own proxy-script discovery (DHCP option 252, then DNS
/// `wpad`). None elsewhere: the portable DNS
/// search in `pac::detect_url` covers the other OSes.
#[cfg(windows)]
pub fn detect_auto_proxy_url() -> Option<String> {
    use winapi::um::winbase::GlobalFree;
    use winapi::um::winhttp::{
        WinHttpDetectAutoProxyConfigUrl, WINHTTP_AUTO_DETECT_TYPE_DHCP,
        WINHTTP_AUTO_DETECT_TYPE_DNS_A,
    };
    let mut out: winapi::shared::ntdef::LPWSTR = std::ptr::null_mut();
    unsafe {
        let ok = WinHttpDetectAutoProxyConfigUrl(
            WINHTTP_AUTO_DETECT_TYPE_DHCP | WINHTTP_AUTO_DETECT_TYPE_DNS_A,
            &mut out,
        );
        if ok == 0 || out.is_null() {
            return None;
        }
        let mut n = 0;
        while *out.add(n) != 0 {
            n += 1;
        }
        let url = String::from_utf16_lossy(std::slice::from_raw_parts(out, n));
        GlobalFree(out as _);
        (!url.trim().is_empty()).then(|| url.trim().to_string())
    }
}

/// `SystemPlatform::notify` — an OS toast on all three desktops
/// (notify-rust: Action Center / UNUserNotification / dbus). `false`
/// when no service answers so the UI can fall back to its own window.
pub fn notify(title: &str, body: &str) -> bool {
    notify_rust::Notification::new()
        .appname("WDM")
        .summary(title)
        .body(body)
        .show()
        .is_ok()
}

/// `main.rs`'s SetCurrentProcessExplicitAppUserModelID — stable
/// taskbar identity so the icon doesn't re-derive per build.
/// No-op off Windows (macOS/Linux have no AppUserModelID).
pub fn set_process_app_id(_id: &str) {
    #[cfg(windows)]
    unsafe {
        #[link(name = "shell32")]
        extern "system" {
            fn SetCurrentProcessExplicitAppUserModelID(appid: *const u16) -> i32;
        }
        let w: Vec<u16> = _id.encode_utf16().chain(std::iter::once(0)).collect();
        SetCurrentProcessExplicitAppUserModelID(w.as_ptr());
    }
}

#[cfg(not(windows))]
pub fn detect_auto_proxy_url() -> Option<String> {
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The shell type icon is drawn opaque at the requested size on
    /// Windows (USEFILEATTRIBUTES: no file is touched); other OSes have
    /// no such service.
    #[test]
    fn file_type_icon_on_size_and_opacity() {
        let got = file_type_icon_on("probe.exe", Some(39), [0xF9, 0xF9, 0xF9]);
        if cfg!(windows) {
            let (w, h, px) = got.expect("shell icon for .exe");
            assert_eq!((w, h), (39, 39));
            assert_eq!(px.len(), 39 * 39 * 4);
            assert!(px.as_chunks::<4>().0.iter().all(|p| p[3] == 255));
            let (_, _, transparent) = file_type_icon("probe.exe", Some(39)).unwrap();
            assert!(transparent.as_chunks::<4>().0.iter().any(|p| p[3] == 0));
            // CopyImage's rescaling can anti-alias every edge of an icon on
            // some Windows builds (Server 2022 tops out at alpha 254), so
            // require a solid core rather than a mathematically opaque pixel.
            assert!(transparent.as_chunks::<4>().0.iter().any(|p| p[3] >= 128));
            assert!(px.as_chunks::<4>().0.iter().any(|p| p[..3] != [0xF9, 0xF9, 0xF9]));
        } else {
            assert!(got.is_none());
        }
    }

    #[test]
    fn quarantine_xattr_format() {
        assert_eq!(quarantine_xattr(0), "0081;0;WDM;");
        // unix 1730000000 -> hex
        assert_eq!(
            quarantine_xattr(1_730_000_000),
            format!("0081;{:x};WDM;", 1_730_000_000u64)
        );
    }

    #[test]
    fn openable_url_table() {
        for u in [
            "http://x/y",
            "HTTP://x",
            "https://a/b?c=d",
            "ftp://f/f",
            "mailto:a@b.c",
            "  https://x  ", // trimmed before checking
        ] {
            assert!(is_openable_url(u), "{u}");
        }
        for u in [
            "",
            "   ",
            "-a Calculator", // bare flag-shaped string
            "file:///etc/passwd",
            r"C:\Windows\System32\calc.exe", // scheme "c" — not allowed
            "javascript:alert(1)",
            "java\tscript:x",   // non-scheme charset
            "example.com/path", // no scheme at all
            "smb://share",
        ] {
            assert!(!is_openable_url(u), "{u}");
        }
    }

    #[test]
    fn split_args_quotes() {
        assert_eq!(split_args(""), Vec::<String>::new());
        assert_eq!(split_args("a b c"), vec!["a", "b", "c"]);
        assert_eq!(
            split_args("/scan \"C:\\My Dir\\f.exe\" /q"),
            vec!["/scan", "C:\\My Dir\\f.exe", "/q"]
        );
        // unterminated quote keeps the tail together
        assert_eq!(split_args("\"a b"), vec!["a b"]);
    }

    #[test]
    fn deepest_existing_walks() {
        let base = std::env::temp_dir().join(format!("wdm_psys_{}", std::process::id()));
        let deep = base.join("a").join("b").join("c");
        assert_eq!(deepest_existing(&deep), deepest_existing(&base));
        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(unix)]
    #[test]
    fn statvfs_tempdir_nonzero() {
        let free = free_space(&std::env::temp_dir());
        assert!(free.is_some());
        assert!(free.unwrap() > 0);
    }
}

/// Pids of processes whose exe image file name matches one of `names`
/// (case-insensitive), excluding `exclude_pid`. Windows installers need
/// this to find every process locking a binary before replacing it —
/// the app itself plus any `wdm_host`-renamed copies of the same image.
#[cfg(windows)]
pub fn processes_named(names: &[&str], exclude_pid: u32) -> Vec<u32> {
    use winapi::um::tlhelp32::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use winapi::um::handleapi::{CloseHandle, INVALID_HANDLE_VALUE};
    let mut out = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut e: PROCESSENTRY32W = std::mem::zeroed();
        e.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut ok = Process32FirstW(snap, &mut e);
        while ok != 0 {
            if e.th32ProcessID != exclude_pid {
                let end = e
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(e.szExeFile.len());
                let exe = String::from_utf16_lossy(&e.szExeFile[..end]);
                if names.iter().any(|n| exe.eq_ignore_ascii_case(n)) {
                    out.push(e.th32ProcessID);
                }
            }
            ok = Process32NextW(snap, &mut e);
        }
        CloseHandle(snap);
    }
    out
}

/// Terminate a process by pid; true when the kill was issued. The last
/// resort for image-locking strays (native-host bridges) after the
/// graceful IPC exit had its chance — they are stateless and respawn.
#[cfg(windows)]
pub fn terminate_pid(pid: u32) -> bool {
    use winapi::um::handleapi::CloseHandle;
    use winapi::um::processthreadsapi::{OpenProcess, TerminateProcess};
    use winapi::um::winnt::PROCESS_TERMINATE;
    unsafe {
        let h = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if h.is_null() {
            return false;
        }
        let ok = TerminateProcess(h, 1) != 0;
        CloseHandle(h);
        ok
    }
}

/// Unix arm of `processes_named`: scan /proc exe links by file name.
/// Exists so cross-platform callers compile; the installer flow that
/// needs this is Windows-only.
#[cfg(unix)]
pub fn processes_named(names: &[&str], exclude_pid: u32) -> Vec<u32> {
    let mut out = Vec::new();
    let Ok(rd) = std::fs::read_dir("/proc") else {
        return out;
    };
    for ent in rd.flatten() {
        let Ok(pid) = ent.file_name().to_string_lossy().parse::<u32>() else {
            continue;
        };
        if pid == exclude_pid {
            continue;
        }
        if let Ok(target) = std::fs::read_link(ent.path().join("exe")) {
            if let Some(stem) = target.file_name().map(|f| f.to_string_lossy().to_string()) {
                if names.iter().any(|n| stem.eq_ignore_ascii_case(n)) {
                    out.push(pid);
                }
            }
        }
    }
    out
}

#[cfg(unix)]
pub fn terminate_pid(pid: u32) -> bool {
    unsafe { libc::kill(pid as i32, 9) == 0 }
}

/// Shared "the path itself is the problem" classification for filesystem
/// errors: a component or path over the OS/filesystem limit, or an invalid
/// name. No MAX_PATH assumption — the OS decides; stricter filesystems
/// surface their own errors.
pub(crate) fn file_path_hint(e: &std::io::Error) -> Option<&'static str> {
    #[cfg(unix)]
    let too_long = e.raw_os_error() == Some(libc::ENAMETOOLONG);
    #[cfg(windows)]
    let too_long = matches!(e.raw_os_error(), Some(123 | 206));
    #[cfg(not(any(unix, windows)))]
    let too_long = false;
    too_long.then_some("The file or folder name is invalid or too long. Choose a shorter file name or save folder.")
}

/// Component length in filesystem units: UTF-16 on Windows, UTF-8 bytes elsewhere.
pub(crate) fn component_len(name: &str) -> usize {
    #[cfg(windows)]
    {
        name.encode_utf16().count()
    }
    #[cfg(not(windows))]
    {
        name.len()
    }
}

pub(crate) fn component_prefix(name: &str, max_units: usize) -> &str {
    let mut units = 0;
    for (i, c) in name.char_indices() {
        units += if cfg!(windows) { c.len_utf16() } else { c.len_utf8() };
        if units > max_units {
            return &name[..i];
        }
    }
    name
}
