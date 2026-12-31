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

//! Native-messaging host registration: which browsers get a
//! `com.wdm.host` manifest where. The checkbox<->registration sync writes
//! checked vendors and removes unchecked ones, in both directions.
//!
//! The pure half (`vendor_keys`, `wants_firefox`, `vendor_dir`,
//! `plan_unix`, the manifest builders) compiles and is golden-tested on
//! every OS; only the appliers touch the filesystem or registry.
//!
//! `path` in a Unix manifest is the absolute exe: browsers exec it and
//! append the extension origin as argv[1]. On Windows it stays a bare
//! `wdm_host.exe` filename because several forks validate `path` as an
//! existing file.

use serde_json::{json, Value};
use std::path::{Path, PathBuf};

/// Registered host name every browser looks up; changing it orphans
/// already-deployed manifests.
pub const HOST_NAME: &str = "com.wdm.host";
/// Gecko extension id for the Firefox manifest's `allowed_extensions`;
/// must match `browser_specific_settings.gecko.id` in the extension
/// manifest.
pub const GECKO_ID: &str = "wdm@wdm.app";
/// Browser extension id, fixed by the "key" embedded in the extension
/// manifest. On Windows re-exported from win32 so there is one source of
/// truth.
#[cfg(windows)]
pub use crate::platform::win32::{EXT_ID, EXT_ID_CWS, EXT_IDS};
#[cfg(not(windows))]
pub const EXT_ID: &str = "gbkjljobngjhhhnbkaefkogkjclifkha";
/// The Web-Store-assigned identity alongside the CRX one.
#[cfg(not(windows))]
pub const EXT_ID_CWS: &str = "iebehahadffajpchhejjmpcbbolemjph";
/// Every extension identity the native messaging host accepts.
#[cfg(not(windows))]
pub const EXT_IDS: &[&str] = &[EXT_ID, EXT_ID_CWS];

/// The default allowlist plus an optional development extension ID.
pub fn native_host_ids(extra_id: Option<&str>) -> Vec<&str> {
    let mut ids = EXT_IDS.to_vec();
    if let Some(id) = extra_id.filter(|id| !EXT_IDS.contains(id)) {
        ids.push(id);
    }
    ids
}

/// The OS a plan targets, passed in explicitly so plans are testable from
/// any host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Os {
    Windows,
    Macos,
    Linux,
    FreeBsd,
}

pub fn current_os() -> Os {
    #[cfg(target_os = "windows")]
    return Os::Windows;
    #[cfg(target_os = "macos")]
    return Os::Macos;
    #[cfg(target_os = "linux")]
    return Os::Linux;
    #[cfg(target_os = "freebsd")]
    return Os::FreeBsd;
    #[cfg(not(any(
        target_os = "windows",
        target_os = "macos",
        target_os = "linux",
        target_os = "freebsd"
    )))]
    return Os::Linux; // best effort for the remaining Unix-likes
}

/// Every vendor root a checkbox can register under; the sync pass walks
/// ALL of them, writing the enabled set and deleting the rest. `Chromium`
/// is the vendor-neutral fallback most forks read when they kept upstream's
/// product name. On Windows these are literally the HKCU roots; on Unix
/// they are stable vendor ids that `vendor_dir` maps to paths.
pub const CHROMIUM_VENDORS: &[&str] = &[
    r"SOFTWARE\Google\Chrome",
    r"SOFTWARE\Microsoft\Edge",
    // Brave has used both roots across versions, so cover each.
    r"SOFTWARE\BraveSoftware\Brave-Browser",
    r"SOFTWARE\BraveSoftware\Brave",
    r"SOFTWARE\Vivaldi",
    r"SOFTWARE\Opera Software",
    r"SOFTWARE\Yandex\YandexBrowser",
    r"SOFTWARE\Naver\Naver Whale",
    r"SOFTWARE\Chromium",
];

/// Options -> General browser list -> enabled Chromium vendor roots.
/// "Add browser..." rows are exe file names; the vendor is sniffed from
/// the name (firefox goes to the Mozilla path, anything else to the
/// vendor-neutral Chromium key other forks read).
fn vendor_keys(browsers: &[String]) -> Vec<&'static str> {
    let mut out = vec![];
    for name in browsers {
        match name.as_str() {
            // The generic bridge row registers EVERY Chromium vendor root,
            // so any fork installed later finds the host already there.
            "WDM Extension (Native Messaging)" => out.extend_from_slice(CHROMIUM_VENDORS),
            "Google Chrome" => out.push(r"SOFTWARE\Google\Chrome"),
            "Microsoft Edge" => out.push(r"SOFTWARE\Microsoft\Edge"),
            "Brave Browser" => out.push(r"SOFTWARE\BraveSoftware\Brave-Browser"),
            "Vivaldi" => out.push(r"SOFTWARE\Vivaldi"),
            "Opera" => out.push(r"SOFTWARE\Opera Software"),
            "Yandex Browser" => out.push(r"SOFTWARE\Yandex\YandexBrowser"),
            "Mozilla Firefox" => {} // Mozilla root, see wants_firefox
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

/// How `wdm` decides it was launched as the browser's native host: the
/// exe name is `wdm_host` (a hardlink/rename), `--native-host` is on the
/// command line, or the browser's own launch line (Chromium appends the
/// caller's `chrome-extension://<id>/` origin, Firefox the manifest path
/// and the extension id).
pub fn is_host_invocation(exe_stem: &str, args: &[String]) -> bool {
    exe_stem.eq_ignore_ascii_case("wdm_host")
        || args.iter().any(|a| {
            a == "--native-host"
                || (a.starts_with("chrome-extension://") && a.ends_with('/'))
                || a == GECKO_ID
        })
}

/// Where the Windows host files (`wdm_host.exe`, its two manifests, the
/// Firefox `.bat` shim) are written: beside the exe when writable
/// (portable and per-user installs), else a per-user folder. An MSI puts
/// `wdm.exe` in Program Files, and the first failed write used to end the
/// registration before a single browser key was set.
// Only the Windows registration (host.rs) writes host files.
#[cfg_attr(not(windows), allow(dead_code))]
pub fn host_files_dir(exe: &Path) -> PathBuf {
    let exe_dir = exe.parent().unwrap_or(Path::new(".")).to_path_buf();
    pick_host_dir(&exe_dir, dir_writable(&exe_dir), dirs::data_local_dir())
}

/// `host_files_dir`'s decision, with the probe and per-user root injected.
// Only the Windows registration (host.rs) writes host files.
#[cfg_attr(not(windows), allow(dead_code))]
fn pick_host_dir(exe_dir: &Path, writable: bool, local: Option<PathBuf>) -> PathBuf {
    match (writable, local) {
        (false, Some(l)) => l.join("WDM").join("NativeHost"),
        _ => exe_dir.to_path_buf(),
    }
}

/// Can this process create files in `d`? (Tries, then cleans up.)
// Only the Windows registration (host.rs) writes host files.
#[cfg_attr(not(windows), allow(dead_code))]
fn dir_writable(d: &Path) -> bool {
    let probe = d.join(format!(".wdm_write_probe_{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

/// `home`-relative NativeMessagingHosts dir for a vendor root, per OS.
/// `None` = no known location on that OS, so the plan skips it. Pure.
fn vendor_dir(root: &str, os: Os) -> Option<&'static str> {
    let mac = match root {
        r"SOFTWARE\Google\Chrome" => {
            "Library/Application Support/Google/Chrome/NativeMessagingHosts"
        }
        r"SOFTWARE\Microsoft\Edge" => {
            "Library/Application Support/Microsoft Edge/NativeMessagingHosts"
        }
        r"SOFTWARE\BraveSoftware\Brave-Browser" | r"SOFTWARE\BraveSoftware\Brave" => {
            "Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts"
        }
        r"SOFTWARE\Vivaldi" => "Library/Application Support/Vivaldi/NativeMessagingHosts",
        r"SOFTWARE\Opera Software" => {
            "Library/Application Support/com.operasoftware.Opera/NativeMessagingHosts"
        }
        r"SOFTWARE\Yandex\YandexBrowser" => {
            "Library/Application Support/Yandex/YandexBrowser/NativeMessagingHosts"
        }
        r"SOFTWARE\Naver\Naver Whale" => {
            "Library/Application Support/Naver/Whale/NativeMessagingHosts"
        }
        r"SOFTWARE\Chromium" => "Library/Application Support/Chromium/NativeMessagingHosts",
        _ => return None,
    };
    let linux = match root {
        r"SOFTWARE\Google\Chrome" => ".config/google-chrome/NativeMessagingHosts",
        r"SOFTWARE\Microsoft\Edge" => ".config/microsoft-edge/NativeMessagingHosts",
        r"SOFTWARE\BraveSoftware\Brave-Browser" | r"SOFTWARE\BraveSoftware\Brave" => {
            ".config/BraveSoftware/Brave-Browser/NativeMessagingHosts"
        }
        r"SOFTWARE\Vivaldi" => ".config/vivaldi/NativeMessagingHosts",
        r"SOFTWARE\Opera Software" => ".config/opera/NativeMessagingHosts",
        r"SOFTWARE\Yandex\YandexBrowser" => ".config/yandex-browser/NativeMessagingHosts",
        r"SOFTWARE\Naver\Naver Whale" => ".config/naver-whale/NativeMessagingHosts",
        r"SOFTWARE\Chromium" => ".config/chromium/NativeMessagingHosts",
        _ => return None,
    };
    match os {
        Os::Macos => Some(mac),
        Os::Linux | Os::FreeBsd => Some(linux),
        Os::Windows => None,
    }
}

/// Mozilla's own manifest dir: Firefox reads neither the Chromium layout
/// nor a vendor key under its own name.
fn mozilla_dir(os: Os) -> &'static str {
    match os {
        Os::Macos => "Library/Application Support/Mozilla/NativeMessagingHosts",
        _ => ".mozilla/native-messaging-hosts",
    }
}

/// Chromium-flavor manifest (`allowed_origins`). Pure, golden-tested.
pub fn chromium_manifest(exe: &Path, extension_ids: &[&str]) -> Value {
    let origins: Vec<Value> = extension_ids
        .iter()
        .map(|id| json!(format!("chrome-extension://{}/", id)))
        .collect();
    json!({
        "name": HOST_NAME,
        "description": "WDM native messaging host",
        "path": exe.to_string_lossy(),
        "type": "stdio",
        "allowed_origins": origins,
    })
}

/// Firefox-flavor manifest (`allowed_extensions`). Pure, golden-tested.
pub fn firefox_manifest(exe: &Path) -> Value {
    json!({
        "name": HOST_NAME,
        "description": "WDM native messaging host",
        "path": exe.to_string_lossy(),
        "type": "stdio",
        "allowed_extensions": [GECKO_ID],
    })
}

/// What `apply_unix` will do: absolute manifest paths and contents to
/// write, and paths to remove. Pure planning keeps every filesystem touch
/// testable on a temp home.
#[derive(Debug)]
pub struct NmPlan {
    pub writes: Vec<(PathBuf, String)>,
    pub removes: Vec<PathBuf>,
}

/// The Unix checkbox<->filesystem sync: enabled vendor dirs get
/// `com.wdm.host.json`, disabled ones lose it. Pure.
pub fn plan_unix(
    os: Os,
    home: &Path,
    exe: &Path,
    extension_ids: &[&str],
    browsers: &[String],
) -> NmPlan {
    let mut plan = NmPlan {
        writes: vec![],
        removes: vec![],
    };
    // `rel` strings are '/'-separated — join component-wise so a plan
    // built on one host has proper Path components for the target OS.
    let under_home = |rel: &str| rel.split('/').fold(home.to_path_buf(), |p, c| p.join(c));
    let chromium = serde_json::to_string_pretty(&chromium_manifest(exe, extension_ids)).unwrap();
    let enabled = vendor_keys(browsers);
    let mut seen: Vec<PathBuf> = vec![];
    for v in CHROMIUM_VENDORS {
        let Some(rel) = vendor_dir(v, os) else {
            continue;
        };
        let file = under_home(rel).join(format!("{}.json", HOST_NAME));
        if seen.contains(&file) {
            continue; // Brave's two roots share one manifest dir
        }
        seen.push(file.clone());
        if enabled.contains(v) {
            plan.writes.push((file, chromium.clone()));
        } else {
            plan.removes.push(file);
        }
    }
    // Brave Origin has a separate Chromium user-data root on Linux.
    if os == Os::Linux {
        let file = under_home(".config/BraveSoftware/Brave-Origin/NativeMessagingHosts")
            .join(format!("{}.json", HOST_NAME));
        if enabled.contains(&r"SOFTWARE\BraveSoftware\Brave-Browser") {
            plan.writes.push((file, chromium));
        } else {
            plan.removes.push(file);
        }
    }
    let ff = under_home(mozilla_dir(os)).join(format!("{}.json", HOST_NAME));
    if wants_firefox(browsers) {
        plan.writes.push((
            ff,
            serde_json::to_string_pretty(&firefox_manifest(exe)).unwrap(),
        ));
    } else {
        plan.removes.push(ff);
    }
    plan
}

/// Execute a `plan_unix` against `root` — create dirs, write
/// manifests, remove unregistered ones. Takes the plan (paths already
/// rooted at the caller's home) so tests run entirely in temp dirs.
pub fn apply_unix(plan: &NmPlan) -> Result<(), String> {
    for f in &plan.removes {
        if f.exists() {
            std::fs::remove_file(f).map_err(|e| format!("remove {}: {}", f.display(), e))?;
        }
    }
    for (f, content) in &plan.writes {
        if let Some(d) = f.parent() {
            std::fs::create_dir_all(d).map_err(|e| format!("mkdir {}: {}", d.display(), e))?;
        }
        std::fs::write(f, content).map_err(|e| format!("write {}: {}", f.display(), e))?;
    }
    Ok(())
}

/// The only HOME/dirs lookup in the module — per the rule that
/// wrappers own environment reads, never the planners.
#[cfg(unix)]
fn home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

/// Write the native-messaging manifests and sync the enabled-browser
/// registration — on Windows this IS the frozen host.rs registry pass
/// (manifests next to the exe, HKCU+HKLM vendor keys, the .bat shim,
/// the wdm_host.exe hardlink); on Unix it applies `plan_unix` to the
/// real home. An empty browser list still leaves no registrations,
/// matching the Windows "checkbox is the truth" semantics.
pub fn install_native_host(extension_ids: &[&str], browsers: &[String]) -> Result<(), String> {
    #[cfg(windows)]
    {
        crate::platform::win32::install_native_host(extension_ids, browsers)
    }
    #[cfg(unix)]
    {
        let home = home_dir().ok_or("no HOME")?;
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        apply_unix(&plan_unix(
            current_os(),
            &home,
            &exe,
            extension_ids,
            browsers,
        ))
    }
}

/// Extension auto-install. Windows: the frozen host.rs registry/crx
/// pass (HKCU Extensions keys + Brave external_extensions.json).
/// Unix browsers offer no registry-style silent-install channel for
/// unpacked extensions — users install from the store — so this is a
/// deliberate no-op; `install_all` still registers the host.
pub fn install_extension(extension_id: &str, browsers: &[String]) -> Result<(), String> {
    #[cfg(windows)]
    {
        crate::platform::win32::install_extension(extension_id, browsers)
    }
    #[cfg(unix)]
    {
        let _ = (extension_id, browsers);
        Ok(())
    }
}

/// Everything browser-side, synced to the Options → General enabled
/// set — same shape as host::install_all.
pub fn install_all(browsers: &[String]) -> Result<(), String> {
    if !automatic_registration_enabled() {
        return Ok(());
    }
    let host = install_native_host(EXT_IDS, browsers);
    let extension = install_extension(EXT_ID, browsers);
    match (host, extension) {
        (Ok(()), Ok(())) => Ok(()),
        (Err(e), Ok(())) => Err(format!("Native host registration failed: {e}")),
        (Ok(()), Err(e)) => Err(format!("Extension registration failed: {e}")),
        (Err(h), Err(e)) => Err(format!(
            "Native host registration failed: {h}. Extension registration failed: {e}"
        )),
    }
}

/// Browser registrations are shared by all WDM instances for this user.
/// A named dev instance must leave the regular browser host intact.
pub fn automatic_registration_enabled() -> bool {
    std::env::var_os("WDM_IPC_SUFFIX").is_none_or(|suffix| suffix.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn names(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| s.to_string()).collect()
    }

    /// SEC-4: a read-only install folder (MSI, Program Files) moves the
    /// host files to the per-user folder; a writable one keeps them
    /// beside the exe.
    #[test]
    fn host_files_go_where_they_can_be_written() {
        let exe_dir = PathBuf::from(r"C:\Program Files\WDM");
        let local = Some(PathBuf::from(r"C:\Users\u\AppData\Local"));
        assert_eq!(pick_host_dir(&exe_dir, true, local.clone()), exe_dir);
        assert_eq!(
            pick_host_dir(&exe_dir, false, local),
            PathBuf::from(r"C:\Users\u\AppData\Local")
                .join("WDM")
                .join("NativeHost")
        );
        assert_eq!(pick_host_dir(&exe_dir, false, None), exe_dir);
        let tmp = std::env::temp_dir().join(format!("wdm_hostdir_{}", std::process::id()));
        std::fs::create_dir_all(&tmp).unwrap();
        assert!(dir_writable(&tmp));
        assert_eq!(
            std::fs::read_dir(&tmp).unwrap().count(),
            0,
            "probe cleaned up"
        );
        assert!(!dir_writable(&tmp.join("missing")));
        let _ = std::fs::remove_dir_all(&tmp);
    }

    #[test]
    fn host_invocation_table() {
        let no: Vec<String> = vec![];
        assert!(is_host_invocation("wdm_host", &no));
        assert!(is_host_invocation("WDM_HOST", &no)); // case-insensitive stem
        assert!(is_host_invocation("wdm", &["--native-host".to_string()]));
        assert!(!is_host_invocation("wdm", &no));
        assert!(!is_host_invocation("wdm", &["--install-host".to_string()]));
        assert!(!is_host_invocation("wdm_hostile", &no)); // prefix, not equal
                                                          // SEC-3: the browsers' own launch lines (no flag possible).
        let chrome = names(&[&format!("chrome-extension://{EXT_ID}/")]);
        assert!(
            is_host_invocation("wdm", &chrome),
            "Chromium on Linux/macOS"
        );
        let win = names(&[
            &format!("chrome-extension://{EXT_ID}/"),
            "--parent-window=0",
        ]);
        assert!(is_host_invocation("wdm", &win), "Chromium on Windows");
        let ff = names(&["/home/u/.mozilla/native-messaging-hosts/x.json", GECKO_ID]);
        assert!(is_host_invocation("wdm", &ff), "Firefox");
        // A download URL on the command line is not a host launch.
        assert!(!is_host_invocation(
            "wdm",
            &names(&["https://x/chrome-extension://a/"])
        ));
    }

    /// vendor_keys/wants_firefox — ported verbatim from host.rs's own
    /// tests so the two copies can't drift apart silently.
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
        let v = vendor_keys(&names(&["Opera", "WDM Extension (Native Messaging)"]));
        let mut want: Vec<&str> = CHROMIUM_VENDORS.to_vec();
        want.sort_unstable();
        want.dedup();
        assert_eq!(v, want);
        let v = vendor_keys(&names(&["vivaldi.exe", "chrome_canary.exe"]));
        assert_eq!(v, vec![r"SOFTWARE\Google\Chrome", r"SOFTWARE\Vivaldi"]);
        assert!(vendor_keys(&names(&["firefox.exe"])).is_empty());
        assert!(vendor_keys(&names(&["safari.exe"])).is_empty());
        assert!(vendor_keys(&names(&["Mozilla Firefox"])).is_empty());
        assert!(wants_firefox(&names(&["Mozilla Firefox"])));
        assert!(wants_firefox(&names(&["custom_firefox_esr.exe"])));
        assert!(!wants_firefox(&names(&["Google Chrome"])));
    }

    #[test]
    fn golden_manifests() {
        let exe = Path::new("/usr/local/bin/wdm");
        let c = chromium_manifest(exe, &[EXT_ID]);
        assert_eq!(
            c,
            json!({
                "name": "com.wdm.host",
                "description": "WDM native messaging host",
                "path": "/usr/local/bin/wdm",
                "type": "stdio",
                "allowed_origins": [format!("chrome-extension://{}/", EXT_ID)],
            })
        );
        let f = firefox_manifest(exe);
        assert_eq!(
            f,
            json!({
                "name": "com.wdm.host",
                "description": "WDM native messaging host",
                "path": "/usr/local/bin/wdm",
                "type": "stdio",
                "allowed_extensions": ["wdm@wdm.app"],
            })
        );
    }

    /// Path → '/'-joined components — golden asserts stay identical on
    /// every host OS (Windows displays '\').
    fn slashy(p: &Path) -> String {
        p.components()
            .filter(|c| !matches!(c, std::path::Component::RootDir))
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/")
    }

    /// Golden target paths for every built-in browser row, macOS.
    #[test]
    fn plan_macos_paths() {
        let home = Path::new("/h");
        let exe = Path::new("/app/wdm");
        let p = plan_unix(
            Os::Macos,
            home,
            exe,
            &[EXT_ID],
            &names(&[
                "Google Chrome",
                "Microsoft Edge",
                "Brave Browser",
                "Mozilla Firefox",
            ]),
        );
        let written: Vec<String> = p.writes.iter().map(|(f, _)| slashy(f)).collect();
        // writes follow CHROMIUM_VENDORS order, Firefox last
        assert_eq!(
            written,
            vec![
                "h/Library/Application Support/Google/Chrome/NativeMessagingHosts/com.wdm.host.json",
                "h/Library/Application Support/Microsoft Edge/NativeMessagingHosts/com.wdm.host.json",
                "h/Library/Application Support/BraveSoftware/Brave-Browser/NativeMessagingHosts/com.wdm.host.json",
                "h/Library/Application Support/Mozilla/NativeMessagingHosts/com.wdm.host.json",
            ]
        );
        // every other vendor dir lands on the remove list
        assert!(p
            .removes
            .iter()
            .any(|f| slashy(f).contains("Chromium/NativeMessagingHosts")));
    }

    #[test]
    fn plan_linux_brave_origin() {
        let home = Path::new("/h");
        let exe = Path::new("/usr/bin/wdm");
        let origin = home.join(".config").join("BraveSoftware").join("Brave-Origin")
            .join("NativeMessagingHosts").join("com.wdm.host.json");
        for browser in ["Brave Browser", "brave-origin", "WDM Extension (Native Messaging)"] {
            let plan = plan_unix(Os::Linux, home, exe, EXT_IDS, &names(&[browser]));
            let (_, contents) = plan.writes.iter().find(|(path, _)| path == &origin).unwrap();
            assert_eq!(serde_json::from_str::<Value>(contents).unwrap(), chromium_manifest(exe, EXT_IDS));
            assert!(!plan.removes.contains(&origin));
        }
        let disabled = plan_unix(Os::Linux, home, exe, EXT_IDS, &names(&["Google Chrome"]));
        assert!(disabled.removes.contains(&origin));
        assert!(!disabled.writes.iter().any(|(path, _)| path == &origin));
        let mac = plan_unix(Os::Macos, home, exe, EXT_IDS, &names(&["Brave Browser"]));
        assert!(!mac.writes.iter().any(|(path, _)| path == &origin));
    }

    /// Golden target paths, Linux + generic row expansion.
    #[test]
    fn plan_linux_generic_row() {
        let home = Path::new("/h");
        let exe = Path::new("/usr/bin/wdm");
        let p = plan_unix(
            Os::Linux,
            home,
            exe,
            &[EXT_ID],
            &names(&["WDM Extension (Native Messaging)", "Mozilla Firefox"]),
        );
        let written: Vec<String> = p.writes.iter().map(|(f, _)| slashy(f)).collect();
        // 8 distinct vendor dirs, plus Brave Origin and Firefox.
        assert_eq!(written.len(), 10);
        assert!(written
            .iter()
            .any(|f| f == "h/.config/chromium/NativeMessagingHosts/com.wdm.host.json"));
        assert!(written
            .iter()
            .any(|f| f == "h/.mozilla/native-messaging-hosts/com.wdm.host.json"));
        assert!(p.removes.is_empty());
    }

    /// apply_unix against a temp home: creates dirs, writes the right
    /// manifest flavor, and removes registrations when unchecked.
    #[test]
    fn apply_unix_roundtrip() {
        let home = std::env::temp_dir().join(format!("wdm_nm_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let exe = Path::new("/usr/bin/wdm");
        let enabled = names(&["Google Chrome", "Mozilla Firefox"]);
        let plan = plan_unix(Os::Linux, &home, exe, &[EXT_ID], &enabled);
        apply_unix(&plan).unwrap();

        let chrome = home.join(".config/google-chrome/NativeMessagingHosts/com.wdm.host.json");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&chrome).unwrap()).unwrap();
        assert_eq!(
            v["allowed_origins"][0],
            format!("chrome-extension://{}/", EXT_ID)
        );
        let ff = home.join(".mozilla/native-messaging-hosts/com.wdm.host.json");
        let v: Value = serde_json::from_str(&std::fs::read_to_string(&ff).unwrap()).unwrap();
        assert_eq!(v["allowed_extensions"][0], "wdm@wdm.app");
        // unchecked Edge -> nothing written
        assert!(!home
            .join(".config/microsoft-edge/NativeMessagingHosts/com.wdm.host.json")
            .exists());

        // uncheck everything -> removals fire
        let plan2 = plan_unix(Os::Linux, &home, exe, &[EXT_ID], &names(&[]));
        apply_unix(&plan2).unwrap();
        assert!(!chrome.exists());
        assert!(!ff.exists());
        let _ = std::fs::remove_dir_all(&home);
    }
}
