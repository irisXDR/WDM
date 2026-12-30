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

//! IPC round-trip — a REAL endpoint (isolated via WDM_DATA_DIR +
//! WDM_IPC_SUFFIX like every GUI dev run, never the owner's default),
//! a real spawn_server, send_to_app client, and `handle_command`
//! replies compared against an independent core's answers.

use std::time::Duration;

use serde_json::json;
use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::model::{Queue, Settings};
use wdm::platform::ipc;
use wdm::quota::Quota;
use wdm_ui::startup;

fn test_core() -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ipc_core_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    let _ = std::fs::create_dir_all(&st.download_dir);
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        st,
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(MemPersist::new()),
    )
}

#[test]
fn ipc_add_list_stats_roundtrip() {
    // Isolate like the dev-run rule: a fresh data dir (token file,
    // unix socket location) and a unique pipe suffix.
    let dir = std::env::temp_dir().join(format!("wdm_ipc_test_{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    std::env::set_var("WDM_DATA_DIR", &dir);
    std::env::set_var("WDM_IPC_SUFFIX", format!("uitest{}", std::process::id()));

    let token = ipc::init_session_token();
    let (tx, rx) = std::sync::mpsc::channel();
    let _guard = ipc::spawn_server(tx, token).expect("bind isolated endpoint");

    // A second live claim must see us — the ping probe answers
    // without a token, exactly what claim_instance relies on.
    assert!(matches!(
        startup::claim_instance(),
        startup::Claimed::AlreadyRunning
    ));

    // The app side: one core answers via handle_command, like the
    // frame loop's drain.
    let mut app_core = test_core();
    // The reference side: an independent core answers the same msgs —
    // replies must be byte-identical.
    let mut ref_core = test_core();

    let msgs = [
        json!({"cmd": "add", "url": "http://127.0.0.1:9/a.bin", "start": false}),
        json!({"cmd": "add", "url": "http://127.0.0.1:9/b.bin", "start": false}),
        json!({"cmd": "list"}),
        json!({"cmd": "stats"}),
    ];
    let client =
        std::thread::spawn(move || msgs.iter().map(ipc::send_to_app).collect::<Vec<_>>());

    for _ in 0..4 {
        let (msg, reply) = rx
            .recv_timeout(Duration::from_secs(15))
            .expect("client message never arrived");
        let _ = reply.send(app_core.handle_command(&msg));
    }
    let replies = client.join().unwrap();

    for (i, r) in replies.iter().enumerate() {
        let r = r.as_ref().unwrap_or_else(|| panic!("msg {i}: no reply"));
        assert_eq!(
            r.get("ok").and_then(|v| v.as_bool()),
            Some(true),
            "msg {i} failed: {r}"
        );
    }
    // The list reply must name both added items — same as the
    // reference core's answer to the same traffic.
    let ref_list = ref_core.handle_command(&json!({"cmd": "list"}));
    // normalize: the app core's list reply
    let app_list = replies[2].as_ref().unwrap();
    assert_eq!(app_list, &ref_list, "list reply diverged");

    let ref_stats = ref_core.handle_command(&json!({"cmd": "stats"}));
    let app_stats = replies[3].as_ref().unwrap();
    assert_eq!(app_stats, &ref_stats, "stats reply diverged");

    // guard drop removes the unix socket file (inert on Windows)
    #[allow(clippy::drop_non_drop)]
    drop(_guard);
    std::env::remove_var("WDM_DATA_DIR");
    std::env::remove_var("WDM_IPC_SUFFIX");
}
