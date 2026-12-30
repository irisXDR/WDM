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

//! "Launch on startup" per OS (the Options checkbox): an HKCU Run key on
//! Windows, a user LaunchAgent on macOS, an XDG autostart entry on Linux.
//! `plan`/`apply` take an explicit home root so tests never touch the real
//! `~/Library/LaunchAgents` or `~/.config/autostart`.

use crate::platform::nm::Os;
use std::path::{Path, PathBuf};

/// What `apply` will do against a caller-chosen root.
#[derive(Debug)]
pub struct AutostartPlan {
    /// (absolute path, file contents)
    pub writes: Vec<(PathBuf, String)>,
    pub removes: Vec<PathBuf>,
}

/// The LaunchAgent label / plist filename.
const LAUNCH_AGENT: &str = "com.wdm.app.plist";
/// XDG autostart desktop filename.
const DESKTOP_FILE: &str = "wdm.desktop";

fn xml_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

/// `~/Library/LaunchAgents/com.wdm.app.plist`: RunAtLoad, the exe plus
/// `--startup` (the saved-preference gate), deliberately no KeepAlive (a crash-looping GUI that
/// respawns forever is worse than one the user relaunches). Pure.
pub fn launchagent_plist(exe: &Path) -> String {
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <!DOCTYPE plist PUBLIC \"-//Apple//DTD PLIST 1.0//EN\" \"http://www.apple.com/DTDs/PropertyList-1.0.dtd\">\n\
         <plist version=\"1.0\">\n\
         <dict>\n\
         \t<key>Label</key>\n\
         \t<string>com.wdm.app</string>\n\
         \t<key>ProgramArguments</key>\n\
         \t<array>\n\
         \t\t<string>{}</string>\n\
         \t\t<string>--startup</string>\n\
         \t</array>\n\
         \t<key>RunAtLoad</key>\n\
         \t<true/>\n\
         </dict>\n\
         </plist>\n",
        xml_escape(&exe.to_string_lossy())
    )
}

/// `~/.config/autostart/wdm.desktop` (or `$XDG_CONFIG_HOME/autostart`
/// when set). The Exec line passes through TWO escape layers — desktop
/// entry value unescaping, then Exec tokenization inside the quoted
/// token — so a path with spaces, backslashes, quotes or field-code
/// characters still arrives as exactly one argument: `%` doubles (field
/// codes must not expand), one literal backslash is four in the file,
/// and quote/backtick/dollar carry a doubled-backslash prefix (the Exec
/// spec requires them escaped inside double quotes). `--startup` is the
/// saved-preference gate: a stale entry of an opted-out user exits
/// before any window. Pure.
pub fn desktop_entry(exe: &Path) -> String {
    let path = exe
        .to_string_lossy()
        .replace('%', "%%")
        .replace('\\', "\\\\\\\\")
        .replace('"', "\\\\\"")
        .replace('`', "\\\\`")
        .replace('$', "\\\\$");
    format!("[Desktop Entry]\nType=Application\nName=WDM\nExec=\"{path}\" --startup\nX-GNOME-Autostart-enabled=true\n")
}

/// The file-level plan for `os`, honoring `$XDG_CONFIG_HOME` for the
/// Linux/FreeBSD entry (absolute values only — a relative one is invalid
/// per the XDG spec and falls back to `~/.config`). Windows autostart is
/// a registry key, not a file, so planning returns empty there. Pure.
pub fn plan_at(os: Os, home: &Path, xdg_config: Option<&Path>, exe: &Path, enable: bool) -> AutostartPlan {
    let path = match os {
        Os::Macos => home.join("Library/LaunchAgents").join(LAUNCH_AGENT),
        Os::Linux | Os::FreeBsd => xdg_config
            .filter(|p| p.is_absolute())
            .map(Path::to_path_buf)
            .unwrap_or_else(|| home.join(".config"))
            .join("autostart")
            .join(DESKTOP_FILE),
        Os::Windows => {
            return AutostartPlan {
                writes: vec![],
                removes: vec![],
            }
        }
    };
    if enable {
        let content = match os {
            Os::Macos => launchagent_plist(exe),
            _ => desktop_entry(exe),
        };
        AutostartPlan {
            writes: vec![(path, content)],
            removes: vec![],
        }
    } else {
        AutostartPlan {
            writes: vec![],
            removes: vec![path],
        }
    }
}

/// `plan` without an explicit XDG config root: the pre-XDG_CONFIG_HOME
/// shape kept for existing callers and tests.
pub fn plan(os: Os, home: &Path, exe: &Path, enable: bool) -> AutostartPlan {
    plan_at(os, home, None, exe, enable)
}

/// Execute a plan against whatever root the paths carry: create parent
/// dirs for writes, ignore absent removes (idempotent).
pub fn apply(plan: &AutostartPlan) -> Result<(), String> {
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

/// Options -> General "Launch on startup". Windows sets HKCU\..\Run\WDM
/// to the quoted exe; Unix plans and applies against home and the current
/// exe.
pub fn set_autostart(enable: bool) {
    #[cfg(windows)]
    {
        crate::platform::win32::set_run_key(enable);
    }
    #[cfg(unix)]
    {
        let (Some(home), Ok(exe)) = (
            std::env::var_os("HOME").map(PathBuf::from),
            std::env::current_exe(),
        ) else {
            return;
        };
        // An AppImage runs from a transient fuse mount; the runtime sets
        // APPIMAGE to the original stable file the user keeps — register
        // THAT, or the entry dies with the mount. Absolute values only.
        #[cfg(target_os = "linux")]
        let exe = appimage_target(exe, std::env::var_os("APPIMAGE").map(PathBuf::from));
        let xdg_config = std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from);
        let _ = apply(&plan_at(
            crate::platform::nm::current_os(),
            &home,
            xdg_config.as_deref(),
            &exe,
            enable,
        ));
    }
}

/// The executable an autostart entry should point at: the stable
/// APPIMAGE path when running as one, the plain exe otherwise.
#[cfg(any(target_os = "linux", test))]
fn appimage_target(exe: PathBuf, appimage: Option<PathBuf>) -> PathBuf {
    appimage.filter(|p| p.is_absolute()).unwrap_or(exe)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn golden_plist() {
        let p = launchagent_plist(Path::new("/Applications/WDM.app/Contents/MacOS/wdm"));
        assert!(p.contains("<string>com.wdm.app</string>"));
        assert!(p.contains("<string>/Applications/WDM.app/Contents/MacOS/wdm</string>"));
        assert!(p.contains("<string>--startup</string>"));
        assert!(p.contains("<key>RunAtLoad</key>\n\t<true/>"));
        assert!(!p.contains("KeepAlive"));
        // special chars escaped
        let p = launchagent_plist(Path::new("/a&b/wdm"));
        assert!(p.contains("/a&amp;b/wdm"));
    }

    #[test]
    fn golden_desktop() {
        let d = desktop_entry(Path::new("/usr/bin/wdm"));
        assert_eq!(
            d,
            "[Desktop Entry]\nType=Application\nName=WDM\nExec=\"/usr/bin/wdm\" --startup\nX-GNOME-Autostart-enabled=true\n"
        );
        let d = desktop_entry(Path::new("/opt/my apps/wdm"));
        assert!(d.contains("Exec=\"/opt/my apps/wdm\" --startup"));
    }

    #[test]
    fn desktop_entry_escapes_stay_one_argument() {
        // Percent doubles so no field code can expand.
        let d = desktop_entry(Path::new("/opt/100%/wdm"));
        assert!(d.contains("/opt/100%%/wdm"), "{d}");
        // Dollar carries the doubled-backslash prefix: two literal
        // backslashes in the file, one after value unescaping, so the
        // Exec tokenization yields a literal dollar.
        let d = desktop_entry(Path::new("/opt/a$b/wdm"));
        assert!(d.contains(&format!("a{}$b", "\\".repeat(2))), "{d}");
        // Quoted token keeps a space path as exactly one argument.
        let d = desktop_entry(Path::new("/opt/my apps/wdm"));
        assert!(d.contains("Exec=\"/opt/my apps/wdm\" --startup"));
    }

    #[test]
    fn xdg_config_home_is_honored_only_when_absolute() {
        let home = Path::new("/h");
        let exe = Path::new("/usr/bin/wdm");
        // is_absolute is host semantics: pick a path absolute everywhere.
        let xdg = if cfg!(windows) { "C:/xdg" } else { "/xdg" };
        for os in [Os::Linux, Os::FreeBsd] {
            let p = plan_at(os, home, Some(Path::new(xdg)), exe, true);
            assert_eq!(p.writes[0].0, Path::new(xdg).join("autostart/wdm.desktop"));
            // A relative XDG_CONFIG_HOME is invalid per spec -> ~/.config.
            let p = plan_at(os, home, Some(Path::new("rel/xdg")), exe, true);
            assert_eq!(p.writes[0].0, home.join(".config/autostart/wdm.desktop"));
            let p = plan_at(os, home, None, exe, true);
            assert_eq!(p.writes[0].0, home.join(".config/autostart/wdm.desktop"));
        }
        // macOS ignores XDG_CONFIG_HOME entirely.
        let p = plan_at(Os::Macos, home, Some(Path::new(xdg)), exe, true);
        assert_eq!(
            p.writes[0].0,
            home.join("Library/LaunchAgents/com.wdm.app.plist")
        );
    }

    #[test]
    fn appimage_target_prefers_the_stable_file_over_the_mount() {
        let mount = PathBuf::from("/tmp/.mount_WDMxyz/usr/bin/wdm");
        let stable = PathBuf::from(if cfg!(windows) {
            "C:/Users/u/Applications/WDM.AppImage"
        } else {
            "/home/u/Applications/WDM.AppImage"
        });
        assert_eq!(appimage_target(mount.clone(), Some(stable.clone())), stable);
        // No APPIMAGE in the environment: the plain exe.
        assert_eq!(appimage_target(mount.clone(), None), mount.clone());
        // A relative APPIMAGE is junk — ignored.
        assert_eq!(
            appimage_target(mount.clone(), Some(PathBuf::from("rel/WDM.AppImage"))),
            mount
        );
    }

    #[test]
    fn plan_paths_and_toggle() {
        let home = Path::new("/h");
        let exe = Path::new("/usr/bin/wdm");
        let p = plan(Os::Macos, home, exe, true);
        assert_eq!(
            p.writes[0].0,
            home.join("Library/LaunchAgents/com.wdm.app.plist")
        );
        let p = plan(Os::Linux, home, exe, true);
        assert_eq!(p.writes[0].0, home.join(".config/autostart/wdm.desktop"));
        // disable -> remove, not empty-write
        let p = plan(Os::Linux, home, exe, false);
        assert!(p.writes.is_empty());
        assert_eq!(p.removes[0], home.join(".config/autostart/wdm.desktop"));
        // Windows isn't file-based
        let p = plan(Os::Windows, home, exe, true);
        assert!(p.writes.is_empty() && p.removes.is_empty());
    }

    #[test]
    fn apply_roundtrip_temp_home() {
        let home = std::env::temp_dir().join(format!("wdm_auto_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        let exe = Path::new("/usr/bin/wdm");
        apply(&plan(Os::Linux, &home, exe, true)).unwrap();
        let f = home.join(".config/autostart/wdm.desktop");
        assert!(f.exists());
        apply(&plan(Os::Linux, &home, exe, false)).unwrap();
        assert!(!f.exists());
        // removing a non-existent file is not an error (idempotent)
        apply(&plan(Os::Macos, &home, exe, false)).unwrap();
        let _ = std::fs::remove_dir_all(&home);
    }
}
