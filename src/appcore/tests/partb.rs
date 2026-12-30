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

//! Part B tests: the 25 IPC commands (reply contract pinned), the
//! interception/SSRF/remote_file_ops gates, list import/export, and
//! the view model (filter/sort/rows/find/tree/status). Same harness
//! rules as the parent module — MemPersist, temp dirs, offline URLs.

use super::*;
use crate::appcore::add::parse_drop_urls;
use crate::appcore::ipc::{item_json, queue_json};
use crate::appcore::view::{eta, FileKind, FindOpts, Sel};
use std::collections::HashMap;

// ------------------------------------------------------------ ipc

/// `add` happy path + reply contract; save_dir gate (WDM-007).
#[test]
fn ipc_add_success_queue_and_errors() {
    let dir = tmpdir("ipc1");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![mk_queue(1), mk_queue(2)]);
    r.core.queues[1].name = "Night".into();

    let v = r.core.handle_command(&json!({"cmd": "add"}));
    assert_eq!(v, json!({"ok": false, "err": "empty url"}));

    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://h/x", "dialog": false,
        "save_dir": "C:\\Windows\\Temp"}));
    assert_eq!(v["ok"], false);
    assert_eq!(v["err"], "save_dir outside download roots");

    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://h/x.zip", "start": false,
        "dialog": false, "queue": "night"}));
    assert_eq!(v["ok"], true);
    let id = v["id"].as_u64().unwrap();
    assert_eq!(r.core.item(id).unwrap().queue, Some(2));
    assert!(r.core.queues[1].items.contains(&id));
}

/// Intercepted adds honor dont_take_over sites and file_types takeover.
#[test]
fn ipc_add_intercepted_rules() {
    let dir = tmpdir("ipc2");
    let mut st = mk_settings(&dir);
    st.dont_take_over = vec!["bad.example.com".into(), "*.cdn.evil".into()];
    st.file_types = vec!["zip".into()];
    let mut r = default_rig(st, vec![], vec![]);

    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://bad.example.com/f.zip", "intercepted": true}));
    assert_eq!(
        v,
        json!({"ok": false, "err": "site excluded", "excluded": true})
    );
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://x.cdn.evil/f.zip", "intercepted": true}));
    assert_eq!(v["excluded"], true);

    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://good.com/f.exe", "intercepted": true}));
    assert_eq!(
        v,
        json!({"ok": false, "err": "file type not taken over", "excluded": true})
    );

    // explicit (non-intercepted) add bypasses both gates
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://bad.example.com/f.exe", "start": false, "dialog": false}));
    assert_eq!(v["ok"], true);

    // A download taken with the force key held bypasses them too (it is
    // still an interception: counted, local hosts still asked).
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://bad.example.com/g.exe", "intercepted": true,
        "forced": true, "start": false, "dialog": false}));
    assert_eq!(v["ok"], true, "{v}");
}

/// The capture type check follows the browser's file name, then the MIME
/// type, then the URL: script and extension-less links that serve a listed
/// type are taken over.
#[test]
fn ipc_add_intercepted_judges_browser_name_and_mime() {
    let dir = tmpdir("ipc_mime");
    let mut st = mk_settings(&dir);
    st.file_types = vec!["zip".into(), "pdf".into()];
    st.show_add_dialog = false;
    let mut r = default_rig(st, vec![], vec![]);
    let add = |r: &mut Rig, extra: serde_json::Value| {
        let mut m = json!({"cmd": "add", "url": "http://good.com/download.php?id=7",
            "intercepted": true, "start": false});
        for (k, v) in extra.as_object().unwrap() {
            m[k] = v.clone();
        }
        r.core.handle_command(&m)
    };
    // Browser named it report.zip (Content-Disposition): taken.
    assert_eq!(
        add(&mut r, json!({"filename": "C:\\dl\\report.zip"}))["ok"],
        true
    );
    // No usable name, but the response is a PDF: taken.
    let v = add(
        &mut r,
        json!({"url": "http://cdn.good.com/get?f=1", "mime": "application/pdf"}),
    );
    assert_eq!(v["ok"], true, "{v}");
    // The browser's name wins over the MIME type.
    let v = add(
        &mut r,
        json!({"filename": "page.html", "mime": "application/zip"}),
    );
    assert_eq!(v["excluded"], true, "{v}");
    // Nothing but a script URL: left to the browser.
    assert_eq!(add(&mut r, json!({}))["excluded"], true);
}

/// The quality picked in the browser's stream list rides on the item,
/// so the engine downloads that variant/representation.
#[test]
fn ipc_add_keeps_picked_stream_quality() {
    let dir = tmpdir("ipc_variant");
    let mut st = mk_settings(&dir);
    st.show_add_dialog = false;
    let mut r = default_rig(st, vec![], vec![]);
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "https://cdn.e.com/s/manifest.mpd", "variant": "v720",
        "start": false, "dialog": false}));
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(
        r.core.items.last().unwrap().variant.as_deref(),
        Some("v720")
    );
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "https://cdn.e.com/s/other.m3u8", "variant": "",
        "start": false, "dialog": false}));
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(r.core.items.last().unwrap().variant, None);
}

/// SSRF rule: intercepted + local host forces the dialog even for a quiet
/// add; non-intercepted keeps the caller's choice.
#[test]
fn ipc_add_ssrf_forces_dialog() {
    let dir = tmpdir("ipc3");
    let mut st = mk_settings(&dir);
    st.show_add_dialog = false;
    let mut r = default_rig(st, vec![], vec![]);
    // .zip: a taken-over type. The exclusion checks run BEFORE the
    // local-host dialog force, exactly like the Win32 handler.
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://127.0.0.1:9/internal.zip", "intercepted": true,
        "dialog": false, "start": false}));
    assert_eq!(v, json!({"ok": true, "dialog": true}));
    assert!(r.core.items.is_empty(), "dialog path must not add a row");
    let fx = effects(&mut r);
    assert!(!fx.iter().any(|e| matches!(e, Effect::ShowWindow)));
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::ShowAddDialog(nd) if nd.url.contains("127.0.0.1"))));

    // the same URL non-intercepted → quiet add succeeds
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://127.0.0.1:9/internal.zip", "dialog": false, "start": false}));
    assert_eq!(v["ok"], true);
    assert_eq!(r.core.items.len(), 1);
}

/// dialog:true explicit → ShowAddDialog; dup parked on mode 1 →
/// {"ok":true,"dup":true} even though no row was added.
#[test]
fn ipc_add_dialog_and_dup_reply() {
    let dir = tmpdir("ipc4");
    let mut st = mk_settings(&dir);
    st.dup_action = 1;
    let mut r = default_rig(st, vec![], vec![]);

    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://h/f.zip", "dialog": true}));
    assert_eq!(v, json!({"ok": true, "dialog": true}));
    let fx = effects(&mut r);
    assert!(fx.iter().any(|e| matches!(e, Effect::ShowAddDialog(_))));
    assert!(!fx.iter().any(|e| matches!(e, Effect::ShowWindow)));

    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://h/f.zip", "dialog": false, "start": false}));
    assert_eq!(v["ok"], true);
    let v = r.core.handle_command(&json!({
        "cmd": "add", "url": "http://h/f.zip", "dialog": false, "start": false}));
    assert_eq!(v, json!({"ok": true, "dup": true}));
    assert_eq!(r.core.items.len(), 1);
    assert!(effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::DupPrompt { .. })));
}

/// add_batch → same queue for all + 5000 cap; import dedups against
/// the list AND intra-batch; both inside one save.
#[test]
fn ipc_add_batch_and_import() {
    let dir = tmpdir("ipc5");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![mk_queue(1), mk_queue(2)]);

    let v = r.core.handle_command(&json!({
        "cmd": "add_batch", "queue": 2,
        "urls": ["http://h/1.zip", "http://h/2.zip", "http://h/1.zip"]}));
    assert_eq!(v["ok"], true);
    // add_batch does NOT dedup (that's import's job) — dup policy
    // "ask" inside a batch degrades to a numbered add.
    assert_eq!(v["ids"].as_array().unwrap().len(), 3);
    assert!(r.core.items.iter().all(|i| i.queue == Some(2)));

    let n0 = r.core.items.len();
    let v = r.core.handle_command(&json!({
        "cmd": "import",
        "urls": ["http://h/1.zip", "http://h/new1", "http://h/new1", "ftp://h/ftp", "mmsh://h/media", "file://h/ignored", "http://h/new2"]}));
    let ids = v["ids"].as_array().unwrap();
    assert_eq!(
        ids.len(),
        4,
        "import accepts supported transports and drops duplicates and file URLs"
    );
    assert_eq!(r.core.items.len(), n0 + 4);

    // cap: >5000 urls in one import yields at most 5000 attempts.
    // url_index keeps find_duplicate O(1) per add — the O(n^2) scan
    // this used to do took ~60 s in debug builds (WDM-H2b).
    let big: Vec<String> = (0..6000).map(|i| format!("http://h/big{i}")).collect();
    let t0 = std::time::Instant::now();
    let v = r
        .core
        .handle_command(&json!({"cmd": "import", "urls": big}));
    let elapsed = t0.elapsed();
    assert!(v["ids"].as_array().unwrap().len() <= 5000);
    assert!(
        elapsed < std::time::Duration::from_secs(10),
        "6k-URL import took {:?} — url_index regression",
        elapsed
    );
}

#[test]
fn ipc_grab_list_show_exit_unknown() {
    let dir = tmpdir("ipc6");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![]);

    let v = r
        .core
        .handle_command(&json!({"cmd": "grab_list", "urls": []}));
    assert_eq!(v, json!({"ok": false, "err": "no urls"}));

    let v = r.core.handle_command(&json!({
        "cmd": "grab_list", "urls": ["http://h/a", "http://h/b"], "page": "http://p/"}));
    assert_eq!(v, json!({"ok": true, "count": 2}));
    let fx = effects(&mut r);
    assert!(!fx.iter().any(|e| matches!(e, Effect::ShowWindow)));
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::ShowGrabList { urls, page, .. } if urls.len() == 2 && page.as_deref() == Some("http://p/")
    )));

    let v = r.core.handle_command(&json!({"cmd": "show"}));
    assert_eq!(v, json!({"ok": true}));
    assert!(effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::ShowWindow)));

    let v = r.core.handle_command(&json!({"cmd": "unknown_xyz"}));
    assert_eq!(v, json!({"ok": false, "err": "unknown cmd"}));

    let v = r.core.handle_command(&json!({"cmd": "exit"}));
    assert_eq!(v, json!({"ok": true}));
    assert!(effects(&mut r).iter().any(|e| matches!(e, Effect::Exit)));
}

#[test]
fn ipc_list_info_lifecycle() {
    let dir = tmpdir("ipc7");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a.zip", &dir);
    a.state = DLState::Complete;
    let b = mk_item(2, "http://h/b.zip", &dir);
    let mut r = default_rig(st, vec![a, b], vec![]);

    let v = r.core.handle_command(&json!({"cmd": "list"}));
    assert_eq!(v["count"], 2);
    let v = r
        .core
        .handle_command(&json!({"cmd": "list", "state": "complete"}));
    assert_eq!(v["count"], 1);
    assert_eq!(v["items"][0]["state"], "Complete");

    let v = r.core.handle_command(&json!({"cmd": "info", "id": 1}));
    assert_eq!(v["ok"], true);
    assert_eq!(v["item"]["id"], 1);
    let v = r.core.handle_command(&json!({"cmd": "info", "id": 99}));
    assert_eq!(v, json!({"ok": false, "err": "no such download"}));

    for cmd in ["start", "resume", "pause", "stop"] {
        let v = r.core.handle_command(&json!({"cmd": cmd, "id": 99}));
        assert_eq!(v, json!({"ok": false, "err": "no such download"}), "{cmd}");
        let v = r.core.handle_command(&json!({"cmd": cmd, "id": 2}));
        assert_eq!(v, json!({"ok": true, "id": 2}), "{cmd}");
    }
    // resume made it Resolving; stop put it back
    assert_eq!(r.core.item(2).unwrap().state, DLState::Stopped);
}

/// remote_file_ops gates: open/open_folder/remove+delete_file refuse
/// without consent; open also requires the download be Complete.
#[test]
fn ipc_remote_file_ops_gates() {
    let dir = tmpdir("ipc8");
    let st = mk_settings(&dir); // remote_file_ops defaults false
    let mut it = mk_item(1, "http://h/f.bin", &dir);
    it.state = DLState::Complete;
    let mut r = default_rig(st, vec![it], vec![]);

    for cmd in ["open", "open_folder"] {
        let v = r.core.handle_command(&json!({"cmd": cmd, "id": 1}));
        assert_eq!(
            v,
            json!({"ok": false, "err": "remote file ops disabled"}),
            "{cmd}"
        );
    }
    let v = r
        .core
        .handle_command(&json!({"cmd": "remove", "id": 1, "delete_file": true}));
    assert_eq!(v, json!({"ok": false, "err": "remote file ops disabled"}));

    // consent on: open works only for Complete; open_folder any state
    r.core.settings.remote_file_ops = true;
    let v = r.core.handle_command(&json!({"cmd": "open", "id": 1}));
    assert_eq!(v, json!({"ok": true, "id": 1}));
    assert!(r
        .platform
        .recorded()
        .iter()
        .any(|c| c.starts_with("open_path:")));

    r.core.items[0].state = DLState::Stopped;
    let v = r.core.handle_command(&json!({"cmd": "open", "id": 1}));
    assert_eq!(v, json!({"ok": false, "err": "download not complete"}));
    let v = r
        .core
        .handle_command(&json!({"cmd": "open_folder", "id": 1}));
    assert_eq!(v, json!({"ok": true, "id": 1}));
    let v = r.core.handle_command(&json!({"cmd": "open", "id": 99}));
    assert_eq!(v, json!({"ok": false, "err": "no such download"}));

    let v = r
        .core
        .handle_command(&json!({"cmd": "remove", "id": 1, "delete_file": true}));
    assert_eq!(v, json!({"ok": true, "removed": 1}));
    let v = r.core.handle_command(&json!({"cmd": "remove"}));
    assert_eq!(v, json!({"ok": false, "err": "no ids"}));
}

#[test]
fn ipc_queues_and_assign() {
    let dir = tmpdir("ipc9");
    let st = mk_settings(&dir);
    let it = mk_item(1, "http://h/x", &dir);
    let mut r = default_rig(st, vec![it], vec![mk_queue(1), mk_queue(2)]);

    let v = r.core.handle_command(&json!({"cmd": "queues"}));
    assert_eq!(v["queues"].as_array().unwrap().len(), 2);
    assert_eq!(v["queues"][0]["id"], 1);

    let v = r
        .core
        .handle_command(&json!({"cmd": "queue_start", "id": 99}));
    assert_eq!(v, json!({"ok": false, "err": "no such queue"}));
    let v = r
        .core
        .handle_command(&json!({"cmd": "queue_start", "id": 1}));
    assert_eq!(v, json!({"ok": true, "id": 1}));
    assert!(r.core.queues[0].running);

    let v = r
        .core
        .handle_command(&json!({"cmd": "queue_stop", "id": 1}));
    assert_eq!(v, json!({"ok": true, "id": 1}));
    assert!(!r.core.queues[0].running);

    let v = r
        .core
        .handle_command(&json!({"cmd": "queue_assign", "ids": [1], "queue": 99}));
    assert_eq!(v, json!({"ok": false, "err": "bad ids or queue"}));
    let v = r
        .core
        .handle_command(&json!({"cmd": "queue_assign", "id": 1, "queue": 2}));
    assert_eq!(v, json!({"ok": true, "queue": 2, "ids": [1]}));
    assert_eq!(r.core.item(1).unwrap().queue, Some(2));
}

#[test]
fn ipc_stats_settings_rules_limits() {
    let dir = tmpdir("ipc10");
    let mut st = mk_settings(&dir);
    st.speed_limit_kbs = 100;
    st.limiter_on = false;
    let mut it = mk_item(1, "http://h/x", &dir);
    it.state = DLState::Downloading;
    it.speed = 2048;
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.sound_plays = 3;
    r.core.notify_count = 2;

    let v = r.core.handle_command(&json!({"cmd": "stats"}));
    assert_eq!(v["ok"], true);
    assert_eq!(v["total_items"], 1);
    assert_eq!(v["by_state"]["Downloading"], 1);
    assert_eq!(v["active_speed"], 2048);
    assert_eq!(v["notify_balloons"], 2);
    assert_eq!(v["sound_plays"], 3);

    let v = r.core.handle_command(&json!({"cmd": "settings"}));
    assert_eq!(v["ok"], true);
    assert_eq!(v["speed_limit_kbs"], 100);
    assert_eq!(
        v["max_conn_per_server"],
        r.core.settings.max_conn_per_server
    );

    let v = r.core.handle_command(&json!({"cmd": "rules"}));
    assert_eq!(v["ok"], true);
    assert_eq!(v["types"], r.core.settings.file_types.join(" "));
    assert_eq!(v["min_kb"], r.core.settings.min_capture_kb);
    assert_eq!(v["capture"], !r.core.settings.browsers.is_empty());
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));

    let v = r
        .core
        .handle_command(&json!({"cmd": "item_limit", "id": 99}));
    assert_eq!(v, json!({"ok": false, "err": "no such download"}));
    let v = r
        .core
        .handle_command(&json!({"cmd": "item_limit", "id": 1, "kbs": 64}));
    assert_eq!(v, json!({"ok": true, "id": 1, "speed_limit_kbs": 64}));
    assert_eq!(r.core.item(1).unwrap().speed_limit_kbs, Some(64));

    let v = r
        .core
        .handle_command(&json!({"cmd": "set_limit", "kbs": 512, "on": true}));
    assert_eq!(
        v,
        json!({"ok": true, "speed_limit_kbs": 512, "limiter_on": true})
    );
    assert_eq!(r.core.settings.speed_limit_kbs, 512);
    assert!(r.core.settings.limiter_on);

    for cmd in ["drop_info", "drop_sim"] {
        let v = r.core.handle_command(&json!({"cmd": cmd}));
        assert_eq!(v, json!({"ok": false, "err": "unavailable"}), "{cmd}");
    }
}

/// item_json / queue_json contract — key set + cookie secrecy.
#[test]
fn ipc_item_json_queue_json_shape() {
    let dir = tmpdir("ipc11");
    let mut it = mk_item(7, "http://h/f.zip", &dir);
    it.cookies = Some("secret".into());
    it.total = Some(200);
    it.downloaded = 50;
    let v = item_json(&it);
    assert_eq!(v["id"], 7);
    assert_eq!(v["percent"], 25);
    assert_eq!(v["cookies"], true, "presence flag, not the jar");
    assert!(v.get("cookie_jar").is_none());
    for k in [
        "url",
        "filename",
        "disk_filename",
        "save_dir",
        "save_path",
        "state",
        "status",
        "speed",
        "resumable",
        "overwrite",
        "segments",
        "queue",
        "referer",
        "parent_page",
        "checksum",
        "added",
        "last_try",
        "tries",
    ] {
        assert!(v.get(k).is_some(), "missing key {k}");
    }
    let mut q = mk_queue(3);
    q.running = true;
    q.every_hours = 4;
    let v = queue_json(&q);
    assert_eq!(v["id"], 3);
    assert_eq!(v["running"], true);
    assert_eq!(v["every_hours"], 4);
}

// ------------------------------------------------------------ lists

/// Ported app.rs test — drop-target parser.
#[test]
fn parse_drop_urls_cases() {
    assert_eq!(
        parse_drop_urls("[InternetShortcut]\nURL=https://a.b/f.zip\nIconFile=x.ico"),
        vec!["https://a.b/f.zip"]
    );
    assert_eq!(
        parse_drop_urls("see https://x/1\nnot-a-link\nftp://f/z\n  http://y/2  "),
        vec!["https://x/1", "ftp://f/z", "http://y/2"]
    );
    assert!(parse_drop_urls("hello\nworld").is_empty());
    assert_eq!(
        parse_drop_urls(
            "RTMP://video/app/key rtmpte://video/app/key mmsh://media/show file://host/a rtmpt://"
        ),
        vec![
            "RTMP://video/app/key",
            "rtmpte://video/app/key",
            "mmsh://media/show"
        ]
    );
    assert_eq!(
        parse_drop_urls("get (https://x/1), then https://y/2;"),
        vec!["https://x/1", "https://y/2"]
    );
    let big = (0..150)
        .map(|i| format!("https://h/{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    assert_eq!(parse_drop_urls(&big).len(), 100);
}

/// Ported app.rs test — the dedup gate imports share.
#[test]
fn import_seen_set_dedups() {
    let items = [
        DownloadItem::new(
            1,
            "http://EXAMPLE.com:80/a.zip".into(),
            PathBuf::from("d"),
            "General".into(),
        ),
        DownloadItem::new(
            2,
            "https://b.org/f.bin".into(),
            PathBuf::from("d"),
            "General".into(),
        ),
    ];
    let mut seen: std::collections::HashSet<String> = items
        .iter()
        .map(|x| crate::util::normalize_url(&x.url))
        .collect();
    assert!(!seen.insert(crate::util::normalize_url("http://example.com/a.zip#frag")));
    assert!(!seen.insert(crate::util::normalize_url("HTTPS://b.org:443/f.bin")));
    assert!(seen.insert(crate::util::normalize_url("https://c.net/new")));
    assert!(!seen.insert(crate::util::normalize_url("https://c.net/new")));
    assert!(seen.insert(crate::util::normalize_url("http://example.com/a.zip?x=1")));
}

/// Ported app.rs test — row→item HashMap probe beats linear find.
#[test]
fn perf_row_lookup_500() {
    let items: Vec<DownloadItem> = (1..=500u64)
        .map(|i| {
            let mut it = DownloadItem::new(
                i,
                format!("https://cdn.example.com/f{i}.bin"),
                PathBuf::from("d"),
                "General".into(),
            );
            it.state = DLState::Downloading;
            it.downloaded = i;
            it
        })
        .collect();
    let rows: Vec<u64> = items.iter().map(|i| i.id).collect();

    let mut acc = 0u64;
    let t0 = Instant::now();
    for _ in 0..16 {
        for id in &rows {
            if let Some(it) = items.iter().find(|i| i.id == *id) {
                acc += it.downloaded;
            }
        }
    }
    let linear = t0.elapsed();

    let by_id: HashMap<u64, &DownloadItem> = items.iter().map(|i| (i.id, i)).collect();
    let t0 = Instant::now();
    for _ in 0..16 {
        for id in &rows {
            if let Some(it) = by_id.get(id) {
                acc += it.downloaded;
            }
        }
    }
    let mapped = t0.elapsed();
    eprintln!(
        "perf row-lookup n=500: linear {:?} vs map {:?}",
        linear, mapped
    );
    assert_eq!(acc, 32 * (1..=500u64).sum::<u64>());
    assert!(
        mapped <= linear,
        "map {mapped:?} slower than linear {linear:?}"
    );
}

/// add_urls_from_text dedups + queues; export/import round-trip
/// (ef2 record order + bare-URL mode).
#[test]
fn lists_add_export_import_roundtrip() {
    let dir = tmpdir("lists");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![mk_queue(1)]);

    let n = r
        .core
        .add_urls_from_text("a https://h/1.zip b\nURL=https://h/2.zip\nhttps://h/1.zip");
    assert_eq!(n, 2, "intra-text dup skipped");
    assert!(r.core.items.iter().all(|i| i.queue == Some(1)));

    // plain export = bare urls
    let txt = r.core.export_text(false);
    assert_eq!(txt, "https://h/1.zip\nhttps://h/2.zip\n");

    let ef2 = r.core.export_text(true);
    assert!(ef2.starts_with("<\r\nhttps://h/1.zip\r\n"));
    assert_eq!(ef2.matches(">\r\n").count(), 2);

    let mut r2 = default_rig(mk_settings(&tmpdir("lists2")), vec![], vec![mk_queue(1)]);
    assert_eq!(r2.core.import_text(&txt, false), 2);
    assert_eq!(r2.core.import_text(&txt, false), 0);

    let mut r3 = default_rig(mk_settings(&tmpdir("lists3")), vec![], vec![mk_queue(1)]);
    assert_eq!(r3.core.import_text(&ef2, true), 2);
}

// ------------------------------------------------------------ view

/// Filtering for every Sel variant.
#[test]
fn view_item_visible_all_sel_variants() {
    let dir = tmpdir("vsel");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a.zip", &dir);
    a.category = "Compressed".into();
    a.state = DLState::Complete;
    let mut b = mk_item(2, "http://h/b.zip", &dir);
    b.category = "Compressed".into();
    let mut c = mk_item(3, "http://h/c.exe", &dir);
    c.queue = Some(1);
    let r = default_rig(st, vec![a, b, c], vec![mk_queue(1)]);
    let core = &r.core;
    let cat_idx = core
        .settings
        .categories
        .iter()
        .position(|x| x.name == "Compressed")
        .unwrap();

    assert_eq!(core.visible_items(Sel::All).len(), 3);
    assert_eq!(core.visible_items(Sel::Unfinished).len(), 2);
    assert_eq!(core.visible_items(Sel::Finished).len(), 1);
    assert_eq!(core.visible_items(Sel::AllCat(cat_idx)).len(), 2);
    assert_eq!(core.visible_items(Sel::UnfCat(cat_idx)).len(), 1);
    assert_eq!(core.visible_items(Sel::FinCat(cat_idx)).len(), 1);
    // a different category → those items invisible
    let other = (cat_idx + 1) % core.settings.categories.len();
    assert_eq!(core.visible_items(Sel::AllCat(other)).len(), 0);
    // out-of-range category index → cat_match unwrap_or(true) shows all
    assert_eq!(core.visible_items(Sel::AllCat(99)).len(), 3);
    assert_eq!(core.visible_items(Sel::Queue(1)).len(), 1);
    assert_eq!(core.visible_items(Sel::Queue(2)).len(), 0);
    assert_eq!(core.visible_items(Sel::Grabber).len(), 0);
}

/// Sorting for every column — descending must invert ascending.
#[test]
fn view_sorting_every_column() {
    let dir = tmpdir("vsort");
    let st = mk_settings(&dir);
    let mut items = vec![
        mk_item(1, "http://h/b.zip", &dir),
        mk_item(2, "http://h/a.exe", &dir),
        mk_item(3, "http://h/c.pdf", &dir),
    ];
    items[0].total = Some(9);
    items[1].total = Some(1);
    items[2].total = Some(5);
    items[0].status = "b".into();
    items[1].status = "a".into();
    items[2].status = "c".into();
    items[0].desc = "z".into();
    items[1].desc = "x".into();
    items[2].desc = "y".into();
    items[0].added = 3;
    items[1].added = 1;
    items[2].added = 2;
    items[0].queue = Some(2);
    items[2].queue = Some(1);
    items[0].save_dir = dir.join("c");
    items[1].save_dir = dir.join("a");
    items[2].save_dir = dir.join("b");
    items[0].last_try = Some(3);
    items[1].last_try = Some(1);
    items[2].last_try = Some(2);
    items[0].referer = Some("r3".into());
    items[1].referer = Some("r1".into());
    items[2].referer = Some("r2".into());
    items[0].parent_page = Some("p3".into());
    items[1].parent_page = Some("p1".into());
    items[2].parent_page = Some("p2".into());
    // col 4 sorts by eta — only live for Downloading items with a
    // speed, so give each a distinct speed (etas: 9, 0, 1 sec).
    for (i, it) in items.iter_mut().enumerate() {
        it.state = DLState::Downloading;
        it.speed = (i + 1) as u64;
    }
    let mut r = default_rig(st, items, vec![]);

    for col in 0..=11usize {
        r.core.settings.sort_col = col;
        r.core.settings.sort_asc = true;
        let asc: Vec<u64> = r
            .core
            .visible_items(Sel::All)
            .iter()
            .map(|i| i.id)
            .collect();
        r.core.settings.sort_asc = false;
        let desc: Vec<u64> = r
            .core
            .visible_items(Sel::All)
            .iter()
            .map(|i| i.id)
            .collect();
        let mut rev = asc.clone();
        rev.reverse();
        assert_eq!(desc, rev, "col {col} desc must invert asc");
    }
    r.core.settings.sort_asc = true;
    r.core.settings.sort_col = 2; // size
    assert_eq!(
        r.core
            .visible_items(Sel::All)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![2, 3, 1]
    );
    r.core.settings.sort_col = 0; // name
    assert_eq!(
        r.core
            .visible_items(Sel::All)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![2, 1, 3],
        "name sort: a.exe < b.zip < c.pdf"
    );
    r.core.settings.sort_col = usize::MAX; // added
    assert_eq!(
        r.core
            .visible_items(Sel::All)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![2, 3, 1]
    );
    r.core.settings.sort_col = 1; // queue membership
    assert_eq!(
        r.core
            .visible_items(Sel::All)
            .iter()
            .map(|i| i.id)
            .collect::<Vec<_>>(),
        vec![2, 3, 1],
        "queue sort: none < 1 < 2 (Option ordering)"
    );
}

/// row_texts golden strings for a fixed item (offset 0 → UTC==local).
#[test]
fn view_row_texts_golden() {
    let dir = tmpdir("vrow");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/report.pdf", &dir);
    it.filename = "report.pdf".into();
    it.total = Some(1048576);
    it.downloaded = 524288;
    it.state = DLState::Downloading;
    it.speed = 65536;
    it.last_try = Some(1_700_000_000);
    it.added = 1_699_000_000;
    it.desc = "quarterly".into();
    it.referer = Some("http://ref/".into());
    it.parent_page = Some("http://page/".into());
    it.queue = Some(1);
    let r = default_rig(st, vec![it], vec![]);
    let t = r.core.row_texts(r.core.item(1).unwrap());
    assert_eq!(
        t,
        vec![
            "report.pdf",
            "Q",
            "1.00 MB",
            "50% Downloading (512.0 KB of 1.00 MB)",
            "8 sec",
            "64.0 KB/sec",
            "Nov 14 2023 22:13",
            "quarterly",
            "Nov 3 2023 08:26",
            dir.to_string_lossy().as_ref(),
            "http://ref/",
            "http://page/",
        ]
    );
    // stopped item → plain status, no eta/rate, no Q mark
    let mut it = mk_item(2, "http://h/x", &dir);
    it.filename = "x.bin".into();
    it.state = DLState::Stopped;
    it.status = "Stopped".into();
    let r2 = default_rig(mk_settings(&tmpdir("vrow2")), vec![it], vec![]);
    let t = r2.core.row_texts(r2.core.item(2).unwrap());
    assert_eq!(t[3], "Stopped");
    assert_eq!(t[4], "");
    assert_eq!(t[5], "");
    assert_eq!(t[1], "");
}

/// fmt_dt local-time offsets: +05:30 and -10:00 plus day boundaries.
#[test]
fn view_fmt_dt_offsets_and_boundary() {
    let dir = tmpdir("vdt");
    let ts = 1_700_000_000u64; // 2023-11-14 22:13:20 UTC
    let r = rig(
        mk_settings(&dir),
        vec![],
        vec![],
        0,
        Arc::new(MemPersist::new()),
    );
    assert_eq!(r.core.fmt_dt(ts), "Nov 14 2023 22:13");
    // +05:30 spills into the next day
    let r = rig(
        mk_settings(&dir),
        vec![],
        vec![],
        19800,
        Arc::new(MemPersist::new()),
    );
    assert_eq!(r.core.fmt_dt(ts), "Nov 15 2023 03:43");
    // -10:00 stays on the same day
    let r = rig(
        mk_settings(&dir),
        vec![],
        vec![],
        -36000,
        Arc::new(MemPersist::new()),
    );
    assert_eq!(r.core.fmt_dt(ts), "Nov 14 2023 12:13");
    // 23:13 UTC +05:30 → next day again
    let r = rig(
        mk_settings(&dir),
        vec![],
        vec![],
        19800,
        Arc::new(MemPersist::new()),
    );
    assert_eq!(r.core.fmt_dt(ts + 3600), "Nov 15 2023 04:43");
    // 02:13 UTC -10:00 pulls back into the previous day
    let r = rig(
        mk_settings(&dir),
        vec![],
        vec![],
        -36000,
        Arc::new(MemPersist::new()),
    );
    assert_eq!(r.core.fmt_dt(ts - 72000), "Nov 13 2023 16:13");
}

/// tree_model shape + counts + running label.
#[test]
fn view_tree_model_counts_and_labels() {
    let dir = tmpdir("vtree");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a.zip", &dir);
    a.state = DLState::Complete;
    let mut b = mk_item(2, "http://h/b.zip", &dir);
    b.queue = Some(2);
    let mut q = mk_queue(2);
    q.items = vec![2];
    q.running = true;
    let r = default_rig(st, vec![a, b], vec![mk_queue(1), q]);
    let t = r.core.tree_model();
    assert_eq!(t.len(), 5);
    assert_eq!(t[0].label, "All Downloads");
    assert_eq!(t[0].count, 2);
    assert_eq!(t[0].children.len(), r.core.settings.categories.len() - 1);
    assert!(t[0].children.iter().all(|c| c.label != "General"));
    assert_eq!(t[1].label, "Unfinished");
    assert_eq!(t[1].count, 1);
    assert_eq!(t[2].label, "Finished");
    assert_eq!(t[2].count, 1);
    assert_eq!(t[3].label, "Grabber projects");
    assert_eq!(t[3].sel, Some(Sel::Grabber));
    assert_eq!(t[3].children[0].label, "No grabber projects");
    assert_eq!(t[4].label, "Queues");
    assert_eq!(t[4].children.len(), 2);
    assert_eq!(t[4].children[1].label, "q2 (running)");
    assert_eq!(t[4].children[1].count, 1);
    assert_eq!(t[4].children[1].sel, Some(Sel::Queue(2)));
}

/// status_text four fields + tray_caption.
#[test]
fn view_status_text_and_tray_caption() {
    let dir = tmpdir("vstat");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a", &dir);
    a.state = DLState::Downloading;
    a.speed = 1024;
    let mut q = mk_queue(1);
    q.at = Some(9999999999);
    let mut r = default_rig(st, vec![a], vec![q]);
    let s = r.core.status_text(Sel::Unfinished);
    assert_eq!(s[0], "Unfinished - 1 download(s)");
    assert_eq!(s[1], "Scheduler: armed");
    assert_eq!(s[2], "Total: 1");
    assert_eq!(s[3], "1.0 KB/sec | Done: 0");

    r.core.queues[0].running = true;
    assert_eq!(r.core.status_text(Sel::All)[1], "Queue: running");
    r.core.queues[0].running = false;
    r.core.queues[0].at = None;
    assert_eq!(r.core.status_text(Sel::All)[1], "Scheduler: off");

    r.core.window_visible = true;
    assert_eq!(r.core.tray_caption(), "Hide WDM");
    r.core.window_visible = false;
    assert_eq!(r.core.tray_caption(), "Show WDM");
}

/// find options: case fold, whole-word, scope fields, next-after-id.
#[test]
fn view_find_options() {
    let dir = tmpdir("vfind");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/Alpha.zip", &dir);
    a.filename = "Alpha.zip".into();
    a.desc = "nightly build".into();
    a.referer = Some("http://site-x/".into());
    a.state = DLState::Complete;
    let mut b = mk_item(2, "http://h/beta.zip", &dir);
    b.filename = "beta.zip".into();
    let r = default_rig(st, vec![a, b], vec![]);
    let o = FindOpts::default();

    // case-insensitive substring across name/desc/site
    assert_eq!(r.core.find_first(Sel::All, "alpha", &o), Some(1));
    assert_eq!(r.core.find_first(Sel::All, "nightly", &o), Some(1));
    assert_eq!(r.core.find_first(Sel::All, "site-x", &o), Some(1));
    // name-only scope: desc hit excluded
    let o_name = FindOpts {
        name: true,
        desc: false,
        site: false,
        case: false,
        whole: false,
    };
    assert_eq!(r.core.find_first(Sel::All, "nightly", &o_name), None);
    // case-sensitive: "alpha" misses "Alpha.zip"
    let o_case = FindOpts {
        case: true,
        ..Default::default()
    };
    assert_eq!(r.core.find_first(Sel::All, "alpha", &o_case), None);
    assert_eq!(r.core.find_first(Sel::All, "Alpha", &o_case), Some(1));
    // whole-word = trimmed equals
    let o_whole = FindOpts {
        whole: true,
        ..Default::default()
    };
    assert_eq!(r.core.find_first(Sel::All, "Alpha.zip", &o_whole), Some(1));
    assert_eq!(r.core.find_first(Sel::All, "Alpha", &o_whole), None);
    // next-after walks the list in order
    assert_eq!(r.core.find_next(Sel::All, Some(1), "zip", &o), Some(2));
    assert_eq!(r.core.find_next(Sel::All, Some(2), "zip", &o), None);
    assert_eq!(r.core.find_next(Sel::All, None, "zip", &o), Some(1));
    assert_eq!(r.core.find_next(Sel::All, None, "", &o), None);
    // the find scans the VISIBLE rows — item 1 is Complete, so the
    // Unfinished view only sees item 2
    assert_eq!(r.core.find_first(Sel::Unfinished, "zip", &o), Some(2));
    assert_eq!(r.core.find_first(Sel::Finished, "zip", &o), Some(1));
}

/// FileKind index map + eta.
#[test]
fn view_filekind_and_eta() {
    let dir = tmpdir("vfk");
    let mut it = mk_item(1, "http://h/f.zip", &dir);
    it.filename = "f.zip".into();
    assert_eq!(FileKind::of(&it).index(), 2);
    it.filename = "f.pdf".into();
    assert_eq!(FileKind::of(&it).index(), 1);
    it.filename = "f.mp3".into();
    assert_eq!(FileKind::of(&it).index(), 4);
    it.filename = "f.exe".into();
    assert_eq!(FileKind::of(&it).index(), 3);
    it.filename = "f.mp4".into();
    assert_eq!(FileKind::of(&it).index(), 5);
    it.filename = "f.png".into();
    assert_eq!(FileKind::of(&it).index(), 6);
    it.filename = "f.xyz".into();
    assert_eq!(FileKind::of(&it).index(), 0);

    // eta only while downloading with a known total+speed
    it.state = DLState::Downloading;
    it.total = Some(1000);
    it.downloaded = 200;
    it.speed = 100;
    assert_eq!(eta(&it), 8);
    it.state = DLState::Stopped;
    assert_eq!(eta(&it), u64::MAX);
}

#[test]
fn file_drops_read_windows_shortcuts_and_macos_xml_bookmarks() {
    let dir = tempfile::tempdir().unwrap();
    let shortcut = dir.path().join("download.url");
    let mut bytes = vec![0xff, 0xfe];
    for ch in "[InternetShortcut]\nURL=https://host/file.zip".encode_utf16() {
        bytes.extend(ch.to_le_bytes());
    }
    std::fs::write(&shortcut, bytes).unwrap();
    let bookmark = dir.path().join("video.webloc");
    std::fs::write(&bookmark,r#"<?xml version="1.0"?><!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd"><plist version="1.0"><dict><key>URL</key><string>rtmp://video/app/id?a=1&amp;b=2</string></dict></plist>"#).unwrap();
    let st = mk_settings(dir.path());
    let mut rig = default_rig(st, vec![], vec![mk_queue(1)]);
    rig.core.add_urls_from_files(&[shortcut, bookmark]);
    assert_eq!(
        rig.core
            .items
            .iter()
            .map(|i| i.url.as_str())
            .collect::<Vec<_>>(),
        ["https://host/file.zip", "rtmp://video/app/id?a=1&b=2"]
    );
}

#[test]
fn editing_a_captured_url_starts_a_fresh_request() {
    let request = crate::appcore::NewDownload {
        url: "https://a.example/file?id=1".into(),
        ..Default::default()
    };
    assert!(request
        .captured_for(" https://a.example/file?id=1 ")
        .is_some());
    for edited in [
        "http://a.example/file?id=1",
        "https://other.example/file?id=1",
        "https://a.example/file?id=2",
    ] {
        assert!(request.captured_for(edited).is_none());
    }
}

#[test]
fn desktop_language_persists_and_older_settings_default_to_english() {
    use crate::model::DesktopLanguage;
    let dir = tempfile::tempdir().unwrap();
    let st = mk_settings(dir.path());
    let mut rig = default_rig(st, vec![], vec![mk_queue(1)]);
    for (language, tag) in [
        (DesktopLanguage::Spanish, "es"),
        (DesktopLanguage::French, "fr"),
        (DesktopLanguage::German, "de"),
        (DesktopLanguage::Italian, "it"),
        (DesktopLanguage::Dutch, "nl"),
        (DesktopLanguage::BrazilianPortuguese, "pt-BR"),
        (DesktopLanguage::English, "en"),
    ] {
        rig.core.set_desktop_language(language);
        let saved = rig.persist.settings.lock().unwrap().last().unwrap().clone();
        let value = serde_json::to_value(saved).unwrap();
        assert_eq!(value["desktop_language"], tag);
        assert_eq!(
            serde_json::from_value::<Settings>(value)
                .unwrap()
                .desktop_language,
            language
        );
    }
    let mut value = serde_json::to_value(&rig.core.settings).unwrap();
    value["desktop_language"] = serde_json::json!("unrecognized");
    assert_eq!(
        serde_json::from_value::<Settings>(value.clone())
            .unwrap()
            .desktop_language,
        DesktopLanguage::English
    );
    value.as_object_mut().unwrap().remove("desktop_language");
    assert_eq!(
        serde_json::from_value::<Settings>(value)
            .unwrap()
            .desktop_language,
        DesktopLanguage::English
    );
}

#[test]
fn toolbar_skin_persists_without_reordering_or_showing_buttons() {
    use crate::model::ToolbarSkin;
    let dir = tempfile::tempdir().unwrap();
    let mut settings = mk_settings(dir.path());
    settings.toolbar_order = vec![3, 2, 1, 0];
    settings.toolbar_show = vec![false, true, true, false];
    let mut rig = default_rig(settings.clone(), vec![], vec![mk_queue(1)]);
    rig.core.set_toolbar_skin(ToolbarSkin::HighContrast);
    rig.core.set_toolbar_skin(ToolbarSkin::HighContrast);
    let saved = rig.persist.settings.lock().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].toolbar_skin, ToolbarSkin::HighContrast);
    assert_eq!(saved[0].toolbar_order, settings.toolbar_order);
    assert_eq!(saved[0].toolbar_show, settings.toolbar_show);
    let loaded: Settings =
        serde_json::from_value(serde_json::to_value(&saved[0]).unwrap()).unwrap();
    assert_eq!(loaded.toolbar_skin, ToolbarSkin::HighContrast);
}

#[test]
fn reduce_motion_persists_and_defaults_off_for_old_settings() {
    let dir = tempfile::tempdir().unwrap();
    let mut rig = default_rig(mk_settings(dir.path()), vec![], vec![mk_queue(1)]);
    assert!(!rig.core.settings.reduce_motion);
    rig.core.set_reduce_motion(true);
    rig.core.set_reduce_motion(true);
    let saved = rig.persist.settings.lock().unwrap();
    assert_eq!(saved.len(), 1);
    assert!(saved[0].reduce_motion);
    let value = serde_json::to_value(&saved[0]).unwrap();
    let loaded: Settings = serde_json::from_value(value.clone()).unwrap();
    assert!(loaded.reduce_motion);
    let mut old = value;
    old.as_object_mut().unwrap().remove("reduce_motion");
    let loaded: Settings = serde_json::from_value(old).unwrap();
    assert!(!loaded.reduce_motion);
}

#[test]
fn desktop_theme_migrates_old_settings_and_saves_changes_once() {
    use crate::model::DesktopTheme::{Dark, Light, System};
    let dir = tempfile::tempdir().unwrap();
    let settings = mk_settings(dir.path());
    let mut old = serde_json::to_value(&settings).unwrap();
    old.as_object_mut().unwrap().remove("desktop_theme");
    assert_eq!(serde_json::from_value::<Settings>(old.clone()).unwrap().desktop_theme, Light);
    for (legacy, expected) in [(true, System), (false, Light)] {
        old["follow_dark_mode"] = legacy.into();
        assert_eq!(serde_json::from_value::<Settings>(old.clone()).unwrap().desktop_theme, expected);
    }
    let mut rig = default_rig(settings, vec![], vec![mk_queue(1)]);
    for theme in [Dark, System, Light] {
        rig.core.set_desktop_theme(theme);
        rig.core.set_desktop_theme(theme);
    }
    let saved = rig.persist.settings.lock().unwrap();
    assert_eq!(saved.len(), 3);
    for (settings, (theme, name)) in saved.iter().zip([(Dark, "dark"), (System, "system"), (Light, "light")]) {
        let value = serde_json::to_value(settings).unwrap();
        assert_eq!(value["desktop_theme"], name);
        assert!(value.get("follow_dark_mode").is_none());
        assert_eq!(serde_json::from_value::<Settings>(value).unwrap().desktop_theme, theme);
    }
}
