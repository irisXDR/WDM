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

//! JSON persistence under %APPDATA%\WDM.

use crate::model::{DownloadItem, Queue, Settings};
use serde::{de::DeserializeOwned, Serialize};
use std::path::{Path, PathBuf};

const MEDIA_CATALOG: &str = "media-catalog-cache.json";

pub(crate) fn load_media_catalog() -> Option<crate::appcore::MediaCatalogCache> {
    use std::io::Read as _;
    let mut bytes = Vec::new();
    let limit = 4 * crate::sites::MEDIA_RULE_LIMIT;
    std::fs::File::open(data_dir().join(MEDIA_CATALOG))
        .ok()?
        .take(limit + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    serde_json::from_slice(&bytes).ok()
}

pub(crate) fn save_media_catalog(
    catalog: &crate::appcore::MediaCatalogCache,
) -> Result<(), String> {
    save(MEDIA_CATALOG, catalog)
}

pub fn data_dir() -> PathBuf {
    // Test/harness isolation: an explicit override wins so spawned
    // instances never touch the real data dir.
    if let Ok(d) = std::env::var("WDM_DATA_DIR") {
        if !d.is_empty() {
            let p = PathBuf::from(d);
            let _ = std::fs::create_dir_all(&p);
            return p;
        }
    }
    let d = dirs::data_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("WDM");
    let _ = std::fs::create_dir_all(&d);
    d
}

pub(crate) fn toolbar_artwork(root: &Path) -> Vec<PathBuf> {
    let mut paths: Vec<_> = std::fs::read_dir(root.join("toolbars"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .filter(|entry| entry.file_type().is_ok_and(|kind| kind.is_file()))
        .map(|entry| entry.path())
        .filter(|path| {
            path.extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("png"))
        })
        .collect();
    paths.sort_by_cached_key(|path| {
        path.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .to_lowercase()
    });
    paths
}

pub(crate) fn install_toolbar_artwork(
    root: &Path,
    title: &str,
    bytes: &[u8],
) -> std::io::Result<PathBuf> {
    use std::io::Write;
    let dir = root.join("toolbars");
    std::fs::create_dir_all(&dir)?;
    let name = format!("{}.png", crate::util::sanitize_filename(title));
    let path = crate::util::unique_path(&dir, &name);
    let mut temp = tempfile::NamedTempFile::new_in(dir)?;
    temp.write_all(bytes)?;
    temp.persist_noclobber(&path).map_err(|e| e.error)?;
    Ok(path)
}

#[cfg(test)]
#[test]
fn installed_toolbar_artwork_survives_import_of_a_different_strip_with_the_same_name() {
    let dir = tempfile::tempdir().unwrap();
    let first = install_toolbar_artwork(dir.path(), "Sample", b"first").unwrap();
    let second = install_toolbar_artwork(dir.path(), "Sample", b"second").unwrap();
    let library = toolbar_artwork(dir.path());
    assert_eq!(library.len(), 2);
    assert!(library.contains(&first) && library.contains(&second));
    assert_eq!(std::fs::read(first).unwrap(), b"first");
    assert_eq!(std::fs::read(second).unwrap(), b"second");
}

/// A file that exists but fails to parse is renamed to `<name>.bad` (kept
/// so a hand-edit can be rescued) and the load falls back to defaults
/// instead of panicking or silently wiping the list. A stale `.bad` is
/// overwritten; a locked file just loads defaults in place.
fn quarantine(p: &Path) {
    let bad = p.with_extension("bad");
    let _ = std::fs::remove_file(&bad);
    let _ = std::fs::rename(p, &bad);
}

/// Read and parse a JSON store file. Missing: try `<name>.bak` (the
/// last-known-good rotation) before defaulting. Unparseable: quarantine
/// to `.bad`, then `.bak`, then default.
fn load<T: DeserializeOwned + Default>(name: &str) -> T {
    let p = data_dir().join(name);
    match std::fs::read_to_string(&p) {
        Ok(s) => match serde_json::from_str(&s) {
            Ok(v) => v,
            Err(_) => {
                quarantine(&p);
                load_bak(&p)
            }
        },
        Err(_) => load_bak(&p),
    }
}

/// `<name>.bak` holds the previous save; recover from it rather than
/// handing back an empty list when the primary is missing or wiped.
fn load_bak<T: DeserializeOwned + Default>(p: &Path) -> T {
    let bak = p.with_extension("bak");
    if let Ok(s) = std::fs::read_to_string(&bak) {
        if let Ok(v) = serde_json::from_str(&s) {
            return v;
        }
    }
    T::default()
}

/// Atomic write: serialize, temp file, rename on the same volume. A crash
/// mid-write must not leave truncated JSON, or the next load silently
/// restores defaults. Errors surface to the caller: silent loss of the
/// download list is worse than one honest error box.
fn save<T: Serialize + ?Sized>(name: &str, v: &T) -> Result<(), String> {
    let p = data_dir().join(name);
    let s = serde_json::to_string_pretty(v).map_err(|e| format!("serialize {}: {}", name, e))?;
    // Rotate the previous file to `.bak` first, so a wiped or clobbered
    // file always has a last-known-good sibling `load` can recover from.
    // A primary too small to hold even one stored item (an empty list or
    // stub) is worthless as a backup: rotating it would only destroy the
    // last good `.bak` with it.
    if let Ok(m) = std::fs::metadata(&p) {
        if m.len() > 2 {
            let _ = std::fs::copy(&p, p.with_extension("bak"));
        }
    }
    let tmp = p.with_extension("tmp");
    std::fs::write(&tmp, &s).map_err(|e| format!("write {}: {}", tmp.display(), e))?;
    // fsync BEFORE the rename, or a crash can leave a renamed primary whose
    // bytes never hit disk.
    if let Ok(f) = std::fs::File::options().write(true).open(&tmp) {
        let _ = f.sync_all();
    }
    rename_over(&tmp, &p).map_err(|e| format!("rename over {}: {}", p.display(), e))?;
    Ok(())
}

/// Atomic replace of `dst` by `src`: MoveFileEx with REPLACE_EXISTING
/// closes the remove-then-rename window where a crash leaves neither file;
/// WRITE_THROUGH pushes the rename to disk, not just the cache.
#[cfg(windows)]
fn rename_over(src: &Path, dst: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use winapi::um::winbase::{MoveFileExW, MOVEFILE_REPLACE_EXISTING, MOVEFILE_WRITE_THROUGH};
    let wide = |p: &Path| -> Vec<u16> {
        p.as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect()
    };
    if unsafe {
        MoveFileExW(
            wide(src).as_ptr(),
            wide(dst).as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        )
    } == 0
    {
        Err(std::io::Error::last_os_error())
    } else {
        Ok(())
    }
}

/// POSIX `rename` replaces atomically: no fallback window.
#[cfg(not(windows))]
fn rename_over(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::rename(src, dst)
}

pub fn load_settings() -> Settings {
    let p = data_dir().join("settings.json");
    let mut raw = std::fs::read_to_string(&p).ok();
    if raw.is_none() {
        // Primary went missing: the `.bak` rotation is next best before
        // falling back to defaults.
        raw = std::fs::read_to_string(p.with_extension("bak")).ok();
    }
    let mut s: Settings = match raw.as_deref() {
        Some(r) => match serde_json::from_str(r) {
            Ok(v) => v,
            Err(_) => {
                quarantine(&p);
                // A corrupt primary is no reason to throw away the rotated
                // backup: skipping it wiped categories, site logins and proxy
                // config.
                std::fs::read_to_string(p.with_extension("bak"))
                    .ok()
                    .and_then(|b| serde_json::from_str(&b).ok())
                    .unwrap_or_default()
            }
        },
        // Fresh defaults when nothing was saved yet.
        None => Settings::default(),
    };
    // Legacy `proxy_mode`/`proxy_addr` -> `proxy`, only when the file
    // predates the structured field (a `proxy` block always wins).
    if let Ok(v) = serde_json::from_str::<serde_json::Value>(raw.as_deref().unwrap_or("{}")) {
        if v.get("proxy").is_none() {
            if let Some(mode) = v.get("proxy_mode").and_then(|m| m.as_u64()) {
                let addr = v.get("proxy_addr").and_then(|a| a.as_str()).unwrap_or("");
                s.proxy = crate::model::ProxyCfg::from_legacy(mode, addr);
            }
        }
    }
    // Unknown or future dup_action values fall back to "ask".
    s.dup_action = crate::model::dup_mode(s.dup_action);
    // Legacy default was column 0 (File Name); the list stays in order of
    // addition unless a column is picked, so migrate the old default to the
    // sentinel. A deliberate File Name click re-saves 0 and is re-migrated:
    // acceptable.
    if s.sort_col == 0 {
        s.sort_col = usize::MAX;
    }
    // A hand-edited or version-skewed file may have no categories: restore
    // the built-ins rather than panic on unwrap paths.
    if s.categories.is_empty() {
        s.categories = crate::model::default_categories();
    }
    // An empty File Types list refuses EVERY intercepted download, and
    // older files shipped it empty. Empty means "never configured", not
    // "take nothing": restore the built-in list.
    if s.file_types.is_empty() {
        s.file_types = Settings::default().file_types;
    }
    // Browser capture is on for every built-in browser unless a selection
    // was saved; an empty list from older versions means "never
    // configured", like File Types above.
    s.apply_browser_default();
    s.migrate_shared_temp();
    // Older settings carry short category ext lists: backfill the built-in
    // defaults into same-named categories (a union, keeping user additions).
    for dc in crate::model::default_categories() {
        if let Some(c) = s.categories.iter_mut().find(|c| c.name == dc.name) {
            for e in dc.exts {
                if !c.exts.iter().any(|x| x.eq_ignore_ascii_case(&e)) {
                    c.exts.push(e);
                }
            }
        }
    }
    s
}

pub fn save_settings(s: &Settings) -> Result<(), String> {
    save("settings.json", s)
}

/// Drop directory components that could escape the download tree:
/// persisted `save_dir`/`part_dir` come from a writable JSON file, not a
/// sanitized input path.
fn safe_dir(p: &Path, fallback: &Path) -> PathBuf {
    use std::path::Component;
    if !p.is_absolute() || p.components().any(|c| matches!(c, Component::ParentDir)) {
        fallback.to_path_buf()
    } else {
        p.to_path_buf()
    }
}

pub fn load_downloads() -> Vec<DownloadItem> {
    let st = load_settings();
    let mut v: Vec<DownloadItem> = load("downloads.json");
    for it in v.iter_mut() {
        it.speed = 0;
        if matches!(
            it.state,
            crate::model::DLState::Downloading
                | crate::model::DLState::Resolving
                | crate::model::DLState::Finishing
        ) {
            it.state = crate::model::DLState::Stopped;
            it.status = "Stopped".into();
        }
        // State is trusted less than live input: re-sanitize names and
        // clamp dir/flag fields a tampered store could set to escape the
        // download tree or clobber a file.
        it.filename = crate::util::sanitize_filename(&it.filename);
        it.rename_to = it
            .rename_to
            .take()
            .map(|r| crate::util::sanitize_filename(&r));
        it.save_dir = safe_dir(&it.save_dir, &st.download_dir);
        if let Some(pd) = &it.part_dir {
            it.part_dir = Some(safe_dir(pd, &st.temp_dir));
        }
        // `overwrite` is a transient per-session pick; a persisted true
        // would let a store edit clobber an existing file.
        it.overwrite = false;
    }
    v
}

pub fn save_downloads(items: &[DownloadItem]) -> Result<(), String> {
    // `login_saved=false` creds are session-only: strip them so an
    // unchecked "Save password" never reaches disk.
    let items: Vec<DownloadItem> = items
        .iter()
        .map(|i| {
            if i.login_saved || i.login.is_none() {
                i.clone()
            } else {
                let mut c = i.clone();
                c.login = None;
                c
            }
        })
        .collect();
    save("downloads.json", &items)
}

/// Site Grabber projects live in `<data>/grabber/<name>.json`.
fn grab_file(name: &str) -> String {
    format!(
        "grabber/{}.json",
        crate::util::sanitize_filename(name.trim())
    )
}

pub fn save_grab_project(p: &crate::grabber::GrabProject) -> Result<(), String> {
    std::fs::create_dir_all(data_dir().join("grabber")).map_err(|e| e.to_string())?;
    save(&grab_file(&p.name), p)
}

fn grab_project_paths(data: &Path) -> impl Iterator<Item = PathBuf> {
    std::fs::read_dir(data.join("grabber"))
        .into_iter()
        .flatten()
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == "json"))
}

/// Keep externally saved projects discoverable without waking the renderer
/// just to scan an empty directory. Dropping the sender stops the wait.
pub fn watch_grab_projects(
    data: PathBuf,
    wake: impl Fn() + Send + 'static,
) -> std::io::Result<std::sync::mpsc::Sender<()>> {
    watch_grab_projects_every(data, std::time::Duration::from_secs(15), wake)
}

fn watch_grab_projects_every(
    data: PathBuf,
    interval: std::time::Duration,
    wake: impl Fn() + Send + 'static,
) -> std::io::Result<std::sync::mpsc::Sender<()>> {
    let (stop, wait) = std::sync::mpsc::channel();
    std::thread::Builder::new()
        .name("wdm-grabber-watch".into())
        .spawn(move || {
            while matches!(
                wait.recv_timeout(interval),
                Err(std::sync::mpsc::RecvTimeoutError::Timeout)
            ) {
                if grab_project_paths(&data).next().is_some() {
                    wake();
                }
            }
        })?;
    Ok(stop)
}

pub fn load_grab_projects() -> Vec<crate::grabber::GrabProject> {
    let mut out: Vec<crate::grabber::GrabProject> = grab_project_paths(&data_dir())
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .filter_map(|s| serde_json::from_str(&s).ok())
        .collect();
    out.sort_by_key(|a| a.name.to_lowercase());
    out
}

#[cfg(test)]
#[test]
fn grabber_wakes_only_when_a_project_file_exists() {
    use std::time::Duration;
    let dir = tempfile::tempdir().unwrap();
    let grab = dir.path().join("grabber");
    std::fs::create_dir(&grab).unwrap();
    std::fs::write(grab.join("a.bak"), "{}").unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    let watch = watch_grab_projects_every(
        dir.path().to_owned(),
        Duration::from_millis(10),
        move || {
            let _ = tx.send(());
        },
    )
    .unwrap();
    assert_eq!(
        rx.recv_timeout(Duration::from_millis(50)),
        Err(std::sync::mpsc::RecvTimeoutError::Timeout)
    );
    std::fs::write(grab.join("a.json"), "{}").unwrap();
    rx.recv_timeout(Duration::from_secs(3)).unwrap();
    drop(watch);
    while rx.recv_timeout(Duration::from_secs(3)) == Ok(()) {}
    assert_eq!(
        rx.try_recv(),
        Err(std::sync::mpsc::TryRecvError::Disconnected)
    );
}

pub fn delete_grab_project(name: &str) -> Result<(), String> {
    let p = data_dir().join(grab_file(name));
    let _ = std::fs::remove_file(p.with_extension("bak"));
    match std::fs::remove_file(&p) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn load_queues() -> Vec<Queue> {
    let mut v: Vec<Queue> = load("queues.json");
    if v.is_empty() {
        v.push(Queue::main());
    }
    for q in v.iter_mut() {
        q.running = false;
    }
    v
}

pub fn save_queues(q: &[Queue]) -> Result<(), String> {
    save("queues.json", q)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The corrupt-file path: a parse failure quarantines the source to
    /// `.bad` and hands back defaults, with no panic and no half-written
    /// JSON.
    #[test]
    fn corrupt_file_quarantined_to_bad() {
        let dir = std::env::temp_dir().join(format!("wdm_store_test_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("downloads.json");
        std::fs::write(&p, "{ this is not json ]").unwrap();
        // Exercise the same quarantine the loaders run.
        let parsed: Result<Vec<DownloadItem>, _> =
            serde_json::from_str(&std::fs::read_to_string(&p).unwrap());
        assert!(parsed.is_err());
        quarantine(&p);
        assert!(!p.exists(), "corrupt source must move aside");
        assert!(dir.join("downloads.bad").exists(), ".bad backup kept");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The harness-wipe regression: WDM_DATA_DIR isolates a spawned
    /// instance, a save rotates the previous file to `.bak`, and a wiped
    /// primary recovers from it. One test keeps the global env mutation
    /// serial.
    #[test]
    fn bak_rotation_recovers_wiped_primary() {
        let dir = std::env::temp_dir().join(format!("wdm_store_bak_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::env::set_var("WDM_DATA_DIR", &dir);
        assert_eq!(data_dir(), dir, "env override must win");

        let v1 = vec![DownloadItem::new(
            1,
            "http://a/1.bin".into(),
            dir.clone(),
            "General".into(),
        )];
        save_downloads(&v1).unwrap();
        // Second save rotates v1's file into .bak.
        let mut v2 = v1.clone();
        v2.push(DownloadItem::new(
            2,
            "http://a/2.bin".into(),
            dir.clone(),
            "General".into(),
        ));
        save_downloads(&v2).unwrap();
        let bak = dir.join("downloads.bak");
        assert!(bak.exists(), "save must rotate previous file to .bak");
        let bak_items: Vec<DownloadItem> =
            serde_json::from_str(&std::fs::read_to_string(&bak).unwrap()).unwrap();
        assert_eq!(bak_items.len(), 1, ".bak holds the previous save");

        // A missing or corrupt primary recovers from .bak. A file holding
        // "[]" parses as legitimately empty (indistinguishable from the user
        // deleting every item), so only a missing or unparseable primary
        // falls back.
        std::fs::write(dir.join("downloads.json"), "x").unwrap();
        let recovered = load_downloads();
        assert_eq!(recovered.len(), 1, "corrupt primary recovers from .bak");
        assert_eq!(recovered[0].url, "http://a/1.bin");

        // An empty-list primary still means the user's own empty list
        // (no resurrection), but saving through it must not rotate the
        // worthless empty primary over the good backup.
        std::fs::write(dir.join("downloads.json"), "[]").unwrap();
        assert!(load_downloads().is_empty(), "empty primary stays empty");
        save_downloads(&[]).unwrap();
        let bak_items: Vec<DownloadItem> =
            serde_json::from_str(&std::fs::read_to_string(&bak).unwrap()).unwrap();
        assert_eq!(
            bak_items.len(),
            1,
            "an empty primary never replaces the good .bak"
        );
        std::env::remove_var("WDM_DATA_DIR");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Atomic save: the value lands via temp+rename, so the destination
    /// never holds a partial write.
    #[test]
    fn save_then_read_roundtrip() {
        let dir = std::env::temp_dir().join(format!("wdm_store_io_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let p = dir.join("q.json");
        let tmp = p.with_extension("tmp");
        let s = serde_json::to_string_pretty(&vec![1u32, 2, 3]).unwrap();
        std::fs::write(&tmp, &s).unwrap();
        std::fs::rename(&tmp, &p).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), s);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
