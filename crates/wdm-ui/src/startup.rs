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

//! Startup, CLI and single instance. Modes, in check order:
//!
//! ```text
//! wdm-ui                        run the app (single instance)
//! wdm-ui /d URL [/n] [/q]       add a download
//! wdm-ui --native-host          Chrome native messaging host (stdio)
//! wdm-ui --install-host [ID]    write+register native host manifest
//! wdm-ui --minimized            start to tray / hidden window
//! ```

use serde_json::{json, Value};
use std::sync::mpsc::{channel, Receiver, Sender};

use wdm::platform::{ipc, nm};

/// What `parse_args` decided the process should do (the Win32 main()'s
/// early exits, made testable).
#[derive(Debug, Clone, PartialEq)]
pub enum Mode {
    /// Run the GUI. `minimized` = `--minimized`; `start_queue` = `/s`
    /// (start the main queue).
    Run {
        minimized: bool,
        start_queue: bool,
    },
    /// Chrome native-messaging stdio proxy (`wdm_host` stem or
    /// `--native-host`), handled before anything else.
    NativeHost,
    /// `--install-host [id]`: the id is kept only when it looks like a real
    /// Chrome id (32 chars, a-p) and isn't the shipped one.
    InstallHost {
        extra_id: Option<String>,
    },
    /// `--exit`: ask the running instance to quit gracefully over IPC,
    /// then sweep image-locking strays. The MSI runs this before replacing
    /// files — the Restart Manager's WM_CLOSE can't do it, because to WDM
    /// that looks exactly like a user X and the app hides to tray instead
    /// of quitting.
    Exit,
    /// GUI run that also adds a URL once up (when this process won the
    /// single-instance race).
    RunAdd(AddArgs),
    Select(String),
}

/// Command line for a download: `/d URL [/p dir] [/f name] [/q]
/// [/h] [/n] [/a]`, plus `/s` and WDM's `--minimized` / `--ext`.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct AddArgs {
    pub url: String,
    /// `--audio-url` — a separate audio track for the video.
    pub audio_url: Option<String>,
    /// `/p` — where to save.
    pub save_dir: Option<String>,
    /// `/f` — the file name.
    pub filename: Option<String>,
    /// `/a` — add to the download queue without starting.
    pub queue_only: bool,
    /// `/n` — silent mode: no questions.
    pub silent: bool,
    /// `/q` — exit WDM after the download finishes.
    pub exit_after: bool,
    /// `/h` — hang up when done (accepted; WDM has no dial-up).
    pub hang_up: bool,
    /// `/s` — start the main queue too.
    pub start_queue: bool,
    /// `--minimized` seen on the same line.
    pub minimized: bool,
    /// `--ext` — the add came from the browser extension, so the forwarded
    /// message carries `intercepted:true` and take-over/site-exclusion
    /// policy applies like an intercepted add.
    pub from_ext: bool,
}

impl AddArgs {
    pub fn to_cli(&self) -> wdm::appcore::CliAdd {
        wdm::appcore::CliAdd {
            url: self.url.clone(),
            audio_url: self.audio_url.clone(),
            save_dir: self.save_dir.as_ref().map(std::path::PathBuf::from),
            filename: self.filename.clone(),
            queue_only: self.queue_only,
            silent: self.silent,
            exit_after: self.exit_after,
            hang_up: self.hang_up,
        }
    }
}

/// The arg scan: `/d|-d|/u URL`, `/n|-n`, `/q|-q`, `--ext`, a bare
/// http(s)/ftp URL, `--minimized`, host/install modes; unknown args are
/// ignored.
pub fn parse_args(exe_stem: &str, args: &[String]) -> Mode {
    // Host mode can come from the exe NAME (the manifest points at a
    // `wdm_host` hardlink), so check it before any other mode.
    if nm::is_host_invocation(exe_stem, args) {
        return Mode::NativeHost;
    }
    if let Some(i) = args.iter().position(|a| a == "--install-host") {
        let extra_id = args.get(i + 1).and_then(|id| valid_ext_id(id));
        return Mode::InstallHost { extra_id };
    }
    if args.iter().any(|a| a == "--exit") {
        return Mode::Exit;
    }

    let mut a = AddArgs::default();
    let mut url: Option<String> = None;
    let mut i = 0;
    let next = |i: usize| args.get(i + 1).cloned();
    while i < args.len() {
        match args[i].to_ascii_lowercase().as_str() {
            "/select" | "-select" => {
                if let Some(target) = args
                    .get(i + 1)
                    .map(|s| s.trim_matches('"'))
                    .filter(|s| !s.is_empty())
                {
                    return Mode::Select(target.to_owned());
                }
                i += 1;
            }
            "/d" | "-d" | "/u" => {
                url = next(i);
                i += 1;
            }
            "/p" | "-p" => {
                a.save_dir = next(i).filter(|p| !p.trim().is_empty());
                i += 1;
            }
            "/f" | "-f" => {
                a.filename = next(i).filter(|f| !f.trim().is_empty());
                i += 1;
            }
            "--audio-url" => {
                a.audio_url = next(i);
                i += 1;
            }
            "/a" | "-a" => a.queue_only = true,
            "/n" | "-n" => a.silent = true,
            "/q" | "-q" => a.exit_after = true,
            "/h" | "-h" => a.hang_up = true,
            "/s" | "-s" => a.start_queue = true,
            "--minimized" | "--startup" => a.minimized = true,
            "--ext" => a.from_ext = true,
            _ => {
                let raw = args[i].as_str();
                if let Some((prefix, rest)) = raw.split_once(',') {
                    let target = if prefix.eq_ignore_ascii_case("/select") {
                        Some(rest)
                    } else if prefix.eq_ignore_ascii_case("/n") {
                        rest.split_once(',')
                            .filter(|(k, _)| k.eq_ignore_ascii_case("/select"))
                            .map(|(_, v)| v)
                    } else {
                        None
                    };
                    if let Some(s) = target
                        .map(|s| s.trim_matches('"'))
                        .filter(|s| !s.is_empty())
                    {
                        return Mode::Select(s.to_owned());
                    }
                }
                if wdm::util::download_url(raw).is_some() {
                    url = Some(raw.to_string());
                }
            }
        }
        i += 1;
    }
    match url {
        Some(u) => Mode::RunAdd(AddArgs { url: u, ..a }),
        None => Mode::Run {
            minimized: a.minimized,
            start_queue: a.start_queue,
        },
    }
}

/// The `--install-host` id gate: 32 chars, a-p, and not the shipped
/// extension id.
fn valid_ext_id(id: &str) -> Option<String> {
    if id.len() == 32 && id.chars().all(|c| ('a'..='p').contains(&c)) && id != nm::EXT_ID {
        Some(id.to_string())
    } else {
        None
    }
}

/// The IPC channel pair the frame loop drains.
pub struct Ipc {
    pub rx: Receiver<(Value, Sender<Value>)>,
    pub(crate) repaint: std::sync::Arc<std::sync::OnceLock<egui::Context>>,
    /// Keeps the endpoint's cleanup owner alive for the process.
    pub _guard: ipc::ServerGuard,
}

/// Outcome of claiming the single-instance endpoint.
pub enum Claimed {
    /// We are the app — run the GUI with this IPC wiring.
    Server(Ipc),
    /// A live instance already answers — forward and exit.
    AlreadyRunning,
    /// Endpoint broken (not just busy) — run without IPC.
    NoServer,
}

/// Claim the single-instance endpoint with two checks: first a cheap
/// `ping` (answered without the token, so a reply means a live app owns
/// the endpoint; this is what makes detection work on Windows, where the
/// bind always reports Ok), then the bind itself, where Unix reports
/// `AlreadyRunning` cleanly. `send_to_app` stamps the token when the token
/// file is readable.
pub fn claim_instance() -> Claimed {
    if ipc::send_to_app(&json!({"cmd": "ping"})).is_some() {
        return Claimed::AlreadyRunning;
    }
    let token = ipc::init_session_token();
    let (tx, rx) = channel();
    let repaint = std::sync::Arc::new(std::sync::OnceLock::<egui::Context>::new());
    let target = repaint.clone();
    let wake = std::sync::Arc::new(move || {
        if let Some(ctx) = target.get() {
            ctx.request_repaint_of(egui::ViewportId::ROOT);
        }
    });
    match ipc::spawn_server_waking(tx, token, Some(wake)) {
        Ok(guard) => Claimed::Server(Ipc {
            rx,
            repaint,
            _guard: guard,
        }),
        Err(ipc::IpcError::AlreadyRunning) => Claimed::AlreadyRunning,
        Err(_) => Claimed::NoServer,
    }
}

/// Second-instance exit path: forward the add (with start/intercepted
/// flags), or with nothing to forward just raise the running window.
pub fn forward_and_exit(messages: Vec<Value>) -> Result<(), String> {
    for m in messages {
        let reply = ipc::send_to_app(&m)
            .ok_or_else(|| "The running WDM instance did not respond.".to_string())?;
        if reply.get("ok").and_then(Value::as_bool) != Some(true) {
            return Err(reply
                .get("err")
                .and_then(Value::as_str)
                .unwrap_or("The running WDM instance rejected the command.")
                .to_owned());
        }
    }
    Ok(())
}

/// A second instance sends an IPC `add`, `queue_start` for `/s`, or `show`.
pub fn forward_msgs(add: Option<&AddArgs>, start_queue: bool) -> Vec<Value> {
    let mut out = Vec::new();
    if let Some(a) = add {
        let mut m = json!({
            "cmd": "add",
            "url": a.url,
            "start": !a.queue_only,
        });
        if a.from_ext {
            m["intercepted"] = json!(true);
        }
        if a.hang_up {
            m["hang_up"] = json!(true);
        }
        if a.silent {
            m["dialog"] = json!(false);
        }
        if a.queue_only {
            m["queue"] = json!(1);
        }
        if let Some(d) = &a.save_dir {
            m["save_dir"] = json!(d);
        }
        if let Some(f) = &a.filename {
            m["filename"] = json!(f);
        }
        if let Some(audio) = &a.audio_url {
            m["audio"] = json!(audio);
        }
        // Don't forward `/q`: a script must not close WDM while other
        // downloads are running.
        out.push(m);
    }
    if start_queue || add.map(|a| a.start_queue).unwrap_or(false) {
        out.push(json!({"cmd": "queue_start", "id": 1}));
    }
    if out.is_empty() {
        out.push(json!({"cmd": "show"}));
    }
    out
}

/// Drain pending IPC messages for this frame; each reply is the
/// `handle_command` result (the transport already handled ping and token).
pub fn drain(ipc: &Ipc, core: &mut wdm::appcore::AppCore) {
    while let Ok((msg, reply)) = ipc.rx.try_recv() {
        let out = core.handle_command(&msg);
        let _ = reply.send(out);
    }
}

/// `--exit` implementation: graceful first, forceful never-first. Sends
/// the IPC `exit` (the File > Exit path — engine stop plus final save),
/// gives the instance up to 10 s to die, then terminates whatever still
/// locks the image — `wdm_host` native-messaging bridges are stateless
/// and the browser respawns them on demand. Exit code 0 when nothing
/// image-locking survives, 1 otherwise; the installer ignores it either
/// way, the sweep is the point.
pub fn exit_instances() -> i32 {
    use std::time::{Duration, Instant};
    const NAMES: [&str; 2] = ["wdm.exe", "wdm_host.exe"];
    let me = std::process::id();
    let _ = ipc::send_to_app(&json!({"cmd": "exit"}));
    let alive = |names: &[&str]| -> Vec<u32> {
        wdm::platform::sys::processes_named(names, me)
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if alive(&NAMES).is_empty() {
            return 0;
        }
        if Instant::now() >= deadline {
            break;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    for pid in alive(&NAMES) {
        wdm::platform::sys::terminate_pid(pid);
    }
    let deadline = Instant::now() + Duration::from_secs(3);
    while Instant::now() < deadline {
        if alive(&NAMES).is_empty() {
            return 0;
        }
        std::thread::sleep(Duration::from_millis(150));
    }
    i32::from(!alive(&NAMES).is_empty())
}
