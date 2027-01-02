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

//! Browser-extension / wdm-mcp command surface. Reply JSON key sets and
//! values are IDENTICAL to the Win32 shell's, since the extension and MCP
//! server are public consumers. UI calls become Effects; OS actions go
//! through `Platform`; drop-target test hooks are UI-shell only and answer
//! {"ok":false,"err":"unavailable"}. Transport auth (session token,
//! `ping`) stays OUT of AppCore.

use std::path::PathBuf;

use serde_json::{json, Value};

use crate::model::DLState;
use crate::util;

use super::add::{allowed_save_dir, valid_pair_addresses};
use super::{AddMeta, AppCore, DupAdd, Effect, NewDownload};

impl AppCore {
    pub fn handle_command(&mut self, msg: &Value) -> Value {
        match msg.get("cmd").and_then(|c| c.as_str()) {
            Some("add") => {
                let url = msg.get("url").and_then(|u| u.as_str()).unwrap_or("");
                if url.is_empty() {
                    return json!({"ok": false, "err": "empty url"});
                }
                let audio_url = msg
                    .get("audio")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty());
                if audio_url.is_some_and(|audio| !valid_pair_addresses(url, audio)) {
                    return json!({"ok": false, "err": "Paired downloads need HTTP or HTTPS video and audio addresses."});
                }
                let sabr = if let Some(value) = msg.get("sabr").filter(|v| !v.is_null()) {
                    let Ok(spec) =
                        serde_json::from_value::<crate::engine::SabrRequest>(value.clone())
                    else {
                        return json!({"ok": false, "err": "Invalid YouTube playback selection"});
                    };
                    let video_id = msg
                        .get("yt_vid")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    if let Err(error) = spec.validate(url, video_id) {
                        return json!({"ok": false, "err": error});
                    }
                    Some(spec)
                } else {
                    None
                };
                let referer = msg
                    .get("referer")
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());
                let filename = msg.get("filename").and_then(|u| u.as_str());
                let start = msg.get("start").and_then(|v| v.as_bool()).unwrap_or(true);
                let mut sabr_duplicate = false;
                if let Some(spec) = &sabr {
                    let video_id = msg.get("yt_vid").and_then(Value::as_str);
                    let selection = self.find_sabr_selection(video_id, spec);
                    sabr_duplicate = selection.is_some();
                    let parked = selection
                        .map(|i| &self.items[i])
                        .filter(|item| {
                            matches!(
                                item.state,
                                DLState::Error | DLState::Paused | DLState::Stopped
                            ) && !self.engine.active(item.id)
                        })
                        .map(|item| item.id);
                    if let Some(id) = parked {
                        if let Some(item) = self.items.iter_mut().find(|item| item.id == id) {
                            item.url = url.to_owned();
                            item.final_url = None;
                            item.sabr = Some(spec.clone());
                            item.user_agent = msg
                                .get("user_agent")
                                .and_then(Value::as_str)
                                .map(str::to_owned);
                            item.browser_proxy =
                                msg.get("proxy").and_then(Value::as_str).map(str::to_owned);
                            item.status = "Address updated".into();
                        }
                        self.rebuild_url_index();
                        if start {
                            self.start_ids(&[id]);
                        }
                        self.save_state();
                        self.emit(Effect::ListChanged);
                        return json!({"ok": true, "id": id, "resumed": start});
                    }
                }
                let desc = msg
                    .get("desc")
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());
                let queue = msg.get("queue").map(|v| self.queue_id_for(v));
                if msg
                    .get("exit_after")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    self.exit_after.insert(util::normalize_url(url));
                }
                let save_dir = msg
                    .get("save_dir")
                    .and_then(|u| u.as_str())
                    .filter(|s| !s.is_empty())
                    .map(PathBuf::from);
                // Remote adds can't plant files anywhere: save_dir must
                // resolve under a known download root.
                if let Some(d) = &save_dir {
                    if !allowed_save_dir(d, &self.settings) {
                        return json!({"ok": false, "err": "save_dir outside download roots"});
                    }
                }
                let checksum = msg
                    .get("checksum")
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());
                // Browser-captured request context: cookie jar, UA, form
                // POST body and the proxy the request took.
                let meta = AddMeta {
                    hang_up: msg.get("hang_up").and_then(Value::as_bool).unwrap_or(false),
                    cookies: msg
                        .get("cookies")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    user_agent: msg
                        .get("user_agent")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    post_body: msg
                        .get("post")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    post_type: msg
                        .get("post_type")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    req_headers: header_lines(msg.get("headers")),
                    browser_proxy: msg
                        .get("proxy")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    audio_url: audio_url.map(str::to_owned),
                    variant: sabr
                        .as_ref()
                        .map(crate::engine::SabrRequest::selection_key)
                        .or_else(|| {
                            msg.get("variant")
                                .and_then(Value::as_str)
                                .map(str::to_owned)
                        }),
                    sabr,
                    yt_vid: msg
                        .get("yt_vid")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    size: msg.get("size").and_then(|u| u.as_u64()),
                    orig_url: msg
                        .get("orig_url")
                        .and_then(|u| u.as_str())
                        .filter(|o| {
                            *o != url && (o.starts_with("http://") || o.starts_with("https://"))
                        })
                        .map(|s| s.to_string()),
                    server_ip: msg
                        .get("server_ip")
                        .and_then(|u| u.as_str())
                        .filter(|ip| ip.parse::<std::net::IpAddr>().is_ok())
                        .map(|s| s.to_string()),
                    cookie_host: cookie_host_of(msg),
                };
                let host = util::host_of(url);
                // Automatic interception honors the File Types list AND the
                // "don't take over from these sites" host list; an explicit
                // context-menu/command add is user intent and bypasses both,
                // as does a download taken with the force key held.
                let forced = msg.get("forced").and_then(|v| v.as_bool()).unwrap_or(false);
                if !forced
                    && msg
                        .get("intercepted")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false)
                {
                    if self.capture_excluded(url) {
                        return json!({"ok": false, "err": "site excluded", "excluded": true});
                    }
                    let name = msg.get("filename").and_then(|v| v.as_str());
                    let mime = msg.get("mime").and_then(|v| v.as_str());
                    if !self.settings.takes_over_download(url, name, mime) {
                        return json!({"ok": false, "err": "file type not taken over", "excluded": true});
                    }
                }
                // `dialog` lets agents force a quiet add; absent = the user
                // setting.
                let mut use_dialog = msg
                    .get("dialog")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(self.settings.show_add_dialog);
                // Intercepted adds aimed at loopback/intranet hosts are the
                // SSRF-CSRF vector, so force the dialog: a human must see
                // what a web page asked for. Explicit adds keep the choice.
                let intercepted = msg
                    .get("intercepted")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                if intercepted && crate::net::is_local_host(&host) {
                    use_dialog = true;
                }
                if use_dialog {
                    if intercepted {
                        // Its Cancel counts toward D302's offer.
                        self.intercepted_dialogs.insert(util::normalize_url(url));
                    }
                    self.emit(Effect::ShowAddDialog(NewDownload {
                        url: url.to_string(),
                        referer,
                        filename: filename.map(|s| s.to_string()),
                        start,
                        save_dir,
                        queue,
                        description: desc,
                        checksum,
                        meta,
                    }));
                    return json!({"ok": true, "dialog": true});
                }
                let id = self.submit_download(DupAdd {
                    url: url.to_owned(),
                    referer,
                    start,
                    filename: filename.map(str::to_owned),
                    save_dir,
                    desc,
                    auto_name: true,
                    checksum,
                    meta,
                    queue: queue.map(|id| (id, false)),
                    ..Default::default()
                });
                // dup_action=1 parks the add on D298: tell the browser it
                // worked (it already cancelled its own download) rather than
                // returning a bogus id 0.
                if id == 0 && (sabr_duplicate || self.find_duplicate(url).is_some()) {
                    return json!({"ok": true, "dup": true});
                }
                json!({"ok": true, "id": id})
            }
            Some("add_batch") => {
                let referer = msg
                    .get("referer")
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());
                // Top-level fields apply to every URL in the batch: same
                // queue, same captured page cookies and UA.
                let qid = msg.get("queue").map(|v| self.queue_id_for(v)).unwrap_or(1);
                let meta = AddMeta {
                    cookies: msg
                        .get("cookies")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    user_agent: msg
                        .get("user_agent")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    ..Default::default()
                };
                let urls: Vec<String> = msg
                    .get("urls")
                    .and_then(|u| u.as_array())
                    .map(|a| {
                        a.iter()
                            .take(5000)
                            .filter_map(|u| u.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let ids = self.batch_saves(|c| {
                    urls.iter()
                        .map(|s| c.add_download_queued(s, referer.clone(), qid, meta.clone()))
                        .collect::<Vec<u64>>()
                });
                json!({"ok": true, "ids": ids})
            }
            Some("import") => {
                // Bulk URL import with the same dedup gate as the file and
                // clipboard imports: a URL already in the list or repeated
                // in this batch adds nothing. Returns the added row ids.
                let qid = msg.get("queue").map(|v| self.queue_id_for(v)).unwrap_or(1);
                let referer = msg
                    .get("referer")
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());
                let meta = AddMeta {
                    cookies: msg
                        .get("cookies")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    user_agent: msg
                        .get("user_agent")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    ..Default::default()
                };
                let mut seen = self.existing_url_set();
                let urls: Vec<String> = msg
                    .get("urls")
                    .and_then(|u| u.as_array())
                    .map(|a| {
                        a.iter()
                            .take(5000)
                            .filter_map(|u| u.as_str().map(|s| s.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                let ids = self.batch_saves(|c| {
                    let mut ids = vec![];
                    for s in &urls {
                        if util::download_url(s).is_some() && seen.insert(util::normalize_url(s)) {
                            ids.push(c.add_download_queued(s, referer.clone(), qid, meta.clone()));
                        }
                    }
                    ids
                });
                json!({"ok": true, "ids": ids})
            }
            Some("grab_list") => {
                // "Download all links": the extension ships the page's link
                // list and the checked-list dialog does the rest.
                let urls: Vec<String> = msg
                    .get("urls")
                    .and_then(|u| u.as_array())
                    .map(|a| {
                        a.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_string()))
                            .take(5000)
                            .collect()
                    })
                    .unwrap_or_default();
                if urls.is_empty() {
                    return json!({"ok": false, "err": "no urls"});
                }
                let referer = msg
                    .get("referer")
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());
                let page = msg
                    .get("page")
                    .and_then(|u| u.as_str())
                    .map(|s| s.to_string());
                let meta = AddMeta {
                    cookies: msg
                        .get("cookies")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    user_agent: msg
                        .get("user_agent")
                        .and_then(|u| u.as_str())
                        .map(|s| s.to_string()),
                    // The page's jar: its links on other hosts never get it.
                    cookie_host: cookie_host_of(msg).or_else(|| {
                        msg.get("page")
                            .and_then(|u| u.as_str())
                            .map(util::host_of)
                            .filter(|h| !h.is_empty())
                    }),
                    ..Default::default()
                };
                let n = urls.len();
                let descriptions = msg
                    .get("descriptions")
                    .and_then(Value::as_object)
                    .map(|labels| {
                        urls.iter()
                            .filter_map(|u| {
                                labels
                                    .get(u)
                                    .and_then(Value::as_str)
                                    .map(|text| (u.clone(), text.chars().take(512).collect()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                self.emit(Effect::ShowGrabList {
                    urls,
                    descriptions,
                    referer,
                    page,
                    meta,
                });
                json!({"ok": true, "count": n})
            }
            Some("select") => {
                let target = msg["target"].as_str().unwrap_or("");
                let path = std::path::Path::new(target);
                let mut matches = self.items.iter().filter(|it| {
                    !target.is_empty()
                        && (it.id.to_string() == target
                            || it.url == target
                            || it.final_url.as_deref() == Some(target)
                            || it.save_path() == path
                            || it.filename == target)
                });
                match (matches.next().map(|it| it.id), matches.next()) {
                    (Some(id), None) => {
                        self.emit(Effect::ShowWindow);
                        self.emit(Effect::SelectRow(id));
                        json!({"ok":true,"id":id})
                    }
                    (None, _) => json!({"ok":false,"err":"No matching download"}),
                    _ => {
                        json!({"ok":false,"err":"Several downloads match. Use the download ID or full path."})
                    }
                }
            }
            Some("show") => {
                self.emit(Effect::ShowWindow);
                json!({"ok": true})
            }
            Some("exit") => {
                // Graceful quit, the same path as File > Exit and tray Exit
                // (engine stop + forced final save). The reply is
                // best-effort: dispatch may stop first.
                self.exit();
                json!({"ok": true})
            }
            Some("list") => {
                let state_f = msg.get("state").and_then(|s| s.as_str());
                let v: Vec<Value> = self
                    .items
                    .iter()
                    .filter(|i| {
                        state_f
                            .map(|s| format!("{:?}", i.state).eq_ignore_ascii_case(s))
                            .unwrap_or(true)
                    })
                    .map(item_json)
                    .collect();
                json!({"ok": true, "count": v.len(), "items": v})
            }
            Some("info") => {
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                match self.items.iter().find(|i| i.id == id) {
                    Some(it) => json!({"ok": true, "item": item_json(it)}),
                    None => json!({"ok": false, "err": "no such download"}),
                }
            }
            Some("start") | Some("resume") => {
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                if !self.items.iter().any(|i| i.id == id) {
                    return json!({"ok": false, "err": "no such download"});
                }
                self.resume_one(id);
                json!({"ok": true, "id": id})
            }
            Some("pause") => {
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                if !self.items.iter().any(|i| i.id == id) {
                    return json!({"ok": false, "err": "no such download"});
                }
                self.engine.pause(id);
                json!({"ok": true, "id": id})
            }
            Some("stop") => {
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                if !self.items.iter().any(|i| i.id == id) {
                    return json!({"ok": false, "err": "no such download"});
                }
                self.stop_ids(&[id]);
                json!({"ok": true, "id": id})
            }
            Some("remove") => {
                let ids: Vec<u64> = msg
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_u64()).collect())
                    .or_else(|| msg.get("id").and_then(|i| i.as_u64()).map(|x| vec![x]))
                    .unwrap_or_default();
                if ids.is_empty() {
                    return json!({"ok": false, "err": "no ids"});
                }
                let del = msg
                    .get("delete_file")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false);
                // Remote file deletion consent: an add + delete_file chain
                // otherwise unlinks files WDM never wrote.
                if del && !self.settings.remote_file_ops {
                    return json!({"ok": false, "err": "remote file ops disabled"});
                }
                let n = self.remove_ids(&ids, del);
                json!({"ok": true, "removed": n})
            }
            Some("queues") => {
                json!({"ok": true, "queues": self.queues.iter().map(queue_json).collect::<Vec<_>>()})
            }
            Some("takeover_failed") => {
                let url = msg.get("url").and_then(|u| u.as_str()).unwrap_or("");
                let reason = msg.get("reason").and_then(|u| u.as_str()).unwrap_or("");
                if !url.is_empty() {
                    self.takeover_failed(url, reason);
                }
                json!({"ok": true})
            }
            Some("queue_start") => {
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                if !self.queues.iter().any(|q| q.id == id) {
                    return json!({"ok": false, "err": "no such queue"});
                }
                self.queue_start(id);
                json!({"ok": true, "id": id})
            }
            Some("queue_stop") => {
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                if !self.queues.iter().any(|q| q.id == id) {
                    return json!({"ok": false, "err": "no such queue"});
                }
                self.queue_stop(id);
                json!({"ok": true, "id": id})
            }
            Some("queue_assign") => {
                let ids: Vec<u64> = msg
                    .get("ids")
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().filter_map(|x| x.as_u64()).collect())
                    .or_else(|| msg.get("id").and_then(|i| i.as_u64()).map(|x| vec![x]))
                    .unwrap_or_default();
                let qid = msg.get("queue").and_then(|i| i.as_u64()).unwrap_or(0);
                if ids.is_empty() || !self.queues.iter().any(|q| q.id == qid) {
                    return json!({"ok": false, "err": "bad ids or queue"});
                }
                let ids = self.assign_queue(&ids, qid);
                if ids.is_empty() {
                    return json!({"ok": false, "err": "no eligible downloads for this queue"});
                }
                json!({"ok": true, "queue": qid, "ids": ids})
            }
            Some("open") => {
                // Remote exec consent, off unless the user opts in
                // (settings.remote_file_ops). The pipe can already plant
                // files; this is the step that runs them.
                if !self.settings.remote_file_ops {
                    return json!({"ok": false, "err": "remote file ops disabled"});
                }
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                match self.items.iter().find(|i| i.id == id) {
                    Some(it) if it.state == DLState::Complete => {
                        self.platform.open_path(&it.save_path());
                        json!({"ok": true, "id": id})
                    }
                    Some(_) => json!({"ok": false, "err": "download not complete"}),
                    None => json!({"ok": false, "err": "no such download"}),
                }
            }
            Some("open_folder") => {
                // Same remote-exec consent as "open": explorer /select is
                // still a same-user shell invocation a pipe client could
                // drive.
                if !self.settings.remote_file_ops {
                    return json!({"ok": false, "err": "remote file ops disabled"});
                }
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                match self.items.iter().find(|i| i.id == id) {
                    Some(it) => {
                        self.platform.open_folder(&it.save_path());
                        json!({"ok": true, "id": id})
                    }
                    None => json!({"ok": false, "err": "no such download"}),
                }
            }
            Some("stats") => {
                let mut counts = serde_json::Map::new();
                let mut speed = 0u64;
                for it in self.items.iter() {
                    let k = format!("{:?}", it.state);
                    *counts.entry(k).or_insert(json!(0)) = json!(
                        counts
                            .get(&format!("{:?}", it.state))
                            .and_then(|v| v.as_u64())
                            .unwrap_or(0)
                            + 1
                    );
                    if matches!(it.state, DLState::Downloading | DLState::Resolving) {
                        speed += it.speed;
                    }
                }
                let st = &self.settings;
                json!({
                    "ok": true,
                    "total_items": self.items.len(),
                    "by_state": counts,
                    "active_speed": speed,
                    "speed_limit_kbs": st.speed_limit_kbs,
                    "limiter_on": st.limiter_on,
                    // Observability counters for the live harness: tray
                    // balloons raised and sound triggers played.
                    "notify_balloons": self.notify_count,
                    "sound_plays": self.sound_plays,
                })
            }
            Some("settings") => {
                let st = &self.settings;
                json!({
                    "ok": true,
                    "download_dir": st.download_dir,
                    "max_conn_per_server": st.max_conn_per_server,
                    "speed_limit_kbs": st.speed_limit_kbs,
                    "limiter_on": st.limiter_on,
                    "retries": st.retries,
                    "user_agent": st.user_agent,
                })
            }
            Some("rules") => {
                // Interception policy for the extension, driven by Options
                // (File Types, "don't take over" sites, minimum size): it
                // filters locally and only wakes the app for passing adds.
                let st = &self.settings;
                json!({
                    "ok": true,
                    "capture": !st.browsers.is_empty(),
                    "types": st.file_types.join(" "),
                    "excluded_sites": st.dont_take_over.join(" "),
                    "excluded_urls": st.addr_exceptions,
                    "min_kb": st.min_capture_kb,
                    "keys": st.browser.keys,
                    "panel": st.browser.panel,
                    "menus": st.browser.menus,
                    "media_site_rules": self.effective_media_site_rules(),
                    "media_rule_catalog": self.effective_media_rule_catalog(),
                    "version": env!("CARGO_PKG_VERSION"),
                })
            }
            Some("item_limit") => {
                // Per-download speed cap; `kbs` null or absent clears it
                // back to the global limiter.
                let id = msg.get("id").and_then(|i| i.as_u64()).unwrap_or(0);
                if !self.items.iter().any(|i| i.id == id) {
                    return json!({"ok": false, "err": "no such download"});
                }
                let kbs = msg.get("kbs").and_then(|v| v.as_u64());
                self.set_item_speed_limit(id, kbs);
                json!({"ok": true, "id": id, "speed_limit_kbs": kbs})
            }
            Some("drop_info") | Some("drop_sim") => {
                // Drop-target test hooks are UI-shell only.
                json!({"ok": false, "err": "unavailable"})
            }
            Some("set_limit") => {
                {
                    let st = &mut self.settings;
                    if let Some(k) = msg.get("kbs").and_then(|v| v.as_u64()) {
                        st.speed_limit_kbs = k;
                    }
                    if let Some(on) = msg.get("on").and_then(|v| v.as_bool()) {
                        st.limiter_on = on;
                    }
                    self.engine.limiter.set(st.speed_limit_kbs, st.limiter_on);
                }
                let out = json!({
                    "ok": true,
                    "speed_limit_kbs": self.settings.speed_limit_kbs,
                    "limiter_on": self.settings.limiter_on,
                });
                self.save_state();
                out
            }
            _ => json!({"ok": false, "err": "unknown cmd"}),
        }
    }
}

/// Serialize a download for pipe/MCP callers: everything an agent needs
/// to report or act on, in plain JSON.
pub fn item_json(it: &crate::model::DownloadItem) -> Value {
    json!({
        "id": it.id,
        "url": it.url,
        "final_url": it.final_url,
        "filename": it.disp_name(),
        "disk_filename": it.filename,
        "rename_to": it.rename_to,
        "save_dir": it.save_dir,
        "save_path": it.save_path(),
        "category": it.category,
        "desc": it.desc,
        "state": format!("{:?}", it.state),
        "status": it.status,
        "total": it.total,
        "downloaded": it.downloaded,
        "percent": it.total.filter(|t| *t > 0).map(|t| (it.downloaded as f64 / t as f64 * 100.0).round() as u32),
        "speed": it.speed,
        "resumable": it.resumable,
        "overwrite": it.overwrite,
        "segments": it.segments.len(),
        "queue": it.queue,
        "referer": it.referer,
        "parent_page": it.parent_page,
        "checksum": it.checksum,
        // presence flags, not values: the pipe shouldn't hand the session
        // jar back out to whoever asks.
        "cookies": it.cookies.is_some(),
        "user_agent": it.user_agent,
        "speed_limit_kbs": it.speed_limit_kbs,
        "added": it.added,
        "last_try": it.last_try,
        "tries": it.tries,
    })
}

/// Serialize a queue for pipe/MCP callers.
pub fn queue_json(q: &crate::model::Queue) -> Value {
    json!({
        "id": q.id,
        "name": q.name,
        "running": q.running,
        "concurrent": q.concurrent,
        "items": q.items,
        "periodic": q.periodic,
        "every_hours": q.every_hours,
        "every_mins": q.every_mins,
    })
}

/// The browser's request headers an `add` forwards (`[[name, value], ...]`)
/// as `Name: value` lines: only well-formed, harmless names (Accept,
/// Accept-Language, Origin, DNT, `X-…`, client hints), at most 32.
pub(crate) fn header_lines(v: Option<&Value>) -> Option<String> {
    let arr = v?.as_array()?;
    let ok_name = |n: &str| {
        let l = n.to_ascii_lowercase();
        !n.is_empty()
            && n.len() <= 64
            && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && (matches!(l.as_str(), "accept" | "accept-language" | "origin" | "dnt")
                || l.starts_with("x-")
                || l.starts_with("sec-ch-ua"))
    };
    let lines: Vec<String> = arr
        .iter()
        .filter_map(|p| {
            let p = p.as_array()?;
            let (n, val) = (p.first()?.as_str()?, p.get(1)?.as_str()?);
            (ok_name(n)
                && val.len() <= 2048
                && !val.bytes().any(|b| b == b'\r' || b == b'\n' || b == 0))
            .then(|| format!("{n}: {val}"))
        })
        .take(32)
        .collect();
    (!lines.is_empty()).then(|| lines.join("\n"))
}

/// The host a message's browser cookie jar was read for (`cookie_url`).
fn cookie_host_of(msg: &Value) -> Option<String> {
    msg.get("cookie_url")
        .and_then(|u| u.as_str())
        .map(util::host_of)
        .filter(|h| !h.is_empty())
}
