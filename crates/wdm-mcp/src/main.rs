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

//! `wdm-mcp`: a Model Context Protocol server that lets AI agents drive the
//! running WDM app.
//!
//! Transport: newline-delimited JSON-RPC 2.0 on stdio. Backend: the
//! profile's local IPC endpoint, shared with browser native messaging and
//! CLI forwarding; the sibling desktop app is launched if needed.

use serde_json::{json, Value};
use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Command, Stdio};
use wdm::platform::ipc::send_to_app;

fn launch_gui(exe: &Path) -> bool {
    exe.is_file()
        && Command::new(exe)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .is_ok()
}

/// Bring the app up if it isn't running: launch the sibling wdm.exe, then
/// poll `ping` until the pipe answers (or ~10s pass).
fn ensure_running() -> bool {
    if send_to_app(&json!({"cmd": "ping"})).is_some() {
        return true;
    }
    let gui = if cfg!(windows) { "wdm.exe" } else { "wdm" };
    // Resolve the sibling executable without searching PATH.
    let started = std::env::current_exe().is_ok_and(|exe| launch_gui(&exe.with_file_name(gui)));
    #[cfg(windows)]
    let started = started
        || [
            std::env::var_os("LOCALAPPDATA")
                .map(|d| std::path::PathBuf::from(d).join("Programs\\WDM\\wdm.exe")),
            std::env::var_os("ProgramFiles")
                .map(|d| std::path::PathBuf::from(d).join("WDM\\wdm.exe")),
        ]
        .into_iter()
        .flatten()
        .any(|exe| exe.is_absolute() && launch_gui(&exe));
    if !started {
        return false;
    }
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(200));
        if send_to_app(&json!({"cmd": "ping"})).is_some() {
            return true;
        }
    }
    false
}

fn cmd(msg: Value) -> Result<Value, String> {
    if !ensure_running() {
        return Err("WDM is not running and could not be launched".into());
    }
    match send_to_app(&msg) {
        Some(v) => Ok(v),
        None => Err("lost connection to WDM".into()),
    }
}

fn tool_result(out: Result<Value, String>) -> Value {
    match out {
        Ok(v) => {
            if v.get("ok").and_then(|b| b.as_bool()) == Some(false) {
                json!({
                    "content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap()}],
                    "isError": true,
                })
            } else {
                json!({"content": [{"type": "text", "text": serde_json::to_string_pretty(&v).unwrap()}]})
            }
        }
        Err(e) => json!({
            "content": [{"type": "text", "text": e}],
            "isError": true,
        }),
    }
}

fn tools() -> Value {
    json!([
        {
            "name": "wdm_ping",
            "description": "Check whether WDM is running and get its version.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "wdm_list_downloads",
            "description": "List all downloads in WDM with id, filename, state, status, sizes, speed and queue. Optionally filter by state (Downloading, Complete, Stopped, Error, Paused, Queued, Resolving, Finishing).",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "state": {"type": "string", "description": "Optional state filter, e.g. \"Downloading\"."},
                },
            },
        },
        {
            "name": "wdm_get_download",
            "description": "Get full details of one download by id.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer", "description": "Download id from wdm_list_downloads."}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_add_download",
            "description": "Add a URL to WDM and return its download id. Set start=false to leave it stopped, or queue_id to file it into a queue.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "url": {"type": "string"},
                    "audio_url": {"type": "string", "description": "Optional separate audio track to merge with the video at url. A video-only MPEG-TS and an ADTS AAC track are saved together as .ts."},
                    "filename": {"type": "string", "description": "Optional file name override."},
                    "referer": {"type": "string"},
                    "description": {"type": "string", "description": "Note stored on the download."},
                    "save_dir": {"type": "string", "description": "Optional destination folder (default: the file-type category's folder, else Downloads)."},
                    "checksum": {"type": "string", "description": "Optional expected hash to verify after download: \"md5:…\", \"sha1:…\", \"sha256:…\" or a bare hex digest (length infers the algorithm). A mismatch marks the download Error instead of Complete."},
                    "start": {"type": "boolean", "description": "Start immediately (default true)."},
                    "queue_id": {"type": "integer", "description": "Assign to a queue id after adding."},
                },
                "required": ["url"],
            },
        },
        {
            "name": "wdm_start_download",
            "description": "Start or resume a stopped/queued download by id.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_pause_download",
            "description": "Pause a running download by id (resumable servers keep progress).",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_stop_download",
            "description": "Stop a running download by id. Progress is kept so it can resume later.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_remove_download",
            "description": "Remove downloads from the list. Pass id for one download or ids for a batch. delete_file also deletes the files on disk.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "id": {"type": "integer"},
                    "ids": {"type": "array", "items": {"type": "integer"}, "description": "Remove several downloads at once."},
                    "delete_file": {"type": "boolean", "description": "Also delete the file on disk (default false)."},
                },
            },
        },
        {
            "name": "wdm_open_download",
            "description": "Open a completed download's file with its associated application.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_open_folder",
            "description": "Open the folder containing a download's file.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_list_queues",
            "description": "List download queues with running state, concurrency limits and member ids.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "wdm_start_queue",
            "description": "Start a queue: begins downloading its items up to its concurrency limit.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_stop_queue",
            "description": "Stop a running queue and all downloads belonging to it.",
            "inputSchema": {
                "type": "object",
                "properties": {"id": {"type": "integer"}},
                "required": ["id"],
            },
        },
        {
            "name": "wdm_assign_queue",
            "description": "Assign downloads to a queue.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "ids": {"type": "array", "items": {"type": "integer"}},
                    "queue_id": {"type": "integer"},
                },
                "required": ["ids", "queue_id"],
            },
        },
        {
            "name": "wdm_get_stats",
            "description": "Get counts by state, aggregate speed and limiter settings.",
            "inputSchema": {"type": "object", "properties": {}},
        },
        {
            "name": "wdm_set_speed_limit",
            "description": "Set WDM's global speed limiter: rate in KB/s (applied to the combined bandwidth of all downloads) and/or turn it on/off. Changes apply live to running downloads.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "kbs": {"type": "integer", "description": "Rate limit in KB/s."},
                    "on": {"type": "boolean", "description": "Turn the limiter on (true) or off (false)."},
                },
            },
        },
        {
            "name": "wdm_show_window",
            "description": "Bring the WDM main window to the foreground.",
            "inputSchema": {"type": "object", "properties": {}},
        },
    ])
}

fn call_tool(name: &str, args: &Value) -> Result<Value, String> {
    let id = || args.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
    match name {
        "wdm_ping" => {
            send_to_app(&json!({"cmd": "ping"})).ok_or_else(|| "WDM is not running".to_string())
        }
        "wdm_list_downloads" => {
            let mut m = json!({"cmd": "list"});
            if let Some(s) = args.get("state").and_then(|v| v.as_str()) {
                m["state"] = json!(s);
            }
            cmd(m)
        }
        "wdm_get_download" => cmd(json!({"cmd": "info", "id": id()})),
        "wdm_add_download" => {
            let url = args
                .get("url")
                .and_then(|u| u.as_str())
                .ok_or_else(|| "missing url".to_string())?;
            let mut m = json!({"cmd": "add", "url": url, "dialog": false});
            if let Some(v) = args.get("audio_url").and_then(Value::as_str) {
                m["audio"] = json!(v);
            }
            if let Some(v) = args.get("filename").and_then(|x| x.as_str()) {
                m["filename"] = json!(v);
            }
            if let Some(v) = args.get("referer").and_then(|x| x.as_str()) {
                m["referer"] = json!(v);
            }
            if let Some(v) = args.get("description").and_then(|x| x.as_str()) {
                m["desc"] = json!(v);
            }
            if let Some(v) = args.get("start").and_then(|x| x.as_bool()) {
                m["start"] = json!(v);
            }
            if let Some(v) = args.get("save_dir").and_then(|x| x.as_str()) {
                m["save_dir"] = json!(v);
            }
            if let Some(v) = args.get("checksum").and_then(|x| x.as_str()) {
                m["checksum"] = json!(v);
            }
            if let Some(v) = args.get("queue_id").and_then(|x| x.as_u64()) {
                m["queue"] = json!(v);
            }
            cmd(m)
        }
        "wdm_start_download" => cmd(json!({"cmd": "start", "id": id()})),
        "wdm_pause_download" => cmd(json!({"cmd": "pause", "id": id()})),
        "wdm_stop_download" => cmd(json!({"cmd": "stop", "id": id()})),
        "wdm_remove_download" => {
            // Batch wins when both shapes arrive; the pipe accepts either.
            let ids: Vec<u64> = args
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_u64()).collect())
                .unwrap_or_else(|| vec![id()]);
            cmd(json!({
                "cmd": "remove", "ids": ids,
                "delete_file": args.get("delete_file").and_then(|x| x.as_bool()).unwrap_or(false),
            }))
        }
        "wdm_open_download" => cmd(json!({"cmd": "open", "id": id()})),
        "wdm_open_folder" => cmd(json!({"cmd": "open_folder", "id": id()})),
        "wdm_list_queues" => cmd(json!({"cmd": "queues"})),
        "wdm_start_queue" => cmd(json!({"cmd": "queue_start", "id": id()})),
        "wdm_stop_queue" => cmd(json!({"cmd": "queue_stop", "id": id()})),
        "wdm_assign_queue" => {
            let ids = args
                .get("ids")
                .and_then(|v| v.as_array())
                .map(|a| a.iter().filter_map(|x| x.as_u64()).collect::<Vec<_>>())
                .unwrap_or_default();
            let q = args.get("queue_id").and_then(|x| x.as_u64()).unwrap_or(0);
            cmd(json!({"cmd": "queue_assign", "ids": ids, "queue": q}))
        }
        "wdm_get_stats" => cmd(json!({"cmd": "stats"})),
        "wdm_set_speed_limit" => {
            let mut m = json!({"cmd": "set_limit"});
            if let Some(v) = args.get("kbs").and_then(|x| x.as_u64()) {
                m["kbs"] = json!(v);
            }
            if let Some(v) = args.get("on").and_then(|x| x.as_bool()) {
                m["on"] = json!(v);
            }
            cmd(m)
        }
        "wdm_show_window" => cmd(json!({"cmd": "show"})),
        other => Err(format!("unknown tool: {}", other)),
    }
}

fn main() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let reader = BufReader::new(stdin.lock());
    let mut out = stdout.lock();

    for line in reader.lines() {
        let line = match line {
            Ok(l) => l,
            Err(_) => break,
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => continue,
        };
        let method = req.get("method").and_then(|m| m.as_str()).unwrap_or("");
        let id = req.get("id").cloned();
        let is_notification = id.is_none();

        let reply = match method {
            "initialize" => Some(json!({
                "protocolVersion": req
                    .get("params")
                    .and_then(|p| p.get("protocolVersion"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("2024-11-05"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name": "wdm", "version": env!("CARGO_PKG_VERSION")},
            })),
            "ping" => Some(json!({})),
            "tools/list" => Some(json!({"tools": tools()})),
            "tools/call" => {
                let params = req.get("params").cloned().unwrap_or(json!({}));
                let name = params.get("name").and_then(|n| n.as_str()).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                Some(tool_result(call_tool(name, &args)))
            }
            "resources/list" => Some(json!({"resources": []})),
            "prompts/list" => Some(json!({"prompts": []})),
            "shutdown" => Some(Value::Null),
            _ => None,
        };

        if is_notification {
            if method == "exit" {
                break;
            }
            continue;
        }
        let mut resp = json!({"jsonrpc": "2.0", "id": id});
        match reply {
            Some(result) => resp["result"] = result,
            None => {
                resp["error"] =
                    json!({"code": -32601, "message": format!("method not found: {}", method)});
            }
        }
        let _ = writeln!(out, "{}", serde_json::to_string(&resp).unwrap());
        let _ = out.flush();
    }
}
