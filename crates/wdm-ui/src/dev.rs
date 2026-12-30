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

//! Dev entry: `--gallery` lists every template as a button (no-op logic);
//! `--show-dialog D337` opens one with the real logic where it exists.
//! Fresh in-memory AppCore, no IPC, no tray. Point WDM_DATA_DIR at a fresh
//! temp dir first.

use eframe::egui;
use wdm::appcore::{AppCore, FsPersist};
use wdm::engine::Engine;
use wdm::model::{Queue, Settings};
use wdm::platform::SystemPlatform;

use crate::dialogs;
use crate::dlgrt::{DialogManager, NullLogic};
use crate::{templates, theme};

struct DevApp {
    core: AppCore,
    mgr: DialogManager,
    gallery: bool,
    dark_preview: bool,
    preview_scale: Option<f32>,
    /// Capture the preview and exit when WDM_SHOT provides a path.
    shot: Option<String>,
    frames: u32,
    shot_flag: Option<std::sync::Arc<std::sync::atomic::AtomicBool>>,
}

/// Write an egui `ColorImage` as an RGBA PNG.
fn save_shot(path: &str, img: &egui::ColorImage) {
    let bytes: &[u8] = img.as_raw();
    if let Err(e) = image::save_buffer(
        path,
        bytes,
        img.width() as u32,
        img.height() as u32,
        image::ColorType::Rgba8,
    ) {
        eprintln!("WDM_SHOT save failed: {e}");
    }
}

impl eframe::App for DevApp {
    fn raw_input_hook(&mut self, _: &egui::Context, input: &mut egui::RawInput) {
        // Exercise the real native DPI layout in the isolated gallery.
        if let Some(scale) = self.preview_scale {
            let viewport = input.viewports.get_mut(&input.viewport_id).unwrap();
            let ratio = viewport.native_pixels_per_point.unwrap_or(scale) / scale;
            let resize = |r: egui::Rect| egui::Rect::from_min_size(r.min, r.size() * ratio);
            input.screen_rect = input.screen_rect.map(resize);
            viewport.inner_rect = viewport.inner_rect.map(resize);
            viewport.native_pixels_per_point = Some(scale);
        }
        if self.dark_preview {
            input.system_theme = Some(egui::Theme::Dark);
        }
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::language::apply(&ctx, self.core.settings.desktop_language);
        // Same 96 dpi pin App::ui keeps: dialog sizes are physical px.
        if let Some(native) = ctx.native_pixels_per_point() {
            if native > 0.0 {
                let z = 1.0 / native;
                if (ctx.zoom_factor() - z).abs() > 0.001 {
                    ctx.set_zoom_factor(z);
                }
            }
        }
        // A bare Ui has no CentralPanel painting the viewport, so fill it
        // with the panel color (eframe's default clear color is near-black).
        let fill = ui.visuals().panel_fill;
        ui.painter().rect_filled(ui.max_rect(), 0.0, fill);
        if self.gallery {
            ui.heading("WDM dialog templates");
            ui.label("every layouts::D* static, opened with no-op logic");
            ui.separator();
            egui::ScrollArea::vertical().show(ui, |ui| {
                egui::Grid::new("tpl_grid").num_columns(4).show(ui, |ui| {
                    for (i, t) in templates::ALL.iter().enumerate() {
                        if ui.button(format!("D{} — {}", t.id, t.cap)).clicked() {
                            self.mgr
                                .open(t, t.cap, false, Box::new(NullLogic), &mut self.core);
                        }
                        if i % 4 == 3 {
                            ui.end_row();
                        }
                    }
                });
            });
        }
        self.mgr.show(&ctx, &mut self.core);
        if let Some(path) = self.shot.clone() {
            self.frames += 1;
            if self.frames == 5 {
                let done = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
                let flag = done.clone();
                ctx.request_screenshot(move |img| {
                    save_shot(&path, &img);
                    flag.store(true, std::sync::atomic::Ordering::SeqCst);
                });
                self.shot_flag = Some(done);
            }
            let landed = self
                .shot_flag
                .as_ref()
                .map(|f| f.load(std::sync::atomic::Ordering::SeqCst))
                .unwrap_or(false);
            if landed || self.frames > 60 {
                ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            }
        } else if !self.gallery && !self.mgr.any_open() {
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
        // The app's 250 ms cadence: async dialog work (D130's zip preview)
        // drains in tick without waiting on input.
        ctx.request_repaint_after(std::time::Duration::from_millis(250));
    }
}

fn dev_core() -> AppCore {
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        Settings::default(),
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, wdm::quota::Quota::disabled()),
        rx,
        Box::new(SystemPlatform),
        Box::new(FsPersist),
    )
}

/// Seed rows so dialogs that draw the download list look real.
fn seed_items(core: &mut AppCore) -> Vec<u64> {
    use wdm::model::{DLState, DownloadItem};
    let rows = [
        (1u64, "https://ex.com/ubuntu-24.04.iso", DLState::Complete),
        (2, "https://ex.com/report.pdf", DLState::Downloading),
        (3, "https://ex.com/photo.zip", DLState::Stopped),
    ];
    let mut ids = Vec::new();
    for (id, url, st) in rows {
        let mut it = DownloadItem::new(
            id,
            url.to_string(),
            std::path::PathBuf::from("C:\\Downloads"),
            "General".into(),
        );
        it.state = st;
        it.status = st.text().to_string();
        it.filename = url.rsplit('/').next().unwrap_or("file").to_string();
        it.total = Some(1_234_567);
        core.items.push(it);
        ids.push(id);
    }
    ids
}

/// `--show-dialog` extras: ported logic that needs arguments (`logic_for`
/// covers only the arg-less constructors). Names, not numbers, because
/// several share one template (D147, D191, D337).
fn arg_logic(
    name: &str,
    core: &mut AppCore,
    ids: &[u64],
) -> Option<(u32, String, Box<dyn crate::dlgrt::DialogLogic>)> {
    use crate::dialogs::*;
    use std::cell::{Cell, RefCell};
    use std::rc::Rc;
    let id = *ids.first().unwrap_or(&0);
    let l: (u32, String, Box<dyn crate::dlgrt::DialogLogic>) = match name {
        "scheduler" => (
            308,
            "Scheduler".into(),
            Box::new(Scheduler::new(0, Some(1))),
        ),
        "scheduler_files" => (
            308,
            "Scheduler".into(),
            Box::new(Scheduler::new(1, Some(1))),
        ),
        "confirm_del" => (
            338,
            "Confirm deletion of downloads".into(),
            Box::new(ConfirmDel::new(true, ids.to_vec())),
        ),
        "confirm_del_sel" => (
            338,
            "Confirm deletion of downloads".into(),
            Box::new(ConfirmDel::new(false, ids.to_vec())),
        ),
        "prompt" => (
            310,
            "New queue".into(),
            Box::new(Prompt::new("Enter the queue name:", "", |_, _| {})),
        ),
        "tip" => (
            147,
            "WDM".into(),
            Box::new(Tip::new(
                "Use the browser extension to send downloads here automatically.",
            )),
        ),
        "help" | "grabber_help" => {
            let topic = if name == "help" {
                HelpTopic::Contents
            } else {
                HelpTopic::Grabber
            };
            (HELP_TOPIC.id, topic.title().into(), Box::new(topic))
        }
        "name_mismatch" => (
            391,
            "WDM".into(),
            Box::new(NameMismatch::new(id, "report.pdf", "report (1).pdf")),
        ),
        "dup_link" => (
            298,
            "Duplicate download link".into(),
            Box::new(DupLink::new(
                wdm::appcore::DupAdd {
                    url: "https://ex.com/ubuntu-24.04.iso".into(),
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
                id,
                Rc::new(Cell::new(255)),
            )),
        ),
        "auth" => {
            let req = wdm::engine::AuthReq {
                host: "ex.com".into(),
                realm: "Restricted Area".into(),
                proxy: false,
            };
            (
                279,
                AuthDlg::title(&req).to_string(),
                Box::new(AuthDlg::new(id, req, false)),
            )
        }
        "auth_proxy" => {
            let req = wdm::engine::AuthReq {
                host: "proxy.local".into(),
                realm: String::new(),
                proxy: true,
            };
            (
                279,
                AuthDlg::title(&req).to_string(),
                Box::new(AuthDlg::new(id, req, true)),
            )
        }
        "item_speed" => (
            337,
            "Download speed limit".into(),
            Box::new(ItemSpeedLimit::new(core, id)?),
        ),
        "find" => (
            506,
            "Find file".into(),
            Box::new(Find::new(
                Rc::new(RefCell::new("pdf".into())),
                Rc::new(Cell::new(wdm::appcore::FindOpts::default())),
                wdm::appcore::Sel::All,
            )),
        ),
        "download_complete" => (
            286,
            "Download complete".into(),
            Box::new(DownloadComplete::new(
                core,
                id,
                std::path::PathBuf::from("C:\\Downloads\\ubuntu-24.04.iso"),
                false,
            )),
        ),
        "export_list" => (
            191,
            "Export download list".into(),
            Box::new(ExportList::new(ids.to_vec())),
        ),
        "url_list" => (191, "Customize URL List".into(), Box::new(UrlList)),
        "add_url" => (
            130,
            "Download File Info".into(),
            Box::new(AddUrl::new(Some(wdm::appcore::NewDownload {
                url: "https://ex.com/photo.zip".into(),
                referer: Some("https://ex.com/gallery".into()),
                filename: None,
                start: true,
                meta: wdm::appcore::AddMeta {
                    size: Some(1_234_567),
                    ..Default::default()
                },
                ..Default::default()
            }))),
        ),
        "zip_list" => (
            137,
            "Archive contents".into(),
            Box::new(ZipList::new(
                "https://ex.com/photo.zip".into(),
                Ok(vec![
                    wdm::zip_preview::ZipEntry {
                        name: "images/".into(),
                        usize: 0,
                        csize: 0,
                        method: 0,
                        is_dir: true,
                        modified: "2024-03-06 19:33".into(),
                    },
                    wdm::zip_preview::ZipEntry {
                        name: "images/cat.jpg".into(),
                        usize: 481_516,
                        csize: 470_021,
                        method: 8,
                        is_dir: false,
                        modified: "2024-03-06 19:33".into(),
                    },
                    wdm::zip_preview::ZipEntry {
                        name: "readme.txt".into(),
                        usize: 812,
                        csize: 402,
                        method: 8,
                        is_dir: false,
                        modified: "2024-03-06 19:33".into(),
                    },
                ]),
            )),
        ),
        "zip_list_err" => (
            137,
            "Archive contents".into(),
            Box::new(ZipList::new(
                "https://ex.com/notazip.bin".into(),
                Err("not a zip archive — no end-of-directory record".into()),
            )),
        ),
        "grab_list" => (
            228,
            "Download All Links with WDM".into(),
            Box::new(GrabList::new(
                vec![
                    "https://ex.com/ubuntu-24.04.iso".into(),
                    "https://ex.com/report.pdf".into(),
                    "https://ex.com/photo.zip".into(),
                    "https://ex.com/index.html".into(),
                    "https://ex.com/pic.png".into(),
                    "javascript:void(0)".into(),
                    "https://ex.com/ubuntu-24.04.iso".into(), // dup — deduped
                ],
                Some("https://ex.com/gallery".into()),
                Some("https://ex.com/gallery".into()),
                Default::default(),
            )),
        ),
        _ => return None,
    };
    Some(l)
}

/// True for a dev-mode invocation (`--gallery` / `--show-dialog`).
pub fn is_dev_mode(args: &[String]) -> bool {
    args.iter()
        .any(|a| a == "--gallery" || a == "--show-dialog")
}

/// Run the dialog gallery or preview a single dialog.
pub fn run() -> eframe::Result<()> {
    if std::env::var_os("WDM_DATA_DIR").is_none() {
        eprintln!(
            "warning: WDM_DATA_DIR is not set — set it to a fresh temp \
             dir so dev runs never touch the real data directory"
        );
    }
    let mut gallery = false;
    let mut show_spec: Option<String> = None;
    let args: Vec<String> = std::env::args().collect();
    let mut i = 1;
    while i < args.len() {
        match args[i].as_str() {
            "--gallery" => gallery = true,
            "--show-dialog" => {
                i += 1;
                if let Some(v) = args.get(i) {
                    show_spec = Some(v.clone());
                }
            }
            other => {
                eprintln!("unknown arg: {other} (want --gallery | --show-dialog D<id>|<name>)");
            }
        }
        i += 1;
    }

    let mut core = dev_core();
    if let Ok(tag) = std::env::var("WDM_LANGUAGE") {
        core.settings.desktop_language =
            serde_json::from_value(serde_json::Value::String(tag)).unwrap_or_default();
    }
    let mut mgr = DialogManager::new();
    if let Some(ref spec) = show_spec {
        let ids = seed_items(&mut core);
        // Numeric (`D###`): the template's caption plus `logic_for`
        // (falling back to no-op). Named: a ported dialog that needs
        // constructor args, with the exact shell caption.
        let found: Option<(
            &'static wdm::layouts::Dlg,
            String,
            Box<dyn crate::dlgrt::DialogLogic>,
            bool,
        )> = match spec.trim_start_matches(['D', 'd']).parse::<u32>() {
            Ok(id) => templates::by_id(id).map(|tpl| {
                let logic = match id {
                    // About gets the real platform opener in dev runs.
                    100 => Box::new(dialogs::About {
                        open_url: wdm::platform::sys::open_url,
                    }) as Box<dyn crate::dlgrt::DialogLogic>,
                    _ => dialogs::logic_for(id).unwrap_or_else(|| Box::new(NullLogic)),
                };
                (tpl, tpl.cap.to_string(), logic, false)
            }),
            Err(_) => {
                let low = spec.to_ascii_lowercase();
                // "options" / "options0".."options7": the property sheet on
                // its synthetic shell template (not in by_id).
                if let Some(rest) = low.strip_prefix("options") {
                    let tab = rest.parse::<usize>().unwrap_or(0);
                    // (tpl, cap, logic, property-sheet geometry)
                    Some((
                        &dialogs::options::OPTS,
                        "WDM - Web Download Manager Configuration".to_string(),
                        Box::new(dialogs::Options::new(tab)) as Box<dyn crate::dlgrt::DialogLogic>,
                        true,
                    ))
                } else {
                    arg_logic(&low, &mut core, &ids)
                        .map(|(id, cap, logic)| (templates::by_id(id).unwrap(), cap, logic, false))
                }
            }
        };
        match found {
            Some((tpl, cap, logic, sc)) => {
                mgr.open_edge(tpl, &cap, false, !sc, logic, &mut core);
            }
            None => {
                eprintln!("no template/logic for '{spec}'");
                std::process::exit(2);
            }
        }
    }
    if !gallery && show_spec.is_none() {
        gallery = true; // bare `wdm-ui` shows the gallery
    }

    let opts = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([980.0, 640.0])
            .with_title("wdm-ui dev"),
        ..Default::default()
    };
    let app = DevApp {
        core,
        mgr,
        gallery,
        dark_preview: std::env::var("WDM_THEME").as_deref() == Ok("dark"),
        preview_scale: std::env::var("WDM_PREVIEW_SCALE")
            .ok()
            .and_then(|s| s.parse().ok())
            .filter(|s| (0.75..=4.0).contains(s)),
        shot: std::env::var("WDM_SHOT").ok().filter(|s| !s.is_empty()),
        frames: 0,
        shot_flag: None,
    };
    eframe::run_native(
        "wdm-ui",
        opts,
        Box::new(move |cc| {
            // The screenshot API captures this viewport, so embed child
            // dialogs to include the requested dialog in the image.
            if app.shot.is_some() {
                cc.egui_ctx.set_embed_viewports(true);
            }
            theme::apply(&cc.egui_ctx);
            theme::sync_theme(&cc.egui_ctx, if app.dark_preview { wdm::model::DesktopTheme::Dark } else { wdm::model::DesktopTheme::Light });
            egui_extras::install_image_loaders(&cc.egui_ctx);
            Ok(Box::new(app))
        }),
    )
}
