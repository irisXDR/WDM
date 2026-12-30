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

//! Desktop event loop, IPC requests, and window rendering.

use std::time::{Duration, Instant};

use wdm::appcore::AppCore;
use wdm::platform::{self, ipc};

use crate::cmd::SelSummary;
use crate::effects;
use crate::menus;
use crate::shell::ShellState;
use crate::startup::{self, AddArgs};
use crate::theme;
use crate::{list, status, toolbar, tree};

/// The app: core + shell chrome + optional IPC wiring.
pub struct App {
    pub core: AppCore,
    pub sh: ShellState,
    pub ipc: Option<startup::Ipc>,
    /// Pending CLI add applied on the first frame, once the window exists.
    pending_add: Option<AddArgs>,
    grab_watch: Option<std::sync::mpsc::Sender<()>>,
    caption: Option<crate::caption::Caption>,
    #[cfg(all(unix, not(target_os = "macos")))]
    portal_theme_rx: Option<std::sync::mpsc::Receiver<wdm::platform::theme::ThemePreference>>,
    /// The root viewport starts visible; showing it again makes it the key
    /// window on macOS.
    root_visible: bool,
}

impl App {
    pub fn new(
        core: AppCore,
        ipc: Option<startup::Ipc>,
        pending_add: Option<AddArgs>,
        minimized: bool,
    ) -> App {
        let mut app = App {
            core,
            sh: ShellState::new(Box::new(platform::SystemPlatform)),
            ipc,
            pending_add,
            grab_watch: None,
            caption: None,
            #[cfg(all(unix, not(target_os = "macos")))]
            portal_theme_rx: None,
            root_visible: true,
        };
        if minimized {
            app.core.window_visible = false;
        }
        // Restore "Show drop target".
        app.sh.drop_open = app.core.settings.drop_target;
        app.sh.tray_vis = app.core.settings.tray_visible;
        // "Start download on WDM startup" pumps every flagged queue.
        let launch: Vec<u64> = app
            .core
            .queues
            .iter()
            .filter(|q| q.start_on_launch)
            .map(|q| q.id)
            .collect();
        for qid in launch {
            app.core.queue_start(qid);
        }
        app
    }

    /// Silent (`/n`) adds skip the dialog. So do normal adds when
    /// "Show start download dialog" is off. `/s` starts the main queue.
    fn apply_add(&mut self, a: &AddArgs) {
        self.core.cli_add(&a.to_cli());
        if a.start_queue {
            self.core.queue_start(1);
        }
    }

    /// One frame's non-draw work, separated so headless tests can drive it
    /// without egui.
    pub fn step(&mut self) {
        if let Some(ipc) = &self.ipc {
            startup::drain(ipc, &mut self.core);
        }
        self.core.tick(Instant::now());
        // The clipboard monitor polls per repaint (~250 ms).
        self.sh.poll_clipboard(&mut self.core);
        // Tray click/menu events drain here like every external channel.
        crate::tray::poll(&mut self.sh, &mut self.core);
        // OLE IDropTarget messages (URL/text/file drags on the floating
        // target); no-op off Windows.
        crate::ole_drop::drain(&mut self.sh.ole, &mut self.core);
        let effects = self.core.take_effects();
        effects::apply(&mut self.sh, &mut self.core, effects);
        if let Some(a) = self.pending_add.take() {
            self.apply_add(&a);
        }
    }

    /// Draw the whole main window, callable from `App::ui` and from
    /// headless tests running frames on a bare `egui::Context`.
    pub fn draw(&mut self, ui: &mut egui::Ui) {
        crate::guitrace::heartbeat();
        let ctx = ui.ctx().clone();
        let sum = SelSummary::of(&self.core.items, &self.sh.sel_ids);

        // Chrome is laid out by win32m::geo and painted at exact device
        // pixels: no egui panels, margins or separators.
        theme::ensure_du_scales(&ctx);
        let blocker = self.sh.dlgs.blocking_modal().map(|d| d.uid);
        let view = ui.max_rect();
        let view = self
            .caption
            .as_ref()
            .map_or(view, |caption| caption.paint(ui, view, blocker.is_none()));
        let s = crate::theme::m(&ctx);
        let g = crate::win32m::geo(&ctx, view, s, &self.core.settings);
        // The window class background shows through the transparent
        // toolbar.
        ui.painter().rect_filled(view, 0.0, crate::win32m::FACE);

        // Paint order: toolbar, caption strip, tree, list, then the status
        // bar over the tree/list bottoms.
        if !ctx.embed_viewports() {
            if let Some(uid) = blocker {
                crate::dlgrt::render::redirect_modal_input(&ctx, uid);
                self.sh.menu_open = None;
                self.sh.ctx_open = None;
                self.sh.tb_drop = None;
                let opacity = ui.opacity();
                ui.disable();
                ui.set_opacity(opacity);
            }
        }
        toolbar::draw(ui, &g, &mut self.sh, &mut self.core, &sum);
        tree::draw(ui, &g, &mut self.sh, &mut self.core);
        list::draw(ui, &g, &mut self.sh, &mut self.core);
        status::draw(ui, &g, &self.sh, &self.core);
        // macOS also gets a native menu bar. Draw the in-window strip
        // last so its popups layer above everything.
        menus::draw(ui, &g, &mut self.sh, &mut self.core, &sum);
        menus::draw_ctx_popup(&ctx, &g, &mut self.sh, &mut self.core, &sum);
        toolbar::draw_dropdown(&ctx, &g, &mut self.sh, &mut self.core);

        // Dev-only repro hook: WDM_DEV_CLICK_START=<frames> injects the
        // add dialog's Start Download commit after the dialog has been up
        // for <frames> frames — the exact event a button click produces.
        #[cfg(debug_assertions)]
        {
            use std::sync::atomic::{AtomicU32, Ordering};
            static SEEN: AtomicU32 = AtomicU32::new(0);
            if let Ok(n) = std::env::var("WDM_DEV_CLICK_START") {
                if let Some(frames) = n.parse::<u32>().ok().filter(|f| *f > 0) {
                    if let Some(uid) = self.sh.dlgs.find_tpl_uid(wdm::layouts::D130.id) {
                        let c = SEEN.fetch_add(1, Ordering::Relaxed) + 1;
                        if c == frames {
                            eprintln!("DEVHOOK: injecting Start Download commit");
                            self.sh.dlgs.send_event(
                                uid,
                                crate::dlgrt::DEvent::Cmd { scope: 0, id: 1006 },
                                &mut self.core,
                            );
                        }
                    }
                }
            }
        }

        self.sh.dlgs.show(&ctx, &mut self.core);
        effects::draw_stubs(&ctx, &mut self.sh, &mut self.core);
        crate::drop_target::draw(&ctx, &mut self.sh, &mut self.core);
        crate::drop_target::draw_menu(&ctx, &mut self.sh, &mut self.core);
    }

    /// Save and close on exit, otherwise schedule the next application tick.
    pub fn finish_frame(&mut self, ctx: &egui::Context) {
        if self.sh.exit_requested {
            self.sh.exit_requested = false;
            // Sticky: the programmatic Close lands as close_requested on a
            // later frame; quit_pending keeps the interceptor from eating it
            // as a tray-minimize.
            self.sh.quit_pending = true;
            self.sh.persist_window(&mut self.core);
            self.core.save_state();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        } else {
            self.schedule_next_tick(ctx);
        }
    }

    fn schedule_next_tick(&self, ctx: &egui::Context) {
        let mut delay = self
            .core
            .next_tick_delay(Instant::now(), wdm::util::now_ts());
        if self.sh.dlgs.needs_poll() || self.core.settings.monitor_clipboard || self.sh.drop_open {
            delay = delay.min(Duration::from_millis(250));
        }
        // While freeze-tracing, never sleep longer than a second: the hang
        // watchdog can then trust that a quiet heartbeat really is a hang.
        if crate::guitrace::active() {
            delay = delay.min(Duration::from_secs(1));
        }
        if self.grab_watch.is_none() {
            delay = delay.min(Duration::from_secs(15));
        }
        if delay != Duration::MAX {
            ctx.request_repaint_after(delay);
        }
    }

    fn sync_root_visibility(&mut self, ctx: &egui::Context) {
        if self.root_visible != self.core.window_visible {
            self.root_visible = self.core.window_visible;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(self.root_visible));
        }
        if std::mem::take(&mut self.sh.show_window) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        }
    }
}

impl eframe::App for App {
    #[cfg(any(windows, target_os = "macos"))]
    fn raw_input_hook(&mut self, _ctx: &egui::Context, input: &mut egui::RawInput) {
        if self.core.settings.desktop_theme == wdm::model::DesktopTheme::System {
            input.system_theme = wdm::platform::sys::system_uses_dark()
                .map(|dark| if dark { egui::Theme::Dark } else { egui::Theme::Light });
        }
    }

    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // eframe can skip painting a hidden or occluded root; keep
        // processing tray, menu, download and IPC events while off screen.
        self.sh.minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        theme::ensure_du_scales(ctx);
        self.step();
        crate::motion::sync(ctx, self.core.settings.reduce_motion);
        if !self.root_visible || ctx.input(|i| i.viewport().visible() == Some(false)) {
            self.sync_root_visibility(ctx);
            // Existing child windows repaint themselves; a new dialog needs
            // a first paint, and the exit notice must finish even while
            // occluded.
            if self
                .sh
                .dlgs
                .top()
                .is_some_and(|d| d.pos.is_none() || d.tpl.id == wdm::layouts::D352.id)
            {
                ctx.send_viewport_cmd(egui::ViewportCommand::RequestPaintWhileHidden);
            }
        }
        self.finish_frame(ctx);
    }

    #[cfg_attr(not(windows), allow(unused_variables))]
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        crate::language::apply(&ctx, self.core.settings.desktop_language);
        // Lazy tray build — tray-icon needs the event loop alive
        // (first frame), and the Option<Option> records a failed
        // build so we don't retry every frame.
        #[cfg(target_os = "macos")]
        if self
            .sh
            .menubar
            .as_ref()
            .is_none_or(|m| m.language != self.core.settings.desktop_language)
        {
            self.sh.menubar = crate::menubar::MacMenu::install(&self.sh, &self.core);
            if self.sh.menubar.is_some() {
                // The native Quit item runs WDM's exit command. egui's default
                // Cmd+Q sends Close, which the root interprets as hide-to-tray.
                ctx.options_mut(|options| options.quit_shortcuts.clear());
            }
        }
        let language = self.core.settings.desktop_language;
        if self.sh.tray.is_none()
            || self
                .sh
                .tray
                .as_ref()
                .and_then(Option::as_ref)
                .is_some_and(|tray| tray.language != language)
        {
            self.sh.tray = Some(crate::tray::Tray::with_language(
                self.core.settings.tray_classic,
                language,
            ));
            // TrayIcon builds visible; a prior View→TrayHide must hold.
            if let Some(Some(t)) = &self.sh.tray {
                t.set_visible(self.sh.tray_vis);
            }
        }
        // Keep the 96dpi pin across monitor moves — native_ppp can
        // change mid-session, the Win32 shell's scale never does.
        if let Some(native) = ctx.native_pixels_per_point() {
            if native > 0.0 {
                let z = 1.0 / native;
                if (ctx.zoom_factor() - z).abs() > 0.001 {
                    ctx.set_zoom_factor(z);
                }
            }
        }
        #[cfg(all(unix, not(target_os = "macos")))]
        if let Some(rx) = &self.portal_theme_rx {
            let mut latest = None;
            for pref in rx.try_iter() {
                latest = Some(pref);
            }
            if let Some(pref) = latest {
                let theme = match pref {
                    wdm::platform::theme::ThemePreference::Dark => Some(egui::Theme::Dark),
                    wdm::platform::theme::ThemePreference::Light => Some(egui::Theme::Light),
                    wdm::platform::theme::ThemePreference::NoPreference => None,
                };
                crate::theme::set_portal_system_theme(&ctx, theme);
            }
        }
        crate::theme::sync_theme(&ctx, self.core.settings.desktop_theme);
        #[cfg(windows)]
        apply_caption_theme(crate::theme::uses_dark(&ctx));
        // Saved/default geometry through ViewportCommands — the
        // builder's with_inner_size is in winit logical units (monitor
        // scale), while these take egui points = physical px under
        // the ppp=1 pin, exactly like the Win32 shell's saved rect.
        // `Settings.window` is the Win32 shell's GetWindowRect as
        // (x, y, width, height) — the outer rect, invisible resize
        // borders included (app.rs save_state / MoveWindow). The frame
        // size comes from the live viewport (outer - inner) once winit
        // has reported both, so the restored outer rect is exact at any
        // DPI.
        if !self.sh.geo_applied {
            let info = ctx.input(|i| i.viewport().clone());
            let mut ready = info.outer_rect.is_some() && info.inner_rect.is_some();
            if ready
                && self.core.settings.window.is_some()
                && !self.core.settings.win_max
                && !cfg!(any(target_os = "linux", target_os = "freebsd"))
            {
                ready = crate::shell::window_frame_ready(
                    info.outer_rect,
                    info.inner_rect,
                    self.sh.geo_wait_frames,
                );
                if !ready {
                    self.sh.geo_wait_frames += 1;
                    ctx.request_repaint();
                }
            }
            if ready || self.core.settings.window.is_none() || self.core.settings.win_max {
                self.sh.geo_applied = true;
                if let (false, Some((x, y, w, h)), Some(o), Some(inr)) = (
                    self.core.settings.win_max,
                    self.core.settings.window,
                    info.outer_rect,
                    info.inner_rect,
                ) {
                    let (fw, fh) = (o.width() - inr.width(), o.height() - inr.height());
                    let (mut w, h) = (w.max(200) as f32, h.max(150) as f32);
                    // A rect saved by a build predating the toolbar-fit
                    // default is a fossil, not a preference: restoring it
                    // would hide Grabber behind the chevron forever.
                    let s = crate::theme::m(&ctx);
                    let fit = crate::toolbar::natural_width(&ctx, s, &self.core.settings) + fw;
                    if w < fit {
                        w = fit;
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(
                        w - fw,
                        h - fh,
                    )));
                    ctx.send_viewport_cmd(egui::ViewportCommand::OuterPosition(egui::pos2(
                        x as f32, y as f32,
                    )));
                }
                if self.core.settings.window.is_none() && !self.core.settings.win_max {
                    // First run, no saved rect: widen the default so the
                    // whole toolbar fits without the overflow chevron —
                    // a fresh user must see Grabber and the queue buttons.
                    // Measured with the live fonts/scale, so DPI and the
                    // label language both count; capped to the monitor.
                    let s = crate::theme::m(&ctx);
                    let need = crate::toolbar::natural_width(&ctx, s, &self.core.settings);
                    let cap = info
                        .monitor_size
                        .map(|ms| (ms.x - 32.0).max(640.0))
                        .unwrap_or(f32::MAX);
                    let w = need.max(1020.0).min(cap);
                    let h = 640.0;
                    let h = h + self.caption.as_ref().map_or(0.0, |caption| caption.height(&ctx));
                    ctx.send_viewport_cmd(egui::ViewportCommand::InnerSize(egui::vec2(w, h)));
                }
            }
        }
        if !self.sh.dev_opened {
            self.sh.dev_opened = true;
            // WDM_DEV_OPEN_DLG=<name>[:arg] — open a dialog on the first
            // frame with the legacy `--dlg` names and sample data.
            #[cfg(debug_assertions)]
            if let Ok(spec) = std::env::var("WDM_DEV_OPEN_DLG") {
                if !spec.is_empty() {
                    crate::devdlg::open(&mut self.sh, &mut self.core, &spec);
                }
            }
        }
        // A user close request hides the window to the tray
        // instead of quitting; real exits set quit_pending first.
        if ctx.input(|i| i.viewport().close_requested()) && !self.sh.quit_pending {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            if let Some(dialog) = self
                .sh
                .dlgs
                .blocking_modal()
                .or_else(|| self.sh.dlgs.top().filter(|_| cfg!(target_os = "macos")))
            {
                crate::dlgrt::render::raise_native_dialog(&ctx, dialog.uid);
            } else {
                self.core.window_visible = false;
            }
        }
        let files = ctx.input(|i| {
            i.raw
                .dropped_files
                .iter()
                .map(|file| file.path().to_path_buf())
                .collect::<Vec<_>>()
        });
        if !files.is_empty() {
            self.core.add_urls_from_files(&files);
        }
        theme::track_input_cues(&ctx);

        if !self.core.window_visible
            && !self.sh.drop_open
            && !(self.sh.tray_vis && matches!(self.sh.tray, Some(Some(_))))
        {
            // There is no tray icon or drop target to restore a hidden
            // window. Keep the application reachable through the OS.
            self.core.window_visible = true;
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }
        // window visibility — TrayHide/TrayShow and Effect::ShowWindow
        // map onto the viewport.
        self.sync_root_visibility(&ctx);
        self.sh.note_window_rect(&ctx);

        // Copy-text channel — Copy commands push `clipboard_out`, the
        // frame drains it into the OS clipboard (arboard's write is
        // synchronous and safe to do here).
        if let Some(text) = self.sh.clipboard_out.take() {
            ctx.copy_text(text);
        }

        self.draw(ui);
        #[cfg(any(target_os = "linux", target_os = "freebsd"))]
        if let Some(caption) = &self.caption {
            if self.sh.dlgs.blocking_modal().is_none() {
                caption.resize_edges(ui);
            }
        }
        // Input handled during drawing can start a timer after logic() ran.
        self.schedule_next_tick(&ctx);
        // WDM_SHOT=<png>: render N frames, capture the viewport, quit —
        // the same headless shot harness dev.rs uses for dialogs, here
        // for the real main window.
        if let Some(path) = std::env::var("WDM_SHOT")
            .ok()
            .filter(|path| !path.is_empty())
        {
            self.sh.shot_frames += 1;
            if self.sh.shot_frames == 8 {
                // The Close must not round-trip the tray-minimize
                // interceptor — mark it as a real quit.
                self.sh.quit_pending = true;
                let ctx2 = ctx.clone();
                ctx.request_screenshot(move |img| {
                    let bytes: &[u8] = img.as_raw();
                    let _ = image::save_buffer(
                        &path,
                        bytes,
                        img.width() as u32,
                        img.height() as u32,
                        image::ColorType::Rgba8,
                    );
                    ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                });
            }
            ctx.request_repaint();
        }
    }

    fn save(&mut self, _storage: &mut dyn eframe::Storage) {
        self.sh.persist_window(&mut self.core);
        self.core.save_state();
    }

    fn auto_save_interval(&self) -> Duration {
        Duration::from_secs(30)
    }
}

/// `wdm-ui` entry — the whole `src/main.rs` port: mode parse, single
/// instance, browser-integration install, AppCore, eframe window.
pub fn run() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let stem = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_stem().map(|s| s.to_string_lossy().to_string()))
        .unwrap_or_default();
    let mode = startup::parse_args(&stem, &args);
    let (pending_add, minimized) = match &mode {
        startup::Mode::NativeHost => {
            ipc::native_host_loop();
            return Ok(());
        }
        startup::Mode::InstallHost { extra_id } => {
            let browsers = wdm::store::load_settings().browsers;
            let mut ids: Vec<&str> = vec![platform::nm::EXT_ID];
            if let Some(id) = extra_id {
                ids.push(id);
            }
            match platform::nm::install_native_host(&ids, &browsers) {
                Ok(_) => eprintln!("native host installed"),
                Err(e) => eprintln!("install failed: {}", e),
            }
            return Ok(());
        }
        startup::Mode::Exit => {
            // Headless installer verb: never claims the single-instance
            // endpoint, never opens a window.
            std::process::exit(startup::exit_instances());
        }
        startup::Mode::Run { minimized, .. } => (None, *minimized),
        startup::Mode::Select(_) => (None, false),
        startup::Mode::RunAdd(a) => (Some(a.clone()), a.minimized || a.from_ext),
    };

    let ipc = match startup::claim_instance() {
        startup::Claimed::Server(i) => Some(i),
        startup::Claimed::AlreadyRunning => {
            // A bare logon/install launch (`--startup`/`--minimized`,
            // no queue start) must never raise the already-open
            // instance: the running copy IS the session's WDM.
            if matches!(
                mode,
                startup::Mode::Run {
                    minimized: true,
                    start_queue: false
                }
            ) {
                return Ok(());
            }
            let sq = matches!(
                mode,
                startup::Mode::Run {
                    start_queue: true,
                    ..
                }
            );
            let messages = match &mode {
                startup::Mode::Select(target) => {
                    vec![serde_json::json!({"cmd":"select","target":target})]
                }
                _ => startup::forward_msgs(pending_add.as_ref(), sq),
            };
            if let Err(err) = startup::forward_and_exit(messages) {
                if pending_add
                    .as_ref()
                    .is_some_and(|add| add.silent || add.from_ext)
                {
                    eprintln!("WDM: {err}");
                } else {
                    rfd::MessageDialog::new()
                        .set_level(rfd::MessageLevel::Error)
                        .set_title("WDM command failed")
                        .set_description(&err)
                        .show();
                }
            }
            return Ok(());
        }
        startup::Claimed::NoServer => None,
    };

    let core = AppCore::load(Box::new(platform::SystemPlatform));
    // Stable taskbar identity (no-op off Windows).
    platform::sys::set_process_app_id("irisXDR.WDM");
    // Register the browser extension and native host for enabled
    // browsers, after settings load and before the UI exists.
    if let Err(error) = platform::nm::install_all(&core.settings.browsers) {
        eprintln!("{error}");
    }
    // Autostart is machine contract like the browser registration:
    // syncing it at every launch makes a fresh install zero-config (the
    // default is on), self-heals a wiped key, and costs one registry
    // write per launch. Dev instances are excluded by the same guard —
    // they must never claim the user's boot sequence.
    if platform::nm::automatic_registration_enabled() {
        platform::autostart::set_autostart(core.settings.launch_on_startup);
    }
    // Kernel-level interception on Windows: WinDivert plus the privileged
    // userland helper.
    #[cfg(windows)]
    if core.settings.kernel_intercept {
        platform::divert::start(&core.settings);
    }
    // Same setting on unix: kernel redirect (netfilter/pf) into the
    // userland interception proxy — no kernel module exists there.
    // macOS excluded: the proxy must run as the root + setgid helper
    // (setugid GUI processes are killed by the OS, /dev/pf is root-only),
    // started out-of-band — see main.rs .
    #[cfg(target_os = "linux")]
    if core.settings.kernel_intercept {
        platform::redir::start(&core.settings);
    }

    let (w, h, pos, maximized) = restore_window(&core);
    let vp = egui::ViewportBuilder::default()
        .with_title("WDM - Web Download Manager")
        .with_icon(window_icon())
        .with_inner_size([w, h])
        .with_min_inner_size([320.0, 200.0])
        .with_maximized(maximized);
    let mut vp = crate::caption::configure(vp);
    if minimized {
        // Born hidden, not hidden after birth: a visible->hidden
        // transition in the first frames races immediate viewport
        // creation (tip, intercept dialogs) — eframe then drops the
        // viewport callback and egui panics ("user callback never
        // called"), killing a minimized start outright.
        vp = vp.with_visible(false);
    }
    if let Some(p) = pos {
        vp = vp.with_position(p);
    }
    let native = eframe::NativeOptions {
        viewport: vp,
        persist_window: false,
        ..Default::default()
    };
    let start_queue = matches!(
        mode,
        startup::Mode::Run {
            start_queue: true,
            ..
        }
    );
    let mut app = App::new(core, ipc, pending_add, minimized);
    if let startup::Mode::Select(target) = &mode {
        let reply = app
            .core
            .handle_command(&serde_json::json!({"cmd":"select","target":target}));
        if let Some(error) = reply["err"].as_str() {
            crate::effects::apply(
                &mut app.sh,
                &mut app.core,
                vec![wdm::appcore::Effect::Tip(error.into())],
            );
        }
    }
    if start_queue {
        app.core.queue_start(1);
    }
    eframe::run_native(
        "WDM",
        native,
        Box::new(move |cc| {
            // Pin egui's effective points-per-pixel to 1.0 so every
            // constant lands at the same physical pixel on any monitor,
            // matching the reference shell's fixed 96 dpi space.
            if let Some(native) = cc.egui_ctx.native_pixels_per_point() {
                if native > 0.0 {
                    cc.egui_ctx.set_zoom_factor(1.0 / native);
                }
            }
            if let Some(ipc) = &app.ipc {
                let _ = ipc.repaint.set(cc.egui_ctx.clone());
            }
            let root = cc.egui_ctx.clone();
            app.grab_watch = wdm::store::watch_grab_projects(wdm::store::data_dir(), move || {
                root.request_repaint_of(egui::ViewportId::ROOT);
            })
            .ok();
            let root = cc.egui_ctx.clone();
            app.core
                .engine
                .set_event_waker(std::sync::Arc::new(move || {
                    root.request_repaint_of(egui::ViewportId::ROOT)
                }));
            app.sh.native_events = Some(crate::tray::NativeEvents::install(&cc.egui_ctx));
            #[cfg(all(unix, not(target_os = "macos")))]
            {
                let root = cc.egui_ctx.clone();
                app.portal_theme_rx = Some(wdm::platform::theme::watch_system_theme(move || {
                    root.request_repaint_of(egui::ViewportId::ROOT)
                }));
            }
            crate::theme::apply(&cc.egui_ctx);
            crate::motion::sync(&cc.egui_ctx, app.core.settings.reduce_motion);
            crate::language::apply(&cc.egui_ctx, app.core.settings.desktop_language);
            crate::theme::sync_theme(&cc.egui_ctx, app.core.settings.desktop_theme);
            // Re-point the UI font at the persisted choice; a missing
            // family keeps the default.
            if !app.core.settings.font_name.is_empty() {
                crate::theme::apply_ui_font(
                    &cc.egui_ctx,
                    &app.core.settings.font_name,
                    &app.core.settings.font_style,
                    app.core.settings.font_size_pt.max(1) as f32,
                );
            }
            egui_extras::install_image_loaders(&cc.egui_ctx);
            app.caption = crate::caption::Caption::install(cc, window_icon());
            Ok(Box::new(app) as Box<dyn eframe::App>)
        }),
    )
}

/// Keep the caption colors matching the UI theme. The documented DWM
/// immersive-dark switch is the only one that moves the Win11 caption in
/// both directions, but two things defeat a naive application: winit's own
/// theme pass runs after the first frame and undoes a one-time set, and
/// the frame only repaints when invalidated. So the attribute itself is
#[cfg(windows)]
fn apply_caption_theme(dark: bool) {
    // Per-window application state: a window gets a SWP_FRAMECHANGED
    // invalidation only when first seen, on theme flips, and once more
    // after startup settling (frame 29) to repaint whatever winit's own
    // startup theme writes reverted. The attribute itself is re-asserted
    // every frame either way — cheap and invisible. A blanket per-frame
    // invalidation repaints every dialog's non-client area ~30 times at
    // startup: that was the tip dialog's startup flashing.
    use std::sync::atomic::{AtomicU32, Ordering};
    use std::sync::Mutex;
    static FRAME: AtomicU32 = AtomicU32::new(0);
    #[allow(clippy::type_complexity)]
    static STATE: Mutex<Option<std::collections::HashMap<isize, (bool, bool)>>> =
        Mutex::new(None);
    let frame = FRAME.fetch_add(1, Ordering::Relaxed);
    use winapi::shared::minwindef::{BOOL, LPARAM, TRUE};
    use winapi::shared::windef::HWND;
    unsafe extern "system" fn collect(h: HWND, out: LPARAM) -> BOOL {
        unsafe { &mut *(out as *mut Vec<isize>) }.push(h as isize);
        TRUE
    }
    let mut wins: Vec<isize> = Vec::new();
    unsafe {
        winapi::um::winuser::EnumThreadWindows(
            winapi::um::processthreadsapi::GetCurrentThreadId(),
            Some(collect),
            &mut wins as *mut Vec<isize> as LPARAM,
        );
    }
    let mut guard = STATE.lock().unwrap();
    let state = guard.get_or_insert_with(std::collections::HashMap::new);
    for h in &wins {
        let first = !state.contains_key(h);
        // (last applied theme, post-settle repaint done)
        let e = state.entry(*h).or_insert((dark, false));
        let flip = e.0 != dark;
        let late = !e.1 && frame >= 29;
        let refresh = first || flip || late;
        e.0 = dark;
        if refresh && frame >= 29 {
            e.1 = true;
        }
        wdm::platform::sys::set_caption_dark(*h, dark, refresh);
    }
    state.retain(|h, _| wins.contains(h));
}

/// The window icon, from res/app.ico with res/app.png as fallback.
fn window_icon() -> egui::IconData {
    // The 48px frame is what the shell used for both small and big icons;
    // Windows scales it for the caption.
    let img = ico_frame(include_bytes!("../../../res/app.ico"), 48)
        .or_else(|| image::load_from_memory(include_bytes!("../../../res/app.png")).ok());
    let Some(img) = img else {
        return egui::IconData::default();
    };
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    egui::IconData {
        rgba: rgba.into_raw(),
        width: w,
        height: h,
    }
}

use crate::icons::ico_frame;

/// The initial viewport: a 1020x640 client at (60,40), the default. A
/// saved `(x, y, w, h)` outer rect is applied on the first frame once
/// winit reports the frame size; until then the window opens at that
/// position with the default size. The maximized flag applies either way.
fn restore_window(core: &AppCore) -> (f32, f32, Option<[f32; 2]>, bool) {
    let pos = match core.settings.window {
        Some((x, y, w, h)) if w >= 200 && h >= 150 => [x as f32, y as f32],
        _ => [60.0, 40.0],
    };
    (1020.0, 640.0, Some(pos), core.settings.win_max)
}
