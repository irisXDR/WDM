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

//! Deterministic, offline AppCore tests. Every test runs against
//! `MemPersist` and `RecordingPlatform` with unique temp dirs, touching
//! neither WDM_DATA_DIR, the real data dir nor the network (started items
//! point at 127.0.0.1:9, connection refused, asserted synchronously).

use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use serde_json::json;

use crate::engine::{Engine, EngineEvent};
use crate::model::*;

use super::add::{allowed_save_dir, login_for, recategorize};
use super::{AppCore, DupAdd, Effect, MemPersist, RecordingPlatform};

// ------------------------------------------------------------ harness

fn tmpdir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!(
        "wdm_appcore_{}_{}_{}",
        tag,
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .subsec_nanos()
    ));
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn mk_settings(dir: &std::path::Path) -> Settings {
    let mut st = Settings {
        download_dir: dir.join("dl"),
        temp_dir: dir.join("tmp"),
        parts_in_temp: false,
        show_progress: false,
        show_complete_dialog: false,
        ..Settings::default()
    };
    for c in st.categories.iter_mut() {
        c.dir = None;
    }
    std::fs::create_dir_all(&st.download_dir).unwrap();
    st
}

fn mk_queue(id: u64) -> Queue {
    let mut q = Queue::main();
    q.id = id;
    q.name = format!("q{id}");
    q
}

fn mk_item(id: u64, url: &str, dir: &std::path::Path) -> DownloadItem {
    DownloadItem::new(id, url.to_string(), dir.to_path_buf(), "General".to_string())
}

#[test]
fn queue_dials_before_starting_and_retries_the_saved_profile() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path().to_path_buf();
    let mut item = mk_item(1, "http://127.0.0.1:9/file.bin", &dir);
    item.queue = Some(1);
    let mut queue = mk_queue(1);
    queue.items.push(item.id);
    queue.dialup_entry = "Office VPN".into();
    queue.retries = Some(1);
    queue.hang_up = true;
    let mut r = rig(
        mk_settings(&dir),
        vec![item],
        vec![queue],
        0,
        Arc::new(MemPersist::new()),
    );
    *r.platform.dial_results.lock().unwrap() = Some([Err("link busy".into()), Ok(())].into());
    r.core.queue_start(1);
    let now = Instant::now();
    r.core.tick_queue_dials(now);
    r.core.start_ids(&[1]);
    r.core.resume_one(1);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Queued);
    r.core.tick_queue_dials(now + Duration::from_secs(1));
    assert_eq!(r.core.item(1).unwrap().status, "Waiting to redial");
    r.core.tick_queue_dials(now + Duration::from_secs(15));
    assert_eq!(r.platform.recorded(), ["dial:Office VPN"]);
    let second = now + Duration::from_secs(16);
    r.core.tick_queue_dials(second);
    assert_eq!(
        r.platform.recorded(),
        ["dial:Office VPN", "dial:Office VPN"]
    );
    assert_eq!(r.core.item(1).unwrap().state, DLState::Queued);
    r.core.tick_queue_dials(second);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Resolving);
    r.core.items[0].state = DLState::Complete;
    r.core.pump_queues();
    assert!(r
        .platform
        .recorded()
        .contains(&"disconnect:Office VPN".into()));
    assert!(!r.platform.recorded().contains(&"hang_up".into()));
}

#[test]
fn stopping_a_queue_cancels_redial_before_fetching_any_file() {
    let directory = tempfile::tempdir().unwrap();
    let dir = directory.path().to_path_buf();
    let mut item = mk_item(1, "http://127.0.0.1:9/file.bin", &dir);
    item.queue = Some(1);
    let mut queue = mk_queue(1);
    queue.items.push(item.id);
    queue.dialup_entry = "Office VPN".into();
    let mut r = rig(
        mk_settings(&dir),
        vec![item],
        vec![queue],
        0,
        Arc::new(MemPersist::new()),
    );
    *r.platform.dial_results.lock().unwrap() = Some([Err("link busy".into()), Ok(())].into());
    r.core.queue_start(1);
    let now = Instant::now();
    r.core.tick_queue_dials(now);
    r.core.tick_queue_dials(now);
    r.core.stop_all();
    r.core.tick_queue_dials(now + Duration::from_secs(30));
    assert_eq!(r.platform.recorded(), ["dial:Office VPN"]);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Stopped);
}

struct Rig {
    core: AppCore,
    platform: Arc<RecordingPlatform>,
    persist: Arc<MemPersist>,
    ev_tx: std::sync::mpsc::Sender<EngineEvent>,
}

fn rig(
    st: Settings,
    items: Vec<DownloadItem>,
    queues: Vec<Queue>,
    offset_secs: i64,
    persist: Arc<MemPersist>,
) -> Rig {
    let (ev_tx, ev_rx) = std::sync::mpsc::channel();
    let engine = Engine::new(ev_tx.clone(), 0, false, crate::quota::Quota::disabled());
    let platform = Arc::new(RecordingPlatform::new(offset_secs));
    let core = AppCore::new(
        st,
        items,
        queues,
        engine,
        ev_rx,
        Box::new(platform.clone()),
        Box::new(persist.clone()),
    );
    Rig {
        core,
        platform,
        persist,
        ev_tx,
    }
}

fn default_rig(st: Settings, items: Vec<DownloadItem>, queues: Vec<Queue>) -> Rig {
    rig(st, items, queues, 0, Arc::new(MemPersist::new()))
}

#[test]
fn long_file_adds_fit_distinct_part_paths() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = default_rig(mk_settings(dir.path()), vec![], vec![]);
    let original = format!("{}.zip", "a".repeat(248));
    let id1 = r.core.add_download_ex(
        "https://example.test/a",
        None,
        false,
        Some(original.clone()),
        Some(dir.path().to_owned()),
        None,
        true,
        None,
        super::AddMeta::default(),
    );
    let id2 = r.core.add_download_ex(
        "https://example.test/b",
        None,
        false,
        Some(original.clone()),
        Some(dir.path().to_owned()),
        None,
        true,
        None,
        super::AddMeta::default(),
    );
    let f1 = r.core.items.iter().find(|i| i.id == id1).unwrap().filename.clone();
    let f2 = r.core.items.iter().find(|i| i.id == id2).unwrap().filename.clone();
    assert_ne!(f1, f2);
    assert!(f1.ends_with(".zip"), "{f1}");
    assert!(f2.ends_with(" (1).zip"), "{f2}");
    assert!(crate::platform::sys::component_len(&f1) <= crate::util::DOWNLOAD_NAME_LIMIT);
    assert!(crate::platform::sys::component_len(&f2) <= crate::util::DOWNLOAD_NAME_LIMIT);
    for id in [id1, id2] {
        let it = r.core.items.iter().find(|i| i.id == id).unwrap();
        std::fs::write(it.part_path(), b"x").unwrap();
        assert!(it.part_path().exists());
    }
    // The oversized original name is rejected without touching anything.
    let err = r.core.move_rename(id1, &dir.path().join(&original)).unwrap_err();
    assert!(err.contains("too long"), "{err}");
    let it = r.core.items.iter().find(|i| i.id == id1).unwrap();
    assert_eq!(it.filename, f1);
    assert_eq!(it.save_dir, dir.path());
}

#[test]
fn sabr_capture_refreshes_a_stopped_track_without_creating_a_duplicate() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = default_rig(mk_settings(dir.path()), vec![], vec![]);
    let url = "https://r1.googlevideo.com/videoplayback?sabr=1&c=WEB&cver=2.1&rn=1";
    let mut add = serde_json::json!({
        "cmd": "add", "url": url, "yt_vid": "aqz-KE-bpKQ",
        "filename": "Open movie", "start": false, "dialog": false,
        "sabr": { "config": "AQID", "audio": { "itag": 140, "modified": 8009, "mime": "audio/mp4" } }
    });
    add["url"] = serde_json::json!("https://notgooglevideo.com/videoplayback?sabr=1");
    assert_eq!(r.core.handle_command(&add)["ok"], false);
    add["url"] = serde_json::json!(url);
    let first = r.core.handle_command(&add);
    assert_eq!(first["ok"], true);
    assert_eq!(r.core.items[0].filename, "Open movie.m4a");
    r.core.items[0].state = DLState::Error;
    r.core.items[0].downloaded = 1024;
    add["url"] = serde_json::json!(url.replace("rn=1", "rn=2"));
    add["sabr"]["config"] = serde_json::json!("BAUG");
    let refreshed = r.core.handle_command(&add);
    assert_eq!(refreshed["id"], first["id"]);
    assert_eq!(r.core.items.len(), 1);
    assert_eq!(r.core.items[0].downloaded, 1024);
    assert_eq!(r.core.items[0].sabr.as_ref().unwrap().config, "BAUG");
    assert!(r.core.items[0].url.ends_with("rn=2"));

    add["sabr"]["audio"]["itag"] = serde_json::json!(141);
    let other_track = r.core.handle_command(&add);
    assert_eq!(other_track["ok"], true);
    assert_ne!(other_track["id"], first["id"]);
    assert_eq!(r.core.items.len(), 2);
}

#[test]
fn idle_tick_keeps_maintenance_and_shorter_deadlines() {
    let dir = tempfile::tempdir().unwrap();
    let mut r = default_rig(
        mk_settings(dir.path()),
        vec![],
        vec![Queue::main()],
    );
    let now = Instant::now();
    let wall = 1000;
    r.core.grab_tick_at(wall);
    r.core.take_effects();
    assert_eq!(r.core.next_tick_delay(now, wall), Duration::MAX);
    r.core.grab_project_counts.push(("Scheduled".into(), 0));
    assert_eq!(r.core.next_tick_delay(now, wall), Duration::from_secs(15));
    assert_eq!(r.core.next_tick_delay(now, wall + 15), Duration::ZERO);
    r.core.queues[0].at = Some(wall + 3);
    assert_eq!(r.core.next_tick_delay(now, wall), Duration::from_secs(1));
    r.core
        .retry_after
        .insert(1, now + Duration::from_millis(25));
    assert_eq!(r.core.next_tick_delay(now, wall), Duration::from_millis(25));
    r.core.retry_after.clear();
    r.core.notify_since = Some(now);
    assert_eq!(
        r.core.next_tick_delay(now, wall),
        Duration::from_millis(700)
    );
    r.core.pending_exit = true;
    assert_eq!(r.core.next_tick_delay(now, wall), Duration::ZERO);
}

fn effects(r: &mut Rig) -> Vec<Effect> {
    r.core.take_effects()
}

#[test]
fn startup_uses_the_saved_http_ranges_for_an_interrupted_download() {
    let dir = tempfile::tempdir().unwrap();
    let mut item = DownloadItem::new(
        1,
        "https://example.test/file.bin".into(),
        dir.path().into(),
        "General".into(),
    );
    item.state = DLState::Stopped;
    item.total = Some(40_000);
    item.resumable = true;
    item.downloaded = 500;
    std::fs::File::create(item.part_path())
        .unwrap()
        .set_len(40_000)
        .unwrap();
    let mut checkpoint = json!({
        "url": item.url,
        "total": 40_000,
        "segs": [
            {"start": 0, "end": 19_999, "pos": 16_000},
            {"start": 20_000, "end": 39_999, "pos": 24_000}
        ]
    });
    std::fs::write(item.sidecar_path(), checkpoint.to_string()).unwrap();
    let mut recovered = item.clone();
    super::restore_checkpoint_progress(&mut recovered);
    assert_eq!(recovered.state, DLState::Stopped);
    assert_eq!(recovered.downloaded, 20_000);
    assert_eq!(recovered.segments.len(), 2);

    checkpoint["segs"][1]["pos"] = json!(45_000);
    std::fs::write(item.sidecar_path(), checkpoint.to_string()).unwrap();
    super::restore_checkpoint_progress(&mut item);
    assert_eq!(item.state, DLState::Stopped);
    assert_eq!(item.downloaded, 500);
    assert!(item.segments.is_empty());
}

// ------------------------------------------------------------ ported app.rs test

fn login(host: &str, path: &str, user: &str) -> SiteLogin {
    SiteLogin {
        host: host.into(),
        path: path.into(),
        user: user.into(),
        pass: "pw".into(),
    }
}

/// D146 stored form round-trip: write "http://host" + "/path" via
/// the same split the dialog applies, then `login_for` must match
/// only URLs under that host (dot boundary) and path prefix.
#[test]
fn login_for_stored_form_round_trip() {
    let mut st = Settings::default();
    // what the dialog stores for scheme http + "example.com/pub"
    st.site_logins
        .push(login("http://example.com", "/pub", "alice"));
    st.site_logins
        .push(login("https://cdn.example.com", "", "bob"));
    // host + path-prefix both satisfied
    assert_eq!(
        login_for(&st, "http://example.com/pub/file.bin"),
        Some(("alice".into(), "pw".into()))
    );
    assert_eq!(
        login_for(&st, "http://example.com/pub/deep/file.bin"),
        Some(("alice".into(), "pw".into()))
    );
    // same host, path outside the prefix → no alice; the second
    // entry's host doesn't match (cdn.example.com ≠ example.com)
    assert_eq!(login_for(&st, "http://example.com/other/f.bin"), None);
    // subdomain hits the dot-boundary rule
    assert_eq!(
        login_for(&st, "https://cdn.example.com/anything"),
        Some(("bob".into(), "pw".into()))
    );
    assert_eq!(
        login_for(&st, "https://x.cdn.example.com/anything"),
        Some(("bob".into(), "pw".into()))
    );
    // lookalike suffix never matches
    assert_eq!(login_for(&st, "http://notexample.com/pub/f"), None);
}

// ------------------------------------------------------------ queues

/// WDM-004: assigning ids to a queue removes them from every other
/// queue — a double membership would leave the old queue un-drained.
#[test]
fn assign_queue_prunes_membership_from_other_queues() {
    let dir = tmpdir("w004");
    let st = mk_settings(&dir);
    let items = vec![
        mk_item(1, "http://h/a.zip", &dir),
        mk_item(2, "http://h/b.zip", &dir),
    ];
    let mut q1 = mk_queue(1);
    q1.items = vec![1, 2];
    let q2 = mk_queue(2);
    let mut r = default_rig(st, items, vec![q1, q2]);
    r.core.assign_queue(&[1, 2], 2);
    let q1 = r.core.queues.iter().find(|q| q.id == 1).unwrap();
    assert!(
        q1.items.is_empty(),
        "old queue must be pruned: {:?}",
        q1.items
    );
    let q2 = r.core.queues.iter().find(|q| q.id == 2).unwrap();
    assert_eq!(q2.items, vec![1, 2]);
    // membership re-tag flips Stopped → Queued
    assert_eq!(r.core.item(1).unwrap().queue, Some(2));
    assert_eq!(r.core.item(1).unwrap().state, DLState::Queued);
}

#[test]
fn moving_a_mixed_selection_keeps_completed_members_synchronized() {
    let dir = tmpdir("queue-completed");
    let mut done = mk_item(1, "http://h/done", &dir);
    done.state = DLState::Complete;
    let pending = mk_item(2, "http://h/pending", &dir);
    let mut r = default_rig(mk_settings(&dir), vec![done, pending], vec![mk_queue(1)]);
    let sync = r.core.ensure_synchronization_queue();
    r.core.assign_queue(&[1, 2], sync);
    let assign = |ids| serde_json::json!({"cmd": "queue_assign", "queue": 1, "ids": ids});
    r.core.assign_queue_from_ui(&[1, 2], 1);
    assert!(r
        .core
        .take_effects()
        .iter()
        .any(|e| matches!(e, Effect::Tip(t) if t.contains("#1") && !t.contains("#2"))));
    let moved = r.core.handle_command(&assign(vec![1, 2]));
    assert_eq!(moved["ids"], serde_json::json!([2]));
    assert_eq!(r.core.handle_command(&assign(vec![1]))["ok"], false);
    assert_eq!(r.core.queues[0].items, [2]);
    assert_eq!(
        r.core.queues.iter().find(|q| q.id == sync).unwrap().items,
        [1]
    );
    assert_eq!(r.core.item(1).unwrap().queue, Some(sync));
    assert_eq!(r.core.item(1).unwrap().state, DLState::Complete);
    r.core.dup_apply(
        4,
        DupAdd {
            queue: Some((1, true)),
            ..dup_add("http://h/done")
        },
        1,
    );
    assert!(!r.core.queues[0].running);
}

#[test]
fn scheduler_moves_selected_runs_without_reordering_their_members() {
    let dir = tmpdir("queue-group");
    let mut q = mk_queue(1);
    q.items = vec![1, 2, 3, 4, 5, 6];
    let mut r = default_rig(mk_settings(&dir), vec![], vec![q]);
    r.core.shift_queue_items(1, &[3, 2, 5], true);
    assert_eq!(r.core.queues[0].items, [1, 4, 2, 3, 6, 5]);
    r.core.shift_queue_items(1, &[2, 3, 5], false);
    assert_eq!(r.core.queues[0].items, [1, 2, 3, 4, 5, 6]);
    r.core.shift_queue_items(1, &[1, 2, 6], false);
    assert_eq!(r.core.queues[0].items, [1, 2, 3, 4, 6, 5]);
    r.core.drop_queue_items(1, &[6, 4], 4, 1);
    assert_eq!(r.core.queues[0].items, [4, 6, 1, 2, 3, 5]);
    r.core.drop_queue_items(1, &[4, 6], 4, 5);
    assert_eq!(r.core.queues[0].items, [1, 2, 3, 5, 4, 6]);
}

/// List ▸ "Delete from queue" leaves no membership behind and parks
/// Queued items as Stopped (a queue-less Queued item never pumps).
#[test]
fn remove_from_queue_clears_membership() {
    let dir = tmpdir("rmq");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a", &dir);
    a.queue = Some(2);
    a.state = DLState::Queued;
    let mut b = mk_item(2, "http://h/b", &dir);
    b.queue = Some(2);
    let mut q2 = mk_queue(2);
    q2.items = vec![1, 2];
    let mut r = default_rig(st, vec![a, b], vec![mk_queue(1), q2]);
    r.core.remove_from_queue(&[1]);
    assert_eq!(r.core.queues[1].items, vec![2]);
    assert_eq!(r.core.item(1).unwrap().queue, None);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Stopped);
    assert_eq!(r.core.item(2).unwrap().queue, Some(2));
}

#[test]
fn queue_edits_refill_a_slot_freed_by_moving_or_removing_a_download() {
    for operation in ["move", "unqueue", "remove", "delete"] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_path_buf();
        let mut active = mk_item(1, "http://127.0.0.1:9/active.bin", &dir);
        active.queue = Some(1);
        active.state = DLState::Downloading;
        let mut waiting = mk_item(2, "http://127.0.0.1:9/waiting.bin", &dir);
        waiting.queue = Some(1);
        waiting.state = DLState::Queued;
        let mut later = mk_item(3, "http://127.0.0.1:9/later.bin", &dir);
        later.queue = Some(1);
        later.state = DLState::Queued;
        let mut queue = mk_queue(1);
        queue.running = true;
        queue.concurrent = 1;
        queue.items = vec![1, 2, 3];
        let mut r = default_rig(
            mk_settings(&dir),
            vec![active, waiting, later],
            vec![queue, mk_queue(2)],
        );

        match operation {
            "move" => {
                assert_eq!(r.core.assign_queue(&[1], 2), [1]);
                let moved = r.core.item(1).unwrap();
                assert_eq!((moved.queue, moved.state), (Some(2), DLState::Downloading));
            }
            "unqueue" => {
                r.core.remove_from_queue(&[1]);
                let detached = r.core.item(1).unwrap();
                assert_eq!(
                    (detached.queue, detached.state),
                    (None, DLState::Downloading)
                );
            }
            "remove" => assert_eq!(r.core.remove_ids(&[1], false), 1),
            "delete" => r.core.delete_files(&[1]),
            _ => unreachable!(),
        }
        assert_eq!(r.core.queues[0].items, [2, 3]);
        assert_eq!(
            r.core.item(2).unwrap().state,
            DLState::Resolving,
            "{operation}"
        );
        assert_eq!(r.core.item(3).unwrap().state, DLState::Queued, "{operation}");
        assert!(!r.core.queues[1].running);
    }
}

#[test]
fn queue_edits_apply_the_new_parallel_limit_to_a_running_queue() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let items = (1..=4)
        .map(|id| {
            let mut item = mk_item(id, &format!("http://127.0.0.1:9/{id}.bin"), &dir);
            item.queue = Some(1);
            item.state = if id == 1 {
                DLState::Downloading
            } else {
                DLState::Queued
            };
            item
        })
        .collect();
    let mut queue = mk_queue(1);
    queue.running = true;
    queue.concurrent = 1;
    queue.items = vec![1, 2, 3, 4];
    let mut r = default_rig(mk_settings(&dir), items, vec![queue.clone()]);

    let mut higher = queue.clone();
    higher.concurrent = 3;
    r.core.apply_queue_schedule(&queue, &higher);
    assert_eq!(r.core.item(2).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(3).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(4).unwrap().state, DLState::Queued);

    r.core.apply_queue_schedule(&higher, &queue);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Downloading);
    assert_eq!(r.core.item(2).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(3).unwrap().state, DLState::Resolving);
    r.core.stop_ids(&[1, 2]);
    assert_eq!(r.core.item(4).unwrap().state, DLState::Queued);
    r.core.stop_ids(&[3]);
    assert_eq!(r.core.item(4).unwrap().state, DLState::Resolving);
}

/// "Create new queue" takes the next id; Delete keeps the main queue
/// and frees the deleted queue's members.
#[test]
fn create_and_delete_queue() {
    let dir = tmpdir("cdq");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a", &dir);
    a.state = DLState::Queued;
    let mut r = default_rig(st, vec![a], vec![mk_queue(1), mk_queue(2)]);
    assert_eq!(r.core.create_queue("   "), None);
    let id = r.core.create_queue(" Night ").unwrap();
    assert_eq!(id, 3);
    assert_eq!(r.core.queues.last().unwrap().name, "Night");
    assert!(!r.core.queues.last().unwrap().running);
    r.core.assign_queue(&[1], id);
    r.core.settings.download_later_queue = id;
    assert!(!r.core.delete_queue(1), "main queue must stay");
    assert!(r.core.delete_queue(id));
    assert!(!r.core.queues.iter().any(|q| q.id == id));
    let it = r.core.item(1).unwrap();
    assert_eq!((it.queue, it.state), (None, DLState::Stopped));
    assert_eq!(r.core.settings.download_later_queue, 1);
    assert!(!r.core.delete_queue(id), "already gone");
}

/// Category node ▸ Delete retags its downloads "General"; General
/// itself can't be deleted.
#[test]
fn delete_category_retags_items() {
    let dir = tmpdir("delcat");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a.zip", &dir);
    a.category = "Compressed".into();
    let mut r = default_rig(st, vec![a], vec![mk_queue(1)]);
    let cats = &r.core.settings.categories;
    let zip = cats.iter().position(|c| c.name == "Compressed").unwrap();
    let gen = cats.iter().position(|c| c.name == "General").unwrap();
    assert!(!r.core.delete_category(gen));
    assert!(r.core.delete_category(zip));
    assert!(!r
        .core
        .settings
        .categories
        .iter()
        .any(|c| c.name == "Compressed"));
    assert_eq!(r.core.item(1).unwrap().category, "General");
    assert!(!r.core.delete_category(999));
}

/// A finished file follows "On Double click"; an unfinished one resumes.
#[test]
fn dbl_click_action_follows_setting() {
    use crate::appcore::DblClick;
    let dir = tmpdir("dbl");
    let st = mk_settings(&dir);
    assert!(!st.dbl_click_open, "double-click defaults to Properties");
    let mut done = mk_item(1, "http://h/a", &dir);
    done.state = DLState::Complete;
    let part = mk_item(2, "http://h/b", &dir);
    let mut r = default_rig(st, vec![done, part], vec![mk_queue(1)]);
    assert_eq!(r.core.dbl_click_action(1), DblClick::Properties);
    assert_eq!(r.core.dbl_click_action(2), DblClick::Resume);
    assert_eq!(r.core.dbl_click_action(9), DblClick::Nothing);
    r.core.settings.dbl_click_open = true;
    assert_eq!(r.core.dbl_click_action(1), DblClick::Open);
}

/// Move/Rename moves a finished file on disk and repoints the item;
/// it refuses to overwrite and only retargets an unfinished download.
#[test]
fn move_rename_moves_finished_file() {
    let dir = tmpdir("mvren");
    let st = mk_settings(&dir);
    let mut done = mk_item(1, "http://h/a.bin", &dir);
    done.state = DLState::Complete;
    done.filename = "a.bin".into();
    std::fs::write(dir.join("a.bin"), b"hello").unwrap();
    let mut part = mk_item(2, "http://h/b.bin", &dir);
    part.filename = "b.bin".into();
    let mut r = default_rig(st, vec![done, part], vec![mk_queue(1)]);
    let to = dir.join("sub").join("renamed.bin");
    r.core.move_rename(1, &to).unwrap();
    assert_eq!(std::fs::read(&to).unwrap(), b"hello");
    assert!(!dir.join("a.bin").exists());
    assert_eq!(r.core.item(1).unwrap().save_path(), to);
    // Never overwrite an existing file.
    std::fs::write(dir.join("taken.bin"), b"x").unwrap();
    assert!(r.core.move_rename(1, &dir.join("taken.bin")).is_err());
    assert_eq!(std::fs::read(&to).unwrap(), b"hello");
    // Unfinished: retarget only.
    let to2 = dir.join("c.bin");
    r.core.move_rename(2, &to2).unwrap();
    assert_eq!(r.core.item(2).unwrap().save_path(), to2);
    assert!(r.core.move_rename(9, &to2).is_err());
}

#[test]
fn move_in_queue_top_and_bottom() {
    let dir = tmpdir("move");
    let st = mk_settings(&dir);
    let items = vec![
        mk_item(1, "http://h/a", &dir),
        mk_item(2, "http://h/b", &dir),
        mk_item(3, "http://h/c", &dir),
    ];
    let mut q = mk_queue(1);
    q.items = vec![1, 2, 3];
    let mut r = default_rig(st, items, vec![q]);
    r.core.move_in_queue(&[3], true);
    assert_eq!(r.core.queues[0].items, vec![3, 1, 2]);
    r.core.move_in_queue(&[3], false);
    assert_eq!(r.core.queues[0].items, vec![1, 2, 3]);
}

/// WDM-005: pump starts only Queued items plus bounded-Error retries;
/// Stopped/Paused/AUTH_STATUS are user intent; the concurrency cap
/// counts Downloading/Resolving/Finishing.
#[test]
fn pump_queues_respects_state_rules_and_concurrency_cap() {
    let dir = tmpdir("w005");
    let st = mk_settings(&dir);
    let mut queued = mk_item(1, "http://127.0.0.1:9/q.bin", &dir);
    queued.state = DLState::Queued;
    queued.queue = Some(1);
    let mut err_ok = mk_item(2, "http://127.0.0.1:9/e.bin", &dir);
    err_ok.state = DLState::Error;
    err_ok.tries = 1;
    err_ok.queue = Some(1);
    let mut err_dead = mk_item(3, "http://127.0.0.1:9/d.bin", &dir);
    err_dead.state = DLState::Error;
    err_dead.tries = 9;
    err_dead.queue = Some(1);
    let mut stopped = mk_item(4, "http://127.0.0.1:9/s.bin", &dir);
    stopped.state = DLState::Stopped;
    stopped.queue = Some(1);
    let mut auth = mk_item(5, "http://127.0.0.1:9/a.bin", &dir);
    auth.state = DLState::Stopped;
    auth.status = crate::engine::AUTH_STATUS.into();
    auth.queue = Some(1);
    let mut paused = mk_item(6, "http://127.0.0.1:9/p.bin", &dir);
    paused.state = DLState::Paused;
    paused.queue = Some(1);
    let mut q = mk_queue(1);
    q.items = vec![1, 2, 3, 4, 5, 6];
    q.concurrent = 4;
    q.retries = Some(5);
    q.running = true;
    let mut r = default_rig(
        st,
        vec![queued, err_ok, err_dead, stopped, auth, paused],
        vec![q],
    );
    r.core.pump_queues();
    assert_eq!(
        r.core.item(1).unwrap().state,
        DLState::Resolving,
        "Queued must start"
    );
    assert_eq!(
        r.core.item(2).unwrap().state,
        DLState::Resolving,
        "Error within retry budget starts"
    );
    assert_eq!(
        r.core.item(3).unwrap().state,
        DLState::Error,
        "retry budget exhausted stays Error"
    );
    assert_eq!(
        r.core.item(4).unwrap().state,
        DLState::Stopped,
        "Stopped is user intent"
    );
    assert_eq!(
        r.core.item(5).unwrap().state,
        DLState::Stopped,
        "AUTH_STATUS parked"
    );
    assert_eq!(
        r.core.item(6).unwrap().state,
        DLState::Paused,
        "Paused is user intent"
    );
}

/// CORE-1: "Start queue" picks up every unfinished member again —
/// stopped (by a queue stop or an exit), paused or failed — with a
/// fresh retry budget; a login-parked one waits. The old engine left
/// them all Stopped, so a restarted queue drained at once and fired its
/// "when done" actions.
#[test]
fn queue_start_rearms_unfinished_members() {
    let dir = tmpdir("qrearm");
    let st = mk_settings(&dir);
    let mk = |id: u64, state: DLState| {
        let mut it = mk_item(id, &format!("http://127.0.0.1:9/{id}.bin"), &dir);
        it.state = state;
        it.queue = Some(1);
        it
    };
    let mut failed = mk(3, DLState::Error);
    failed.tries = 9;
    let mut auth = mk(4, DLState::Stopped);
    auth.status = crate::engine::AUTH_STATUS.into();
    let done = mk(5, DLState::Complete);
    let mut q = mk_queue(1);
    q.items = vec![1, 2, 3, 4, 5];
    q.concurrent = 0; // nothing may start: only the re-arming is checked
    q.exit_when_done = true;
    let mut r = default_rig(
        st,
        vec![
            mk(1, DLState::Stopped),
            mk(2, DLState::Paused),
            failed,
            auth,
            done,
        ],
        vec![q],
    );
    r.core.queue_start(1);
    for id in [1, 2, 3] {
        assert_eq!(r.core.item(id).unwrap().state, DLState::Queued, "item {id}");
    }
    assert_eq!(r.core.item(3).unwrap().tries, 0, "fresh retry budget");
    assert_eq!(
        r.core.item(4).unwrap().state,
        DLState::Stopped,
        "login-parked waits"
    );
    assert_eq!(r.core.item(5).unwrap().state, DLState::Complete);
    assert!(r.core.queues[0].running, "unfinished work: still running");
    assert!(
        !effects(&mut r).iter().any(|e| matches!(e, Effect::Exit)),
        "no premature \"when done\""
    );
}

/// Concurrency cap counts Downloading/Resolving/Finishing — an almost-
/// full queue starts only the remaining room, not the whole backlog.
#[test]
fn pump_queues_concurrency_counts_active_states() {
    let dir = tmpdir("cap");
    let st = mk_settings(&dir);
    let mut dl = mk_item(1, "http://127.0.0.1:9/1", &dir);
    dl.state = DLState::Downloading;
    dl.queue = Some(1);
    let mut res = mk_item(2, "http://127.0.0.1:9/2", &dir);
    res.state = DLState::Resolving;
    res.queue = Some(1);
    let mut fin = mk_item(3, "http://127.0.0.1:9/3", &dir);
    fin.state = DLState::Finishing;
    fin.queue = Some(1);
    let mut qd = mk_item(4, "http://127.0.0.1:9/4", &dir);
    qd.state = DLState::Queued;
    qd.queue = Some(1);
    let mut qd2 = mk_item(5, "http://127.0.0.1:9/5", &dir);
    qd2.state = DLState::Queued;
    qd2.queue = Some(1);
    let mut q = mk_queue(1);
    q.items = vec![1, 2, 3, 4, 5];
    q.concurrent = 4;
    q.running = true;
    let mut r = default_rig(st, vec![dl, res, fin, qd, qd2], vec![q]);
    r.core.pump_queues();
    assert_eq!(
        r.core.item(4).unwrap().state,
        DLState::Resolving,
        "room=1 → first queued starts"
    );
    assert_eq!(
        r.core.item(5).unwrap().state,
        DLState::Queued,
        "no room for the second"
    );
}

#[test]
fn synchronization_verifies_and_atomically_replaces_completed_members() {
    verify_synchronization_replacement(false);
}

#[test]
fn synchronization_verifies_completed_files_joining_a_running_queue() {
    verify_synchronization_replacement(true);
}

fn verify_synchronization_replacement(join_running: bool) {
    use std::io::{BufRead, BufReader, Write};
    for (etag, body, wire_size, expected, result) in [
        (
            "old",
            b"old".as_slice(),
            3,
            b"old".as_slice(),
            DLState::Complete,
        ),
        (
            "new",
            b"new data".as_slice(),
            8,
            b"new data".as_slice(),
            DLState::Complete,
        ),
        (
            "bad",
            b"cut".as_slice(),
            12,
            b"old".as_slice(),
            DLState::Error,
        ),
    ] {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().to_path_buf();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let mut item = mk_item(
            1,
            &format!("http://{}/file.bin", listener.local_addr().unwrap()),
            &dir,
        );
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut req = BufReader::new(stream.try_clone().unwrap())
                .lines()
                .map_while(Result::ok);
            assert!(req.next().unwrap().starts_with("GET /file.bin "));
            let headers: Vec<_> = req
                .take_while(|line| !line.is_empty())
                .map(|line| line.to_ascii_lowercase())
                .collect();
            assert!(headers.iter().any(|h| h == "if-none-match: \"old\""));
            if etag == "old" {
                stream
                    .write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n")
                    .unwrap();
                return;
            }
            write!(stream, "HTTP/1.1 200 OK\r\nETag: \"{etag}\"\r\nAccept-Ranges: bytes\r\nContent-Length: {wire_size}\r\nConnection: close\r\n\r\n").unwrap();
            let _ = stream.write_all(body);
        });
        std::fs::write(item.save_path(), b"old").unwrap();
        item.etag = Some("\"old\"".into());
        item.total = Some(3);
        item.downloaded = 3;
        item.state = DLState::Complete;
        item.tries = 2;
        let mut queue = mk_queue(1);
        if !join_running {
            item.queue = Some(1);
            queue.items.push(1);
        }
        queue.periodic = true;
        queue.retries = Some(0);
        let mut r = default_rig(mk_settings(&dir), vec![item], vec![queue]);
        r.core.queue_start(1);
        if join_running {
            assert_eq!(r.core.assign_queue(&[1], 1), [1]);
        }
        let armed = r.core.item(1).unwrap();
        assert_eq!(armed.state, DLState::Resolving);
        assert_eq!(armed.tries, 0);
        while r.core.queues[0].running {
            let ev = r
                .core
                .ev_rx
                .recv_timeout(Duration::from_secs(10))
                .expect("queue did not drain");
            r.core.on_engine_event(ev);
        }
        server.join().unwrap();
        let it = r.core.item(1).unwrap();
        assert_eq!(it.state, result, "{}", it.status);
        assert_eq!(std::fs::read(it.save_path()).unwrap(), expected);
        assert_eq!(r.core.queues[0].items, vec![1]);
        if etag == "old" {
            assert_eq!(it.status, "Up to date");
        }
        if etag == "new" {
            assert_eq!(it.etag.as_deref(), Some("\"new\""));
        }
    }
}

#[test]
fn synchronization_queues_new_members_once_and_keeps_waiting_members_in_sync_queues() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let mut active = mk_item(1, "http://127.0.0.1:9/active.bin", &dir);
    active.state = DLState::Downloading;
    active.queue = Some(2);
    let mut checked = mk_item(2, "http://127.0.0.1:9/checked.bin", &dir);
    checked.state = DLState::Complete;
    checked.queue = Some(2);
    let mut joining = mk_item(3, "http://127.0.0.1:9/joining.bin", &dir);
    joining.state = DLState::Complete;
    joining.downloaded = 5;
    joining.last_modified = Some("Wed, 10 Jun 2026 14:00:00 GMT".into());
    let origin = joining.url.clone();
    let mut sync = mk_queue(2);
    sync.periodic = true;
    sync.running = true;
    sync.concurrent = 1;
    sync.items = vec![1, 2];
    let mut r = default_rig(
        mk_settings(&dir),
        vec![active, checked, joining],
        vec![mk_queue(1), sync],
    );

    assert_eq!(r.core.assign_queue(&[2, 3, 3], 2), [2, 3, 3]);
    assert_eq!(r.core.queues[1].items, [1, 2, 3]);
    assert_eq!(r.core.item(2).unwrap().state, DLState::Complete);
    let queued = r.core.item(3).unwrap();
    assert_eq!(queued.state, DLState::Queued);
    assert_eq!(queued.status, "Waiting to synchronize");
    let snapshot = queued.sync_file.as_ref().unwrap();
    assert_eq!(snapshot.bytes, 5);
    assert_eq!(snapshot.validator_url.as_deref(), Some(origin.as_str()));
    assert_eq!(snapshot.last_modified, queued.last_modified);
    assert!(r.core.assign_queue(&[3], 1).is_empty());
    assert_eq!(r.core.item(3).unwrap().queue, Some(2));
}

#[test]
fn synchronization_downloads_retargeted_redirect_and_checks_only_published_url() {
    use std::io::{BufRead, BufReader, Write};

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let addr = listener.local_addr().unwrap();
    // Exactly four sequential requests across two synchronization
    // cycles: the redirect itself never carries the validator (it is
    // not the published URL); the retargeted first cycle downloads,
    // the second cycle conditionally checks /new.bin only.
    let server = std::thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut handled = 0;
        while handled < 4 {
            assert!(Instant::now() < deadline, "request {handled} never arrived");
            let stream = match listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(2));
                    continue;
                }
                Err(e) => panic!("accept: {e}"),
            };
            stream.set_nonblocking(false).unwrap();
            stream.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let mut req = BufReader::new(stream.try_clone().unwrap())
                .lines()
                .map_while(Result::ok);
            let request_line = req.next().unwrap();
            let headers: Vec<String> = req
                .take_while(|line| !line.is_empty())
                .map(|line| line.to_ascii_lowercase())
                .collect();
            let inm = headers.iter().find(|h| h.starts_with("if-none-match:"));
            let mut stream = stream;
            match handled {
                0 | 2 => {
                    assert!(request_line.starts_with("GET /download.bin "), "{request_line}");
                    assert!(inm.is_none(), "redirect must not see the validator");
                    stream
                        .write_all(b"HTTP/1.1 302 Found\r\nLocation: /new.bin\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                        .unwrap();
                }
                1 => {
                    assert!(request_line.starts_with("GET /new.bin "), "{request_line}");
                    assert!(inm.is_none(), "first cycle must not trust the old target");
                    stream
                        .write_all(b"HTTP/1.1 200 OK\r\nETag: \"shared\"\r\nAccept-Ranges: bytes\r\nContent-Length: 3\r\nConnection: close\r\n\r\nnew")
                        .unwrap();
                }
                3 => {
                    assert!(request_line.starts_with("GET /new.bin "), "{request_line}");
                    assert_eq!(inm.map(String::as_str), Some("if-none-match: \"shared\""));
                    stream
                        .write_all(b"HTTP/1.1 304 Not Modified\r\nConnection: close\r\n\r\n")
                        .unwrap();
                }
                _ => unreachable!(),
            }
            stream.flush().unwrap();
            handled += 1;
        }
    });

    let mut item = mk_item(1, &format!("http://{addr}/download.bin"), &dir);
    std::fs::write(item.save_path(), b"old").unwrap();
    item.final_url = Some(format!("http://{addr}/old.bin"));
    item.etag = Some("\"shared\"".into());
    item.total = Some(3);
    item.downloaded = 3;
    item.state = DLState::Complete;
    item.queue = Some(1);
    let mut queue = mk_queue(1);
    queue.items = vec![1];
    queue.periodic = true;
    queue.retries = Some(0);
    let mut st = mk_settings(&dir);
    st.proxy.mode = crate::model::ProxyMode::None;
    let mut r = default_rig(st, vec![item], vec![queue]);
    // isolated direct proxy — no registry/system lookups in tests
    r.core.engine.proxy = std::sync::Arc::new(std::sync::RwLock::new(crate::net::ProxySnapshot {
        cfg: crate::model::ProxyCfg {
            mode: crate::model::ProxyMode::None,
            ..crate::model::ProxyCfg::default()
        },
        sys: crate::net::SystemProxy::default(),
        pac: None,
    }));

    // First cycle: the redirect moved /old.bin -> /new.bin. Same ETag
    // and length as the bytes on disk, but the validator URL differs —
    // the file must be downloaded again.
    r.core.queue_start(1);
    while r.core.queues[0].running {
        let ev = r
            .core
            .ev_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("queue did not drain");
        r.core.on_engine_event(ev);
    }
    let it = r.core.item(1).unwrap();
    assert_eq!(it.state, DLState::Complete, "{}", it.status);
    assert_eq!(it.status, "Complete");
    assert_eq!(std::fs::read(it.save_path()).unwrap(), b"new");
    let published = format!("http://{addr}/new.bin");
    assert_eq!(it.final_url.as_deref(), Some(published.as_str()));
    assert_eq!(it.etag.as_deref(), Some("\"shared\""));
    assert_eq!(r.core.queues[0].items, vec![1], "member stays");

    // Second cycle: the conditional request targets only the published
    // /new.bin — 304 leaves everything untouched.
    r.core.queue_start(1);
    while r.core.queues[0].running {
        let ev = r
            .core
            .ev_rx
            .recv_timeout(Duration::from_secs(10))
            .expect("queue did not drain");
        r.core.on_engine_event(ev);
    }
    server.join().unwrap();
    let it = r.core.item(1).unwrap();
    assert_eq!(it.state, DLState::Complete, "{}", it.status);
    assert_eq!(it.status, "Up to date");
    assert_eq!(std::fs::read(it.save_path()).unwrap(), b"new");
    assert_eq!(it.final_url.as_deref(), Some(published.as_str()));
}

#[test]
fn completed_ordinary_member_leaves_queue_and_retains_history() {
    let dir = tmpdir("queue_completion");
    let mut q = mk_queue(1);
    q.items = vec![1];
    q.running = true;
    let mut it = mk_item(1, "http://localhost/file.bin", &dir);
    it.queue = Some(1);
    let path = it.save_path();
    let mut r = default_rig(mk_settings(&dir), vec![it], vec![q]);
    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path,
        bytes: 12,
    });
    assert!(r.core.queues[0].items.is_empty());
    assert!(!r.core.queues[0].running);
    assert_eq!(r.core.item(1).unwrap().queue, None);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Complete);
}

#[test]
fn hds_audio_choices_have_independent_download_rows() {
    let temp = tempfile::tempdir().unwrap();
    let mut settings = mk_settings(temp.path());
    settings.dup_action = 1;
    let mut r = default_rig(settings, Vec::new(), Vec::new());
    let add = |language: &str| {
        serde_json::json!({
            "cmd": "add",
            "url": "http://localhost/video.f4m",
            "filename": "Video.flv",
            "dialog": false,
            "start": false,
            "variant": format!("wdm:hds-flv:audio={language}"),
        })
    };
    let es = r.core.handle_command(&add("es"));
    let de = r.core.handle_command(&add("de"));
    assert_eq!(es["id"], 1);
    assert_eq!(de["id"], 2);
    assert_ne!(r.core.items[0].part_path(), r.core.items[1].part_path());
    r.core.handle_command(&add("es"));
    assert_eq!(r.core.items.len(), 2);
    assert!(r
        .core
        .take_effects()
        .iter()
        .any(|effect| matches!(effect, Effect::DupPrompt { exist_id: 1, .. })));
}

#[test]
fn recorded_parts_have_completed_rows_while_the_original_stays_in_its_queue() {
    let folder = tempfile::tempdir().unwrap();
    let dir = folder.path().to_path_buf();
    let mut it = mk_item(1, "http://localhost/live.mpd", &dir);
    it.queue = Some(1);
    it.state = DLState::Downloading;
    let mut queue = mk_queue(1);
    queue.items = vec![1];
    queue.running = true;
    let mut r = default_rig(mk_settings(&dir), vec![it], vec![queue]);
    let path = dir.join("live (part 1).mkv");
    std::fs::write(&path, b"part one").unwrap();
    for _ in 0..2 {
        r.core
            .on_recorded_part(crate::engine::RecordedDownloadPart {
                id: 1,
                path: path.clone(),
                bytes: 8,
            });
    }
    assert_eq!(r.core.items.len(), 2);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Downloading);
    assert_eq!(r.core.queues[0].items, vec![1]);
    let archived = r.core.item(2).unwrap();
    assert_eq!(archived.state, DLState::Complete);
    assert_eq!(archived.save_path(), path);
    assert_eq!(archived.total, Some(8));
    assert_eq!(archived.queue, None);

    std::fs::write(&path, b"part one with a late tail").unwrap();
    r.core
        .on_recorded_part(crate::engine::RecordedDownloadPart {
            id: 1,
            path,
            bytes: 25,
        });
    assert_eq!(r.core.items.len(), 2);
    assert_eq!(r.core.item(2).unwrap().total, Some(25));
    assert_eq!(r.core.item(2).unwrap().downloaded, 25);
    assert_eq!(r.core.queues[0].items, vec![1]);
}

#[test]
fn unbounded_queue_retries_wait_without_draining() {
    let dir = tmpdir("queue_retry");
    let mut it = mk_item(1, "http://127.0.0.1:9/f", &dir);
    it.queue = Some(1);
    it.tries = 15;
    let mut q = mk_queue(1);
    q.items = vec![1];
    q.running = true;
    let mut r = default_rig(mk_settings(&dir), vec![it], vec![q]);
    r.core.on_engine_event(EngineEvent::State {
        id: 1,
        state: DLState::Error,
        status: "Failed".into(),
    });
    assert_eq!(r.core.item(1).unwrap().state, DLState::Error);
    assert!(r.core.queues[0].running);
    assert!(r.core.retry_after[&1] > Instant::now());
    r.core.retry_after.remove(&1);
    r.core.pump_queues();
    assert_eq!(r.core.item(1).unwrap().state, DLState::Resolving);
}

#[test]
fn stopping_a_batch_refills_the_queue_after_all_selected_items_stop() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let mut items: Vec<_> = (1..=4)
        .map(|id| {
            let mut item = mk_item(id, &format!("http://127.0.0.1:9/{id}.bin"), &dir);
            item.queue = Some(1);
            item.state = DLState::Queued;
            item
        })
        .collect();
    items[0].state = DLState::Downloading;
    let mut queue = mk_queue(1);
    queue.running = true;
    queue.concurrent = 1;
    queue.items = vec![1, 2, 3, 4];
    queue.hang_up = true;
    let mut r = default_rig(mk_settings(&dir), items, vec![queue]);

    r.core.stop_ids(&[1, 2]);

    assert_eq!(r.core.item(1).unwrap().state, DLState::Stopped);
    assert_eq!(r.core.item(2).unwrap().state, DLState::Stopped);
    assert!(!r.core.engine.active(2));
    assert_eq!(r.core.item(3).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(4).unwrap().state, DLState::Queued);
    assert!(r.core.queues[0].running);

    r.core.stop_ids(&[3, 4]);
    assert!(!r.platform.recorded().iter().any(|call| call == "hang_up"));
}

#[test]
fn queue_retries_follow_failure_order_when_multiple_items_are_ready() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let items: Vec<_> = (1..=4)
        .map(|id| {
            let mut item = mk_item(id, &format!("http://127.0.0.1:9/{id}.bin"), &dir);
            item.queue = Some(1);
            item.state = if id <= 3 {
                DLState::Downloading
            } else {
                DLState::Queued
            };
            item
        })
        .collect();
    let mut queue = mk_queue(1);
    queue.running = true;
    queue.concurrent = 3;
    queue.items = vec![1, 2, 3, 4];
    let mut r = default_rig(mk_settings(&dir), items, vec![queue]);

    for id in [2, 1] {
        r.core.on_engine_event(EngineEvent::State {
            id,
            state: DLState::Error,
            status: "Failed".into(),
        });
    }
    assert_eq!(r.core.item(4).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.queues[0].items, [3, 4, 2, 1]);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Error);
    assert_eq!(r.core.item(2).unwrap().state, DLState::Error);
    assert_eq!(r.core.retry_after.len(), 2);

    r.core.retry_after.clear();
    r.core.pump_queues();
    assert_eq!(r.core.item(2).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Error);
}

/// WDM-002 + drain: force alone never powers the machine off; the
/// drain actions fire once per drain and re-arm when work reappears.
#[test]
fn drain_actions_fire_once_rearm_and_wdm002() {
    let dir = tmpdir("w002");
    let st = mk_settings(&dir);
    let mut i = mk_item(1, "http://h/x.bin", &dir);
    i.state = DLState::Stopped;
    i.queue = Some(1);
    let mut q = mk_queue(1);
    q.items = vec![1];
    q.running = true;
    q.open_file = dir.join("out.txt").to_string_lossy().to_string();
    q.hang_up = true;
    // force WITHOUT shutdown_when_done must not power off (WDM-002).
    q.force_shutdown = true;
    q.shutdown_when_done = false;
    let mut r = default_rig(st, vec![i], vec![q]);
    r.core.pump_queues();
    let calls = r.platform.recorded();
    assert!(calls.iter().any(|c| c == "hang_up"), "{calls:?}");
    assert!(
        calls.iter().any(|c| c.starts_with("open_path:")),
        "{calls:?}"
    );
    assert!(
        !calls.iter().any(|c| c.starts_with("shutdown")),
        "force-only must not shut down: {calls:?}"
    );
    assert!(!r.core.queues[0].running, "drained queue stops");
    // second pump — nothing new (running is false, drained armed)
    r.core.pump_queues();
    assert_eq!(
        r.platform
            .recorded()
            .iter()
            .filter(|c| *c == "hang_up")
            .count(),
        1
    );
    // re-arm: member turns active again
    r.core.items[0].state = DLState::Downloading;
    r.core.queues[0].running = true;
    r.core.pump_queues();
    r.core.items[0].state = DLState::Stopped;
    r.core.pump_queues();
    assert_eq!(
        r.platform
            .recorded()
            .iter()
            .filter(|c| *c == "hang_up")
            .count(),
        2
    );
}

/// WDM-002 positive arm: shutdown only when shutdown_when_done.
#[test]
fn drain_shutdown_only_when_shutdown_when_done() {
    let dir = tmpdir("sd");
    let st = mk_settings(&dir);
    let mut i = mk_item(1, "http://h/x", &dir);
    i.state = DLState::Stopped;
    i.queue = Some(1);
    let mut q = mk_queue(1);
    q.items = vec![1];
    q.running = true;
    q.shutdown_when_done = true;
    q.force_shutdown = false;
    let mut r = default_rig(st, vec![i], vec![q]);
    r.core.pump_queues();
    assert_eq!(r.platform.recorded(), vec!["play_sound:"]);
    let fx = effects(&mut r);
    let Some(Effect::PowerCountdown {
        action,
        force,
        text,
        ..
    }) = fx
        .into_iter()
        .find(|e| matches!(e, Effect::PowerCountdown { .. }))
    else {
        panic!("countdown");
    };
    assert!(text.ends_with("your computer is shutting down."));
    r.core.power_now(action, force);
    assert_eq!(r.platform.recorded(), vec!["play_sound:", "shutdown:false"]);
}

/// The Schedule tab's power-action combo (D306 1443) picks what a
/// drained queue does — it used to be ignored and always shut down.
#[test]
fn drain_honours_power_action() {
    for (action, force, want) in [
        (0u8, true, "shutdown:true"),
        (1, false, "restart:false"),
        (1, true, "restart:true"),
        (2, true, "suspend:false"),
        (3, false, "suspend:true"),
    ] {
        let dir = tmpdir(&format!("pa{action}{force}"));
        let st = mk_settings(&dir);
        let mut i = mk_item(1, "http://h/x", &dir);
        i.state = DLState::Stopped;
        i.queue = Some(1);
        let mut q = mk_queue(1);
        q.items = vec![1];
        q.running = true;
        q.shutdown_when_done = true;
        q.force_shutdown = force;
        q.power_action = action;
        let mut r = default_rig(st, vec![i], vec![q]);
        r.core.pump_queues();
        let fx = effects(&mut r);
        let Some(Effect::PowerCountdown {
            action: a,
            force: f,
            ..
        }) = fx
            .into_iter()
            .find(|e| matches!(e, Effect::PowerCountdown { .. }))
        else {
            panic!("countdown for action {action}");
        };
        assert_eq!((a, f), (action, force));
        r.core.power_now(a, f);
        assert_eq!(
            r.platform.recorded(),
            vec!["play_sound:", want],
            "action {action}"
        );
    }
}

/// Queue files written before the field existed still mean "Shut down".
#[test]
fn power_action_defaults_to_shutdown() {
    let mut v = serde_json::to_value(Queue::main()).unwrap();
    v.as_object_mut().unwrap().remove("power_action");
    let q: Queue = serde_json::from_value(v).unwrap();
    assert_eq!(q.power_action, 0);
}

#[test]
fn drain_exit_when_done_emits_exit() {
    let dir = tmpdir("xd");
    let st = mk_settings(&dir);
    let mut i = mk_item(1, "http://h/x", &dir);
    i.state = DLState::Stopped;
    i.queue = Some(1);
    let mut q = mk_queue(1);
    q.items = vec![1];
    q.running = true;
    q.exit_when_done = true;
    let mut r = default_rig(st, vec![i], vec![q]);
    r.core.pump_queues();
    assert!(effects(&mut r).iter().any(|e| matches!(e, Effect::Exit)));
}

// ------------------------------------------------------------ schedules

#[test]
fn scheduler_arms_only_the_earliest_enabled_queue_with_work() {
    let now = 1_700_000_000;
    let dir = tempfile::tempdir().unwrap();
    let mut q1 = mk_queue(1);
    q1.items = vec![1];
    q1.at = Some(now + 60);
    q1.wake_for_start = true;
    let mut q2 = mk_queue(2);
    q2.items = vec![2];
    q2.at = Some(now + 180);
    q2.wake_for_start = true;
    let items = [1, 2].map(|id| {
        DownloadItem::new(
            id,
            format!("https://example.test/{id}.bin"),
            dir.path().into(),
            "General".into(),
        )
    });
    let mut r = default_rig(
        mk_settings(dir.path()),
        items.into(),
        vec![q1, q2],
    );
    let mut platform = RecordingPlatform::new(0);
    platform.wake_supported = true;
    let platform = Arc::new(platform);
    r.core.platform = Box::new(platform.clone());
    r.core.refresh_queue_wake_alarm(now);
    r.core.refresh_queue_wake_alarm(now + 1);
    assert_eq!(platform.recorded(), [format!("wake:{}", now + 60)]);
    r.core.queues[0].wake_for_start = false;
    r.core.refresh_queue_wake_alarm(now + 2);
    assert_eq!(r.core.wake_deadline, Some(now + 180));
    r.core.items[1].state = DLState::Complete;
    r.core.refresh_queue_wake_alarm(now + 3);
    assert_eq!(r.core.wake_deadline, None);
    assert!(r.core.wake_alarm.is_none());
}

#[test]
fn wake_time_uses_schedule_grid_and_selected_local_days() {
    use super::queues::next_wake_start;
    let sunday = 3 * 86_400;
    let mut q = Queue::main();
    q.at = Some(sunday + 8 * 3600);
    q.periodic = true;
    q.every_hours = 2;
    q.last_run = q.at;
    assert_eq!(
        next_wake_start(&q, sunday + 9 * 3600, |_| 0),
        Some(sunday + 10 * 3600)
    );
    q.days[1] = true; // Monday
    assert_eq!(
        next_wake_start(&q, sunday + 9 * 3600, |_| 0),
        Some(sunday + 86_400)
    );

    q.periodic = false;
    assert_eq!(
        next_wake_start(&q, sunday + 9 * 3600, |_| 0),
        Some(sunday + 86_400 + 8 * 3600)
    );
    q.days[1] = false;
    assert_eq!(next_wake_start(&q, sunday + 9 * 3600, |_| 0), None);
}

#[test]
fn wake_time_skips_nonexistent_local_time_and_avoids_double_start_on_clock_change() {
    use super::queues::next_wake_start;
    let day = 4 * 86_400;
    let transition = day + 3600;
    let mut q = Queue::main();
    q.periodic = true;
    q.at = Some(day - 86_400 + 5400);
    let spring = |at| if at < transition { 0 } else { 3600 };
    assert_eq!(next_wake_start(&q, day, spring), Some(day + 86_400 + 1800));
    let fall = |at| if at < transition { 3600 } else { 0 };
    q.at = Some(day + 1800);
    assert_eq!(next_wake_start(&q, day, fall), Some(day + 1800));
    q.last_run = q.at;
    assert_eq!(
        next_wake_start(&q, transition, fall),
        Some(day + 86_400 + 5400)
    );
}

fn sched_rig(queues: Vec<Queue>, offset: i64) -> Rig {
    let dir = tmpdir("sched");
    let st = mk_settings(&dir);
    rig(st, vec![], queues, offset, Arc::new(MemPersist::new()))
}

/// One-time schedule in the future: not fired, `at` stays armed.
#[test]
fn schedule_one_time_future_not_fired() {
    let now = 1_700_000_000u64;
    let mut q = mk_queue(1);
    q.at = Some(now + 3600);
    let mut r = sched_rig(vec![q], 0);
    r.core.check_schedules_at(now);
    assert!(!r.core.queues[0].running);
    assert_eq!(r.core.queues[0].at, Some(now + 3600));
}

/// One-time schedule that just passed (≤60 s): fires once and is
/// consumed; stale (>60 s, e.g. missed while closed): consumed without
/// starting — no surprise queue on launch.
#[test]
fn schedule_one_time_due_fires_once_stale_consumed() {
    let now = 1_700_000_000u64;
    let mut q = mk_queue(1);
    q.at = Some(now - 30);
    let mut r = sched_rig(vec![q], 0);
    r.core.check_schedules_at(now);
    assert!(r.core.queues[0].running, "just-missed schedule runs");
    assert_eq!(r.core.queues[0].at, None, "consumed");

    let now = 1_700_000_000u64;
    let mut q = mk_queue(1);
    q.at = Some(now - 3600);
    let mut r = sched_rig(vec![q], 0);
    r.core.check_schedules_at(now);
    assert!(
        !r.core.queues[0].running,
        "stale one-time must not fire"
    );
    assert_eq!(r.core.queues[0].at, None, "still consumed");
}

/// Periodic every_hours + weekday mask. Fixed instant 1700000000 is a
/// Tuesday (2023-11-14 22:13:20 UTC). With a +3600 offset it's 23:13
/// local; the weekday stays Tuesday. days[2] = Tuesday required.
#[test]
fn schedule_periodic_every_hours_with_weekday_mask() {
    let now = 1_700_000_000u64;
    let mut q = mk_queue(1);
    q.periodic = true;
    q.every_hours = 2;
    q.days = [false; 7]; // no day marked = every day
    let mut r = sched_rig(vec![q], 3600);
    r.core.check_schedules_at(now);
    assert!(r.core.queues[0].running, "first periodic run starts");
    assert_eq!(r.core.queues[0].last_run, Some(now));
    // an hour later — not due yet
    r.core.queues[0].running = false;
    r.core.check_schedules_at(now + 3600);
    assert!(!r.core.queues[0].running);
    // three hours later — due again
    r.core.check_schedules_at(now + 3 * 3600);
    assert!(r.core.queues[0].running);
}

/// Weekday mask with a NEGATIVE offset: 1700000000 + (-36000 s, UTC-10)
/// is still Tuesday locally (12:13). Masking only Wednesday must not
/// start; masking Tuesday must.
#[test]
fn schedule_weekday_mask_negative_offset() {
    let now = 1_700_000_000u64;
    let mut days = [false; 7];
    days[3] = true; // Wednesday only
    let mut q = mk_queue(1);
    q.periodic = true;
    q.every_hours = 1;
    q.days = days;
    let mut r = sched_rig(vec![q], -36000);
    r.core.check_schedules_at(now);
    assert!(
        !r.core.queues[0].running,
        "Wednesday mask on a Tuesday"
    );

    let mut days = [false; 7];
    days[2] = true; // Tuesday
    let mut q = mk_queue(1);
    q.periodic = true;
    q.every_hours = 1;
    q.days = days;
    let mut r = sched_rig(vec![q], -36000);
    r.core.check_schedules_at(now);
    assert!(r.core.queues[0].running, "Tuesday mask on a Tuesday");
}

/// Daily at a set time on marked weekdays: fires inside [tod, tod+60).
/// `at` stores an instant whose LOCAL tod is the picked wall time —
/// with a +3600 offset, at = 09:30 local.
#[test]
fn schedule_daily_window_local_tod() {
    // 2023-11-15 08:30:00 UTC = Wednesday, local 09:30 at +3600.
    let at = 1_700_037_000u64;
    // now inside the 60 s window after that local tod on the same day
    let now = at + 30;
    let mut q = mk_queue(1);
    q.periodic = true;
    q.every_hours = 0;
    q.at = Some(at);
    q.days = [true; 7];
    let mut r = sched_rig(vec![q], 3600);
    r.core.check_schedules_at(now);
    assert!(
        r.core.queues[0].running,
        "inside the 60 s daily window"
    );
    // an `at` daily schedule is NOT consumed — it refires each day
    assert_eq!(r.core.queues[0].at, Some(at));
    // outside the window (70 s later): no start
    let mut q = mk_queue(1);
    q.periodic = true;
    q.every_hours = 0;
    q.at = Some(at);
    q.days = [true; 7];
    let mut r = sched_rig(vec![q], 3600);
    r.core.check_schedules_at(now + 70);
    assert!(!r.core.queues[0].running, "past the window");
}

/// CORE-4 / WDM-003: "Stop download at" is a daily time of day. It
/// stops a running queue inside the minute after that LOCAL time, once
/// per local day (a manual restart right after keeps running), stays
/// armed, and stops the queue again the next day.
#[test]
fn schedule_stop_at_is_daily_once_per_day() {
    // 1_700_000_000 = 22:13:20 UTC; +3600 → 23:13:20 local.
    let now = 1_700_000_000u64;
    let mut q = mk_queue(1);
    q.running = true;
    // Stored a day earlier: only its local time of day matters.
    q.stop_at = Some(now - 86_400 - 10);
    let mut r = sched_rig(vec![q], 3600);
    r.core.check_schedules_at(now);
    assert!(!r.core.queues[0].running, "stops at the daily time");
    assert!(r.core.queues[0].stop_at.is_some(), "stays armed");
    // Manual restart in the same minute: not stopped again today.
    r.core.queue_start(1);
    r.core.check_schedules_at(now + 20);
    assert!(r.core.queues[0].running, "once per local day");
    // Outside the window later that day: keeps running.
    r.core.check_schedules_at(now + 3600);
    assert!(r.core.queues[0].running);
    // Next day at the same time: stops again.
    r.core.check_schedules_at(now + 86_400);
    assert!(!r.core.queues[0].running, "fires again the next day");
}

/// CORE-3: the pickers hold only a time of day — a time still ahead
/// today means today, one already past means tomorrow (never an
/// instant in the past that the first tick silently consumes). Under a
/// minute late still counts as today so the next tick fires it.
#[test]
fn next_local_time_rolls_past_times_to_tomorrow() {
    // 23:13:20 local at +3600; local midnight is 1_699_916_400.
    let now = 1_700_000_000u64;
    let midnight = 1_699_916_400u64;
    let r = sched_rig(vec![], 3600);
    let tod = |h: u64, m: u64| h * 3600 + m * 60;
    // 23:30 local is still ahead: today.
    assert_eq!(
        r.core.next_local_time(tod(23, 30), now),
        midnight + tod(23, 30)
    );
    // 09:00 local already passed → tomorrow 09:00 local.
    assert_eq!(
        r.core.next_local_time(tod(9, 0), now),
        midnight + 86_400 + tod(9, 0)
    );
    // 23:13:00 is 20 s past: still today, the next tick runs it.
    let t = r.core.next_local_time(tod(23, 13), now);
    assert_eq!(t, now - 20);
    let mut q = mk_queue(1);
    q.at = Some(t);
    let mut r = sched_rig(vec![q], 3600);
    r.core.check_schedules_at(now);
    assert!(r.core.queues[0].running);
}

/// A one-time start with weekdays ticked becomes a daily schedule:
/// the picked time on those days, never consumed, at most once
/// per local day (a restart within the minute or the repeated hour of a
/// DST fall-back must not start it twice).
#[test]
fn schedule_daily_with_weekdays_fires_once_per_day() {
    // Wednesday 2023-11-15 08:30 UTC = 09:30 local at +3600.
    let at = 1_700_037_000u64;
    let mut q = mk_queue(1);
    q.at = Some(at);
    q.days[3] = true; // Wednesday
    let mut r = sched_rig(vec![q], 3600);
    r.core.check_schedules_at(at + 5);
    assert!(r.core.queues[0].running, "fires on the ticked day");
    assert_eq!(r.core.queues[0].at, Some(at), "daily is not consumed");
    r.core.queue_stop(1);
    r.core.check_schedules_at(at + 30);
    assert!(!r.core.queues[0].running, "not twice the same day");
    // Thursday: not ticked.
    r.core.check_schedules_at(at + 86_400 + 5);
    assert!(!r.core.queues[0].running, "unticked day");
    // Next Wednesday: fires again.
    r.core.check_schedules_at(at + 7 * 86_400 + 5);
    assert!(r.core.queues[0].running, "next ticked day");

    // Periodic daily (no repeat interval) gets the same guard.
    let mut q = mk_queue(1);
    q.periodic = true;
    q.at = Some(at);
    let mut r = sched_rig(vec![q], 3600);
    r.core.check_schedules_at(at + 1);
    assert!(r.core.queues[0].running);
    r.core.queue_stop(1);
    r.core.check_schedules_at(at + 2);
    assert!(!r.core.queues[0].running, "periodic daily: once per day");
}

/// CORE-16: "Start again every H hours M min" counts the minutes and
/// runs on a grid anchored at the start time — not before it, and a
/// late tick does not push later runs back.
#[test]
fn schedule_repeat_anchored_at_start_with_minutes() {
    let now = 1_700_000_000u64;
    let at = now + 600;
    let iv = 3600 + 30 * 60; // 1 h 30 min
    let mut q = mk_queue(1);
    q.periodic = true;
    q.every_hours = 1;
    q.every_mins = 30;
    q.at = Some(at);
    let mut r = sched_rig(vec![q], 0);
    r.core.check_schedules_at(now);
    assert!(!r.core.queues[0].running, "not before the start time");
    // The first tick lands 40 s late.
    r.core.check_schedules_at(at + 40);
    assert!(r.core.queues[0].running, "first run at the start time");
    r.core.queue_stop(1);
    r.core.check_schedules_at(at + iv - 10);
    assert!(!r.core.queues[0].running, "1 h 30 min, not 1 h");
    // Due at at+iv exactly, regardless of the late first run.
    r.core.check_schedules_at(at + iv);
    assert!(r.core.queues[0].running, "on the anchored grid");
    assert_eq!(r.core.queues[0].last_run, Some(at + iv));
    // Minutes alone are a valid interval.
    let mut q = mk_queue(2);
    q.periodic = true;
    q.every_mins = 45;
    let mut r = sched_rig(vec![q], 0);
    r.core.check_schedules_at(now);
    assert!(r.core.queues[0].running, "a 45 min repeat runs");
}

// ------------------------------------------------------------ add / dup

fn dup_add(url: &str) -> DupAdd {
    DupAdd {
        url: url.into(),
        auto_name: true,
        ..Default::default()
    }
}

#[test]
fn duplicate_confirmation_retains_queue_and_explicit_category() {
    let dir = tmpdir("duplicate_queue_category");
    let st = mk_settings(&dir);
    let url = "http://127.0.0.1:9/archive.zip";
    let item = mk_item(1, url, &st.download_dir);
    let mut core = default_rig(st, vec![item], vec![mk_queue(1), mk_queue(2)]).core;
    let category = "Documents".to_owned();
    assert_eq!(
        core.submit_download(DupAdd {
            category: Some(category.clone()),
            queue: Some((2, false)),
            ..dup_add(url)
        }),
        0
    );
    assert!(core.queues[1].items.is_empty());
    let add = core
        .take_effects()
        .into_iter()
        .find_map(|effect| match effect {
            Effect::DupPrompt { add, exist_id: 1 } => Some(add),
            _ => None,
        })
        .expect("duplicate is awaiting confirmation");
    core.dup_apply(DUP_NUMBERED, add, 1);
    let added = &core.items[1];
    assert_eq!(core.queues[1].items, [added.id]);
    assert_eq!(added.state, DLState::Queued);
    assert_eq!(added.category, category);
    assert!(added.category_pinned);
    let mut reloaded: DownloadItem =
        serde_json::from_value(serde_json::to_value(added).unwrap()).unwrap();
    recategorize(&core.settings, &mut reloaded, false);
    assert_eq!(reloaded.category, category);
    assert!(!core.queues[0].items.contains(&0));
}

#[test]
fn stop_all_disarms_running_queues_and_rejects_late_states() {
    let dir = tmpdir("stop_all_running_queues");
    let st = mk_settings(&dir);
    let mut items: Vec<_> = (1..=3)
        .map(|id| {
            mk_item(
                id,
                &format!("http://127.0.0.1:9/{id}.bin"),
                &st.download_dir,
            )
        })
        .collect();
    items[0].state = DLState::Downloading;
    items[1].state = DLState::Queued;
    items[2].state = DLState::Queued;
    items[0].queue = Some(1);
    items[1].queue = Some(1);
    items[2].queue = Some(2);
    let mut q1 = mk_queue(1);
    q1.running = true;
    q1.items = vec![1, 2];
    let mut q2 = mk_queue(2);
    q2.items = vec![3];
    let mut core = default_rig(st, items, vec![q1, q2]).core;
    core.stop_all();
    core.on_engine_event(EngineEvent::State {
        id: 1,
        state: DLState::Downloading,
        status: "late".into(),
    });
    assert!(core.queues.iter().all(|q| !q.running));
    assert_eq!(core.item(1).unwrap().state, DLState::Stopped);
    assert_eq!(core.item(2).unwrap().state, DLState::Stopped);
    assert_eq!(core.item(3).unwrap().state, DLState::Queued);
}

#[test]
fn refreshing_the_address_and_moving_keep_the_same_partial_data() {
    let dir = tmpdir("refresh_and_move");
    let st = mk_settings(&dir);
    let original = "https://old.example/file.zip?key=old";
    let mut item = mk_item(1, original, &st.download_dir);
    item.cookies = Some("fixture=1".into());
    item.login = Some(("fixture".into(), "fixture".into()));
    let partial = item.part_path();
    std::fs::write(&partial, b"some bytes").unwrap();
    let mut core = default_rig(st, vec![item], vec![mk_queue(1)]).core;
    let new = "https://new.example/file.zip?key=new";
    core.refresh_download_address(1, new).unwrap();
    assert!(core.find_duplicate(original).is_none());
    assert_eq!(core.find_duplicate(new), Some(0));
    let target = dir.join("other").join("rename.zip");
    core.move_rename(1, &target).unwrap();
    let item = core.item(1).unwrap();
    assert_eq!(item.resume_address.as_deref(), Some(original));
    assert!(item.login.is_none() && item.cookies.is_none());
    assert_eq!(item.part_path(), partial);
    assert_eq!(item.display_save_path(), target);
    let completed = item.save_path();
    std::fs::rename(partial, &completed).unwrap();
    core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: completed.clone(),
        bytes: 10,
    });
    assert_eq!(std::fs::read(&target).unwrap(), b"some bytes");
    assert!(!completed.exists());
    assert_eq!(core.item(1).unwrap().save_path(), target);
}

#[test]
fn transfer_completion_is_scoped_and_power_uses_a_countdown() {
    let dir = tmpdir("transfer_completion");
    let st = mk_settings(&dir);
    let item = mk_item(1, "https://example.test/file.zip", &st.download_dir);
    let path = item.save_path();
    let mut rig = default_rig(st, vec![item], vec![mk_queue(1)]);
    rig.core.set_transfer_completion(
        1,
        super::TransferCompletion {
            show_dialog: true,
            exit_after: true,
            power: Some((1, true)),
            open_file: false,
        },
    );
    rig.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path,
        bytes: 10,
    });
    let effects = rig.core.take_effects();
    assert!(effects
        .iter()
        .any(|e| matches!(e, Effect::DownloadComplete { id: 1, .. })));
    assert!(effects.iter().any(|e| matches!(
        e,
        Effect::PowerCountdown {
            action: 1,
            force: true,
            exit_after: true,
            ..
        }
    )));
    assert!(rig
        .platform
        .recorded()
        .iter()
        .all(|call| call.starts_with("play_sound:")));
    assert!(!rig.core.settings.show_complete_dialog);
    assert!(!rig.core.transfer_completion(1).show_dialog);
}

#[test]
fn clipboard_capture_honors_types_and_exceptions() {
    let dir = tmpdir("clipboard_capture");
    let mut st = mk_settings(&dir);
    st.file_types = vec!["zip".into()];
    st.dont_take_over = vec!["*.example.test".into()];
    st.addr_exceptions = vec!["http://127.0.0.1:9/excluded".into()];
    let mut core = default_rig(st, vec![], vec![mk_queue(1)]).core;
    let text = concat!(
        "http://127.0.0.1:9/file.txt\nhttps://blocked.example.test/file.zip\n",
        "http://127.0.0.1:9/excluded.zip\nhttp://127.0.0.1:9/allowed.zip",
    );
    assert_eq!(core.capture_clipboard(text), 1);
    assert_eq!(core.capture_clipboard(text), 0);
    assert!(core.items[0].url.ends_with("/allowed.zip"));
    assert_eq!(core.items[0].state, DLState::Resolving);
    core.engine.stop_all();
}

/// D228's category pick pins the category and lets the core derive its
/// directory; an explicit folder wins; the source page lands on the
/// item, and reuse-mode duplicates leave the original untouched.
#[test]
fn grab_add_category_dir_and_parent_page() {
    let dir = tmpdir("grabadd");
    let st = Settings {
        dup_action: 4, // reuse the existing download
        ..mk_settings(&dir)
    };
    let mut r = default_rig(st, vec![], vec![mk_queue(1)]);
    let queued = Some((1u64, false));

    // Pinned category, no explicit dir → the category's dir.
    let id = r.core.submit_download(DupAdd {
        url: "http://127.0.0.1:9/cat.zip".into(),
        category: Some("Documents".into()),
        parent_page: Some("http://x/page".into()),
        queue: queued,
        start: false,
        ..Default::default()
    });
    let cat_dir = r
        .core
        .settings
        .categories
        .iter()
        .find(|c| c.name == "Documents")
        .unwrap()
        .dir_or(&r.core.settings.download_dir);
    let it = r.core.item(id).unwrap();
    assert_eq!(it.category, "Documents");
    assert!(it.category_pinned);
    assert_eq!(it.save_dir, cat_dir, "pinned category derives its dir");
    assert_eq!(it.parent_page.as_deref(), Some("http://x/page"));

    // An explicit folder wins over the pinned category's dir.
    let explicit = dir.join("explicit");
    let id2 = r.core.submit_download(DupAdd {
        url: "http://127.0.0.1:9/explicit.zip".into(),
        category: Some("Documents".into()),
        save_dir: Some(explicit.clone()),
        queue: queued,
        start: false,
        ..Default::default()
    });
    let it2 = r.core.item(id2).unwrap();
    assert_eq!(it2.category, "Documents");
    assert!(it2.category_pinned);
    assert_eq!(it2.save_dir, explicit, "explicit dir wins");

    // Reuse mode: re-adding the first URL returns the existing id and
    // leaves the original item — including its page — untouched.
    let id3 = r.core.submit_download(DupAdd {
        url: "http://127.0.0.1:9/cat.zip".into(),
        parent_page: Some("http://other/page".into()),
        queue: queued,
        start: false,
        ..Default::default()
    });
    assert_eq!(id3, id, "reuse returns the existing item");
    assert_eq!(r.core.items.len(), 2);
    assert_eq!(
        r.core.item(id).unwrap().parent_page.as_deref(),
        Some("http://x/page"),
        "reuse does not rewrite the original page"
    );
}

/// Duplicate-link modes 0/1/2/3/4 against an existing row.
#[test]
fn duplicate_policy_modes() {
    let dir = tmpdir("dup");
    let url = "http://127.0.0.1:9/file.zip";

    // mode 0 — add stopped regardless of caller's start flag
    let st = Settings {
        dup_action: 0,
        ..mk_settings(&dir)
    };
    let base = mk_item(1, url, &dir);
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.add_download(url, None, true);
    assert_ne!(id, 0);
    assert_eq!(r.core.item(id).unwrap().state, DLState::Stopped);

    // mode 1 — ask: no item added, DupPrompt emitted
    let st = Settings {
        dup_action: 1,
        ..mk_settings(&dir)
    };
    let base = mk_item(1, url, &dir);
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.add_download(url, None, true);
    assert_eq!(id, 0);
    assert_eq!(r.core.items.len(), 1);
    assert!(effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::DupPrompt { exist_id: 1, .. })));

    // mode 2 — start it anyway
    let st = Settings {
        dup_action: 2,
        ..mk_settings(&dir)
    };
    let base = mk_item(1, url, &dir);
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.add_download(url, None, false);
    assert_eq!(r.core.item(id).unwrap().state, DLState::Resolving);

    // mode 3 — add + overwrite flag
    let st = Settings {
        dup_action: 3,
        ..mk_settings(&dir)
    };
    let base = mk_item(1, url, &dir);
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.add_download(url, None, false);
    assert!(r.core.item(id).unwrap().overwrite);

    // mode 4 — reuse the existing item: no new row; stopped item resumes
    let st = Settings {
        dup_action: 4,
        ..mk_settings(&dir)
    };
    let mut base = mk_item(1, url, &dir);
    base.state = DLState::Stopped;
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.add_download(url, None, false);
    assert_eq!(id, 1, "reuse returns the existing id");
    assert_eq!(r.core.items.len(), 1);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Resolving);
    let fx = effects(&mut r);
    assert!(fx.iter().any(|e| matches!(e, Effect::SelectRow(1))));
}

/// Mode-4 against a COMPLETE existing item → forced complete dialog.
#[test]
fn duplicate_mode4_complete_shows_forced_complete() {
    let dir = tmpdir("dup4c");
    let url = "http://h/file.zip";
    let st = Settings {
        dup_action: 4,
        ..mk_settings(&dir)
    };
    let mut base = mk_item(1, url, &dir);
    base.state = DLState::Complete;
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.add_download(url, None, false);
    assert_eq!(id, 1);
    let fx = effects(&mut r);
    assert!(fx.iter().any(|e| matches!(
        e,
        Effect::DownloadComplete {
            id: 1,
            force: true,
            ..
        }
    )));
}

/// Batch degradation: mode 1 inside batch_saves degrades to numbered
/// ("file (1).zip"), and mode 4 becomes a silent reuse — neither may
/// pop a per-row prompt.
#[test]
fn duplicate_policy_degrades_inside_batch() {
    let dir = tmpdir("dupb");
    let url = "http://127.0.0.1:9/file.zip";

    // mode 1 (ask) inside batch → numbered add, no DupPrompt
    let st = Settings {
        dup_action: 1,
        ..mk_settings(&dir)
    };
    let mut base = mk_item(1, url, &dir);
    base.filename = "file.zip".into();
    // .zip → Compressed → the new item's auto dir is dl/Compressed
    base.save_dir = st.download_dir.join("Compressed");
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.batch_saves(|c| c.add_download(url, None, false));
    assert_ne!(id, 0, "batch ask degrades to numbered add");
    let it = r.core.item(id).unwrap();
    assert_eq!(
        it.filename, "file (1).zip",
        "numbered bump: {}",
        it.filename
    );
    assert!(!effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::DupPrompt { .. })));

    // mode 4 (reuse) inside batch → silent reuse, no select/complete fx
    let st = Settings {
        dup_action: 4,
        ..mk_settings(&dir)
    };
    let base = mk_item(1, url, &dir);
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.batch_saves(|c| c.add_download(url, None, false));
    assert_eq!(id, 1);
    assert_eq!(r.core.items.len(), 1);
    assert_eq!(
        r.core.item(1).unwrap().state,
        DLState::Stopped,
        "silent reuse must not resume"
    );
    let fx = effects(&mut r);
    assert!(!fx.iter().any(|e| matches!(e, Effect::SelectRow(_))));
}

/// Numbered collision bump: "file (1).zip", "file (2).zip", and a live
/// `.wdmpart` file in the work dir also forces the bump.
#[test]
fn numbered_collision_bump_and_wdmpart() {
    let dir = tmpdir("bump");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a.zip", &dir);
    a.filename = "f.zip".into();
    let mut b = mk_item(2, "http://h/b.zip", &dir);
    b.filename = "f (1).zip".into();
    // a live part file for "f (2).zip" as well
    std::fs::write(dir.join("f (2).zip.wdmpart"), b"x").unwrap();
    let mut r = default_rig(st, vec![a, b], vec![]);
    let id = r.core.add_download_ex(
        "http://127.0.0.1:9/c",
        None,
        false,
        Some("f.zip".into()),
        Some(dir.clone()),
        None,
        true,
        None,
        super::AddMeta::default(),
    );
    assert_eq!(r.core.item(id).unwrap().filename, "f (3).zip");
    assert_eq!(r.core.item(id).unwrap().orig_filename, "f.zip");
}

/// Mode-3 overwrite keeps the destination name — the completed owner
/// row doesn't force a bump.
#[test]
fn overwrite_keeps_name_held_by_completed_item() {
    let dir = tmpdir("own");
    let url = "http://127.0.0.1:9/f.zip";
    let st = Settings {
        dup_action: 3,
        ..mk_settings(&dir)
    };
    let mut base = mk_item(1, url, &dir);
    base.state = DLState::Complete;
    base.filename = "f.zip".into();
    let mut r = default_rig(st, vec![base], vec![]);
    let id = r.core.add_download(url, None, false);
    assert_eq!(
        r.core.item(id).unwrap().filename,
        "f.zip",
        "overwrite keeps the target name"
    );
}

/// Category/dir derivation: the filename override re-derives the
/// category, and `recategorize(move_dir)` only relocates save_dir when
/// it still equals the old auto dir.
#[test]
fn recategorize_moves_dir_only_when_auto_assigned() {
    let dir = tmpdir("cat");
    let mut st = mk_settings(&dir);
    let compressed = PathBuf::from(&dir).join("compressed");
    let docs = PathBuf::from(&dir).join("docs");
    st.categories[0].name = "Compressed".into();
    st.categories[0].exts = vec!["zip".into()];
    st.categories[0].dir = Some(compressed.clone());
    st.categories[1].name = "Documents".into();
    st.categories[1].exts = vec!["pdf".into()];
    st.categories[1].dir = Some(docs.clone());

    // auto dir matches the old category → moves with the new one
    let mut it = mk_item(1, "http://h/x", &dir);
    it.category = "Compressed".into();
    it.save_dir = compressed.clone();
    it.filename = "x.pdf".into();
    recategorize(&st, &mut it, true);
    assert_eq!(it.category, "Documents");
    assert_eq!(it.save_dir, docs);

    // a user-picked dir is never relocated
    let custom = dir.join("custom");
    let mut it = mk_item(1, "http://h/x", &dir);
    it.category = "Compressed".into();
    it.save_dir = custom.clone();
    it.filename = "x.pdf".into();
    recategorize(&st, &mut it, true);
    assert_eq!(it.category, "Documents");
    assert_eq!(it.save_dir, custom, "custom dir never moves");

    // move_dir=false leaves dir alone entirely
    let mut it = mk_item(1, "http://h/x", &dir);
    it.category = "Compressed".into();
    it.save_dir = compressed.clone();
    it.filename = "x.pdf".into();
    recategorize(&st, &mut it, false);
    assert_eq!(it.category, "Documents");
    assert_eq!(it.save_dir, compressed);
}

/// WDM-007: a non-existent child of an allowed root is accepted;
/// traversal via `..` or a symlink escape is rejected. Normalization
/// must survive the OS's own spellings — 8.3 short names on Windows
/// CI, /var→/private/var on macOS.
#[test]
fn allowed_save_dir_accepts_child_rejects_escape() {
    let dir = tmpdir("w007");
    let mut st = mk_settings(&dir);
    let allowed = dir.join("dl");
    std::fs::create_dir_all(&allowed).unwrap();
    st.download_dir = allowed.clone();
    // the root itself
    assert!(allowed_save_dir(&allowed, &st));
    // missing child of an allowed root → ok
    assert!(allowed_save_dir(&allowed.join("new"), &st));
    // deep non-existent chain → ok
    assert!(allowed_save_dir(&allowed.join("new").join("deep"), &st));
    // `..` escapes → rejected (single and multi-level)
    assert!(!allowed_save_dir(&allowed.join("..").join("sibling"), &st));
    assert!(!allowed_save_dir(
        &allowed.join("a").join("..").join("..").join("sibling"),
        &st
    ));
    // a sibling sharing the root's name prefix is not a child
    let evil = dir.join("dl_evil");
    assert!(!allowed_save_dir(&evil, &st));
    // a category dir is an allowed root too
    let cat_dir = dir.join("catd");
    std::fs::create_dir_all(&cat_dir).unwrap();
    st.categories[0].dir = Some(cat_dir.clone());
    assert!(allowed_save_dir(&cat_dir.join("inside"), &st));
    // trailing-slash root spelled differently still matches
    let spelled = PathBuf::from(format!(
        "{}{}",
        allowed.to_string_lossy(),
        std::path::MAIN_SEPARATOR
    ));
    assert!(allowed_save_dir(&spelled.join("kid"), &st));
}

/// A symlink inside the allowed root pointing OUTSIDE is an escape —
/// canonicalizing the deepest existing ancestor resolves it.
#[cfg(unix)]
#[test]
fn allowed_save_dir_rejects_symlink_escape() {
    let dir = tmpdir("w007sym");
    let mut st = mk_settings(&dir);
    let allowed = dir.join("dl");
    std::fs::create_dir_all(&allowed).unwrap();
    st.download_dir = allowed.clone();
    let outside = dir.join("outside");
    std::fs::create_dir_all(&outside).unwrap();
    std::os::unix::fs::symlink(&outside, allowed.join("link")).unwrap();
    assert!(!allowed_save_dir(&allowed.join("link"), &st));
    // ...but a symlink pointing INSIDE the root is fine
    let inner = allowed.join("real");
    std::fs::create_dir_all(&inner).unwrap();
    std::os::unix::fs::symlink(&inner, allowed.join("inner_link")).unwrap();
    assert!(allowed_save_dir(&allowed.join("inner_link"), &st));
}

/// login_for WDM-021/B29: path-prefix boundary + scheme discipline.
#[test]
fn login_for_boundary_and_scheme() {
    let mut st = Settings::default();
    st.site_logins.push(SiteLogin {
        host: "http://example.com".into(),
        path: "/pub".into(),
        user: "u".into(),
        pass: "p".into(),
    });
    // boundary: /pub matches /pub and /pub/x but not /publicity
    assert!(login_for(&st, "http://example.com/pub/f").is_some());
    assert!(login_for(&st, "http://example.com/pub/deep/f").is_some());
    assert!(login_for(&st, "http://example.com/publicity/f").is_none());
    // http-keyed row does not answer an https URL (B29)
    assert!(login_for(&st, "https://example.com/pub/f").is_none());
    // bare-host row: util::host_of can't parse it, so the row text
    // itself is the host — it matches EITHER scheme (the legacy rows
    // the in-code comment describes)
    st.site_logins[0].host = "example.com".into();
    assert!(login_for(&st, "http://example.com/pub/f").is_some());
    assert!(login_for(&st, "https://example.com/pub/f").is_some());
    // bare host still honours the boundary + path-prefix rules
    assert!(login_for(&st, "http://notexample.com/pub/f").is_none());
    assert!(login_for(&st, "http://sub.example.com/pub/f").is_some());
    assert!(login_for(&st, "http://example.com/publicity/f").is_none());
}

// ------------------------------------------------------------ engine events

fn info_ev(id: u64, filename: &str) -> EngineEvent {
    EngineEvent::Info {
        id,
        final_url: "http://h/final".into(),
        filename: filename.into(),
        total: Some(100),
        resumable: true,
        etag: Some("e1".into()),
        last_modified: None,
    }
}

/// Info: a placeholder/empty name adopts the server name silently.
#[test]
fn info_event_adopts_placeholder_name() {
    let dir = tmpdir("info");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://127.0.0.1:9/x", &dir);
    it.filename = "index.html".into();
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.on_engine_event(info_ev(1, "real.zip"));
    assert_eq!(r.core.item(1).unwrap().filename, "real.zip");
    assert!(effects(&mut r)
        .iter()
        .all(|e| !matches!(e, Effect::NameMismatch { .. })));
}

/// Info: a different server name on an interactive add prompts ONCE
/// (NameMismatch); auto_server_name accepts it silently (rename_to set,
/// no prompt); media items never prompt.
#[test]
fn info_event_mismatch_prompt_vs_auto_rename() {
    let dir = tmpdir("mism");

    // interactive add → prompt
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/x", &dir);
    it.filename = "mine.zip".into();
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.on_engine_event(info_ev(1, "server.zip"));
    assert!(effects(&mut r).iter().any(|e| matches!(
        e,
        Effect::NameMismatch { id: 1, current, server } if current == "mine.zip" && server == "server.zip"
    )));

    // agent add → silent rename_to, no prompt
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/x", &dir);
    it.filename = "mine.zip".into();
    it.auto_server_name = true;
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.on_engine_event(info_ev(1, "server.zip"));
    assert_eq!(
        r.core.item(1).unwrap().rename_to.as_deref(),
        Some("server.zip")
    );
    assert!(r.core.item(1).unwrap().name_prompted);
    assert!(effects(&mut r)
        .iter()
        .all(|e| !matches!(e, Effect::NameMismatch { .. })));

    let mut chosen = mk_item(1, "http://h/movie.flv", &dir);
    chosen.variant = Some("wdm:flv-mp4".into());
    chosen.filename = "Lesson.mp4".into();
    chosen.auto_server_name = true;
    let mut r = default_rig(mk_settings(&dir), vec![chosen], vec![]);
    r.core.on_engine_event(info_ev(1, "movie.flv"));
    assert!(r.core.item(1).unwrap().rename_to.is_none());
    // media item → never prompts
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/x", &dir);
    it.filename = "My Video".into();
    it.audio_url = Some("http://h/audio".into());
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.on_engine_event(info_ev(1, "videoplayback"));
    assert_eq!(r.core.item(1).unwrap().rename_to, None);
    assert!(effects(&mut r)
        .iter()
        .all(|e| !matches!(e, Effect::NameMismatch { .. })));
}

/// State Error → tries++, failed sound, save requested; Complete →
/// rename_to applied on disk, item re-pointed at the real file.
#[test]
fn state_error_bumps_tries_and_complete_applies_rename() {
    let dir = tmpdir("sterr");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/x", &dir);
    it.state = DLState::Downloading;
    it.rename_to = Some("server-name.bin".into());
    let src = dir.join("engine.bin");
    std::fs::write(&src, b"data").unwrap();
    let mut r = default_rig(st, vec![it], vec![]);

    r.core.on_engine_event(EngineEvent::State {
        id: 1,
        state: DLState::Error,
        status: "boom".into(),
    });
    assert_eq!(r.core.item(1).unwrap().tries, 1);
    assert!(r
        .platform
        .recorded()
        .iter()
        .any(|c| c.starts_with("play_sound")));
    assert_eq!(r.core.sound_plays, 1);

    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: src.clone(),
        bytes: 4,
    });
    let it = r.core.item(1).unwrap();
    assert_eq!(it.state, DLState::Complete);
    assert_eq!(it.filename, "server-name.bin");
    assert!(
        dir.join("server-name.bin").exists(),
        "rename_to applied on disk"
    );
    let fx = effects(&mut r);
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::RowChanged(1) | Effect::ListChanged)));
}

/// The engine already wrote the server's name (HLS output → .ts):
/// applying rename_to must not bump the file to "master (1).ts".
#[test]
fn complete_rename_onto_itself_keeps_the_name() {
    let dir = tmpdir("selfren");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/master.m3u8", &dir);
    it.state = DLState::Downloading;
    it.rename_to = Some("master.ts".into());
    let done = dir.join("master.ts");
    std::fs::write(&done, b"ts").unwrap();
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: done.clone(),
        bytes: 2,
    });
    let it = r.core.item(1).unwrap();
    assert_eq!(it.filename, "master.ts");
    assert!(done.exists());
    assert!(!dir.join("master (1).ts").exists());
}

/// Notify coalescing: two completions inside a burst drain as ONE
/// Notify — but only while the window is hidden.
#[test]
fn complete_notify_coalesces_hidden_only() {
    let dir = tmpdir("notif");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://h/a", &dir);
    a.state = DLState::Downloading;
    let mut b = mk_item(2, "http://h/b", &dir);
    b.state = DLState::Downloading;
    let mut r = default_rig(st, vec![a, b], vec![]);
    // visible window → balloons suppressed entirely
    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: dir.join("a"),
        bytes: 1,
    });
    r.core.tick(Instant::now() + Duration::from_millis(800));
    assert!(!effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::Notify { .. })));

    // hidden → coalesced into one balloon
    r.core.window_visible = false;
    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: dir.join("a"),
        bytes: 1,
    });
    r.core.on_engine_event(EngineEvent::Complete {
        id: 2,
        path: dir.join("b"),
        bytes: 1,
    });
    r.core.tick(Instant::now() + Duration::from_millis(800));
    let fx = effects(&mut r);
    let notifies: Vec<_> = fx
        .iter()
        .filter(|e| matches!(e, Effect::Notify { .. }))
        .collect();
    assert_eq!(notifies.len(), 1, "one balloon for a burst");
    assert!(
        matches!(notifies[0], Effect::Notify { title, text } if title == "Downloads complete" && text.contains('2'))
    );
    assert_eq!(r.core.notify_count, 1);
}

/// Auth: the 3-prompt cap, manual-resume re-arm, and one proxy answer
/// resuming every 407-parked item.
#[test]
fn auth_prompt_cap_rearm_and_407_shared_answer() {
    let dir = tmpdir("auth");
    let st = mk_settings(&dir);
    let items = vec![
        mk_item(1, "http://127.0.0.1:9/a", &dir),
        mk_item(2, "http://127.0.0.1:9/b", &dir),
    ];
    let mut r = default_rig(st, items, vec![]);
    let auth = |id: u64, proxy: bool| EngineEvent::AuthNeeded {
        id,
        host: "h".into(),
        realm: "r".into(),
        proxy,
    };
    for _ in 0..4 {
        r.core.on_engine_event(auth(1, false));
        r.core.auth_closed(1);
    }
    let fx = effects(&mut r);
    assert_eq!(
        fx.iter()
            .filter(|e| matches!(e, Effect::AuthPrompt { id: 1, .. }))
            .count(),
        3,
        "4th prompt suppressed"
    );
    // manual resume re-arms the cap
    r.core.resume_one(1);
    r.core.on_engine_event(auth(1, false));
    assert!(effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::AuthPrompt { id: 1, .. })));

    // park two items on 407 → one proxy answer resumes them all
    r.core.on_engine_event(auth(1, true));
    r.core.auth_closed(1);
    r.core.on_engine_event(auth(2, true));
    r.core.auth_closed(2);
    let _ = effects(&mut r);
    r.core.items[0].state = DLState::Stopped;
    r.core.items[0].status = crate::engine::AUTH_STATUS.into();
    r.core.items[1].state = DLState::Stopped;
    r.core.items[1].status = crate::engine::AUTH_STATUS.into();
    r.core.auth_proxy_ok("u".into(), "p".into(), false);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(2).unwrap().state, DLState::Resolving);
    // proxy credentials written into the live config (in-memory)
    let cfg = r.core.engine.proxy.read().unwrap().cfg.clone();
    assert_eq!(cfg.main.user, "u");
}

/// A refused resume asks once per item, with a separate FTP prompt.
/// No keeps the partial data; Yes restarts from zero.
#[test]
fn restart_prompt_asks_once_and_yes_redownloads() {
    let dir = tmpdir("restart");
    let st = mk_settings(&dir);
    let items = vec![
        mk_item(1, "http://127.0.0.1:9/a.bin", &dir),
        mk_item(2, "ftp://127.0.0.1:9/b.bin", &dir),
    ];
    let mut r = default_rig(st, items, vec![]);
    let ev = |id, changed| EngineEvent::RestartNeeded { id, changed };
    r.core.on_engine_event(ev(1, false));
    r.core.on_engine_event(ev(1, false)); // still open → no second box
    r.core.on_engine_event(ev(2, false));
    let texts: Vec<(u64, String)> = effects(&mut r)
        .into_iter()
        .filter_map(|e| match e {
            Effect::RestartPrompt { id, text } => Some((id, text)),
            _ => None,
        })
        .collect();
    assert_eq!(texts.len(), 2);
    assert!(texts[0].1.contains("doesn't support resuming the download"));
    assert!(texts[1]
        .1
        .contains("ftp server doesn't support download resume"));
    assert!(super::events::restart_question(true, false)
        .contains("last modified date has been changed"));

    // No: nothing touched, and a later refusal may ask again.
    let part = r.core.item(1).unwrap().part_path();
    std::fs::create_dir_all(part.parent().unwrap()).unwrap();
    std::fs::write(&part, b"partial").unwrap();
    r.core.items[0].downloaded = 7;
    r.core.items[0].state = DLState::Stopped;
    r.core.restart_answer(1, false);
    assert!(part.is_file());
    assert_eq!(r.core.item(1).unwrap().downloaded, 7);
    r.core.on_engine_event(ev(1, false));
    assert!(effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::RestartPrompt { id: 1, .. })));

    // Yes: partial data gone, progress reset, item started.
    r.core.restart_answer(1, true);
    assert!(!part.exists());
    let it = r.core.item(1).unwrap();
    assert_eq!(it.downloaded, 0);
    assert!(it.etag.is_none());
    assert_eq!(it.state, DLState::Resolving);
}

/// A finished .m3u listing MP3 links asks before adding them.
/// Multiple links go to the Main queue.
#[test]
fn m3u_download_offers_its_mp3_links() {
    assert_eq!(
        super::m3u_mp3_links(
            "#EXTM3U\n#EXTINF:123,Song\nhttp://a.example/x.mp3\r\nrel/y.MP3\nhttp://a.example/x.mp3\nhttp://a.example/z.ogg\nfile:///c:/z.mp3\n",
            "http://radio.example/lists/fav.m3u"
        ),
        vec!["http://a.example/x.mp3", "http://radio.example/lists/rel/y.MP3"]
    );
    let dir = tmpdir("m3u");
    let st = mk_settings(&dir);
    let items = vec![
        mk_item(1, "http://radio.example/lists/fav.m3u", &dir),
        mk_item(2, "http://radio.example/one.m3u", &dir),
    ];
    let mut r = default_rig(st, items, vec![]);
    let many = dir.join("fav.m3u");
    std::fs::write(
        &many,
        "#EXTM3U\nhttp://a.example/1.mp3\nhttp://a.example/2.mp3\nhttp://a.example/3.mp3\n",
    )
    .unwrap();
    let one = dir.join("one.m3u");
    std::fs::write(&one, "http://a.example/solo.mp3\n").unwrap();
    let not = dir.join("other.txt");
    std::fs::write(&not, "http://a.example/x.mp3\n").unwrap();
    for (id, p) in [(1u64, &many), (2, &one), (2, &not)] {
        r.core.on_engine_event(EngineEvent::Complete {
            id,
            path: p.clone(),
            bytes: 10,
        });
    }
    let asks: Vec<(u64, String, Vec<String>)> = effects(&mut r)
        .into_iter()
        .filter_map(|e| match e {
            Effect::M3uPrompt { id, text, urls } => Some((id, text, urls)),
            _ => None,
        })
        .collect();
    assert_eq!(asks.len(), 2, "only .m3u files ask");
    assert!(asks[0].1.contains("one or more web links to mp3 files"));
    assert_eq!(asks[0].2.len(), 3);
    assert!(asks[1].1.contains("a web link to one mp3 file"));
    let before = r.core.items.len();
    r.core.m3u_answer(1, asks[0].2.clone(), false);
    assert_eq!(r.core.items.len(), before, "No adds nothing");
    r.core.m3u_answer(1, asks[0].2.clone(), true);
    assert_eq!(r.core.items.len(), before + 3);
    r.core.m3u_answer(1, asks[0].2.clone(), true);
    assert_eq!(
        r.core.items.len(),
        before + 3,
        "already listed links aren't added twice"
    );
    r.core.m3u_answer(2, asks[1].2.clone(), true);
    assert!(r
        .core
        .items
        .iter()
        .any(|i| i.url == "http://a.example/solo.mp3"));
}

/// The browser's request headers an `add` forwards: harmless names
/// only, no line breaks, at most 32 lines.
#[test]
fn forwarded_request_headers_are_filtered() {
    let v = serde_json::json!([
        ["Accept", "text/html"],
        ["Accept-Language", "de-DE,de;q=0.9"],
        ["X-Requested-With", "XMLHttpRequest"],
        ["Cookie", "sid=1"],
        ["Authorization", "Bearer x"],
        ["X-Evil", "a\r\nHost: other"],
        ["Bad Name", "x"],
        ["sec-ch-ua-platform", "\"Windows\""]
    ]);
    assert_eq!(
        super::ipc::header_lines(Some(&v)).as_deref(),
        Some(concat!(
            "Accept: text/html\n",
            "Accept-Language: de-DE,de;q=0.9\n",
            "X-Requested-With: XMLHttpRequest\n",
            "sec-ch-ua-platform: \"Windows\""
        ))
    );
    assert_eq!(super::ipc::header_lines(Some(&serde_json::json!([]))), None);
    assert_eq!(super::ipc::header_lines(None), None);
}

/// 401 OK writes creds on the item (login_saved=false strips them from
/// disk) and into site_logins when Save was checked.
#[test]
fn auth_login_ok_persists_site_login_when_saved() {
    let dir = tmpdir("alog");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "https://example.com/f.zip", &dir);
    it.state = DLState::Stopped;
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.auth_login_ok(1, "alice".into(), "pw".into(), true);
    let it = r.core.item(1).unwrap();
    assert_eq!(it.login, Some(("alice".into(), "pw".into())));
    assert!(it.login_saved);
    let l = &r.core.settings.site_logins[0];
    assert_eq!(l.host, "https://example.com");
    assert_eq!(l.user, "alice");
    assert_eq!(
        it.state,
        DLState::Resolving,
        "answered credentials resume the item"
    );

    // Save unchecked → creds in memory but login_saved false
    let dir = tmpdir("alog2");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "https://x.com/f", &dir);
    it.state = DLState::Stopped;
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.auth_login_ok(1, "u".into(), "p".into(), false);
    assert!(!r.core.item(1).unwrap().login_saved);
    assert!(r.core.settings.site_logins.is_empty());
}

/// Complete + virus scan: with virus_check on, spawn_scan runs and the
/// outcome lands back on the item via the engine channel.
#[test]
fn complete_triggers_virus_scan_via_platform() {
    let dir = tmpdir("vs");
    let mut st = mk_settings(&dir);
    st.virus_check = true;
    st.virus_cmd = "avscan".into();
    let mut it = mk_item(1, "http://h/x", &dir);
    it.state = DLState::Downloading;
    let target = dir.join("x.bin");
    std::fs::write(&target, b"z").unwrap();
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: target.clone(),
        bytes: 1,
    });
    assert!(r
        .platform
        .recorded()
        .iter()
        .any(|c| c.starts_with("spawn_scan:avscan")));
    // RecordingPlatform calls done synchronously → event waits in ev_rx
    r.core.tick(Instant::now());
    assert_eq!(r.core.item(1).unwrap().status, "Complete — scanned");
}

// ------------------------------------------------------------ control

/// WDM-020: delete_files only unlinks save_path when state is Complete.
#[test]
fn delete_files_only_unlinks_when_complete() {
    let dir = tmpdir("w020");
    let st = mk_settings(&dir);
    let file = dir.join("victim.bin");
    std::fs::write(&file, b"precious").unwrap();
    let mut it = mk_item(1, "http://h/victim", &dir);
    it.filename = "victim.bin".into();
    it.state = DLState::Stopped;
    let part = it.part_path();
    std::fs::write(&part, b"partial").unwrap();
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.delete_files(&[1]);
    assert!(
        file.exists(),
        "stopped item's file must NOT be unlinked (WDM-020)"
    );
    assert!(!part.exists(), "part file is engine-owned — always cleaned");

    let dir = tmpdir("w020b");
    let st = mk_settings(&dir);
    let file = dir.join("done.bin");
    std::fs::write(&file, b"done").unwrap();
    let mut it = mk_item(1, "http://h/done", &dir);
    it.filename = "done.bin".into();
    it.state = DLState::Complete;
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.delete_files(&[1]);
    assert!(!file.exists(), "completed item's file is unlinked");
    assert!(r.core.items.is_empty());
}

/// WDM-020 on the IPC path too: remove_ids(del_files) unlinks
/// save_path only for Complete items — a stopped item's same-named
/// pre-existing file survives.
#[test]
fn remove_ids_delete_file_gated_on_complete() {
    let dir = tmpdir("w020ipc");
    let st = mk_settings(&dir);
    let file = dir.join("keep.bin");
    std::fs::write(&file, b"not ours").unwrap();
    let mut it = mk_item(1, "http://h/keep", &dir);
    it.filename = "keep.bin".into();
    it.state = DLState::Stopped;
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.remove_ids(&[1], true);
    assert!(
        file.exists(),
        "stopped item must not unlink the same-named file"
    );
    assert!(r.core.items.is_empty());
}

/// Redownload: partial data + validators wiped, overwrite set, item
/// restarted — but the destination file is never touched (WDM-026).
#[test]
fn redownload_wipes_partials_and_restarts() {
    let dir = tmpdir("w026");
    let st = mk_settings(&dir);
    let dest = dir.join("f.bin");
    std::fs::write(&dest, b"done").unwrap();
    let mut it = mk_item(1, "http://127.0.0.1:9/f", &dir);
    it.filename = "f.bin".into();
    it.state = DLState::Complete;
    it.etag = Some("e".into());
    it.total = Some(9);
    let part = it.part_path();
    std::fs::write(&part, b"p").unwrap();
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.redownload(&[1]);
    let it = r.core.item(1).unwrap();
    assert_eq!(it.state, DLState::Resolving);
    assert!(it.overwrite);
    assert_eq!(it.etag, None);
    assert_eq!(it.total, None);
    assert!(!part.exists());
    assert!(dest.exists(), "destination untouched");
}

// ------------------------------------------------------------ persistence

/// save_state writes all three stores; suspend_saves defers; request_save
/// flushes on the next tick; exit forces a final save even mid-batch.
#[test]
fn save_state_suspend_defer_and_exit_flush() {
    let dir = tmpdir("save");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![]);
    r.core.save_state();
    assert_eq!(
        r.persist.save_count(),
        3,
        "one save touches all three stores"
    );

    // suspend: nothing written until the batch ends
    let n = r.persist.save_count();
    let m = r.core.batch_saves(|c| {
        c.save_state();
        c.save_state();
        7
    });
    assert_eq!(m, 7);
    assert_eq!(
        r.persist.save_count(),
        n + 3,
        "deferred into one flush at batch end"
    );

    // request_save flushes on next tick
    let n = r.persist.save_count();
    r.core.request_save();
    r.core.tick(Instant::now());
    assert_eq!(r.persist.save_count(), n + 3);

    // exit forces a final save even inside a suspended batch
    let n = r.persist.save_count();
    r.core.suspend_saves_inc_for_test();
    r.core.exit();
    assert!(r.persist.save_count() > n, "exit forces the final save");
    assert!(effects(&mut r).iter().any(|e| matches!(e, Effect::Exit)));
}

/// A failing Persist surfaces exactly ONE Tip — subsequent failures
/// keep working in memory silently.
#[test]
fn failing_persist_emits_exactly_one_tip() {
    let dir = tmpdir("savefail");
    let st = mk_settings(&dir);
    let mut r = rig(st, vec![], vec![], 0, Arc::new(MemPersist::failing()));
    r.core.save_state();
    r.core.save_state();
    let fx = effects(&mut r);
    assert_eq!(fx.iter().filter(|e| matches!(e, Effect::Tip(_))).count(), 1);
}

/// Exit while a batch is still open must not silently skip the write —
/// the final save goes through even with suspend_saves>0.
#[test]
fn exit_inside_batch_still_saves() {
    let dir = tmpdir("exitbatch");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![]);
    r.core.suspend_saves_inc_for_test();
    r.core.exit();
    assert!(r.persist.save_count() > 0);
    assert!(effects(&mut r).iter().any(|e| matches!(e, Effect::Exit)));
}

/// queue_id_for: names case-insensitive, numeric strings and ids,
/// unresolvable → Main (1).
#[test]
fn queue_id_for_resolution() {
    let dir = tmpdir("qid");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![mk_queue(1), mk_queue(2)]);
    r.core.queues[1].name = "Night queue".into();
    assert_eq!(r.core.queue_id_for(&json!("night QUEUE")), 2);
    assert_eq!(r.core.queue_id_for(&json!("2")), 2);
    assert_eq!(r.core.queue_id_for(&json!(2)), 2);
    assert_eq!(
        r.core.queue_id_for(&json!("nonexistent")),
        1,
        "fallback to Main"
    );
    assert_eq!(r.core.queue_id_for(&json!(99)), 1);
}

/// add_download_queued creates the item stopped and hands it to the queue.
#[test]
fn add_download_queued_creates_stopped_member() {
    let dir = tmpdir("adq");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![mk_queue(1), mk_queue(2)]);
    let id = r
        .core
        .add_download_queued("http://h/x.zip", None, 2, super::AddMeta::default());
    assert_eq!(r.core.item(id).unwrap().state, DLState::Queued);
    assert_eq!(r.core.item(id).unwrap().queue, Some(2));
    assert!(r.core.queues[1].items.contains(&id));
}

#[test]
fn running_queue_accepts_its_first_file_up_to_the_parallel_limit() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let mut queue = mk_queue(1);
    queue.concurrent = 1;
    let mut r = default_rig(mk_settings(&dir), vec![], vec![queue, mk_queue(2)]);
    r.core.queue_start(1);

    let first = r.core.add_download_queued(
        "http://127.0.0.1:9/first.bin",
        None,
        1,
        super::AddMeta::default(),
    );
    let waiting = r.core.add_download_queued(
        "http://127.0.0.1:9/waiting.bin",
        None,
        1,
        super::AddMeta::default(),
    );
    let stopped = r.core.add_download_queued(
        "http://127.0.0.1:9/later.bin",
        None,
        2,
        super::AddMeta::default(),
    );

    assert!(r.core.queues[0].running);
    assert_eq!(r.core.queues[0].items, [first, waiting]);
    assert_eq!(r.core.item(first).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(waiting).unwrap().state, DLState::Queued);
    assert_eq!(r.core.item(stopped).unwrap().state, DLState::Queued);
}

#[test]
fn running_queue_accepts_a_batch_in_order_after_all_items_are_assigned() {
    let root = tempfile::tempdir().unwrap();
    let mut queue = mk_queue(1);
    queue.concurrent = 1;
    let mut r = default_rig(mk_settings(root.path()), vec![], vec![queue]);
    r.core.queue_start(1);
    let before = r.persist.save_count();

    let ids = r.core.batch_saves(|core| {
        let ids = core.batch_saves(|core| {
            ["first", "second"].map(|name| {
                core.add_download_queued(
                    &format!("http://127.0.0.1:9/{name}.bin"),
                    None,
                    1,
                    super::AddMeta::default(),
                )
            })
        });
        assert!(ids
            .iter()
            .all(|id| core.item(*id).unwrap().state == DLState::Queued));
        ids
    });

    assert_eq!(r.core.queues[0].items, ids);
    assert_eq!(r.core.item(ids[0]).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(ids[1]).unwrap().state, DLState::Queued);
    assert_eq!(r.persist.save_count(), before + 3);
}

#[test]
fn running_queue_accepts_work_only_after_its_required_network_profile_connects() {
    let root = tempfile::tempdir().unwrap();
    let mut queue = mk_queue(1);
    queue.concurrent = 2;
    queue.dialup_entry = "Office VPN".into();
    let mut r = default_rig(mk_settings(root.path()), vec![], vec![queue]);
    *r.platform.dial_results.lock().unwrap() = Some([Ok(())].into());
    r.core.queue_start(1);
    assert!(!r.core.queue_waiting_for_dial(Some(1)));

    let first = r.core.add_download_queued(
        "http://127.0.0.1:9/first.bin",
        None,
        1,
        super::AddMeta::default(),
    );
    let now = Instant::now();
    assert!(r.core.queue_waiting_for_dial(Some(1)));
    r.core.tick_queue_dials(now);
    r.core.resume_one(first);
    assert_eq!(r.core.item(first).unwrap().state, DLState::Queued);
    r.core.tick_queue_dials(now);
    assert_eq!(r.core.item(first).unwrap().state, DLState::Resolving);

    let second = r.core.add_download_queued(
        "http://127.0.0.1:9/second.bin",
        None,
        1,
        super::AddMeta::default(),
    );
    assert_eq!(r.core.item(second).unwrap().state, DLState::Resolving);
    assert_eq!(r.platform.recorded(), ["dial:Office VPN"]);
}

#[test]
fn running_queue_accepts_reassigned_retries_and_keeps_interactive_items_parked() {
    use crate::engine::{AUTH_STATUS, RESTART_STATUS};

    let root = tempfile::tempdir().unwrap();
    let dir = root.path().to_path_buf();
    let mut auth = mk_item(1, "http://127.0.0.1:9/auth.bin", &dir);
    auth.status = AUTH_STATUS.into();
    let mut restart = mk_item(2, "http://127.0.0.1:9/restart.bin", &dir);
    restart.status = RESTART_STATUS.into();
    let mut failed = mk_item(3, "http://127.0.0.1:9/retry.bin", &dir);
    failed.state = DLState::Error;
    failed.tries = 1;
    let mut queue = mk_queue(1);
    queue.retries = Some(1);
    queue.dialup_entry = "Office VPN".into();
    let mut r = default_rig(mk_settings(&dir), vec![auth, restart, failed], vec![queue]);
    *r.platform.dial_results.lock().unwrap() = Some([Ok(())].into());
    r.core.queue_start(1);

    assert_eq!(r.core.assign_queue(&[1, 2, 3], 1), [1, 2, 3]);
    assert_eq!(r.core.item(1).unwrap().status, AUTH_STATUS);
    assert_eq!(r.core.item(2).unwrap().status, RESTART_STATUS);
    assert_eq!(r.core.item(3).unwrap().state, DLState::Error);
    let now = Instant::now();
    r.core.tick_queue_dials(now);
    assert_eq!(r.platform.recorded(), ["dial:Office VPN"]);
    r.core.tick_queue_dials(now);
    assert_eq!(r.core.item(3).unwrap().state, DLState::Resolving);
    assert_eq!(r.core.item(1).unwrap().state, DLState::Stopped);
    assert_eq!(r.core.item(2).unwrap().state, DLState::Stopped);
}

mod partb;

/// WDM-H2b url_index: a removed row frees its URL — readding the same
/// address must take the normal add path, not the duplicate branch.
#[test]
fn url_index_remove_readd_not_duplicate() {
    let dir = tmpdir("uix1");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![]);
    let id1 = r.core.add_download("http://h/x.zip", None, false);
    assert!(id1 != 0);
    r.core.remove_ids(&[id1], false);
    assert!(r.core.find_duplicate("http://h/x.zip").is_none());
    let id2 = r.core.add_download("http://h/x.zip", None, false);
    assert!(id2 != 0 && id2 != id1);
}

/// The positional index stays correct after each bulk-remove path —
/// survivors keep their first-position mapping.
#[test]
fn url_index_survives_remove_paths() {
    let dir = tmpdir("uix2");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![]);
    let a = r.core.add_download("http://h/a", None, false);
    let b = r.core.add_download("http://h/b", None, false);
    let _c = r.core.add_download("http://h/c", None, false);
    // remove_ids drops b -> a keeps slot 0, c shifts to slot 1
    r.core.remove_ids(&[b], false);
    assert_eq!(r.core.find_duplicate("http://h/a"), Some(0));
    assert_eq!(r.core.find_duplicate("http://h/c"), Some(1));
    assert_eq!(r.core.find_duplicate("http://h/b"), None);
    // remove_completed on all-Stopped rows changes nothing
    r.core.remove_completed();
    assert_eq!(r.core.find_duplicate("http://h/c"), Some(1));
    // delete_files drops a -> c shifts to slot 0
    r.core.delete_files(&[a]);
    assert_eq!(r.core.find_duplicate("http://h/a"), None);
    assert_eq!(r.core.find_duplicate("http://h/c"), Some(0));
    // a completed row's URL still dedups after a rebuild
    r.core.items[0].state = DLState::Complete;
    r.core.rebuild_url_index();
    r.core.remove_completed();
    assert!(r.core.items.is_empty());
    assert!(r.core.find_duplicate("http://h/c").is_none());
}

/// WDM-H4a: `items` is `pub` — a UI caller can push a row directly and
/// leave the url_index stale (length mismatch). find_duplicate must
/// still find the externally-added row via the linear-scan fallback.
#[test]
fn url_index_tolerates_external_push() {
    let dir = tmpdir("uix3");
    let st = mk_settings(&dir);
    let mut r = default_rig(st, vec![], vec![]);
    let _id = r.core.add_download("http://h/x", None, false);
    r.core.items.push(mk_item(99, "http://h/external", &dir));
    assert_eq!(r.core.find_duplicate("http://h/external"), Some(1));
    assert_eq!(r.core.find_duplicate("http://h/x"), Some(0));
}

/// External removal shrinks the list -> stale positions can go out of
/// bounds; a same-length replace keeps the length but the indexed row
/// no longer matches. Neither may panic nor misreport a duplicate.
#[test]
fn url_index_tolerates_external_remove_and_replace() {
    let dir = tmpdir("uix4");
    let st = Settings {
        dup_action: 4,
        ..mk_settings(&dir)
    };
    let mut r = default_rig(st, vec![], vec![]);
    let _a = r.core.add_download("http://h/a", None, false);
    let _b = r.core.add_download("http://h/b", None, false);
    // external remove: len shrinks -> linear scan, no OOB indexing
    r.core.items.remove(0);
    assert_eq!(r.core.find_duplicate("http://h/b"), Some(0));
    assert_eq!(r.core.find_duplicate("http://h/a"), None);
    // external same-length replace: index hit "http://h/b"->0 verifies
    // FALSE against the replacement row -> fallback finds the truth
    r.core.items[0] = mk_item(50, "http://h/c", &dir);
    assert_eq!(r.core.find_duplicate("http://h/b"), None);
    assert_eq!(r.core.find_duplicate("http://h/c"), Some(0));
    // a normal add afterwards must not panic and must still detect a
    // true duplicate (mode 4 reuses the existing row -> id 50, no
    // new item) despite the desynced index
    let id = r.core.add_download("http://h/c", None, false);
    assert_eq!(id, 50);
    assert_eq!(r.core.items.len(), 1);
    assert_eq!(r.core.item(id).unwrap().state, DLState::Resolving);
}

/// Complete with a `rename_to` whose file can't move yet parks the
/// rename in `pending_renames` — the retry tail runs in `tick`, not
/// inside `on_engine_event` (the old loop slept 10×100 ms there =
/// UI-thread freeze). When the file frees up the rename lands and the
/// item re-points at it.
#[test]
fn deferred_rename_retries_in_tick_and_completes() {
    let dir = tmpdir("defren");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/x", &dir);
    it.state = DLState::Downloading;
    it.rename_to = Some("server-name.bin".into());
    let src = dir.join("engine.bin"); // absent → first rename attempt fails
    let mut r = default_rig(st, vec![it], vec![]);

    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: src.clone(),
        bytes: 4,
    });
    assert_eq!(r.core.pending_renames.len(), 1, "failed try is deferred");
    // The item already points at the file that exists (engine name),
    // never a phantom rename target.
    assert_eq!(r.core.item(1).unwrap().filename, "engine.bin");

    // The file appears → the next due retry lands it.
    std::fs::write(&src, b"data").unwrap();
    r.core.pending_renames[0].next_try = Instant::now() - Duration::from_secs(1);
    r.core.tick(Instant::now());
    assert!(r.core.pending_renames.is_empty());
    let it = r.core.item(1).unwrap();
    assert_eq!(it.filename, "server-name.bin");
    assert!(dir.join("server-name.bin").exists(), "renamed on disk");
}

/// The retry budget exhausts (10 tries, same as the old loop) and a
/// pending rename dies with the item — a re-downloaded/removed item
/// never gets files moved out from under its new state.
#[test]
fn deferred_rename_gives_up_and_drops_dead_items() {
    let dir = tmpdir("defren2");
    let st = mk_settings(&dir);
    let mut it = mk_item(1, "http://h/x", &dir);
    it.state = DLState::Downloading;
    it.rename_to = Some("server-name.bin".into());
    let src = dir.join("engine.bin"); // never created → every retry fails
    let mut r = default_rig(st, vec![it], vec![]);
    r.core.on_engine_event(EngineEvent::Complete {
        id: 1,
        path: src,
        bytes: 4,
    });
    assert_eq!(r.core.pending_renames.len(), 1);

    for _ in 0..10 {
        if r.core.pending_renames.is_empty() {
            break;
        }
        r.core.pending_renames[0].next_try = Instant::now() - Duration::from_secs(1);
        r.core.tick(Instant::now());
    }
    assert!(r.core.pending_renames.is_empty(), "budget exhausted");
    assert_eq!(r.core.item(1).unwrap().filename, "engine.bin");

    // Second item: parked rename must die when the item leaves the
    // Complete state (e.g. user re-downloads it).
    let mut it2 = mk_item(2, "http://h/y", &dir);
    it2.state = DLState::Downloading;
    it2.rename_to = Some("n.bin".into());
    let mut r2 = default_rig(mk_settings(&dir), vec![it2], vec![]);
    r2.core.on_engine_event(EngineEvent::Complete {
        id: 2,
        path: dir.join("e2.bin"),
        bytes: 1,
    });
    assert_eq!(r2.core.pending_renames.len(), 1);
    r2.core.items.iter_mut().find(|i| i.id == 2).unwrap().state = DLState::Stopped;
    r2.core.pending_renames[0].next_try = Instant::now() - Duration::from_secs(1);
    r2.core.tick(Instant::now());
    assert!(
        r2.core.pending_renames.is_empty(),
        "non-Complete item drains its pending rename"
    );
}

// ------------------------------------------------------------ site grabber

fn grab_project_with(core: &AppCore, start: &str) -> crate::grabber::GrabProject {
    let mut p = core.grab_new_project(start);
    p.results.files = vec![
        crate::grabber::GrabFile {
            url: "http://h.test/files/a.zip".into(),
            link_text: "Archive A".into(),
            page: Some(0),
            matched: true,
            explored: true,
            checked: true,
            ..Default::default()
        },
        crate::grabber::GrabFile {
            url: "http://h.test/files/b.mp3".into(),
            matched: true,
            explored: true,
            ..Default::default()
        },
        crate::grabber::GrabFile {
            url: "http://h.test/files/c.zip".into(),
            matched: false,
            checked: true,
            ..Default::default()
        },
    ];
    p.results.pages = vec![crate::grabber::GrabPage {
        url: "http://h.test/index.html".into(),
        ..Default::default()
    }];
    p
}

#[test]
fn saving_after_a_crawl_keeps_wizard_edits_and_current_run_results() {
    let dir = tmpdir("grab_edit_after_back");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let mut draft = grab_project_with(&r.core, "http://h.test/index.html");
    let run = r.core.grab_open(draft.clone());
    run.set_checked(0, false);
    draft.name = "Mac B".into();
    draft.start = "http://h.test/page-b.html".into();
    draft.explore.levels = 7;
    draft.save.convert_links = !draft.save.convert_links;
    let mut snapshot = super::grab::project_snapshot(&draft, Some(&run));
    r.core.grab_save_project(&mut snapshot).unwrap();
    let saved = r.core.grab_load_project("Mac B").unwrap();
    assert_eq!(saved.start, draft.start);
    assert_eq!(saved.explore, draft.explore);
    assert_eq!(saved.save, draft.save);
    assert_eq!(saved.results, run.project().results);
    assert_ne!(saved.results, draft.results);
    assert_eq!(run.project().start, "http://h.test/index.html");
}

#[test]
fn grab_projects_save_load_rename_delete_recent() {
    let dir = tmpdir("grabproj");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let mut p = r.core.grab_new_project("http://h.test/");
    assert_eq!(p.name, "project_1");
    p.results.files = grab_project_with(&r.core, "http://h.test/results")
        .results
        .files;
    r.core.grab_save_project(&mut p).unwrap();
    assert_eq!(r.core.tree_model()[3].children[0].count, 2);

    assert!(p.saved_at > 0);
    assert_eq!(
        r.core.grab_new_project("x").name,
        "project_2",
        "first free number"
    );
    let mut q = r.core.grab_new_project("http://g.test/");
    q.name = "Mine".into();
    r.core.grab_save_project(&mut q).unwrap();
    assert_eq!(r.core.settings.grabber.recent, ["Mine", "project_1"]);
    assert!(r.core.grab_load_project("project_1").is_some());
    assert_eq!(r.core.settings.grabber.recent[0], "project_1");
    let err = r.core.grab_rename_project("project_1", "mine").unwrap_err();
    assert_eq!(
        err,
        "The project with \"mine\" name already exists. Please select another name."
    );
    r.core.grab_rename_project("project_1", "Pictures").unwrap();
    assert!(r.core.tree_model()[3]
        .children
        .iter()
        .any(|n| n.label == "Pictures" && matches!(n.sel, Some(super::Sel::GrabProject(_)))));
    assert!(r.core.grab_name_taken("pictures"));
    assert!(!r.core.grab_name_taken("project_1"));
    assert_eq!(r.core.settings.grabber.recent[0], "Pictures");
    r.core.grab_delete_project("Pictures").unwrap();
    assert_eq!(r.core.tree_model()[3].count, 1);
    assert_eq!(r.core.tree_model()[3].children[0].label, "Mine");
    assert_eq!(r.core.grab_projects().len(), 1);
    assert_eq!(r.core.settings.grabber.recent, ["Mine"]);
    let mut blank = r.core.grab_new_project("x");
    blank.name = "  ".into();
    assert_eq!(
        r.core.grab_save_project(&mut blank).unwrap_err(),
        "Please select the project name!"
    );
}

#[test]
fn grab_templates_builtin_and_custom() {
    let dir = tmpdir("grabtpl");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let mut p = r.core.grab_new_project("http://h.test/");
    assert_eq!(r.core.grab_template_names().len(), 7);
    r.core.grab_apply_template(&mut p, 3);
    assert_eq!(p.files.include, "Video Files");
    assert_eq!(
        r.core
            .grab_save_template("The whole web site", &p)
            .unwrap_err(),
        "This name is reserved. Please select another name for your template."
    );
    p.files.include = "PDF Document Files".into();
    p.auth.user = "secret".into();
    r.core.grab_save_template("My PDFs", &p).unwrap();
    assert_eq!(r.core.grab_template_names().last().unwrap(), "My PDFs");
    assert!(
        r.core.settings.grabber.templates[0]
            .settings
            .auth
            .user
            .is_empty(),
        "no login in templates"
    );
    let mut fresh = r.core.grab_new_project("http://g.test/");
    r.core.grab_apply_template(&mut fresh, 7);
    assert_eq!(fresh.files.include, "PDF Document Files");
    assert_eq!(fresh.template, 7);
    assert_eq!(
        fresh.start, "http://g.test/",
        "a template keeps the start page"
    );
    // Saving again under the same name replaces it.
    p.files.include = "Audio Files".into();
    r.core.grab_save_template("my pdfs", &p).unwrap();
    assert_eq!(r.core.settings.grabber.templates.len(), 1);
}

#[test]
fn grab_add_checked_to_main_list() {
    let dir = tmpdir("grabadd");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let p = grab_project_with(&r.core, "http://h.test/index.html");
    let n = r.core.grab_add_to_main(&p, &[0, 1, 2]);
    assert_eq!(n, 2, "the unmatched file isn't listed, so it isn't added");
    let a = r
        .core
        .items
        .iter()
        .find(|i| i.url.ends_with("a.zip"))
        .unwrap();
    assert_eq!(a.desc, "Archive A", "link text as description");
    assert_eq!(a.referer.as_deref(), Some("http://h.test/index.html"));
    assert!(a.save_dir.ends_with("Compressed"), "{:?}", a.save_dir);
    assert!(r.core.queues[0].items.contains(&a.id), "in the main queue");
    let b = r
        .core
        .items
        .iter()
        .find(|i| i.url.ends_with("b.mp3"))
        .unwrap();
    assert!(b.save_dir.ends_with("Music"));
    r.core.settings.grabber.link_text_desc = false;
    let mut p2 = grab_project_with(&r.core, "http://h.test/index.html");
    p2.results.files[0].url = "http://h.test/files/z.zip".into();
    r.core.grab_add_to_main(&p2, &[0]);
    let z = r
        .core
        .items
        .iter()
        .find(|i| i.url.ends_with("z.zip"))
        .unwrap();
    assert!(z.desc.is_empty());
}

#[test]
fn grab_close_adds_checked_when_asked() {
    let dir = tmpdir("grabclose");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let mut p = grab_project_with(&r.core, "http://h.test/index.html");
    assert_eq!(r.core.grab_close(&p), 0, "option off");
    p.save.add_on_close = true;
    assert_eq!(
        r.core.grab_close(&p),
        1,
        "only checked, listed, unfinished files"
    );
    p.results.files[0].status = crate::grabber::FileStatus::Complete;
    p.results.files[0].url = "http://h.test/files/done.zip".into();
    assert_eq!(
        r.core.grab_close(&p),
        0,
        "downloaded in the grabber already"
    );
}

#[test]
fn grab_scheduled_run_saves_results_and_does_when_done() {
    let dir = tmpdir("grabsched");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let now = crate::util::now_ts();
    // Nothing listens on port 9: the run ends at once with an error.
    let mut p = r.core.grab_new_project("http://127.0.0.1:9/index.html");
    p.schedule = crate::grabber::GrabSchedule {
        enabled: true,
        start_on: true,
        start_at: Some(now - 5),
        action: crate::grabber::GrabAction::ExploreOnly,
        open_file: Some("C:/report.txt".into()),
        exit_when_done: true,
        ..Default::default()
    };
    r.core.grab_save_project(&mut p).unwrap();
    r.core.grab_tick_at(now);
    assert_eq!(r.core.grab_bg_running(), ["project_1"]);
    let stored = r.core.grab_projects()[0].clone();
    assert!(stored.schedule.last_run.is_some(), "the start is recorded");
    let end = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !r.core.grab_bg_running().is_empty() && std::time::Instant::now() < end {
        std::thread::sleep(std::time::Duration::from_millis(50));
        r.core.grab_tick_at(now + 1);
    }
    assert!(r.core.grab_bg_running().is_empty(), "the run finished");
    let saved = r.core.grab_projects()[0].clone();
    assert_eq!(saved.results.files.len(), 1, "results saved");
    assert!(saved.schedule.last_run.is_some());
    let calls = r.platform.calls.lock().unwrap().clone();
    assert!(
        calls
            .iter()
            .any(|c| c.starts_with("open_path:") && c.contains("report.txt")),
        "{calls:?}"
    );
    assert!(effects(&mut r).iter().any(|e| matches!(e, Effect::Exit)));
    // One-time: not again.
    r.core.grab_tick_at(now + 30);
    assert!(r.core.grab_bg_running().is_empty());
}

// ------------------------------------------------------------ command line, .ef2

#[test]
fn cli_add_follows_reference_switches() {
    let dir = tmpdir("cliadd");
    let mut st = mk_settings(&dir);
    st.show_add_dialog = true;
    let mut r = default_rig(st, vec![], vec![Queue::main()]);
    let target = dir.join("dl").join("custom");
    let id = r.core.cli_add(&super::CliAdd {
        url: "http://h.test/a.zip".into(),
        audio_url: None,
        save_dir: Some(target.clone()),
        filename: Some("named.zip".into()),
        hang_up: false,
        queue_only: true,
        silent: true,
        exit_after: false,
    });
    let it = r.core.items.iter().find(|i| i.id == id).expect("added");
    assert_eq!(it.save_dir, target, "/p");
    assert_eq!(it.filename, "named.zip", "/f");
    assert_ne!(it.state, DLState::Downloading, "/a doesn't start");
    assert!(
        r.core.queues[0].items.contains(&id),
        "/a puts it in the queue"
    );
    // Without /n the add dialog opens (setting on).
    let none = r.core.cli_add(&super::CliAdd {
        url: "http://h.test/b.zip".into(),
        ..Default::default()
    });
    assert_eq!(none, 0);
    let fx = effects(&mut r);
    assert!(fx
        .iter()
        .any(|e| matches!(e, Effect::ShowAddDialog(n) if n.url == "http://h.test/b.zip")));
    assert!(!fx.iter().any(|e| matches!(e, Effect::ShowWindow)));
}

#[test]
fn direct_media_pair_add_preserves_audio_and_uses_both_urls_for_duplicates() {
    let dir = tmpdir("cli-media-pair");
    let mut settings = mk_settings(&dir);
    settings.dup_action = 4;
    let mut r = default_rig(settings, vec![], vec![Queue::main()]);
    let video = "https://h.test/movie.ts?part=1";
    let add = |core: &mut AppCore, audio: &str| {
        let reply = core.handle_command(&serde_json::json!({
            "cmd": "add", "url": video, "audio": audio, "filename": "movie", "start": false,
            "dialog": false
        }));
        assert_eq!(reply["ok"], true, "{reply}");
        reply["id"].as_u64().unwrap()
    };
    let first = add(&mut r.core, "https://h.test/en.aac");
    let second = add(&mut r.core, "https://h.test/fr.aac");
    assert_ne!(first, second);
    assert_eq!(first, add(&mut r.core, "https://h.test/en.aac"));
    assert_eq!(r.core.item(first).unwrap().filename, "movie.ts");
    assert_eq!(
        r.core.item(second).unwrap().audio_url.as_deref(),
        Some("https://h.test/fr.aac")
    );
    let unpaired = r.core.add_download(video, None, false);
    assert!(unpaired != first && unpaired != second);
    assert_eq!(r.core.add_download(video, None, false), unpaired);
}

#[test]
fn cli_exit_after_download() {
    let dir = tmpdir("cliexit");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let id = r.core.cli_add(&super::CliAdd {
        url: "http://h.test/q.bin".into(),
        silent: true,
        queue_only: true,
        exit_after: true,
        ..Default::default()
    });
    let _ = effects(&mut r);
    let path = dir.join("dl").join("q.bin");
    std::fs::write(&path, b"x").unwrap();
    r.ev_tx
        .send(EngineEvent::Complete { id, path, bytes: 1 })
        .unwrap();
    r.core.tick(std::time::Instant::now());
    r.core.tick(std::time::Instant::now());
    assert!(
        effects(&mut r).iter().any(|e| matches!(e, Effect::Exit)),
        "/q exits after the download"
    );
}

#[test]
fn ef2_round_trip_like_reference() {
    let dir = tmpdir("ef2");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let id = r.core.add_download(
        "http://h.test/f.zip",
        Some("http://h.test/page".into()),
        false,
    );
    if let Some(it) = r.core.items.iter_mut().find(|i| i.id == id) {
        it.cookies = Some("sid=1".into());
        it.post_body = Some("a=1&b=2".into());
        it.user_agent = Some("Agent/1".into());
    }
    let text = r.core.export_text(true);
    assert_eq!(
        text,
        "<\r\nhttp://h.test/f.zip\r\nreferer: http://h.test/page\r\ncookie: sid=1\r\npd: a=1&b=2\r\nUser-Agent: Agent/1\r\n>\r\n"
    );
    let recs = super::add::parse_ef2(&text);
    assert_eq!(recs.len(), 1);
    assert_eq!(recs[0].referer.as_deref(), Some("http://h.test/page"));
    assert_eq!(recs[0].meta.cookies.as_deref(), Some("sid=1"));
    assert_eq!(recs[0].meta.post_body.as_deref(), Some("a=1&b=2"));
    assert_eq!(recs[0].meta.user_agent.as_deref(), Some("Agent/1"));
    // Import into another list: the request context comes along.
    let dir2 = tmpdir("ef2b");
    let mut r2 = default_rig(mk_settings(&dir2), vec![], vec![Queue::main()]);
    let older = "<\nhttp://h.test/old.zip\nD:\\dl\nold.zip\nsome description\n>\n";
    assert_eq!(
        r2.core
            .import_text(&format!("{text}{older}junk\n<\nnot a url\n>\n"), true),
        2
    );
    let f = r2
        .core
        .items
        .iter()
        .find(|i| i.url.ends_with("f.zip"))
        .unwrap();
    assert_eq!(f.cookies.as_deref(), Some("sid=1"));
    assert_eq!(f.referer.as_deref(), Some("http://h.test/page"));
    assert!(
        r2.core.items.iter().any(|i| i.url.ends_with("old.zip")),
        "WDM's older export still imports"
    );
    assert_eq!(r2.core.import_text(&text, true), 0, "duplicates skipped");
}

// ------------------------------------------------------------ notices

fn intercepted_add(r: &mut Rig, url: &str) -> serde_json::Value {
    r.core.handle_command(&serde_json::json!({
        "cmd": "add", "url": url, "intercepted": true, "dialog": true,
    }))
}

#[test]
fn second_cancel_offers_exceptions_and_they_apply() {
    let dir = tmpdir("cancel2");
    let mut st = mk_settings(&dir);
    st.file_types = vec!["zip".into()];
    let mut r = default_rig(st, vec![], vec![Queue::main()]);
    intercepted_add(&mut r, "http://files.test/a.zip");
    assert!(
        r.core
            .capture_cancelled("http://files.test/a.zip")
            .is_none(),
        "first cancel"
    );
    intercepted_add(&mut r, "http://files.test/b.zip");
    let (site, addr) = r
        .core
        .capture_cancelled("http://files.test/b.zip")
        .expect("second cancel offers");
    assert_eq!(site, "files.test");
    assert_eq!(addr, "http://files.test/b.zip");
    assert!(
        r.core
            .capture_cancelled("http://other.test/x.zip")
            .is_none(),
        "not a captured dialog"
    );
    // Address only, then the site.
    r.core
        .add_capture_exceptions(None, Some("http://files.test/b*"), false);
    let v = intercepted_add(&mut r, "http://files.test/b2.zip");
    assert_eq!(v["excluded"], true, "address exception: {v}");
    let v = intercepted_add(&mut r, "http://files.test/c.zip");
    assert_ne!(v["excluded"], true);
    r.core
        .add_capture_exceptions(Some("files.test"), None, true);
    let v = intercepted_add(&mut r, "http://files.test/d.zip");
    assert_eq!(v["excluded"], true, "site exception");
    assert!(r.core.settings.notices.cancel_prompt_off);
    let rules = r.core.handle_command(&serde_json::json!({"cmd": "rules"}));
    assert_eq!(rules["excluded_urls"][0], "http://files.test/b*");
}

#[test]
fn local_player_rules_reach_the_browser_policy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("media-site-rules.json");
    let mut rig = default_rig(mk_settings(dir.path()), vec![], vec![]);
    assert!(crate::sites::load_media_rule_catalog(dir.path())
        .unwrap()
        .sites
        .is_empty());
    std::fs::write(
        &path,
        r#"{"media.Example":{"data-stream":"application/vnd.apple.mpegurl"}}"#,
    )
    .unwrap();
    rig.core.media_site_rules = crate::sites::load_media_rule_catalog(dir.path()).unwrap();
    let rules = rig.core.handle_command(&serde_json::json!({"cmd":"rules"}));
    assert_eq!(
        rules["media_site_rules"]["media.example"]["data-stream"],
        "application/vnd.apple.mpegurl"
    );
    for bad in [
        r#"{"*":{"data-source":"video/mp4"}}"#,
        r#"{"media.example":{"onclick":"video/mp4"}}"#,
        r#"{"media.example":{"data-source":"text/html"}}"#,
    ] {
        std::fs::write(&path, bad).unwrap();
        assert!(crate::sites::load_media_rule_catalog(dir.path()).is_err());
    }
}

#[test]
fn takeover_failure_blobs_stay_quiet() {
    let dir = tmpdir("blob-notices");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    for (url, reason) in [
        (" BLoB:https://v.test/report", ""),
        (
            "report.pdf",
            "The page built this file inside the browser (a blob: address), so only the browser can save it.",
        ),
    ] {
        let reply = r.core.handle_command(&serde_json::json!({
            "cmd": "takeover_failed", "url": url, "reason": reason,
        }));
        assert_eq!(reply["ok"], true);
        assert!(
            !effects(&mut r)
                .iter()
                .any(|e| matches!(e, Effect::TakeoverFailed(_))),
            "unexpected notice for {url}"
        );
    }
    assert!(!r.core.settings.notices.takeover_notice_off);
}

#[test]
fn takeover_failure_notice_can_be_disabled() {
    let dir = tmpdir("tips");
    let mut st = mk_settings(&dir);
    st.file_types = vec!["zip".into()];
    let mut r = default_rig(st, vec![], vec![Queue::main()]);
    r.core.handle_command(&serde_json::json!({"cmd":"takeover_failed","url":"report.pdf","reason":"The page built this file inside the browser (a data: address), so only the browser can save it."}));
    let fx = effects(&mut r);
    let Some(Effect::TakeoverFailed(t)) = fx
        .iter()
        .find(|e| matches!(e, Effect::TakeoverFailed(_)))
        .cloned()
    else {
        panic!("notice");
    };
    assert!(t.contains("report.pdf") && t.contains("a data: address"));
    r.core.settings.notices.takeover_notice_off = true;
    r.core
        .handle_command(&serde_json::json!({"cmd": "takeover_failed", "url": "https://v.test/second.zip"}));
    assert!(!effects(&mut r)
        .iter()
        .any(|e| matches!(e, Effect::TakeoverFailed(_))));
}

#[test]
fn power_texts_follow_reference() {
    use super::notices::{power_text, PowerOrigin};
    assert_eq!(
        power_text(PowerOrigin::Queue, 0),
        "Web Download Manager has finished queue processing. According to scheduler settings your computer is shutting down."
    );
    assert!(power_text(PowerOrigin::Grabber, 3)
        .ends_with("project scheduler settings your computer will hibernate."));
    assert!(power_text(PowerOrigin::Download, 2).ends_with("your computer is going to sleep mode."));
}

/// The extension's hand-off carries the pre-redirect address and the
/// server the browser reached: the item keeps the first for address
/// refreshes, the resolver prefers the second for that host.
#[test]
fn browser_handoff_keeps_orig_url_and_server() {
    let dir = tmpdir("origurl");
    let mut st = mk_settings(&dir);
    st.file_types = vec!["zip".into()];
    st.show_add_dialog = false;
    let mut r = default_rig(st, vec![], vec![Queue::main()]);
    let v = r.core.handle_command(&serde_json::json!({
        "cmd": "add", "url": "https://cdn.handoff.test/f.zip?sig=1", "intercepted": true,
        "dialog": false, "start": false,
        "orig_url": "https://www.handoff.test/get/f.zip",
        "server_ip": "203.0.113.9",
    }));
    assert_eq!(v["ok"], true, "{v}");
    let it = r.core.items.last().expect("added");
    assert_eq!(
        it.orig_url.as_deref(),
        Some("https://www.handoff.test/get/f.zip")
    );
    assert_eq!(
        crate::net::preferred_ip("cdn.handoff.test"),
        Some("203.0.113.9".parse().unwrap())
    );
    // The same address twice, or a non-web one, isn't kept; junk IPs
    // are ignored.
    r.core.handle_command(&serde_json::json!({
        "cmd": "add", "url": "https://cdn.handoff.test/g.zip", "dialog": false, "start": false,
        "orig_url": "javascript:alert(1)", "server_ip": "not-an-ip",
    }));
    assert_eq!(r.core.items.last().unwrap().orig_url, None);
}

/// EXT-1/SEC-1: the app records whose jar came with an add — the
/// engine sends it to that host only. A "Download all links" list
/// carries the page's jar, labelled with the page's host.
#[test]
fn browser_jar_remembers_its_host() {
    let dir = tmpdir("jarhost");
    let mut st = mk_settings(&dir);
    st.show_add_dialog = false;
    let mut r = default_rig(st, vec![], vec![Queue::main()]);
    let v = r.core.handle_command(&serde_json::json!({
        "cmd": "add", "url": "https://cdn.other.test/f.zip", "dialog": false, "start": false,
        "cookies": "sid=1", "cookie_url": "https://cdn.other.test/f.zip",
    }));
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(
        r.core.items.last().unwrap().cookie_host.as_deref(),
        Some("cdn.other.test")
    );
    r.core.handle_command(&serde_json::json!({
        "cmd": "grab_list", "urls": ["https://x.test/a.zip"], "page": "https://forum.test/t/1",
        "cookies": "sid=2",
    }));
    let meta = effects(&mut r).into_iter().find_map(|e| match e {
        Effect::ShowGrabList { meta, .. } => Some(meta),
        _ => None,
    });
    assert_eq!(meta.unwrap().cookie_host.as_deref(), Some("forum.test"));
}

/// CORE-2/ENG-3 + CORE-17: after Stop, what the winding-down task still
/// reports (Downloading, an Error from the cancel, a login request) is
/// ignored, so the row stays Stopped and frees its queue slot; starting
/// it again lifts that. Stop also works on a waiting (Queued) item.
#[test]
fn stop_ignores_late_events_until_restarted() {
    let dir = tmpdir("latestop");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://127.0.0.1:9/a.bin", &dir);
    a.state = DLState::Resolving;
    let mut b = mk_item(2, "http://127.0.0.1:9/b.bin", &dir);
    b.state = DLState::Queued;
    b.queue = Some(1);
    let mut r = default_rig(st, vec![a, b], vec![Queue::main()]);
    r.core.stop_ids(&[1, 2]);
    assert_eq!(
        r.core.item(2).unwrap().state,
        DLState::Stopped,
        "Queued item stops"
    );
    for st in [DLState::Downloading, DLState::Error, DLState::Resolving] {
        r.core.on_engine_event(EngineEvent::State {
            id: 1,
            state: st,
            status: "x".into(),
        });
    }
    let it = r.core.item(1).unwrap();
    assert_eq!(
        (it.state, it.tries),
        (DLState::Stopped, 0),
        "late events ignored"
    );
    r.core.on_engine_event(EngineEvent::Progress {
        id: 1,
        downloaded: 10,
        speed: 99,
        status: "Receiving data...".into(),
        segs: vec![],
    });
    let it = r.core.item(1).unwrap();
    assert_eq!((it.downloaded, it.status.as_str()), (10, "Stopped"));
    // A fresh start: its events apply again.
    r.core.start_ids(&[1]);
    r.core.on_engine_event(EngineEvent::State {
        id: 1,
        state: DLState::Downloading,
        status: "Downloading".into(),
    });
    assert_eq!(r.core.item(1).unwrap().state, DLState::Downloading);
}

/// CORE-5/UI-2: an unknown type lands in "General" even when another
/// category was added after it (the fallback used to be the last row).
#[test]
fn unknown_type_falls_back_to_general_by_name() {
    let mut st = Settings::default();
    st.categories.push(crate::model::Category {
        name: "Torrents".into(),
        exts: vec!["torrent".into()],
        dir: None,
        sites: None,
        icon: 0,
        remember_dir: false,
    });
    assert_eq!(st.category_for("php").name, "General");
    assert_eq!(st.category_for("").name, "General");
    assert_eq!(st.category_for("torrent").name, "Torrents");
}

#[test]
fn cli_disconnect_is_scoped_to_one_completed_item() {
    let dir = tmpdir("clihangup");
    let mut r = default_rig(mk_settings(&dir), vec![], vec![Queue::main()]);
    let id = r.core.cli_add(&super::CliAdd {
        url: "http://example.test/one".into(),
        queue_only: true,
        silent: true,
        hang_up: true,
        ..Default::default()
    });
    assert!(r.core.item(id).unwrap().hang_up_on_complete);
    assert!(!r.platform.recorded().iter().any(|s| s == "hang_up"));
    for _ in 0..2 {
        r.core.on_engine_event(EngineEvent::Complete {
            id,
            path: dir.join("one"),
            bytes: 0,
        });
    }
    assert_eq!(
        r.platform
            .recorded()
            .iter()
            .filter(|s| s.as_str() == "hang_up")
            .count(),
        1
    );
}

#[test]
fn transient_per_file_limit_expires_on_stop() {
    let dir = tmpdir("tempcap");
    let mut it = mk_item(2, "http://example.test/f", &dir);
    it.state = DLState::Downloading;
    let mut r = default_rig(mk_settings(&dir), vec![it], vec![Queue::main()]);
    r.core.set_item_speed_limit(2, Some(13));
    r.core.remember_item_speed_limit(2, false);
    r.core.stop_ids(&[2]);
    assert_eq!(r.core.item(2).unwrap().speed_limit_kbs, None);
}

#[test]
fn quota_warning_is_opt_in_and_once_per_window() {
    let dir = tmpdir("quota_warning");
    let mut rig = default_rig(mk_settings(&dir), vec![], vec![mk_queue(1)]);
    rig.core.engine.quota.configure(true, 100, 3600);
    rig.core.engine.quota.record(91);
    let count = |core: &mut AppCore| {
        core.tick(Instant::now());
        core.take_effects()
            .into_iter()
            .filter(|e| matches!(e,Effect::Tip(s) if s.contains("download limit")))
            .count()
    };
    assert_eq!(count(&mut rig.core), 0);
    rig.core.settings.quota_warn = true;
    assert_eq!(count(&mut rig.core), 1);
    assert_eq!(count(&mut rig.core), 0);
}

#[test]
fn file_info_can_open_the_download_before_submit_and_reuse_the_body() {
    use std::io::{BufRead, BufReader, Write};
    let dir = tempfile::tempdir().unwrap();
    let mut rig = default_rig(
        mk_settings(dir.path()),
        vec![],
        vec![mk_queue(1)],
    );
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let req = super::NewDownload {
        url: format!("http://{}/one.zip", listener.local_addr().unwrap()),
        ..Default::default()
    };
    assert!(rig.core.prepare_dialog_download(&req).is_none());
    rig.core.settings.start_while_choosing = true;
    let post = super::NewDownload {
        meta: super::AddMeta {
            post_body: Some("form=sent".into()),
            ..Default::default()
        },
        ..req.clone()
    };
    assert!(rig.core.prepare_dialog_download(&post).is_none());
    let (tx, rx) = std::sync::mpsc::channel();
    let server = std::thread::spawn(move || {
        let (mut s, _) = listener.accept().unwrap();
        let mut lines = BufReader::new(&s).lines();
        assert!(lines.next().unwrap().unwrap().starts_with("GET /one.zip "));
        for line in lines {
            if line.unwrap().is_empty() {
                break;
            }
        }
        s.write_all(b"HTTP/1.1 200 OK\r\nAccept-Ranges: bytes\r\nContent-Length: 8\r\nConnection: close\r\n\r\ncontents").unwrap();
        tx.send(()).unwrap();
    });
    let prepared = rig.core.prepare_dialog_download(&req).unwrap();
    rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(rig.core.items.is_empty());
    server.join().unwrap(); // no server remains for a second GET
    let id = rig.core.submit_download(DupAdd {
        url: req.url,
        prepared: Some(prepared),
        start: true,
        ..Default::default()
    });
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        rig.core.tick(Instant::now());
        let it = rig.core.item(id).unwrap();
        if it.state == DLState::Complete {
            assert_eq!(std::fs::read(it.save_path()).unwrap(), b"contents");
            break;
        }
        assert!(
            Instant::now() < until && it.state != DLState::Error,
            "{}",
            it.status
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn select_existing_download_by_path_and_id_without_adding_a_duplicate() {
    let dir = tmpdir("cli-select");
    let mut r = default_rig(
        mk_settings(&dir),
        vec![mk_item(8, "http://h/example.zip", &dir)],
        vec![],
    );
    let path = r.core.item(8).unwrap().save_path();
    for target in [path.to_string_lossy().as_ref(), "8"] {
        assert_eq!(
            r.core
                .handle_command(&serde_json::json!({"cmd":"select","target":target}))["id"],
            8
        );
        assert!(r
            .core
            .take_effects()
            .iter()
            .any(|e| matches!(e, Effect::SelectRow(8))));
    }
    assert_eq!(
        r.core
            .handle_command(&serde_json::json!({"cmd":"select","target":"missing"}))["ok"],
        false
    );
    assert_eq!(r.core.items.len(), 1);
}


/// D141: warn-before-stop counts only actively transferring items, and
/// only while the preference is on — queued/stopped rows never prompt.
#[test]
fn stop_confirmation_count_reflects_pref_and_state() {
    let dir = tmpdir("warnstop");
    let st = mk_settings(&dir);
    let mut a = mk_item(1, "http://127.0.0.1:9/a.bin", &dir);
    a.state = DLState::Downloading;
    let mut b = mk_item(2, "http://127.0.0.1:9/b.bin", &dir);
    b.state = DLState::Resolving;
    let mut c = mk_item(3, "http://127.0.0.1:9/c.bin", &dir);
    c.state = DLState::Stopped;
    let mut d = mk_item(4, "http://127.0.0.1:9/d.bin", &dir);
    d.state = DLState::Queued;
    let mut r = default_rig(st, vec![a, b, c, d], vec![Queue::main()]);

    assert_eq!(
        r.core.stop_confirmation_count(&[1, 2, 3, 4]),
        0,
        "preference off: never confirm"
    );
    r.core.settings.warn_before_stop = true;
    assert_eq!(
        r.core.stop_confirmation_count(&[1, 2, 3, 4]),
        2,
        "Downloading + Resolving count, Stopped/Queued do not"
    );
    assert_eq!(r.core.stop_confirmation_count(&[3, 4]), 0);
    assert_eq!(r.core.stop_confirmation_count(&[2]), 1);
    assert_eq!(r.core.stop_confirmation_count(&[]), 0);
    assert_eq!(r.core.stop_confirmation_count(&[999]), 0, "unknown id");
}
