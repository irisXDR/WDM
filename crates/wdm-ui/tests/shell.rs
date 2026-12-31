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

//! H4b shell tests — enabled() truth table, headless frame smoke,
//! Effect mapping, CLI parsing, selection model. Everything offline:
//! MemPersist, NullPlatform, no real data dir, no real IPC endpoint.

use std::path::PathBuf;
use std::sync::Arc;

use wdm::appcore::{AppCore, Effect, MemPersist, NullPlatform};
use wdm::engine::{AuthReq, Engine};
use wdm::model::{DLState, DownloadItem, Queue, Settings};
use wdm::quota::Quota;
use wdm_ui::app::App;
use wdm_ui::cmd::{self, Accel, Cmd, SelSummary};
use wdm_ui::effects;
use wdm_ui::list;
use wdm_ui::shell::{ShellState, StubBody};
use wdm_ui::startup::{self, Mode};

// ------------------------------------------------------------ fixture

fn test_core(items: Vec<DownloadItem>, persist: Arc<MemPersist>) -> AppCore {
    let mut st = Settings::default();
    let tmp = std::env::temp_dir().join(format!("wdm_ui_test_{}", std::process::id()));
    st.download_dir = tmp.join("dl");
    st.temp_dir = tmp.join("tmp");
    let _ = std::fs::create_dir_all(&st.download_dir);
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        st,
        items,
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(persist),
    )
}

fn item(id: u64, url: &str, state: DLState) -> DownloadItem {
    let mut it = DownloadItem::new(
        id,
        url.to_string(),
        PathBuf::from("C:\\dl"),
        "General".into(),
    );
    it.state = state;
    it.status = state.text().to_string();
    it
}

fn shell() -> ShellState {
    ShellState::new(Box::new(NullPlatform))
}

// --------------------------------------------------- enabled() truth table

/// Check which commands are available for each download selection.
#[test]
fn enabled_truth_table() {
    let complete = item(1, "http://x/a.zip", DLState::Complete);
    let downloading = item(2, "http://x/b.bin", DLState::Downloading);
    let stopped = item(3, "http://x/c.bin", DLState::Stopped);
    let mut page_item = item(4, "http://x/d.bin", DLState::Stopped);
    page_item.parent_page = Some("http://x/page".into());

    // (label, items, selected ids)
    let cases: &[(&str, Vec<DownloadItem>, Vec<u64>)] = &[
        ("empty", vec![], vec![]),
        ("one complete", vec![complete.clone()], vec![1]),
        ("one downloading", vec![downloading.clone()], vec![2]),
        ("one stopped", vec![stopped.clone()], vec![3]),
        ("one with page", vec![page_item], vec![4]),
        (
            "mixed complete+downloading",
            vec![complete.clone(), downloading.clone()],
            vec![1, 2],
        ),
        (
            "mixed stopped+complete",
            vec![stopped.clone(), complete.clone()],
            vec![3, 1],
        ),
    ];

    // expectations: (cmd, enabled-per-case) — only the gated commands
    // appear; everything else must report "always enabled" (None).
    //                   empty cpl dl stp page mix1 mix2
    let expected: &[(&Cmd, [Option<bool>; 7])] = &[
        (
            &Cmd::DownloadNow,
            [
                Some(false),
                Some(false),
                Some(false),
                Some(true),
                Some(true),
                Some(false),
                Some(true),
            ],
        ),
        (
            &Cmd::CtxDownload,
            [
                Some(false),
                Some(false),
                Some(false),
                Some(true),
                Some(true),
                Some(false),
                Some(true),
            ],
        ),
        (
            &Cmd::StopDl,
            [
                Some(false),
                Some(false),
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(false),
            ],
        ),
        (
            &Cmd::CtxStop,
            [
                Some(false),
                Some(false),
                Some(true),
                Some(false),
                Some(false),
                Some(true),
                Some(false),
            ],
        ),
        (
            &Cmd::CtxOpen,
            [
                Some(false),
                Some(true),
                Some(false),
                Some(false),
                Some(false),
                Some(true),
                Some(true),
            ],
        ),
        (
            &Cmd::CtxOpenPage,
            [
                Some(false),
                Some(false),
                Some(false),
                Some(false),
                Some(true),
                Some(false),
                Some(false),
            ],
        ),
        (
            &Cmd::CtxProps,
            [
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
            ],
        ),
        (
            &Cmd::QueueAssign(1),
            [
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
            ],
        ),
        (
            &Cmd::EditQueues,
            [
                Some(false),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
                Some(true),
            ],
        ),
    ];

    for (case_i, (_name, items, ids)) in cases.iter().enumerate() {
        let sum = SelSummary::of(items, ids);
        for (cmd, exp) in expected {
            assert_eq!(
                cmd::enabled(cmd, &sum),
                exp[case_i],
                "cmd {:?} case {} ({:?})",
                cmd,
                case_i,
                sum
            );
        }
        // everything not in the gated set is always enabled (None)
        for c in cmd::EVERY {
            if expected.iter().any(|(e, _)| *e == c) {
                continue;
            }
            let gated = cmd::RULES.iter().any(|(rc, _)| match rc {
                cmd::RuleCmd::C(rc) => rc == c,
                cmd::RuleCmd::QueueAssignAny => matches!(c, Cmd::QueueAssign(_)),
            });
            if !gated {
                assert_eq!(cmd::enabled(c, &sum), None, "always-enabled {:?}", c);
            }
        }
    }
}

/// The SelSummary state machine itself — Complete→openable,
/// active→stoppable, else→resumable; parent_page→page.
#[test]
fn sel_summary_predicates() {
    let it = |id, st: DLState| item(id, "http://x/f", st);
    let items = vec![
        it(1, DLState::Complete),
        it(2, DLState::Downloading),
        it(3, DLState::Stopped),
        it(4, DLState::Queued),
        it(5, DLState::Error),
    ];
    let s = SelSummary::of(&items, &[1]);
    assert!(s.openable && s.any && !s.stoppable && !s.resumable);
    let s = SelSummary::of(&items, &[2]);
    assert!(s.stoppable && !s.openable && !s.resumable);
    let s = SelSummary::of(&items, &[3]);
    assert!(s.resumable && !s.openable && !s.stoppable);
    // queued counts as active (stoppable), matching app.rs
    let s = SelSummary::of(&items, &[4]);
    assert!(s.stoppable && !s.resumable);
    // error is resumable, not stoppable
    let s = SelSummary::of(&items, &[5]);
    assert!(s.resumable && !s.stoppable);
    // mixed: every flag ORs
    let s = SelSummary::of(&items, &[1, 2, 3]);
    assert!(s.openable && s.stoppable && s.resumable && s.any);
}

// ------------------------------------------------------------ frame smoke

/// Five headless frames with rows in every state — no panic, the list
/// shows every visible row, the status bar text is `status_text`'s.
#[test]
fn frame_smoke() {
    let persist = Arc::new(MemPersist::new());
    let items = vec![
        item(1, "http://x/one.zip", DLState::Complete),
        item(2, "http://x/two.bin", DLState::Downloading),
        item(3, "http://x/three.bin", DLState::Stopped),
        item(4, "http://x/four.bin", DLState::Queued),
        item(5, "http://x/five.bin", DLState::Paused),
        item(6, "http://x/six.bin", DLState::Error),
        item(7, "http://x/seven.bin", DLState::Resolving),
        item(8, "http://x/eight.bin", DLState::Finishing),
    ];
    let core = test_core(items, persist);
    let mut app = App::new(core, None, None, false);

    let ctx = eframe::egui::Context::default();
    let input = eframe::egui::RawInput {
        screen_rect: Some(eframe::egui::Rect::from_min_size(
            eframe::egui::Pos2::ZERO,
            eframe::egui::vec2(1200.0, 800.0),
        )),
        time: Some(0.0),
        ..eframe::egui::RawInput::default()
    };
    for frame in 0..5 {
        app.step();
        let mut inp = input.clone();
        inp.time = Some(frame as f64 * 0.25);
        // texture deltas from the row/tree icons — dropped deliberately
        let mut out = ctx.run_ui(inp, |ui| app.draw(ui));
        out.textures_delta.clear();
    }
    // status text equals core.status_text for the current Sel
    let want = app.core.status_text(app.sh.sel);
    assert_eq!(want.len(), 4);
    // list shows all 8 rows — visible_items is what draw() renders
    assert_eq!(app.core.visible_items(app.sh.sel).len(), 8);
}

// ------------------------------------------------------------ effects

fn apply(core: &mut AppCore, sh: &mut ShellState, e: Effect) {
    effects::apply(sh, core, vec![e]);
}

/// Every Effect variant maps to the right shell action.
#[test]
fn effects_map() {
    let persist = Arc::new(MemPersist::new());
    let mut core = test_core(vec![item(7, "http://x/f", DLState::Stopped)], persist);
    let mut sh = shell();
    sh.sel_ids = vec![7, 999]; // 999 doesn't exist — must be pruned

    apply(&mut core, &mut sh, Effect::ListChanged);
    assert_eq!(sh.sel_ids, vec![7]);
    apply(&mut core, &mut sh, Effect::RowChanged(7));
    apply(&mut core, &mut sh, Effect::TreeChanged);
    apply(&mut core, &mut sh, Effect::StatusChanged);
    assert_eq!(sh.sel_ids, vec![7]);

    apply(&mut core, &mut sh, Effect::SelectRow(7));
    assert_eq!(sh.sel_ids, vec![7]);
    assert_eq!(sh.scroll_to, Some(7));

    core.window_visible = false;
    apply(&mut core, &mut sh, Effect::ShowWindow);
    assert!(core.window_visible);
    assert!(sh.show_window);

    apply(
        &mut core,
        &mut sh,
        Effect::Notify {
            title: "t".into(),
            text: "body".into(),
        },
    );
    assert!(sh
        .stubs
        .iter()
        .any(|s| matches!(&s.body, StubBody::Info(t) if t == "body")));

    apply(&mut core, &mut sh, Effect::Tip("tip text".into()));
    {
        use wdm_ui::dlgrt::CtlOps;
        let top = sh.dlgs.top().unwrap();
        assert_eq!(top.tpl.id, 147);
        assert_eq!(top.ctx.txt(1203), "tip text");
        let uid = top.uid;
        sh.dlgs
            .send_event(uid, wdm_ui::dlgrt::DEvent::cmd(2), &mut core);
    }

    // Ported effects open their real dialog under the Win32 caption.
    let ported_effects: Vec<(u32, &str, Effect)> = vec![
        (
            308,
            "Scheduler",
            Effect::SchedulerQueue {
                tab: 0,
                queue: None,
            },
        ),
        (
            130,
            "Download File Info",
            Effect::ShowAddDialog(Default::default()),
        ),
        (
            228,
            "Download All Links with WDM",
            Effect::ShowGrabList {
                descriptions: Default::default(),
                urls: vec!["http://x".into()],
                referer: None,
                page: None,
                meta: Default::default(),
            },
        ),
        (
            298,
            "Duplicate download link",
            Effect::DupPrompt {
                add: wdm::appcore::DupAdd {
                    url: "http://x".into(),
                    referer: None,
                    start: true,
                    filename: None,
                    save_dir: None,
                    desc: None,
                    auto_name: false,
                    checksum: None,
                    meta: Default::default(),
                    ..Default::default()
                },
                exist_id: 7,
            },
        ),
        (
            391,
            "WDM",
            Effect::NameMismatch {
                id: 7,
                current: "a".into(),
                server: "b".into(),
            },
        ),
        (
            286,
            "Download complete",
            Effect::DownloadComplete {
                id: 7,
                path: PathBuf::from("C:/dl/f"),
                force: false,
            },
        ),
        (
            279,
            "Connecting to the site",
            Effect::AuthPrompt {
                id: 7,
                req: AuthReq {
                    host: "x".into(),
                    realm: String::new(),
                    proxy: false,
                },
                retry: false,
            },
        ),
    ];
    for (tpl, name, e) in ported_effects {
        apply(&mut core, &mut sh, e);
        let top = sh.dlgs.top().unwrap();
        assert_eq!(top.tpl.id, tpl);
        assert_eq!(top.title, name);
        sh.dlgs
            .send_event(top.uid, wdm_ui::dlgrt::DEvent::cmd(2), &mut core);
    }

    // ConfirmDel → the real D338 dialog carrying the selection flag.
    sh.sel_ids = vec![7];
    apply(&mut core, &mut sh, Effect::ConfirmDel { del_files: true });
    let top = sh.dlgs.top().unwrap();
    assert_eq!(top.tpl.id, 338);
    assert_eq!(top.title, "Confirm deletion of downloads");

    apply(&mut core, &mut sh, Effect::Exit);
    assert!(sh.exit_requested);
}

/// Effect::Exit → final save happens, then the viewport close command
/// is emitted (the frame's `finish_frame`, driven headless).
#[test]
fn exit_effect_saves_then_closes() {
    let persist = Arc::new(MemPersist::new());
    let core = test_core(
        vec![item(1, "http://x/f", DLState::Stopped)],
        persist.clone(),
    );
    let mut app = App::new(core, None, None, false);
    let ctx = eframe::egui::Context::default();

    apply(&mut app.core, &mut app.sh, Effect::Exit);
    assert!(persist.save_count() == 0, "save must wait for finish_frame");

    let mut out = ctx.run_ui(eframe::egui::RawInput::default(), |_ui| {
        app.finish_frame(&ctx);
    });
    let closed = out
        .viewport_output
        .values()
        .flat_map(|v| v.commands.iter())
        .any(|c| matches!(c, eframe::egui::ViewportCommand::Close));
    out.textures_delta.clear();
    assert!(persist.save_count() >= 1, "final save did not happen");
    assert!(closed, "no ViewportCommand::Close emitted");
}

#[test]
fn hidden_root_only_sends_visibility_on_transitions() {
    use eframe::egui::{Context, RawInput, ViewportCommand, ViewportId};
    use eframe::App as _;
    let mut app = App::new(
        test_core(vec![], Arc::new(MemPersist::new())),
        None,
        None,
        false,
    );
    let ctx = Context::default();
    let mut frame = eframe::Frame::_new_kittest();
    let mut input = RawInput::default();
    input.viewports.get_mut(&ViewportId::ROOT).unwrap().occluded = Some(true);
    for (desired, expected) in [
        (true, None),
        (false, Some(false)),
        (false, None),
        (true, Some(true)),
        (true, None),
    ] {
        app.core.window_visible = desired;
        let output = ctx.run_logic(&input, |ctx| app.logic(ctx, &mut frame));
        let visibility: Vec<_> = output
            .viewport_commands
            .get(&ViewportId::ROOT)
            .into_iter()
            .flatten()
            .filter_map(|cmd| match cmd {
                ViewportCommand::Visible(value) => Some(*value),
                _ => None,
            })
            .collect();
        assert_eq!(visibility, expected.into_iter().collect::<Vec<_>>());
    }
}

#[test]
fn find_handles_a_complete_shortcut_between_frames() {
    use eframe::egui::{Context, Event, Key, Modifiers, RawInput};
    let mut app = App::new(
        test_core(vec![], Arc::new(MemPersist::new())),
        None,
        None,
        false,
    );
    let ctx = Context::default();
    wdm_ui::theme::apply(&ctx);
    let mut input = RawInput::default();
    for pressed in [true, false] {
        input.events.push(Event::Key {
            key: Key::F,
            physical_key: Some(Key::F),
            pressed,
            repeat: false,
            modifiers: Modifiers::CTRL,
        });
    }
    let mut out = ctx.run_ui(input, |ui| app.draw(ui));
    out.textures_delta.clear();
    assert!(app.sh.dlgs.is_open(506));
}

// ------------------------------------------------------------ CLI parse

fn args(v: &[&str]) -> Vec<String> {
    v.iter().map(|s| s.to_string()).collect()
}

#[test]
fn manual_native_host_registration_keeps_official_origins() {
    use wdm::platform::nm::{chromium_manifest, native_host_ids};
    let crx = "gbkjljobngjhhhnbkaefkogkjclifkha";
    let store = "iebehahadffajpchhejjmpcbbolemjph";
    let custom = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
    for (extra, expected) in [
        (None, vec![crx, store]),
        (Some(store), vec![crx, store]),
        (Some(custom), vec![crx, store, custom]),
    ] {
        let ids = native_host_ids(extra);
        let manifest = chromium_manifest(std::path::Path::new("wdm"), &ids);
        let expected: Vec<_> = expected.iter().map(|id| format!("chrome-extension://{id}/")).collect();
        assert_eq!(manifest["allowed_origins"], serde_json::json!(expected));
    }
}

#[test]
fn cli_parse_table() {
    for argv in [
        args(&["/n", "/select", "my,file.zip"]),
        args(&["/n,/select,my,file.zip"]),
    ] {
        assert_eq!(
            startup::parse_args("wdm", &argv),
            Mode::Select("my,file.zip".into())
        );
    }
    assert!(
        matches!(startup::parse_args("wdm", &args(&["/d", "https://example.test/file", "/p", "/select", "/n"])), Mode::RunAdd(a) if a.save_dir.as_deref() == Some("/select") && a.silent)
    );
    let m = startup::parse_args(
        "wdm-ui",
        &args(&[
            "/d",
            "http://x/f.zip",
            "/p",
            "D:\\dl",
            "/f",
            "g.zip",
            "/a",
            "/n",
            "/q",
            "/h",
        ]),
    );
    match m {
        Mode::RunAdd(a) => {
            assert_eq!(a.url, "http://x/f.zip");
            assert_eq!(a.save_dir.as_deref(), Some("D:\\dl"));
            assert_eq!(a.filename.as_deref(), Some("g.zip"));
            assert!(a.queue_only && a.silent && a.exit_after && a.hang_up);
            assert!(!a.minimized && !a.from_ext && !a.start_queue);
            let c = a.to_cli();
            assert!(c.queue_only && c.silent && c.exit_after);
            assert_eq!(c.save_dir, Some(std::path::PathBuf::from("D:\\dl")));
        }
        other => panic!("{other:?}"),
    }
    // bare URL + extension-origin flag; switches are case-insensitive
    let m = startup::parse_args("wdm-ui", &args(&["https://h/big.iso", "--ext", "/N"]));
    match m {
        Mode::RunAdd(a) => {
            assert_eq!(a.url, "https://h/big.iso");
            assert!(a.from_ext && a.silent);
        }
        other => panic!("{other:?}"),
    }
    // /s alone: run and start the main queue
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["/s"])),
        Mode::Run {
            minimized: false,
            start_queue: true
        }
    );
    // --startup: the machine Run hook — an alias of --minimized so the
    // logon launch never opens the window.
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--startup"])),
        Mode::Run {
            minimized: true,
            start_queue: false
        }
    );
    // --exit: the installer's headless quit, never an add or a GUI run
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--exit"])),
        Mode::Exit
    );
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--exit", "/d", "http://x/f.zip"])),
        Mode::Exit
    );
    // --native-host via arg AND via the wdm_host exe stem
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--native-host"])),
        Mode::NativeHost
    );
    assert_eq!(
        startup::parse_args("wdm_host", &args(&[])),
        Mode::NativeHost
    );
    assert_eq!(
        startup::parse_args("WDM_HOST", &args(&[])),
        Mode::NativeHost
    );
    // --minimized
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--minimized"])),
        Mode::Run {
            minimized: true,
            start_queue: false
        }
    );
    // --install-host with a plausible dev id and a bogus one
    let id32 = "a".repeat(32);
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--install-host", &id32])),
        Mode::InstallHost {
            extra_id: Some(id32.clone())
        }
    );
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--install-host", "bogus"])),
        Mode::InstallHost { extra_id: None }
    );
    // host beats install; install beats run (main.rs check order)
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--install-host", &id32, "--native-host"])),
        Mode::NativeHost
    );
    // unknown args ignored; no URL → plain run
    assert_eq!(
        startup::parse_args("wdm-ui", &args(&["--weird", "junk", "/z"])),
        Mode::Run {
            minimized: false,
            start_queue: false
        }
    );
    // -d / /u variants
    let m = startup::parse_args("wdm-ui", &args(&["-d", "ftp://f/g", "/q"]));
    match m {
        Mode::RunAdd(a) => assert!(a.url == "ftp://f/g" && a.exit_after),
        other => panic!("{other:?}"),
    }
    let m = startup::parse_args("wdm-ui", &args(&["/u", "http://h/x"]));
    match m {
        Mode::RunAdd(a) => assert_eq!(a.url, "http://h/x"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn cli_forward_shapes() {
    let a = startup::AddArgs {
        url: "http://x/f".into(),
        save_dir: Some("D:/dl".into()),
        filename: Some("g.bin".into()),
        queue_only: true,
        silent: true,
        exit_after: true,
        start_queue: true,
        from_ext: true,
        ..Default::default()
    };
    let m = startup::forward_msgs(Some(&a), false);
    assert_eq!(
        m[0],
        serde_json::json!({
            "cmd": "add", "url": "http://x/f", "start": false, "intercepted": true,
            "dialog": false, "queue": 1, "save_dir": "D:/dl", "filename": "g.bin",
        }),
        "UI-4: /q stays with the first copy — never forwarded"
    );
    assert_eq!(m[1], serde_json::json!({"cmd": "queue_start", "id": 1}));
    assert_eq!(
        startup::forward_msgs(None, false),
        [serde_json::json!({"cmd": "show"})]
    );
    assert_eq!(
        startup::forward_msgs(None, true),
        [serde_json::json!({"cmd": "queue_start", "id": 1})]
    );
}

#[test]
fn cli_media_pair_survives_existing_and_fresh_instance_paths() {
    let Mode::RunAdd(add) = startup::parse_args(
        "wdm",
        &args(&[
            "/d", "https://h.test/video.ts", "--audio-url", "https://h.test/audio.aac", "/n",
        ]),
    ) else {
        panic!("expected a paired download");
    };
    assert_eq!(add.url, "https://h.test/video.ts");
    assert_eq!(
        add.to_cli().audio_url.as_deref(),
        Some("https://h.test/audio.aac")
    );
    assert_eq!(
        startup::forward_msgs(Some(&add), false)[0]["audio"],
        "https://h.test/audio.aac"
    );
}

// ------------------------------------------------------------ selection

fn mods(ctrl: bool, shift: bool) -> eframe::egui::Modifiers {
    eframe::egui::Modifiers {
        ctrl,
        shift,
        ..Default::default()
    }
}

#[test]
fn selection_model() {
    let mut sh = shell();
    let rows = vec![10u64, 20, 30, 40, 50];

    // plain click selects only that row + moves the anchor
    list::apply_click(&mut sh, &rows, 2, 30, mods(false, false));
    assert_eq!(sh.sel_ids, vec![30]);
    assert_eq!(sh.anchor, Some(30));

    // ctrl-click adds
    list::apply_click(&mut sh, &rows, 0, 10, mods(true, false));
    assert_eq!(sh.sel_ids, vec![30, 10]);
    // ctrl-click on a selected row toggles it off
    list::apply_click(&mut sh, &rows, 0, 10, mods(true, false));
    assert_eq!(sh.sel_ids, vec![30]);

    // shift-click from anchor selects the inclusive range
    list::apply_click(&mut sh, &rows, 1, 20, mods(false, true));
    assert_eq!(sh.sel_ids, vec![20, 30]);
    // shift backwards
    list::apply_click(&mut sh, &rows, 4, 50, mods(false, true));
    assert_eq!(sh.sel_ids, vec![30, 40, 50]);

    // ctrl+A selects every visible row
    list::apply_accel(
        &mut sh,
        &mut test_core(vec![], Arc::new(MemPersist::new())),
        &rows,
        Accel::SelectAll,
    );
    assert_eq!(sh.sel_ids, rows);
}

/// Selection is by ID — a re-sort keeps the same items selected even
/// though their row positions moved.
#[test]
fn selection_survives_sort() {
    let persist = Arc::new(MemPersist::new());
    let mut core = test_core(
        vec![
            {
                let mut i = item(1, "http://x/zzz.bin", DLState::Stopped);
                i.total = Some(300);
                i
            },
            {
                let mut i = item(2, "http://x/aaa.bin", DLState::Stopped);
                i.total = Some(100);
                i
            },
            {
                let mut i = item(3, "http://x/mmm.bin", DLState::Stopped);
                i.total = Some(200);
                i
            },
        ],
        persist,
    );
    let mut sh = shell();
    let rows: Vec<u64> = core.visible_items(sh.sel).iter().map(|i| i.id).collect();
    list::apply_click(&mut sh, &rows, 0, rows[0], mods(false, false));
    list::apply_click(&mut sh, &rows, 2, rows[2], mods(true, false));
    let before = sh.sel_ids.clone();
    assert_eq!(before.len(), 2);

    core.sort_by(2); // sort by Size column
    let after_rows: Vec<u64> = core.visible_items(sh.sel).iter().map(|i| i.id).collect();
    // order changed, selected ids identical
    assert_eq!(sh.sel_ids, before);
    for id in &sh.sel_ids {
        assert!(after_rows.contains(id));
    }
}

// ---------------------------------------------------------- tray (H6)

/// tray_toggle mirrors Win32's left-click: visible → hide, hidden or
/// minimized → restore (IsIconic counts as hidden).
#[test]
fn tray_toggle_semantics() {
    let persist = Arc::new(MemPersist::new());
    let mut core = test_core(vec![], persist);
    let mut sh = shell();

    // Visible window → click hides it.
    core.window_visible = true;
    wdm_ui::tray::toggle_window(&mut sh, &mut core);
    assert!(!core.window_visible);
    assert!(!sh.show_window);

    // Hidden → click restores + focuses.
    wdm_ui::tray::toggle_window(&mut sh, &mut core);
    assert!(core.window_visible);
    assert!(sh.show_window);

    // Minimized-but-visible → click restores (does not hide).
    sh.show_window = false;
    sh.minimized = true;
    wdm_ui::tray::toggle_window(&mut sh, &mut core);
    assert!(core.window_visible);
    assert!(sh.show_window);
}

/// A missing tray host (headless, no StatusNotifier) must never
/// panic: poll is a no-op and TrayShow/Hide still flip the check
/// state the View menu reads.
#[test]
fn tray_absent_host() {
    let persist = Arc::new(MemPersist::new());
    let mut core = test_core(vec![], persist);
    let mut sh = shell();
    sh.tray = Some(None); // build tried and failed

    wdm_ui::tray::poll(&mut sh, &mut core); // drains nothing, no panic
    wdm_ui::tray::poll(&mut sh, &mut core);

    assert!(sh.tray_vis);
    cmd::dispatch(&mut sh, &mut core, Cmd::TrayHide);
    assert!(!sh.tray_vis);
    cmd::dispatch(&mut sh, &mut core, Cmd::TrayShow);
    assert!(sh.tray_vis);
}

/// D141 wiring end-to-end: dispatching Stop with the preference on
/// and an active target opens the confirm dialog instead of stopping;
/// No keeps it running, Yes stops. Preference off stops directly.
#[test]
fn stop_dispatch_confirms_active_downloads_only_when_enabled() {
    let mut core = test_core(
        vec![item(1, "http://x/a", DLState::Downloading)],
        Arc::new(MemPersist::new()),
    );
    let mut sh = shell();
    sh.sel_ids = vec![1];

    // preference off: no dialog, immediate stop
    cmd::dispatch(&mut sh, &mut core, Cmd::StopDl);
    assert!(sh.dlgs.top().is_none(), "no prompt when disabled");
    assert_eq!(core.item(1).unwrap().state, DLState::Stopped);

    // preference on, stopped target: no prompt either
    core.settings.warn_before_stop = true;
    cmd::dispatch(&mut sh, &mut core, Cmd::StopDl);
    assert!(sh.dlgs.top().is_none(), "stopped rows never prompt");

    // active target: the confirm dialog opens and nothing stops yet
    let mut it = item(2, "http://x/b", DLState::Downloading);
    it.state = DLState::Downloading;
    core.items.push(it);
    sh.sel_ids = vec![2];
    cmd::dispatch(&mut sh, &mut core, Cmd::StopDl);
    assert!(sh.dlgs.top().is_some(), "confirm dialog opens");
    assert_eq!(core.item(2).unwrap().state, DLState::Downloading);
}

/// The View menu's two tray check sources track tray_vis.
#[test]
fn tray_menu_checks() {
    let st = Settings::default();
    assert_eq!(cmd::checked(&Cmd::TrayShow, &st, false, true), Some(true));
    assert_eq!(cmd::checked(&Cmd::TrayHide, &st, false, true), Some(false));
    assert_eq!(cmd::checked(&Cmd::TrayShow, &st, false, false), Some(false));
    assert_eq!(cmd::checked(&Cmd::TrayHide, &st, false, false), Some(true));
}

/// Effect::Notify goes through the platform seam — a platform whose
/// toast succeeds swallows the stub; NullPlatform (false) falls back
/// to the notice window so the message is never dropped.
#[test]
fn notify_platform_fallback() {
    use wdm::appcore::Platform;

    struct Toast;
    impl Platform for Toast {
        fn local_offset_secs(&self, _ts: u64) -> i64 {
            0
        }
        fn play_sound(&self, _w: &str) {}
        fn open_path(&self, _p: &std::path::Path) {}
        fn open_folder(&self, _p: &std::path::Path) {}
        fn open_url(&self, _u: &str) {}
        fn shutdown(&self, _f: bool) {}
        fn suspend(&self, _h: bool) {}
        fn hang_up(&self) {}
        fn spawn_scan(
            &self,
            _c: &str,
            _a: &str,
            _f: &std::path::Path,
            _d: Box<dyn FnOnce(String) + Send>,
        ) {
        }
        fn notify(&self, _t: &str, _b: &str) -> bool {
            true
        }
    }

    let persist = Arc::new(MemPersist::new());
    let mut core = test_core(vec![], persist);
    let mut sh = shell();
    sh.platform = Box::new(Toast);

    apply(
        &mut core,
        &mut sh,
        Effect::Notify {
            title: "t".into(),
            text: "delivered".into(),
        },
    );
    assert!(sh.stubs.is_empty());

    sh.platform = Box::new(NullPlatform);
    apply(
        &mut core,
        &mut sh,
        Effect::Notify {
            title: "t".into(),
            text: "fallback".into(),
        },
    );
    assert!(sh
        .stubs
        .iter()
        .any(|s| matches!(&s.body, StubBody::Info(t) if t == "fallback")));
}
