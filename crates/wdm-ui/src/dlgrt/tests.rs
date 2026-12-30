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

//! dlgrt tests — all headless (egui Context::run with default RawInput,
//! no window), all offline (fresh in-memory AppCore on NullPlatform +
//! MemPersist; nothing touches WDM_DATA_DIR, the data dir or $HOME).

use super::fit::drawn_caption;
use super::render::{effective_rect, is_interactive, render_body, RenderOut};
use super::*;
use crate::dialogs::{About, SiteConnDlg, SpeedLimiter};
use crate::{templates, theme};
use eframe::egui;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use wdm::appcore::{AppCore, MemPersist, NullPlatform};
use wdm::engine::Engine;
use wdm::layouts::{Ctl, Dlg, K};
use wdm::model::{Queue, Settings};
use wdm::quota::Quota;

fn core_with(persist: Arc<MemPersist>) -> AppCore {
    let (tx, rx) = std::sync::mpsc::channel();
    AppCore::new(
        Settings::default(),
        vec![],
        vec![Queue::main()],
        Engine::new(tx, 0, false, Quota::disabled()),
        rx,
        Box::new(NullPlatform),
        Box::new(persist),
    )
}

fn mk_core() -> AppCore {
    core_with(Arc::new(MemPersist::new()))
}

fn run_frame<R>(f: impl FnOnce(&egui::Context, &mut egui::Ui) -> R) -> R {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut out = None;
    let mut f = Some(f);
    let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
        let ctx = ui.ctx().clone();
        out = Some(f.take().unwrap()(&ctx, ui));
    });
    // headless runs generate a font-texture delta no backend will upload
    full.textures_delta.clear();
    out.unwrap()
}

#[test]
fn short_button_centres_one_complete_line_and_preserves_literal_ampersands() {
    run_frame(|ctx, _| {
        let caption = "Rock && Roll Downloads";
        let max = wctl::width(ctx, "Rock && Roll", true);
        let (lines, shortened) = wctl::button_lines(ctx, caption, max, 1, true);
        assert!(shortened);
        assert_eq!(lines.len(), 1);
        assert!(wctl::width(ctx, &lines[0], true) <= max);
        assert!(lines[0].ends_with("..."));
        assert_eq!(crate::winmenu::strip(caption), "Rock & Roll Downloads");
        let (lines, shortened) = wctl::button_lines(ctx, "&Save", max, 1, true);
        assert_eq!(lines, ["&Save"]);
        assert!(!shortened);
    });
}

fn open_dialog(tpl: &'static Dlg) -> OpenDialog {
    OpenDialog {
        uid: 1,
        tpl,
        title: tpl.cap.to_string(),
        modal: false,
        ctx: DlgCtx::new(tpl),
        logic: Box::new(NullLogic),
        fitted: HashMap::new(),
        pos: None,
        edge_margins: true,
        events: vec![],
        #[cfg(target_os = "macos")]
        level_float: true,
    }
}

#[test]
fn download_complete_uses_saved_file_type_icon() {
    let mut core = mk_core();
    core.items.push(wdm::model::DownloadItem::new(
        7,
        "https://example.invalid/original.zip".into(),
        std::path::PathBuf::from("downloads"),
        "General".into(),
    ));
    for (id, path, expected) in [
        (
            7,
            "downloads/Movie.MKV",
            include_bytes!("../../../../res/icons/dlg/complete-video.png").as_slice(),
        ),
        (
            7,
            "downloads/Report.pdf",
            include_bytes!("../../../../res/icons/dlg/complete-document.png").as_slice(),
        ),
        (
            7,
            "downloads/README",
            include_bytes!("../../../../res/icons/dlg/complete-generic.png").as_slice(),
        ),
        (
            8,
            "downloads/Archived.zip",
            include_bytes!("../../../../res/icons/dlg/complete-archive.png").as_slice(),
        ),
    ] {
        let mut d = DlgCtx::new(&wdm::layouts::D286);
        let mut logic = crate::dialogs::DownloadComplete::new(&core, id, path.into(), false);
        logic.init(&mut d, &mut core);
        assert_eq!(d.txt(1040), path);
        let icon = d.scopes[0].images.get(&65535).expect("completion file icon");
        let expected = image::load_from_memory(expected)
            .unwrap()
            .resize_exact(icon.w, icon.h, image::imageops::FilterType::Triangle)
            .into_rgba8();
        assert_eq!(&icon.rgba, expected.as_raw(), "{path}");
    }
}

/// The unpadded client fits the template at (0,0). `set_client_pad` grows
/// the client and offsets the template. Legacy padding is opt-in.
#[test]
fn client_geometry_matches_reference() {
    use super::{du_px_x, du_px_y};
    let mut d = open_dialog(&wdm::layouts::D103);
    d.edge_margins = false;
    let (size, off) = render::client_geometry(&d);
    assert_eq!(size, egui::vec2(du_px_x(353) as f32, du_px_y(250) as f32));
    assert_eq!(off, egui::Vec2::ZERO);
    let pad = du_px_x(9) as f32;
    d.ctx.set_client_pad(pad, (pad / 2.0).round(), 0.0);
    d.ctx.set_extra_h(du_px_y(4) as f32);
    let (size, off) = render::client_geometry(&d);
    assert_eq!(
        size,
        egui::vec2(
            du_px_x(353) as f32 + pad,
            (du_px_y(250) + du_px_y(4)) as f32
        )
    );
    assert_eq!(off, egui::vec2((pad / 2.0).round(), 0.0));
    // The legacy shell's (10,12)du padding only when asked for.
    let mut legacy = open_dialog(&wdm::layouts::D148);
    legacy.edge_margins = true;
    let (size, off) = render::client_geometry(&legacy);
    assert_eq!(size.x, (du_px_x(373) + du_px_x(10)) as f32);
    assert_eq!(off, egui::vec2(du_px_x(4) as f32, du_px_y(2) as f32));
}

#[test]
fn grabber_pages_leave_the_footer_clear_at_each_display_scale() {
    let mut core = mk_core();
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    for step in ["1", "1a", "2", "3", "3a", "4", "4a"] {
        let mut d = open_dialog(&wdm::layouts::D239);
        d.edge_margins = false;
        crate::dialogs::grabber::wizard_at(&core, step).init(&mut d.ctx, &mut core);
        for dpi in [1.0, 1.5, 2.0] {
            let mut input = egui::RawInput::default();
            input
                .viewports
                .get_mut(&egui::ViewportId::ROOT)
                .unwrap()
                .native_pixels_per_point = Some(dpi);
            let mut output = ctx.run_ui(input, |ui| {
                theme::ensure_du_scales(ui.ctx());
                let (size, offset) = render::client_geometry(&d);
                assert!(offset.y > 0.0, "Project menu must be reachable");
                let client = egui::Rect::from_min_size(ui.max_rect().min, size);
                let mut out = RenderOut::default();
                render::render_client(ui, &mut d, &mut out, client, size, offset, true);
                for button in out
                    .drawn
                    .iter()
                    .filter(|c| c.scope == 0 && matches!(c.kind, K::Push))
                {
                    let bottom = button.rect.bottom() + offset.y;
                    assert!(
                        (size.y - bottom - du_px_y(7) as f32).abs() <= 1.0,
                        "step {step}, scale {dpi}: footer margin"
                    );
                    for control in out.drawn.iter().filter(|c| c.scope != 0) {
                        let tpl = d
                            .ctx
                            .scopes()
                            .find(|(s, _, _)| *s == control.scope)
                            .unwrap()
                            .1;
                        let c = tpl.ctls.iter().find(|c| c.id == control.id).unwrap();
                        assert!(
                            !effective_rect(c, control.rect).intersects(button.rect),
                            "step {step}, scale {dpi}: {} overlaps {}",
                            c.id,
                            button.id
                        );
                    }
                }
                assert_eq!(
                    out.drawn
                        .iter()
                        .filter(|c| c.scope == 0 && matches!(c.kind, K::Push))
                        .count(),
                    3
                );
            });
            output.textures_delta.clear();
        }
    }
}

#[test]
fn grabber_toolbar_is_clickable_above_the_results_list() {
    run_frame(|ctx, ui| {
        use crate::dialogs::grabber;
        let mut core = mk_core();
        let mut d = open_dialog(&wdm::layouts::D241);
        d.edge_margins = false;
        grabber::explorer_demo(&core).init(&mut d.ctx, &mut core);
        let (size, offset) = render::client_geometry(&d);
        let client = egui::Rect::from_min_size(ui.max_rect().min, size);
        let mut out = RenderOut::default();
        render::render_client(ui, &mut d, &mut out, client, size, offset, true);
        let toolbar = out
            .drawn
            .iter()
            .find(|c| matches!(c.kind, K::Toolbar))
            .unwrap();
        let index = d
            .ctx
            .toolbar(0, toolbar.id)
            .unwrap()
            .iter()
            .position(|b| b.cmd == grabber::TB_STATS)
            .unwrap();
        let id = egui::Id::unique((d.ctx.uid(), 0usize, toolbar.id)).with(("tb", index));
        let button = ctx.read_response(id).unwrap();
        assert_eq!(button.interact_rect, button.rect);
        assert!(button.rect.top() >= client.top() + d.ctx.menubar_h());
        assert!(button.rect.bottom() <= client.top() + offset.y);
    });
}

#[test]
fn browser_setup_button_aligns_below_the_browser_list_at_each_scale() {
    use crate::dialogs::options::{Options, SysOps, OPTS};
    let mut dialog = open_dialog(&OPTS);
    let mut core = mk_core();
    let language = wdm::model::DesktopLanguage::Italian;
    core.settings.desktop_language = language;
    Options::with_ops(0, SysOps::silent()).init(&mut dialog.ctx, &mut core);
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    crate::language::apply(&ctx, language);
    for scale in [1.0, 1.25, 1.5, 2.0] {
        let mut input = egui::RawInput::default();
        input
            .viewports
            .get_mut(&egui::ViewportId::ROOT)
            .unwrap()
            .native_pixels_per_point = Some(scale);
        let mut output = ctx.run_ui(input, |ui| {
            theme::ensure_du_scales(ui.ctx());
            let (size, offset) = render::client_geometry(&dialog);
            let client = egui::Rect::from_min_size(ui.max_rect().min, size);
            let mut out = RenderOut::default();
            render::render_client(ui, &mut dialog, &mut out, client, size, offset, true);
            assert!(out
                .drawn
                .iter()
                .any(|c| c.id == 1865 && c.text == "Estensione del browser necessaria"));
            let rect = |id| {
                out.drawn
                    .iter()
                    .find(|control| control.id == id)
                    .unwrap()
                    .rect
            };
            assert_eq!(rect(0x9520).top(), rect(1633).top());
            assert_eq!(rect(0x9520).bottom(), rect(1633).bottom());
            assert!(rect(0x9520).top() > rect(1351).bottom());
        });
        output.textures_delta.clear();
    }
}

#[test]
fn options_headings_use_reference_semibold_font() {
    use crate::dialogs::options::{pg, Options, OPTS};
    let f = super::wctl::HEADING.face();
    assert_eq!((f.name.as_str(), f.em, f.weight), ("Tahoma", 12, 600));
    let mut core = mk_core();
    let mut d = DlgCtx::new(&OPTS);
    let mut logic = Options::new(0);
    logic.init(&mut d, &mut core);
    for (page, id) in [
        (pg::FILETYPES, 1630),
        (pg::SAVETO, 1626),
        (pg::DOWNLOADS, 1529),
        (pg::CONN, 1525),
        (pg::PROXY, 1528),
        (pg::LOGINS, 1530),
        (pg::SOUNDS, 1531),
    ] {
        assert_eq!(
            d.font_of(Options::page_scope(page), id),
            Some(super::wctl::HEADING),
            "page {page} heading {id}"
        );
    }
    // comctl32-style pages: every Options page is a sheet page.
    for page in 0..crate::dialogs::options::PAGES.len() {
        assert!(d.is_sheet(Options::page_scope(page)), "page {page}");
    }
    assert!(!d.is_sheet(0));
    // General's heading and ordinary labels keep the dialog font.
    assert_eq!(d.font_of(Options::page_scope(pg::GENERAL), 1527), None);
    assert_eq!(d.font_of(Options::page_scope(pg::GENERAL), 1061), None);
}

/// Use Windows dialog units so labels don't need to be shortened
/// to fit artificially narrow dialogs.
#[test]
fn labels_keep_reference_wording() {
    use wdm::layouts as l;
    let txt = |d: &Dlg, id: i32| d.ctls.iter().find(|c| c.id == id).map(|c| c.t).unwrap();
    assert_eq!(txt(&l::D148, 1182), "Use &authorization");
    assert_eq!(txt(&l::D280, 1182), "Use &authorization");
    assert_eq!(txt(&l::D279, 1537), "User name:");
    assert_eq!(txt(&l::D369, 1102), "Use &HTTP Proxy");
    assert_eq!(
        txt(&l::D291, 1615),
        "Ignore file modification time changes when resuming a download"
    );
    assert_eq!(
        txt(&l::D143, 1624),
        "Automatically put in \"General\" category the following file types:"
    );
    // The queue notice used to stop mid-sentence ("...in order to start").
    assert!(txt(&l::D332, 1685).ends_with("taskbar notification area - tray."));
    // No leftovers of the shortened forms anywhere.
    for d in crate::templates::ALL {
        for c in d.ctls {
            for short in [
                "Use &auth.",
                "Queue panel on",
                "auto-download from",
                "Hide image files",
            ] {
                assert!(!c.t.contains(short), "D{} {}: {:?}", d.id, c.id, c.t);
            }
        }
    }
}

// --------------------------------------------------------- inventory

/// ALL must equal the `pub static D*: Dlg` set in layouts.rs — the test
/// scans the source so a new template can't be forgotten.
#[test]
fn templates_cover_every_layouts_static() {
    let src = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../src/layouts.rs"))
        .unwrap();
    let mut names: Vec<String> = vec![];
    for m in src.match_indices("pub static ") {
        let rest = &src[m.0 + 11..];
        let name: String = rest
            .chars()
            .take_while(|c| c.is_ascii_alphanumeric() || *c == '_')
            .collect();
        names.push(name);
    }
    assert_eq!(
        names.len(),
        templates::ALL.len(),
        "layouts.rs has {} Dlg statics but ALL has {}",
        names.len(),
        templates::ALL.len()
    );
    // 72 numeric D<n> + the D130Z zoom variant = 73 statics.
    assert_eq!(templates::ALL.len(), 73);
    for t in templates::ALL {
        let got = templates::by_id(t.id).expect("by_id must resolve");
        assert!(std::ptr::eq(got, *t) || got.id == t.id);
    }
    let mut ids: Vec<u32> = templates::ALL.iter().map(|t| t.id).collect();
    ids.sort();
    ids.dedup();
    assert_eq!(ids.len(), templates::ALL.len(), "dialog ids must be unique");
}

// ------------------------------------------------- per-template render

/// Controls a list, tree, multi-line edit or progress bar paints over
/// solid — anything else laid inside one shows as a box cut into it
/// (D141's retries row and check boxes once sat inside the
/// Exceptions list).
fn is_surface(k: &K) -> bool {
    matches!(
        k,
        K::ListBox
            | K::LvReport
            | K::LvList
            | K::LvIcon
            | K::LvSmall
            | K::Tree
            | K::EditMulti
            | K::Progress
            | K::Rich
    )
}

/// Every template: build a DlgCtx, run one frame through the renderer —
/// no panic, stats consistent, no two visible interactive controls
/// overlapping after fit (the "boxes on text" regression guard), and
/// nothing visible laid over a list/tree/multi-line surface. The only
/// overlap allowed is an aligned UDS_AUTOBUDDY up-down docking into its
/// buddy edit, which Win32 does on purpose.
#[test]
fn every_template_renders_without_overlap() {
    for tpl in templates::ALL {
        let mut d = open_dialog(tpl);
        let (out, visible) = run_frame(|ctx, ui| {
            let mut out = RenderOut::default();
            render_body(ui, ctx, &mut d, &mut out);
            let fits = render::fitted_rects(ctx, tpl);
            let visible: Vec<(usize, egui::Rect)> = tpl
                .ctls
                .iter()
                .enumerate()
                .filter(|(i, c)| {
                    d.ctx
                        .ctl(0, super::state_key(c.id, *i))
                        .map(|s| s.visible)
                        .unwrap_or(false)
                })
                .filter_map(|(i, c)| fits.get(&i).map(|r| (i, effective_rect(c, *r))))
                .collect();
            (out, visible)
        });
        assert_eq!(
            out.stats.controls_total,
            tpl.ctls.len(),
            "D{} stats: total != template ctls",
            tpl.id
        );
        assert_eq!(
            out.stats.controls_drawn + out.stats.controls_hidden_by_style,
            out.stats.controls_total,
            "D{} stats: drawn + hidden != total",
            tpl.id
        );
        // Things that draw nothing over a neighbour: frames, empty
        // statics, large etch rects.
        let paints = |c: &wdm::layouts::Ctl, r: egui::Rect| -> bool {
            match c.k {
                K::Group | K::Tabs => false,
                K::EtchedH | K::EtchedV | K::EtchedF => r.width() <= 4.0 || r.height() <= 4.0,
                K::Text | K::TextC | K::TextR => !c.t.trim().is_empty(),
                _ => true,
            }
        };
        for (n, &(ia, ra)) in visible.iter().enumerate() {
            for &(ib, rb) in &visible[n + 1..] {
                let (ca, cb) = (&tpl.ctls[ia], &tpl.ctls[ib]);
                // fitted rects round positions to whole px but keep
                // fractional heights, so authored edge-adjacent rows
                // (Sunday/Monday: y78 h10, y88 h10) touch by <0.5px —
                // require real depth in both axes
                let inter = ra.intersect(rb);
                if !(inter.width() > 0.5 && inter.height() > 0.5) {
                    continue;
                }
                let docked = DlgCtx::docked_buddy_idx(tpl, ia) == Some(ib)
                    || DlgCtx::docked_buddy_idx(tpl, ib) == Some(ia);
                if docked {
                    continue;
                }
                assert!(
                    !(is_interactive(&ca.k) && is_interactive(&cb.k)),
                    "D{}: interactive controls {} and {} overlap ({ra:?} ∩ {rb:?})",
                    tpl.id,
                    ca.id,
                    cb.id
                );
                let on_surface =
                    (is_surface(&ca.k) && paints(cb, rb)) || (is_surface(&cb.k) && paints(ca, ra));
                assert!(
                    !on_surface,
                    "D{}: control {} is laid over list/surface {} ({ra:?} ∩ {rb:?})",
                    tpl.id,
                    if is_surface(&ca.k) { cb.id } else { ca.id },
                    if is_surface(&ca.k) { ca.id } else { cb.id }
                );
            }
        }
    }
}

/// Stats sanity: every visible control is drawn, none is hidden.
#[test]
fn render_counts_match_visibility() {
    let tpl = &wdm::layouts::D337;
    let mut d = open_dialog(tpl);
    let vis = tpl
        .ctls
        .iter()
        .filter(|c| style::visible(c.st) && !(c.x < 0 || c.y < -10 || c.w <= 0 || c.h <= 0))
        .count();
    let out = run_frame(|ctx, ui| {
        let mut out = RenderOut::default();
        render_body(ui, ctx, &mut d, &mut out);
        out
    });
    assert_eq!(out.stats.controls_drawn, vis);
    assert_eq!(
        out.stats.controls_total - out.stats.controls_drawn,
        out.stats.controls_hidden_by_style
    );
}

// ------------------------------------------------------- ctx semantics

#[test]
fn ctx_text_and_visibility_flags() {
    let tpl = &wdm::layouts::D337;
    let mut d = DlgCtx::new(tpl);
    assert!(d.is_visible(1660));
    assert!(d.is_enabled(1660));
    d.set_txt(1660, "512");
    assert_eq!(d.txt(1660), "512");
    d.show(1660, false);
    assert!(!d.is_visible(1660));
    d.enable(1660, false);
    assert!(!d.is_enabled(1660));
    // missing id -> null-HWND semantics: "" / false, no panic
    assert_eq!(d.txt(9999), "");
    assert!(!d.chk(9999));
    d.set_txt(9999, "x"); // ignored
}

#[test]
fn ctx_check_radio_and_autoradio_group() {
    static T: Dlg = Dlg {
        id: 9001,
        cap: "t",
        w: 60,
        h: 60,
        font: "Tahoma",
        ctls: &[
            Ctl {
                k: K::AutoRadio,
                id: 10,
                x: 1,
                y: 1,
                w: 40,
                h: 10,
                t: "A",
                st: 0x50020009,
            },
            Ctl {
                k: K::AutoRadio,
                id: 11,
                x: 1,
                y: 12,
                w: 40,
                h: 10,
                t: "B",
                st: 0x50000009,
            },
            Ctl {
                k: K::AutoRadio,
                id: 12,
                x: 1,
                y: 23,
                w: 40,
                h: 10,
                t: "C",
                st: 0x50020009,
            },
            Ctl {
                k: K::AutoRadio,
                id: 13,
                x: 1,
                y: 34,
                w: 40,
                h: 10,
                t: "D",
                st: 0x50000009,
            },
        ],
    };
    let mut d = DlgCtx::new(&T);
    // WS_GROUP on 10 opens group1 (10,11); on 12 group2 (12,13)
    d.set_chk(10, true);
    d.set_chk(11, true); // set_chk is BM_SETCHECK — no group semantics
    assert!(d.chk(10) && d.chk(11));
    // the AutoRadio CLICK path unchecks group siblings only
    d.set_chk(10, true);
    d.uncheck_radio_group(0, 10);
    assert!(d.chk(10));
    assert!(!d.chk(11));
    d.set_chk(12, true);
    d.uncheck_radio_group(0, 10);
    assert!(d.chk(12), "other group must be untouched");
}

#[test]
fn ctx_combo_semantics() {
    let tpl = &wdm::layouts::D226;
    let mut d = DlgCtx::new(tpl);
    assert_eq!(
        d.combo_cur(1349),
        -1,
        "combo_cur = -1 when nothing selected"
    );
    d.combo_add(1349, "1");
    d.combo_add(1349, "8");
    d.combo_sel(1349, 1);
    assert_eq!(d.combo_cur(1349), 1);
    d.combo_sel(1349, 99); // out of range -> -1
    assert_eq!(d.combo_cur(1349), -1);
    // select_text: exact match selects; miss ADDS then selects (dlgb)
    d.combo_select_text(1349, "8");
    assert_eq!(d.combo_cur(1349), 1);
    d.combo_select_text(1349, "16");
    assert_eq!(d.combo_cur(1349), 2);
    assert_eq!(d.combo_item_text(1349, 2), "16");
    d.combo_clear(1349);
    assert_eq!(d.combo_cur(1349), -1);
    assert_eq!(d.txt(1349), "");
}

#[test]
fn ctx_list_semantics() {
    static T: Dlg = Dlg {
        id: 9002,
        cap: "t",
        w: 60,
        h: 60,
        font: "Tahoma",
        ctls: &[Ctl {
            k: K::ListBox,
            id: 5,
            x: 1,
            y: 1,
            w: 40,
            h: 40,
            t: "",
            st: 0x50010001,
        }],
    };
    let mut d = DlgCtx::new(&T);
    assert_eq!(d.list_sel(5), -1);
    d.list_add(5, "a");
    d.list_add(5, "b");
    d.list_add(5, "c");
    assert_eq!(d.list_count(5), 3);
    d.list_set_sel(5, 1);
    assert_eq!(d.list_sel(5), 1);
    assert_eq!(d.list_txt(5, 2), "c");
    assert_eq!(d.list_txt(5, 99), "");
    d.list_del(5, 0);
    assert_eq!(d.list_sel(5), 0, "selection shifts after earlier delete");
    assert_eq!(d.list_txt(5, 0), "b");
}

#[test]
fn ctx_lv_semantics() {
    static T: Dlg = Dlg {
        id: 9003,
        cap: "t",
        w: 60,
        h: 60,
        font: "Tahoma",
        ctls: &[Ctl {
            k: K::LvReport,
            id: 7,
            x: 1,
            y: 1,
            w: 40,
            h: 40,
            t: "",
            st: 0x50010001,
        }],
    };
    let mut d = DlgCtx::new(&T);
    d.lv_col(7, 0, "Name", 100);
    d.lv_col(7, 1, "Size", 60);
    d.lv_row(7, 0, &["a.zip", "10"]);
    d.lv_row(7, 1, &["b.zip", "20"]);
    assert_eq!(d.lv_count(7), 2);
    assert_eq!(d.lv_text(7, 1, 0), "b.zip");
    assert_eq!(d.lv_text(7, 9, 9), "");
    assert_eq!(d.lv_sel(7), -1);
    d.lv_set_sel(7, 1);
    assert_eq!(d.lv_sel(7), 1);
    assert!(!d.lv_checked(7, 0));
    d.lv_checkboxes(7, true);
    d.lv_check(7, 0, true);
    assert!(d.lv_checked(7, 0));
    d.lv_set_row(7, 0, &["c.zip", "30"]);
    assert_eq!(d.lv_text(7, 0, 0), "c.zip");
    d.lv_clear(7);
    assert_eq!(d.lv_count(7), 0);
    assert_eq!(d.lv_sel(7), -1);
}

#[test]
fn ctx_tree_semantics() {
    static T: Dlg = Dlg {
        id: 9004,
        cap: "t",
        w: 60,
        h: 60,
        font: "Tahoma",
        ctls: &[Ctl {
            k: K::Tree,
            id: 9,
            x: 1,
            y: 1,
            w: 40,
            h: 40,
            t: "",
            st: 0x50010007,
        }],
    };
    let mut d = DlgCtx::new(&T);
    let root = d.tv_add(9, None, "root", 42);
    assert!(root.0 > 0, "tv_add returns a nonzero handle");
    let child = d.tv_add(9, Some(root), "kid", 7);
    assert!(child.0 > root.0);
    assert_eq!(d.tv_param(9, child), 7);
    assert_eq!(d.tv_sel(9), 0);
    d.tv_select(9, child);
    assert_eq!(d.tv_sel(9), child.0);
    d.tv_expand(9, root);
    if let Some(Extra::Tree { nodes, .. }) = d.ctl(0, 9).map(|x| &x.extra) {
        assert!(nodes[(root.0 - 1) as usize].expanded);
    } else {
        panic!("tree state missing");
    }
    d.tv_del_all(9);
    assert_eq!(d.tv_sel(9), 0);
}

#[test]
fn ctx_tabs_and_pages() {
    static MAIN: Dlg = Dlg {
        id: 9005,
        cap: "m",
        w: 100,
        h: 100,
        font: "Tahoma",
        ctls: &[
            Ctl {
                k: K::Tabs,
                id: 100,
                x: 4,
                y: 4,
                w: 90,
                h: 80,
                t: "",
                st: 0x54000000,
            },
            Ctl {
                k: K::Push,
                id: 1,
                x: 4,
                y: 86,
                w: 40,
                h: 12,
                t: "OK",
                st: 0x50010000,
            },
        ],
    };
    static PAGE_A: Dlg = Dlg {
        id: 9006,
        cap: "a",
        w: 90,
        h: 60,
        font: "Tahoma",
        ctls: &[Ctl {
            k: K::Check,
            id: 1, // collides with main's id 1 on purpose
            x: 2,
            y: 2,
            w: 60,
            h: 10,
            t: "page check",
            st: 0x50010003,
        }],
    };
    let mut d = DlgCtx::new(&MAIN);
    assert_eq!(d.tab_add(100, "General"), 0);
    assert_eq!(d.tab_add(100, "Advanced"), 1);
    assert_eq!(d.tab_sel(100), 0);
    let s1 = d.add_page(100, &PAGE_A);
    assert_eq!(s1, 1);
    let s2 = d.add_page(100, &PAGE_A);
    assert_eq!(s2, 2);
    // page control ids collide with the main template's — scopes keep
    // them independent
    d.at(s1).set_chk(1, true);
    assert!(!d.chk(1), "scope 0 control untouched by page write");
    assert!(d.at(s1).chk(1));
    assert!(!d.at(s2).chk(1));
    d.select_page(0);
    assert_eq!(d.current_page(), Some(0));
    d.select_page(1);
    assert_eq!(d.current_page(), Some(1));
    let (x, y, w, h) = d.tab_display_rect(100);
    assert!(x > 0 && y > 0 && w > 0 && h > 0);
}

#[test]
fn ctx_spin_progress_dtp_seg() {
    static T: Dlg = Dlg {
        id: 9007,
        cap: "t",
        w: 60,
        h: 80,
        font: "Tahoma",
        ctls: &[
            Ctl {
                k: K::Spin,
                id: 1,
                x: 1,
                y: 1,
                w: 10,
                h: 20,
                t: "",
                st: 0x50000000,
            },
            Ctl {
                k: K::Progress,
                id: 2,
                x: 1,
                y: 22,
                w: 50,
                h: 12,
                t: "",
                st: 0x50000000,
            },
            Ctl {
                k: K::DateTime,
                id: 3,
                x: 1,
                y: 36,
                w: 50,
                h: 12,
                t: "",
                st: 0x50000000,
            },
            Ctl {
                k: K::OwnerDraw,
                id: 4,
                x: 1,
                y: 50,
                w: 50,
                h: 12,
                t: "",
                st: 0x50000000,
            },
        ],
    };
    let mut d = DlgCtx::new(&T);
    d.ud_range(1, 1, 8);
    d.ud_set(1, 99);
    assert_eq!(d.ud_pos(1), 8, "ud_set clamps to range");
    d.ud_set(1, -5);
    assert_eq!(d.ud_pos(1), 1);
    d.pb_range(2, 0, 200);
    d.pb_set(2, 50);
    if let Some(Extra::Progress { pos, hi, .. }) = d.ctl(0, 2).map(|x| &x.extra) {
        assert_eq!((*pos, *hi), (50, 200));
    } else {
        panic!();
    }
    d.pb_set(2, 999);
    if let Some(Extra::Progress { pos, .. }) = d.ctl(0, 2).map(|x| &x.extra) {
        assert_eq!(*pos, 200, "pb_set clamps");
    } else {
        panic!();
    }
    d.pb_marquee(2, true);
    let dt = LocalDateTime {
        y: 2025,
        mo: 6,
        d: 15,
        h: 9,
        mi: 30,
        s: 0,
    };
    d.dtp_set(3, &dt);
    assert_eq!(d.dtp_get(3), dt);
    d.seg_update(4, 100, &[(0, 40, 1), (40, 60, 0)]);
    if let Some(Extra::Seg { total, segs }) = d.ctl(0, 4).map(|x| &x.extra) {
        assert_eq!(*total, 100);
        assert_eq!(segs.len(), 2);
    } else {
        panic!();
    }
    d.seg_clear(4);
    if let Some(Extra::Seg { total, segs }) = d.ctl(0, 4).map(|x| &x.extra) {
        assert_eq!(*total, 0);
        assert!(segs.is_empty());
    } else {
        panic!();
    }
}

#[test]
fn caption_strips_markup_and_mnemonics() {
    assert_eq!(drawn_caption("&File name:"), "File name:");
    assert_eq!(drawn_caption("<a href=\"x\">site</a>"), "site");
    assert_eq!(drawn_caption(""), "");
}

// ------------------------------------------------------- event routing

struct RecLogic {
    events: Rc<RefCell<Vec<DEvent>>>,
    close_on: Option<i32>,
}
impl DialogLogic for RecLogic {
    fn init(&mut self, _d: &mut DlgCtx, _core: &mut AppCore) {}
    fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
        self.events.borrow_mut().push(ev);
        if let DEvent::Cmd { id, .. } = ev {
            if self.close_on == Some(id) {
                return Act::Close;
            }
        }
        Act::None
    }
}

#[test]
fn static_dialog_above_a_transfer_preserves_live_updates() {
    let mut core = mk_core();
    let mut mgr = DialogManager::new();
    mgr.open(
        &wdm::layouts::D105,
        "Tip",
        true,
        Box::new(crate::dialogs::TipOfDay::new()),
        &mut core,
    );
    assert!(!mgr.needs_poll());
    mgr.open(
        &wdm::layouts::D103,
        "Progress",
        false,
        Box::new(crate::dialogs::Transfer::new(1, 0)),
        &mut core,
    );
    mgr.open(
        &crate::dialogs::HELP_TOPIC,
        "Help",
        false,
        Box::new(crate::dialogs::HelpTopic::Contents),
        &mut core,
    );
    assert!(mgr.needs_poll());
}

#[test]
fn routing_events_close_and_stack() {
    let mut core = mk_core();
    let mut mgr = DialogManager::new();
    let tpl = &wdm::layouts::D100;
    let uid1 = mgr.open(
        tpl,
        "A",
        true,
        Box::new(RecLogic {
            events: Rc::new(RefCell::new(vec![])),
            close_on: None,
        }),
        &mut core,
    );
    let evs = Rc::new(RefCell::new(vec![]));
    let uid2 = mgr.open(
        tpl,
        "B",
        false,
        Box::new(RecLogic {
            events: evs.clone(),
            close_on: Some(2),
        }),
        &mut core,
    );
    assert!(mgr.any_open());
    assert_eq!(mgr.top().unwrap().uid, uid2);
    mgr.send_event(
        uid2,
        DEvent::Notify {
            scope: 0,
            id: 1187,
            code: -2,
        },
        &mut core,
    );
    assert!(mgr.any_open());
    assert_eq!(evs.borrow().len(), 1, "injected event reached the logic");
    mgr.send_event(uid2, DEvent::Cmd { scope: 0, id: 2 }, &mut core);
    assert!(mgr.any_open(), "first dialog still open");
    assert_eq!(mgr.top().unwrap().uid, uid1);
}

/// Esc / Enter synthesize Cmd 2 / the DefPush id through show().
#[test]
fn routing_esc_and_enter_synthesize_cmds() {
    let mut core = mk_core();
    let mut mgr = DialogManager::new();
    struct Probe(Rc<RefCell<Vec<DEvent>>>);
    impl DialogLogic for Probe {
        fn init(&mut self, _d: &mut DlgCtx, _core: &mut AppCore) {}
        fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
            self.0.borrow_mut().push(ev);
            Act::None
        }
    }
    let evs = Rc::new(RefCell::new(vec![]));
    mgr.open(
        &wdm::layouts::D337,
        "lim",
        true,
        Box::new(Probe(evs.clone())),
        &mut core,
    );
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    for (key, want) in [
        // Enter first: Esc's Cmd 2 closes the dialog now that an
        // unhandled cancel still destroys it (Win32 WM_CLOSE), so a
        // second key would have nothing to route to.
        (egui::Key::Enter, DEvent::Cmd { scope: 0, id: 1 }),
        (egui::Key::Escape, DEvent::Cmd { scope: 0, id: 2 }),
    ] {
        let mut inp = egui::RawInput::default();
        inp.events.push(egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut full = ctx.run_ui(inp, |ui| {
            let ctx = ui.ctx().clone();
            mgr.show(&ctx, &mut core);
        });
        full.textures_delta.clear();
        assert!(
            evs.borrow().contains(&want),
            "{key:?} must produce {want:?}; got {:?}",
            evs.borrow()
        );
    }
}

#[test]
fn dialog_shortcuts_respect_visibility_focus_and_control_state() {
    static ROOT: Dlg = Dlg {
        id: 9_000,
        cap: "Dialog",
        w: 120,
        h: 85,
        font: "Tahoma",
        ctls: &[],
    };
    static PAGE: Dlg = Dlg {
        id: 9_001,
        cap: "Keyboard controls",
        w: 120,
        h: 85,
        font: "Tahoma",
        ctls: &[
            Ctl {
                k: K::AutoCheck,
                id: 10,
                x: 6,
                y: 5,
                w: 80,
                h: 10,
                t: "&Enable",
                st: 0x50010003,
            },
            Ctl {
                k: K::Push,
                id: 11,
                x: 6,
                y: 18,
                w: 80,
                h: 12,
                t: "&Hide",
                st: 0x50010000,
            },
            Ctl {
                k: K::DefPush,
                id: 1,
                x: 6,
                y: 33,
                w: 80,
                h: 12,
                t: "OK",
                st: 0x50010001,
            },
            Ctl {
                k: K::EditMulti,
                id: 12,
                x: 6,
                y: 48,
                w: 104,
                h: 27,
                t: "",
                st: 0x50010004,
            },
        ],
    };
    let mut d = DlgCtx::new(&ROOT);
    let scope = d.add_page(1, &PAGE);
    d.select_page(0);
    d.at(scope).show(11, false);
    let ctx = egui::Context::default();
    let key = |ctx: &egui::Context, d: &mut DlgCtx, key, alt, focus| {
        let mods = egui::Modifiers {
            alt,
            ..Default::default()
        };
        let raw = egui::RawInput {
            events: vec![
                egui::Event::ModifiersChanged(mods),
                egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers: mods,
                },
            ],
            ..Default::default()
        };
        let mut events = vec![];
        let mut output = ctx.run_ui(raw, |ui| {
            if let Some(id) = focus {
                ui.ctx().memory_mut(|memory| memory.request_focus(id));
            }
            render::synth_keys(ui.ctx(), d, &mut events);
        });
        output.textures_delta.clear();
        events
    };
    assert_eq!(
        key(&ctx, &mut d, egui::Key::E, true, None),
        [DEvent::Cmd { scope, id: 10 }]
    );
    assert!(d.at(scope).chk(10));
    assert!(key(&ctx, &mut d, egui::Key::H, true, None).is_empty());
    d.at(scope).enable(10, false);
    assert!(key(&ctx, &mut d, egui::Key::E, true, None).is_empty());
    let edit = egui::Id::unique((d.uid(), scope, 12_i32)).with("medit");
    assert!(key(&ctx, &mut d, egui::Key::Enter, false, Some(edit)).is_empty());
    d.select_page(2);
    assert!(key(&ctx, &mut d, egui::Key::H, true, None).is_empty());
}

#[test]
fn oversized_client_scrolls_to_controls_below_its_viewport() {
    let mut dlg = open_dialog(&wdm::layouts::D130);
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let view = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(420.0, 130.0));
    let start_button = egui::Id::unique((dlg.ctx.uid(), 0_usize, 1006_i32));
    let mut frame = |events| {
        let mut y = 0.0;
        let input = egui::RawInput {
            screen_rect: Some(view),
            events,
            ..Default::default()
        };
        let mut output = ctx.run_ui(input, |ui| {
            let mut rendered = RenderOut::default();
            let (size, offset) = render::client_geometry(&dlg);
            render::render_client(ui, &mut dlg, &mut rendered, view, size, offset, true);
            y = ui
                .ctx()
                .read_response(start_button)
                .unwrap()
                .rect
                .center()
                .y;
        });
        output.textures_delta.clear();
        y
    };
    let first = frame(vec![egui::Event::PointerMoved(egui::pos2(130.0, 95.0))]);
    assert!(first > view.bottom());
    let mut last = first;
    for _ in 0..8 {
        last = frame(vec![egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Point,
            delta: egui::vec2(0.0, -100.0),
            modifiers: Default::default(),
            source: egui::MouseWheelSource::Unknown,
            phase: egui::TouchPhase::Move,
        }]);
    }
    assert!(
        last < view.bottom(),
        "start button is reachable by scrolling: {last}"
    );
}

#[test]
fn progress_effect_deduplicates_and_limiter_targets_one_download() {
    use wdm::appcore::Effect;
    use wdm::model::{DLState, DownloadItem};
    let mut core = mk_core();
    let dir = std::env::temp_dir().join(format!("wdm_progress_test_{}", std::process::id()));
    for id in [1, 2] {
        let mut it = DownloadItem::new(
            id,
            format!("https://example.test/{id}.zip"),
            dir.clone(),
            "General".into(),
        );
        it.state = DLState::Downloading;
        core.items.push(it);
    }
    core.settings.limiter_on = true;
    core.settings.speed_limit_kbs = 100;
    let mut shell = crate::shell::ShellState::default();
    crate::effects::apply(
        &mut shell,
        &mut core,
        vec![Effect::ShowProgress(1), Effect::ShowProgress(1)],
    );
    assert!(shell.dlgs.nth_title(1).is_none());
    let uid = shell.dlgs.top().unwrap().uid;
    let d = shell.dlgs.stack_test_mut(uid);
    let mut limiter = d.at(2);
    assert!(!limiter.chk(1707));
    limiter.set_txt(1764, "42");
    limiter.set_chk(1707, true);
    shell
        .dlgs
        .send_event(uid, DEvent::Cmd { scope: 2, id: 1707 }, &mut core);
    assert_eq!(core.item(1).unwrap().speed_limit_kbs, Some(42));
    assert_eq!(core.item(2).unwrap().speed_limit_kbs, None);
    assert_eq!(core.settings.speed_limit_kbs, 100);
    assert!(core.settings.limiter_on);
    core.remove_ids(&[1], false);
    assert!(matches!(shell.dlgs.tick_top(&mut core), Act::Close));
}

/// Scopes route colliding ids to the right handler — a Cmd in page
/// scope 1 is not the scope-0 control with the same id.
#[test]
fn routing_scopes_keep_colliding_ids_apart() {
    static MAIN: Dlg = Dlg {
        id: 9008,
        cap: "m",
        w: 100,
        h: 100,
        font: "Tahoma",
        ctls: &[Ctl {
            k: K::Push,
            id: 1,
            x: 4,
            y: 4,
            w: 40,
            h: 12,
            t: "OK",
            st: 0x50010000,
        }],
    };
    static PAGE: Dlg = Dlg {
        id: 9009,
        cap: "p",
        w: 90,
        h: 60,
        font: "Tahoma",
        ctls: &[Ctl {
            k: K::Push,
            id: 1,
            x: 4,
            y: 4,
            w: 40,
            h: 12,
            t: "PageOK",
            st: 0x50010000,
        }],
    };
    struct ScopeProbe(Rc<RefCell<Vec<DEvent>>>);
    impl DialogLogic for ScopeProbe {
        fn init(&mut self, d: &mut DlgCtx, _core: &mut AppCore) {
            d.add_page(0, &PAGE);
            d.select_page(0);
        }
        fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
            self.0.borrow_mut().push(ev);
            Act::None
        }
    }
    let evs = Rc::new(RefCell::new(vec![]));
    let mut core = mk_core();
    let mut mgr = DialogManager::new();
    let uid = mgr.open(
        &MAIN,
        "m",
        true,
        Box::new(ScopeProbe(evs.clone())),
        &mut core,
    );
    mgr.send_event(uid, DEvent::Cmd { scope: 1, id: 1 }, &mut core);
    mgr.send_event(uid, DEvent::Cmd { scope: 0, id: 1 }, &mut core);
    assert_eq!(
        *evs.borrow(),
        vec![
            DEvent::Cmd { scope: 1, id: 1 },
            DEvent::Cmd { scope: 0, id: 1 }
        ],
        "colliding ids must carry their scope"
    );
}

/// An Act::Open / Act::CloseThenOpen produced mid-frame is pushed
/// after the render pass — the new dialog must not see the Enter that
/// opened it (that Enter would auto-accept e.g. PickQueue, the Add
/// URL -> queue-picker path uses CloseThenOpen). It renders from the
/// next frame.
#[test]
fn enter_does_not_reach_dialog_opened_this_frame() {
    struct Opener(Rc<RefCell<Vec<DEvent>>>, bool);
    impl DialogLogic for Opener {
        fn init(&mut self, _d: &mut DlgCtx, _core: &mut AppCore) {}
        fn event(&mut self, _d: &mut DlgCtx, _core: &mut AppCore, ev: DEvent) -> Act {
            if let DEvent::Cmd { scope: 0, id: 1 } = ev {
                let (tpl, logic) = (
                    &wdm::layouts::D337,
                    Box::new(RecLogic {
                        events: self.0.clone(),
                        close_on: None,
                    }) as Box<dyn DialogLogic>,
                );
                return if self.1 {
                    Act::CloseThenOpen {
                        tpl,
                        title: "lim".into(),
                        modal: false,
                        logic,
                    }
                } else {
                    Act::Open {
                        tpl,
                        title: "lim".into(),
                        modal: false,
                        logic,
                    }
                };
            }
            Act::None
        }
    }
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let enter = |mgr: &mut DialogManager, core: &mut AppCore| {
        let mut inp = egui::RawInput::default();
        inp.events.push(egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::default(),
        });
        let mut full = ctx.run_ui(inp, |ui| {
            let ctx = ui.ctx().clone();
            mgr.show(&ctx, core);
        });
        full.textures_delta.clear();
    };
    // Both open paths: stacking Open and replacing CloseThenOpen.
    for replace in [false, true] {
        let mut core = mk_core();
        let mut mgr = DialogManager::new();
        let evs: Rc<RefCell<Vec<DEvent>>> = Rc::new(RefCell::new(vec![]));
        mgr.open(
            &wdm::layouts::D337,
            "main",
            true,
            Box::new(Opener(evs.clone(), replace)),
            &mut core,
        );
        // Frame 1: Enter reaches "main" and opens "lim" — deferred, so
        // "lim" exists after the pass but saw no input this frame.
        enter(&mut mgr, &mut core);
        assert_eq!(mgr.top().unwrap().title, "lim");
        assert_eq!(
            mgr.stack.len(),
            if replace { 1 } else { 2 },
            "CloseThenOpen replaces, Open stacks"
        );
        assert!(
            evs.borrow().is_empty(),
            "opened dialog must not see the opening Enter; got {:?}",
            evs.borrow()
        );
        // Frame 2: a separate Enter reaches the new top dialog.
        enter(&mut mgr, &mut core);
        assert!(
            evs.borrow().contains(&DEvent::Cmd { scope: 0, id: 1 }),
            "second Enter must reach the new dialog; got {:?}",
            evs.borrow()
        );
    }
}

// ------------------------------------------------------- sample dialogs

#[test]
fn about_init_and_close() {
    let mut core = mk_core();
    let mut d = DlgCtx::new(&wdm::layouts::D100);
    let mut about = About::default();
    about.init(&mut d, &mut core);
    assert_eq!(d.txt(1180), "WDM - Web Download Manager");
    assert!(d.txt(1262).starts_with("Version: "));
    assert_eq!(d.txt(1181), "Free and open-source software");
    assert!(d.is_visible(1290), "show WDM artwork in About");
    for id in [1161, 1185] {
        assert!(!d.is_visible(id), "control {id} must be hidden");
    }
    assert!(matches!(
        about.event(&mut d, &mut core, DEvent::cmd(1079)),
        Act::Close
    ));
    assert!(matches!(
        about.event(&mut d, &mut core, DEvent::cmd(2)),
        Act::Close
    ));
}

#[test]
fn speed_limiter_ok_applies_cancel_does_not() {
    let persist = Arc::new(MemPersist::new());
    let mut core = core_with(persist.clone());
    core.settings.speed_limit_kbs = 512;
    let mut d = DlgCtx::new(&wdm::layouts::D337);
    let mut lim = SpeedLimiter;
    lim.init(&mut d, &mut core);
    assert_eq!(d.txt(1660), "512");
    assert_eq!(d.chk(1704), core.settings.limiter_on_startup);
    d.set_txt(1660, "128");
    d.set_chk(1704, true);
    assert!(matches!(
        lim.event(&mut d, &mut core, DEvent::cmd(1)),
        Act::Close
    ));
    assert_eq!(core.settings.speed_limit_kbs, 128);
    assert!(core.settings.limiter_on, "kbs>0 turns the limiter on");
    assert!(core.settings.limiter_on_startup);
    assert!(persist.save_count() > 0, "OK persists via save_state");

    let persist2 = Arc::new(MemPersist::new());
    let mut core2 = core_with(persist2.clone());
    core2.settings.speed_limit_kbs = 42;
    let mut d2 = DlgCtx::new(&wdm::layouts::D337);
    let mut lim2 = SpeedLimiter;
    lim2.init(&mut d2, &mut core2);
    d2.set_txt(1660, "999");
    assert!(matches!(
        lim2.event(&mut d2, &mut core2, DEvent::cmd(2)),
        Act::Close
    ));
    assert_eq!(core2.settings.speed_limit_kbs, 42);
    assert_eq!(persist2.save_count(), 0);

    let mut core3 = mk_core();
    let mut d3 = DlgCtx::new(&wdm::layouts::D337);
    let mut lim3 = SpeedLimiter;
    lim3.init(&mut d3, &mut core3);
    d3.set_txt(1660, "abc");
    let _ = lim3.event(&mut d3, &mut core3, DEvent::cmd(1));
    assert_eq!(core3.settings.speed_limit_kbs, 0);
    assert!(!core3.settings.limiter_on);
}

#[test]
fn max_conn_init_ok_cancel_empty_pattern() {
    let persist = Arc::new(MemPersist::new());
    let mut core = core_with(persist.clone());
    let mut d = DlgCtx::new(&wdm::layouts::D226);
    let mut mc = SiteConnDlg::new_direct();
    assert_eq!(mc.title(), "Max. connections number for a server");
    mc.init(&mut d, &mut core);
    assert!(!d.is_visible(1204), "host-only note hidden");
    assert_eq!(d.combo_item_text(1349, 3), "8");
    assert_eq!(d.txt(1349), "8");
    d.set_txt(1031, "   ");
    assert!(matches!(
        mc.event(&mut d, &mut core, DEvent::cmd(1)),
        Act::None
    ));
    assert!(core.settings.site_conn.is_empty());
    d.set_txt(1031, " *.example.com ");
    d.set_txt(1349, "99"); // clamped to 32
    assert!(matches!(
        mc.event(&mut d, &mut core, DEvent::cmd(1)),
        Act::Close
    ));
    let e = &core.settings.site_conn[0];
    assert_eq!(e.pattern, "*.example.com");
    assert_eq!(e.max, 32);
    assert!(persist.save_count() > 0);

    let mut core2 = mk_core();
    let mut d2 = DlgCtx::new(&wdm::layouts::D226);
    let mut mc2 = SiteConnDlg::new_direct();
    mc2.init(&mut d2, &mut core2);
    d2.set_txt(1031, "*.x");
    assert!(matches!(
        mc2.event(&mut d2, &mut core2, DEvent::cmd(2)),
        Act::Close
    ));
    assert!(core2.settings.site_conn.is_empty());
}

// ------------------------------------------------ H5 post-init check

/// Every PORTED dialog: run its `init` (Win32 init code — hides, shows,
/// moves, spawns) then apply the same no-overlap rule on the RESULT.
/// This is what clears the D130/D141-class raw-template overlaps: the
/// Win32 code hid those controls before the user ever saw them.
#[test]
fn ported_dialogs_render_clean_after_init() {
    use wdm::appcore::DupAdd;
    use wdm::engine::AuthReq;
    use wdm::model::{DLState, DownloadItem};
    let mut it = DownloadItem::new(
        7,
        "http://x/f.bin".into(),
        std::path::PathBuf::from("C:/dl"),
        "General".into(),
    );
    it.state = DLState::Complete;
    let mut core = {
        let (tx, rx) = std::sync::mpsc::channel();
        AppCore::new(
            Settings::default(),
            vec![it],
            vec![Queue::main()],
            Engine::new(tx, 0, false, wdm::quota::Quota::disabled()),
            rx,
            Box::new(NullPlatform),
            Box::new(MemPersist::new()),
        )
    };
    let mut it2 = DownloadItem::new(
        8,
        "http://x/g.bin".into(),
        std::path::PathBuf::from("C:/dl"),
        "General".into(),
    );
    it2.state = DLState::Downloading;
    core.items.push(it2);
    let bshared = || -> crate::dialogs::browser_cfg::Shared {
        (
            Rc::new(RefCell::new(wdm::model::BrowserCfg::default())),
            Rc::new(std::cell::Cell::new(false)),
        )
    };
    let pshared = || {
        (
            Rc::new(RefCell::new(wdm::model::PanelCfg::default())),
            Rc::new(std::cell::Cell::new(false)),
        )
    };

    // (name, template, logic) — one row per ported impl; ctor args
    // stand in for the shell's real call sites.
    let dlgs: Vec<(&str, &'static Dlg, Box<dyn DialogLogic>)> = vec![
        (
            "about",
            &wdm::layouts::D100,
            Box::new(crate::dialogs::About::default()),
        ),
        (
            "add_url",
            &wdm::layouts::D130,
            Box::new(crate::dialogs::AddUrl::new(None)),
        ),
        (
            "zip_list",
            &wdm::layouts::D130Z,
            Box::new(crate::dialogs::ZipList::new(
                "http://x/f.zip".into(),
                Ok(vec![]),
            )),
        ),
        (
            "tip",
            &wdm::layouts::D147,
            Box::new(crate::dialogs::Tip::new("m")),
        ),
        (
            "toolbar_customize",
            &wdm::layouts::D147,
            Box::new(crate::dialogs::ToolbarCustomize::default()),
        ),
        (
            "enter_address",
            &wdm::layouts::D148,
            Box::new(crate::dialogs::EnterAddress),
        ),
        (
            "tip_of_day",
            &wdm::layouts::D105,
            Box::new(crate::dialogs::TipOfDay::new()),
        ),
        (
            "help",
            &crate::dialogs::HELP_TOPIC,
            Box::new(crate::dialogs::HelpTopic::Contents),
        ),
        (
            "url_list",
            &wdm::layouts::D191,
            Box::new(crate::dialogs::UrlList),
        ),
        (
            "export_list",
            &wdm::layouts::D191,
            Box::new(crate::dialogs::ExportList::new(vec![7])),
        ),
        (
            "download_limits",
            &wdm::layouts::D194,
            Box::new(crate::dialogs::DownloadLimits),
        ),
        (
            "columns",
            &wdm::layouts::D209,
            Box::new(crate::dialogs::Columns::new()),
        ),
        (
            "max_conn",
            &wdm::layouts::D226,
            Box::new(crate::dialogs::SiteConnDlg::new_direct()),
        ),
        (
            "grab_list",
            &crate::dialogs::grab_list::LAYOUT,
            Box::new(crate::dialogs::GrabList::new(
                vec!["http://x/a.zip".into()],
                None,
                None,
                Default::default(),
            )),
        ),
        (
            "auth_dlg",
            &wdm::layouts::D279,
            Box::new(crate::dialogs::AuthDlg::new(
                7,
                AuthReq {
                    host: "h".into(),
                    realm: "r".into(),
                    proxy: false,
                },
                true,
            )),
        ),
        (
            "batch",
            &wdm::layouts::D280,
            Box::new(crate::dialogs::Batch),
        ),
        (
            "download_complete",
            &wdm::layouts::D286,
            Box::new(crate::dialogs::DownloadComplete::new(
                &core,
                7,
                std::path::PathBuf::from("C:/dl/f.bin"),
                true,
            )),
        ),
        (
            "dup_link",
            &wdm::layouts::D298,
            Box::new(crate::dialogs::DupLink::new(
                DupAdd {
                    url: "http://x/f.bin".into(),
                    referer: None,
                    start: false,
                    filename: None,
                    save_dir: None,
                    desc: None,
                    auto_name: false,
                    checksum: None,
                    meta: Default::default(),
                    ..Default::default()
                },
                7,
                Rc::new(std::cell::Cell::new(0)),
            )),
        ),
        (
            "prompt",
            &wdm::layouts::D310,
            Box::new(crate::dialogs::Prompt::new("L", "d", |_, _| {})),
        ),
        (
            "queues_info",
            &wdm::layouts::D332,
            Box::new(crate::dialogs::QueuesInfo),
        ),
        (
            "speed_limiter",
            &wdm::layouts::D337,
            Box::new(crate::dialogs::SpeedLimiter),
        ),
        (
            "item_speed_limit",
            &wdm::layouts::D337,
            Box::new(crate::dialogs::ItemSpeedLimit::new(&core, 8).unwrap()),
        ),
        (
            "confirm_del",
            &wdm::layouts::D338,
            Box::new(crate::dialogs::ConfirmDel::new(true, vec![7, 8])),
        ),
        (
            "confirm_stop",
            &wdm::layouts::D338,
            Box::new(crate::dialogs::ConfirmStop::new(2, |_| {})),
        ),
        (
            "pick_queue",
            &wdm::layouts::D345,
            Box::new(crate::dialogs::PickQueue::new(|_, _, _| {})),
        ),
        (
            "customize_progress",
            &wdm::layouts::D367,
            Box::new(crate::dialogs::CustomizeProgress),
        ),
        (
            "name_mismatch",
            &wdm::layouts::D391,
            Box::new(crate::dialogs::NameMismatch::new(8, "a", "b")),
        ),
        (
            "question",
            &wdm::layouts::D391,
            Box::new(crate::dialogs::Question::new(
                wdm::appcore::restart_question(false, false),
                |_, _| {},
            )),
        ),
        (
            "find",
            &wdm::layouts::D506,
            Box::new(crate::dialogs::Find::new(
                Rc::new(RefCell::new(String::new())),
                Rc::new(std::cell::Cell::new(wdm::appcore::FindOpts::default())),
                wdm::appcore::Sel::All,
            )),
        ),
        (
            "site_login",
            &wdm::layouts::D146,
            Box::new(crate::dialogs::SiteLoginDlg::new_direct(None)),
        ),
        (
            "adv_proxy",
            &wdm::layouts::D369,
            Box::new(crate::dialogs::AdvProxy::new_direct()),
        ),
        (
            "virus",
            &wdm::layouts::D494,
            Box::new(crate::dialogs::Virus),
        ),
        (
            "exceptions",
            &wdm::layouts::D303,
            Box::new(crate::dialogs::Exceptions::new()),
        ),
        (
            "categories",
            &wdm::layouts::D204,
            Box::new(crate::dialogs::CategoriesDlg::new_direct(
                usize::MAX,
                std::rc::Rc::new(|_| None),
            )),
        ),
        (
            "transfer",
            &wdm::layouts::D103,
            Box::new(crate::dialogs::Transfer::new(7, 0)),
        ),
        (
            "properties",
            &wdm::layouts::D135,
            Box::new(crate::dialogs::Properties::new(
                7,
                std::rc::Rc::new(|_| None),
            )),
        ),
        (
            "scheduler",
            &wdm::layouts::D308,
            Box::new(crate::dialogs::Scheduler::new(0, None)),
        ),
        (
            "grabber",
            &wdm::layouts::D241,
            Box::new(crate::dialogs::grabber::explorer_for(&core)),
        ),
        // Options property sheet — eight rows on the one synthetic
        // shell template, one per preselected page (each run fills all
        // pages; the overlap check sees the shell's 4 controls).
        (
            "options_general",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(0)),
        ),
        (
            "options_filetypes",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(1)),
        ),
        (
            "options_conn",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(2)),
        ),
        (
            "options_saveto",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(3)),
        ),
        (
            "options_downloads",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(4)),
        ),
        (
            "options_proxy",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(5)),
        ),
        (
            "options_logins",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(6)),
        ),
        (
            "options_sounds",
            &crate::dialogs::options::OPTS,
            Box::new(crate::dialogs::Options::new(7)),
        ),
        (
            "keys",
            &wdm::layouts::D229,
            Box::new(crate::dialogs::browser_cfg::KeysDlg::new(bshared())),
        ),
        (
            "panels_players",
            &crate::dialogs::browser_cfg::PANELS,
            Box::new(crate::dialogs::browser_cfg::PanelsDlg::new(bshared())),
        ),
        (
            "panels_selection",
            &crate::dialogs::browser_cfg::PANELS,
            Box::new(crate::dialogs::browser_cfg::PanelsDlg::new(bshared())),
        ),
        (
            "panel_exceptions",
            &wdm::layouts::D370,
            Box::new(crate::dialogs::browser_cfg::ExceptionsDlg::new(pshared())),
        ),
        (
            "panel_min_size",
            &wdm::layouts::D488,
            Box::new(crate::dialogs::browser_cfg::MinSizeDlg::new(pshared(), 0)),
        ),
        (
            "menus_chrome",
            &crate::dialogs::browser_cfg::MENUS,
            Box::new(crate::dialogs::browser_cfg::MenusDlg::new(bshared())),
        ),
        (
            "grabber_wizard",
            &wdm::layouts::D239,
            Box::new(crate::dialogs::grabber::wizard_for(&core)),
        ),
        (
            "grabber_step1",
            &wdm::layouts::D239,
            Box::new(crate::dialogs::grabber::wizard_for(&core)),
        ),
        (
            "grabber_step2",
            &wdm::layouts::D239,
            Box::new(crate::dialogs::grabber::wizard_for(&core)),
        ),
        (
            "grabber_step3",
            &wdm::layouts::D239,
            Box::new(crate::dialogs::grabber::wizard_for(&core)),
        ),
        (
            "grabber_step4",
            &wdm::layouts::D239,
            Box::new(crate::dialogs::grabber::wizard_for(&core)),
        ),
        (
            "grabber_filters",
            &wdm::layouts::D244,
            Box::new(crate::dialogs::grabber_dlgs::FiltersDlg::new_direct(true)),
        ),
        (
            "grabber_filter",
            &wdm::layouts::D245,
            Box::new(crate::dialogs::grabber_dlgs::FilterDlg::new_direct()),
        ),
        (
            "grabber_settings",
            &wdm::layouts::D262,
            Box::new(crate::dialogs::grabber_dlgs::GrabSettings),
        ),
        (
            "grabber_template",
            &wdm::layouts::D268,
            Box::new(crate::dialogs::grabber_dlgs::TemplateName::new_direct()),
        ),
        (
            "grabber_save",
            &wdm::layouts::D269,
            Box::new(crate::dialogs::grabber_dlgs::SaveProject::new_direct()),
        ),
        (
            "grabber_load",
            &wdm::layouts::D270,
            Box::new(crate::dialogs::grabber_dlgs::LoadProject::new_direct()),
        ),
        (
            "grabber_stats",
            &wdm::layouts::D271,
            Box::new(crate::dialogs::grabber_dlgs::Stats::new_direct()),
        ),
        (
            "grabber_schedule",
            &wdm::layouts::D284,
            Box::new(crate::dialogs::grabber_dlgs::ScheduleDlg::new(
                "p".into(),
                None,
            )),
        ),
        (
            "menus_firefox",
            &crate::dialogs::browser_cfg::MENUS,
            Box::new(crate::dialogs::browser_cfg::MenusDlg::new(bshared())),
        ),
        (
            "power_countdown",
            &wdm::layouts::D150,
            Box::new(crate::dialogs::notices::PowerCountdown::new(
                0,
                false,
                false,
                "Web Download Manager has finished queue processing.".into(),
            )),
        ),
        (
            "reboot_countdown",
            &wdm::layouts::D292,
            Box::new(crate::dialogs::notices::PowerCountdown::new(
                1,
                false,
                false,
                String::new(),
            )),
        ),
        (
            "capture_cancel",
            &wdm::layouts::D302,
            Box::new(crate::dialogs::notices::CaptureCancel::new(
                "files.test".into(),
                "http://files.test/a.zip".into(),
            )),
        ),
        (
            "takeover_notice",
            &wdm::layouts::D305,
            Box::new(crate::dialogs::notices::TakeoverNotice::new("t".into())),
        ),
        (
            "add_file_type",
            &wdm::layouts::D341,
            Box::new(crate::dialogs::notices::Input::file_type(|_, _| {})),
        ),
        (
            "enter_site",
            &wdm::layouts::D349,
            Box::new(crate::dialogs::notices::Input::site(|_, _| {})),
        ),
        (
            "exit_notice",
            &wdm::layouts::D352,
            Box::new(crate::dialogs::notices::ExitDlg::default()),
        ),
    ];
    assert_eq!(
        dlgs.len(),
        crate::dialogs::registry().len(),
        "every registry row covered by the post-init check"
    );

    for (name, tpl, mut logic) in dlgs {
        let mut ctx = DlgCtx::new(tpl);
        logic.init(&mut ctx, &mut core);
        let visible: Vec<(Option<usize>, i32, egui::Rect)> = run_frame(|gctx, _ui| {
            let fits = render::fitted_rects(gctx, tpl);
            let mut v: Vec<(Option<usize>, i32, egui::Rect)> = tpl
                .ctls
                .iter()
                .enumerate()
                .filter(|(_, c)| {
                    is_interactive(&c.k) && ctx.ctl(0, c.id).map(|s| s.visible).unwrap_or(false)
                })
                .filter_map(|(i, c)| {
                    // move_ctl overrides win over the fitted rect.
                    let r = ctx
                        .moved_rect(0, c.id)
                        .map(|(x, y, w, h)| {
                            egui::Rect::from_min_size(
                                egui::pos2(du_px_x(x) as f32, du_px_y(y) as f32),
                                egui::vec2(du_px_x(w) as f32, du_px_y(h) as f32),
                            )
                        })
                        .or_else(|| fits.get(&i).copied())?;
                    Some((Some(i), c.id, effective_rect(c, r)))
                })
                .collect();
            // spawned controls (raw_mk): plain template-unit rects.
            for c in ctx.spawned_ctls(0) {
                if is_interactive(&c.k) && ctx.ctl(0, c.id).map(|s| s.visible).unwrap_or(false) {
                    // Drop combos count closed, like template ones.
                    v.push((
                        None,
                        c.id,
                        effective_rect(
                            c,
                            egui::Rect::from_min_size(
                                egui::pos2(du_px_x(c.x) as f32, du_px_y(c.y) as f32),
                                egui::vec2(du_px_x(c.w) as f32, du_px_y(c.h) as f32),
                            ),
                        ),
                    ));
                }
            }
            v
        });
        for i in 0..visible.len() {
            for j in i + 1..visible.len() {
                let (xa, ia, ra) = visible[i];
                let (xb, ib, rb) = visible[j];
                let inter = ra.intersect(rb);
                if inter.width() > 0.5 && inter.height() > 0.5 {
                    // An aligned AUTOBUDDY up-down docks into its edit.
                    let docked = match (xa, xb) {
                        (Some(a), Some(b)) => {
                            DlgCtx::docked_buddy_idx(tpl, a) == Some(b)
                                || DlgCtx::docked_buddy_idx(tpl, b) == Some(a)
                        }
                        _ => false,
                    };
                    assert!(
                        docked,
                        "{name} (D{}): post-init controls {ia} and {ib} overlap ({ra:?} ∩ {rb:?})",
                        tpl.id
                    );
                }
            }
        }
    }
}

// -------------------------------------------- H5b runtime additions

#[test]
fn password_masking_is_style_bit_not_label() {
    // D130's URL field: K::EditPass label, no ES_PASSWORD → plain text
    // (the regression this fixes — the label used to force masking).
    let url = wdm::layouts::D130
        .ctls
        .iter()
        .find(|c| c.id == 1007)
        .unwrap();
    assert!(matches!(url.k, K::EditPass));
    assert!(
        !render::edit_is_password(url),
        "EditPass label alone must not mask"
    );
    // Same label situation on D286's 1603/1040 and D298's 1640.
    for (tpl, id) in [
        (&wdm::layouts::D286, 1603),
        (&wdm::layouts::D286, 1040),
        (&wdm::layouts::D298, 1640),
    ] {
        let c = tpl.ctls.iter().find(|c| c.id == id).unwrap();
        assert!(
            !render::edit_is_password(c),
            "D{} ctl {id} must render plain",
            tpl.id
        );
    }
    // Style bit set on a plain-labeled edit → masked.
    let pw = Ctl {
        k: K::Edit,
        id: 1,
        x: 0,
        y: 0,
        w: 10,
        h: 10,
        t: "",
        st: 0x50000000 | style::ES_PASSWORD,
    };
    assert!(render::edit_is_password(&pw));
    // Windows ignores ES_PASSWORD on multiline edits.
    let multi = Ctl {
        st: pw.st | style::ES_MULTILINE,
        ..Ctl {
            k: K::EditMulti,
            id: 2,
            x: 0,
            y: 0,
            w: 10,
            h: 10,
            t: "",
            st: 0,
        }
    };
    assert!(!render::edit_is_password(&multi));
}

#[test]
fn inline_actions_match_their_field_edges() {
    let mut d = open_dialog(&wdm::layouts::D130);
    let mut out = RenderOut::default();
    run_frame(|ctx, ui| render_body(ui, ctx, &mut d, &mut out));
    for (field, button) in [(1209, 1697), (1008, 1608)] {
        let rect = |id| out.drawn.iter().find(|dr| dr.id == id).unwrap().rect;
        let spec = d.tpl.ctls.iter().find(|c| c.id == field).unwrap();
        let field_rect = effective_rect(spec, rect(field));
        assert_eq!(field_rect.y_range(), rect(button).y_range());
        assert!(field_rect.right() < rect(button).left());
    }
}

fn input_frame(
    ctx: &egui::Context,
    d: &mut OpenDialog,
    mut events: Vec<egui::Event>,
    modifiers: egui::Modifiers,
) -> RenderOut {
    events.insert(0, egui::Event::ModifiersChanged(modifiers));
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let mut out = RenderOut::default();
    let mut full = ctx.run_ui(input, |ui| {
        let (size, offset) = render::client_geometry(d);
        let view = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        render::render_client(ui, d, &mut out, view, size, offset, true);
    });
    full.textures_delta.clear();
    out
}

#[test]
fn grabber_raises_existing_results_statistics_and_blocking_dialogs() {
    use crate::dialogs::grabber::{self, GrabExplorer, TB_STATS};
    let mut core = mk_core();
    let mut manager = DialogManager::new();
    let session = grabber::new_session(&core, "");
    let mut project = session.borrow().project.clone();
    project
        .results
        .files
        .push(wdm::grabber::GrabFile::default());
    session.borrow_mut().load(&core, project.clone());
    let results = manager.open(
        &wdm::layouts::D241,
        "Results",
        false,
        Box::new(GrabExplorer::new(session.clone())),
        &mut core,
    );
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let frame = |manager: &mut DialogManager, core: &mut AppCore| {
        ctx.run_ui(Default::default(), |ui| manager.show(ui.ctx(), core))
            .textures_delta
            .clear();
    };
    frame(&mut manager, &mut core);
    let stats = manager.top().unwrap().uid;
    assert_eq!(manager.top().unwrap().tpl.id, 271);
    assert_eq!(manager.stack_test_mut(stats).txt(1519), "1");
    manager.send_event(
        results,
        DEvent::Cmd {
            scope: 0,
            id: TB_STATS,
        },
        &mut core,
    );
    assert!(matches!(manager.tick_top(&mut core), Act::None));
    assert!(manager.stack_test_mut(stats).raise);
    frame(&mut manager, &mut core);
    assert!(!manager.stack_test_mut(stats).raise);
    assert_eq!(manager.top().unwrap().uid, stats);

    project
        .results
        .files
        .push(wdm::grabber::GrabFile::default());
    session.borrow_mut().load(&core, project);
    frame(&mut manager, &mut core);
    assert_eq!(manager.stack_test_mut(stats).txt(1519), "2");
    assert_eq!(manager.raise_target(&[239, 241]), Some(241));
    frame(&mut manager, &mut core);
    let child = manager.open(
        &wdm::layouts::D391,
        "Question",
        true,
        Box::new(NullLogic),
        &mut core,
    );
    assert_eq!(manager.raise_target(&[239, 241]), Some(391));
    assert!(manager.stack_test_mut(child).raise);
    assert!(!manager.stack_test_mut(results).raise);
}

#[test]
fn a_blocked_native_window_restores_the_top_modal_only_on_user_input() {
    let ctx = egui::Context::default();
    ctx.set_embed_viewports(false);
    let uid = 47;
    let target = egui::ViewportId::from_hash_of(("wdm_dlg", uid));
    for interrupted in [false, true] {
        let mut input = egui::RawInput::default();
        input.viewports.entry(target).or_default().minimized = Some(true);
        if interrupted {
            input.events.push(egui::Event::WindowFocused(true));
        }
        let mut out = ctx.run_ui(input, |ui| {
            ui.ctx()
                .show_viewport_deferred(target, Default::default(), |_, _| {});
            render::redirect_modal_input(ui.ctx(), uid);
        });
        out.textures_delta.clear();
        let commands = out
            .viewport_output
            .get(&target)
            .map(|v| v.commands.as_slice())
            .unwrap_or_default();
        if interrupted {
            assert!(
                matches!(
                    commands,
                    [
                        egui::ViewportCommand::Visible(true),
                        egui::ViewportCommand::Minimized(false),
                        egui::ViewportCommand::RequestUserAttention(
                            egui::UserAttentionType::Critical
                        ),
                        egui::ViewportCommand::Focus
                    ]
                ),
                "target commands: {commands:?}"
            );
        } else {
            assert!(commands.is_empty());
        }
    }
}

#[test]
fn clicking_single_line_text_inserts_at_the_painted_character() {
    for (at_bottom, scroll) in [(false, false), (true, false), (true, true)] {
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut d = open_dialog(&wdm::layouts::D226);
        let text = "Widé.example.test".repeat(if scroll { 8 } else { 1 });
        d.ctx.set_txt(1031, &text);
        if scroll {
            d.ctx.set_focus(1031);
        }
        let frame =
            |d: &mut OpenDialog, events| input_frame(&ctx, d, events, egui::Modifiers::NONE);
        frame(&mut d, vec![]);
        frame(&mut d, vec![]);
        let id = egui::Id::unique((d.ctx.uid(), 0usize, 1031i32)).with("edit");
        let field = ctx.read_response(id).unwrap().rect;
        let first = ctx
            .memory(|m| m.data.get_temp::<usize>(id.with("ich_first")))
            .unwrap();
        assert_eq!(first > 0, scroll);
        if scroll {
            ctx.memory_mut(|m| m.request_focus(id.with("other")));
            frame(&mut d, vec![]);
            assert!(!ctx.memory(|m| m.has_focus(id)));
            assert_eq!(
                ctx.memory(|m| m.data.get_temp::<usize>(id.with("ich_first"))),
                Some(first)
            );
        }
        let (xs, _) = crate::wintext::layout(&ctx, &wctl::face(), &text);
        let index = first + 4;
        let pos = egui::pos2(
            field.left() + xs[index] - xs[first],
            if at_bottom {
                field.bottom() - 1.0
            } else {
                field.top() + 1.0
            },
        );
        for pressed in [true, false] {
            frame(
                &mut d,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
        }
        frame(&mut d, vec![egui::Event::Text("X".into())]);
        let mut expected = text.clone();
        expected.insert(text.char_indices().nth(index).unwrap().0, 'X');
        assert_eq!(
            d.ctx.txt(1031),
            expected,
            "click at bottom: {at_bottom}; scrolled: {scroll}"
        );
    }
}

#[test]
fn a_scrolled_url_copies_the_entire_selection_to_platform_output() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut dialog = open_dialog(&wdm::layouts::D130);
    let url = format!(
        "https://example.test/{}/LEFTMARK-RIGHTMARK.bin",
        "segment/".repeat(25)
    );
    dialog.ctx.set_txt(1007, &url);
    dialog.ctx.set_focus(1007);
    let command = egui::Modifiers::COMMAND;
    input_frame(&ctx, &mut dialog, vec![], egui::Modifiers::NONE);
    input_frame(
        &ctx,
        &mut dialog,
        vec![egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: command,
        }],
        command,
    );
    let input = egui::RawInput {
        events: vec![egui::Event::Copy],
        ..Default::default()
    };
    let mut out = ctx.run_ui(input, |ui| {
        let (size, offset) = render::client_geometry(&dialog);
        render::render_client(
            ui,
            &mut dialog,
            &mut RenderOut::default(),
            egui::Rect::from_min_size(egui::Pos2::ZERO, size),
            size,
            offset,
            true,
        );
    });
    out.textures_delta.clear();
    assert!(out
        .platform_output
        .commands
        .iter()
        .any(|cmd| matches!(cmd, egui::OutputCommand::CopyText(selected) if selected == &url)));
}

#[test]
fn scheduler_pickers_center_the_editor_and_only_notify_on_user_changes() {
    let mut dialog = open_dialog(&wdm::layouts::D306);
    dialog.edge_margins = false;
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let initial = LocalDateTime {
        y: 2026,
        mo: 12,
        d: 2,
        h: 21,
        mi: 4,
        s: 24,
    };
    dialog.ctx.dtp_set(1216, &initial);
    dialog.ctx.dtp_set(1220, &initial);
    dialog.ctx.enable(1216, false);
    dialog.ctx.enable(1220, true);
    let frame = |d: &mut OpenDialog, events, modifiers| input_frame(&ctx, d, events, modifiers);
    let none = egui::Modifiers::NONE;
    let first = frame(&mut dialog, vec![], none);
    let changed = |out: &RenderOut, id| {
        out.events.contains(&DEvent::Notify {
            scope: 0,
            id,
            code: EN_CHANGE,
        })
    };
    assert!(!changed(&first, 1216) && !changed(&first, 1220));
    assert_eq!(dialog.ctx.txt(1216), "9:04:24 PM");
    let rect = |id| {
        first
            .drawn
            .iter()
            .find(|control| control.id == id)
            .unwrap()
            .rect
    };
    let input_id =
        |control: i32| egui::Id::unique((dialog.ctx.uid(), 0usize, control)).with("edit");
    let date_id = input_id(1220);
    for id in [1216, 1220] {
        let editor = ctx.read_response(input_id(id)).unwrap().rect;
        assert!((editor.center().y - rect(id).center().y).abs() <= 1.0);
    }
    let click = |d: &mut OpenDialog, pos| {
        let pointer = |pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: none,
        };
        frame(d, vec![egui::Event::PointerMoved(pos), pointer(true)], none);
        frame(d, vec![pointer(false)], none)
    };
    let time = rect(1216);
    let up = egui::pos2(
        time.right() - wctl::combo_arrow_width(&ctx) / 2.0,
        time.top() + time.height() / 4.0,
    );
    assert!(!changed(&click(&mut dialog, up), 1216));
    assert_eq!(dialog.ctx.dtp_get(1216), initial);
    dialog.ctx.enable(1216, true);
    frame(&mut dialog, vec![], none);
    assert!(changed(&click(&mut dialog, up), 1216));
    assert_eq!(dialog.ctx.dtp_get(1216).h, 22);

    let date = rect(1220);
    click(
        &mut dialog,
        egui::pos2(date.center().x, date.bottom() - 3.0),
    );
    assert!(ctx.memory(|m| m.has_focus(date_id)));
    let cmd = egui::Modifiers {
        ctrl: true,
        command: true,
        ..none
    };
    frame(
        &mut dialog,
        vec![egui::Event::Key {
            key: egui::Key::A,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: cmd,
        }],
        cmd,
    );
    let out = frame(
        &mut dialog,
        vec![egui::Event::Text("2027-03-15".into())],
        none,
    );
    assert!(changed(&out, 1220));
    let value = dialog.ctx.dtp_get(1220);
    assert_eq!((value.y, value.mo, value.d), (2027, 3, 15));
}

#[test]
fn compact_description_keeps_input_focus_after_leaving_url() {
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut d = open_dialog(&wdm::layouts::D130);
    d.edge_margins = false;
    d.ctx.set_focus(1007);
    let frame = |d: &mut OpenDialog, events| input_frame(&ctx, d, events, egui::Modifiers::NONE);
    let first = frame(&mut d, vec![]);
    let at = first
        .drawn
        .iter()
        .find(|c| c.id == 1009)
        .unwrap()
        .rect
        .center();
    for pressed in [true, false] {
        frame(
            &mut d,
            vec![
                egui::Event::PointerMoved(at),
                egui::Event::PointerButton {
                    pos: at,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
    }
    frame(&mut d, vec![egui::Event::Text("First".into())]);
    frame(&mut d, vec![]);
    frame(&mut d, vec![egui::Event::Text(" line".into())]);
    assert_eq!(d.ctx.txt(1009), "First line");
    assert_eq!(d.ctx.txt(1007), "");
}

#[test]
fn painted_combo_opens_and_selects_with_the_mouse() {
    for (tpl, ctl_id, editable) in [
        (&wdm::layouts::D130, 1209, false),
        (&wdm::layouts::D280, 1007, true),
    ] {
        let mut dlg = open_dialog(tpl);
        dlg.ctx.combo_add(ctl_id, "First");
        dlg.ctx.combo_add(ctl_id, "Second");
        dlg.ctx.combo_sel(ctl_id, 0);
        let spec = tpl.ctls.iter().find(|ctl| ctl.id == ctl_id).unwrap();
        let popup_id = egui::Id::unique((dlg.ctx.uid(), 0usize, ctl_id)).with("choices");
        let ctx = egui::Context::default();
        theme::apply(&ctx);
        let mut frame = |events: Vec<egui::Event>| {
            let input = egui::RawInput {
                events,
                ..Default::default()
            };
            let mut out = RenderOut::default();
            let mut full = ctx.run_ui(input, |ui| {
                let (size, off) = render::client_geometry(&dlg);
                let view = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
                out = RenderOut::default();
                render::render_client(ui, &mut dlg, &mut out, view, size, off, true);
            });
            full.textures_delta.clear();
            let drawn = out.drawn.iter().find(|ctl| ctl.id == ctl_id).unwrap();
            let (_, offset) = render::client_geometry(&dlg);
            (
                effective_rect(spec, drawn.rect).translate(offset),
                out.events,
            )
        };
        let press = |pos, pressed| {
            vec![
                egui::Event::PointerMoved(pos),
                egui::Event::PointerButton {
                    pos,
                    button: egui::PointerButton::Primary,
                    pressed,
                    modifiers: Default::default(),
                },
            ]
        };
        let (face, _) = frame(vec![]);
        if editable {
            frame(press(face.center(), true));
            frame(press(face.center(), false));
            assert!(!egui::Popup::is_id_open(&ctx, popup_id));
        }
        let target = if editable {
            egui::pos2(
                face.right() - wctl::combo_arrow_width(&ctx) / 2.0,
                face.center().y,
            )
        } else {
            face.center()
        };
        frame(press(target, true));
        frame(press(target, false));
        assert!(egui::Popup::is_id_open(&ctx, popup_id));
        frame(vec![]);
        let popup = ctx.memory(|m| m.area_rect(popup_id)).unwrap();
        let second = egui::pos2(popup.center().x, popup.bottom() - 13.0);
        frame(press(second, true));
        let (_, events) = frame(press(second, false));
        assert_eq!(dlg.ctx.combo_cur(ctl_id), 1);
        assert!(events.contains(&DEvent::Notify {
            scope: 0,
            id: ctl_id,
            code: CBN_SELCHANGE
        }));
        assert!(!egui::Popup::is_id_open(&ctx, popup_id));
    }
}

#[test]
fn combo_variant_comes_from_style_bits() {
    // D130 1209 is K::ComboList with CBS_DROPDOWNLIST (0x50210003) —
    // the variant derives from st & 0x3, not the K label.
    let c = wdm::layouts::D130
        .ctls
        .iter()
        .find(|c| c.id == 1209)
        .unwrap();
    assert_eq!(style::combo_style(c.st), style::CBS_DROPDOWNLIST);
    // D280 1007 (K::ComboEdit, 0x50210142) — low bits 0b10 = DROPDOWN.
    let c = wdm::layouts::D280
        .ctls
        .iter()
        .find(|c| c.id == 1007)
        .unwrap();
    assert_eq!(style::combo_style(c.st), style::CBS_DROPDOWN);
}

#[test]
fn spin_buddy_sync_writes_previous_edit() {
    // D280's spins carry UDS_AUTOBUDDY|UDS_SETBUDDYINT — position moves
    // write the buddy edit (previous template control) like comctl32.
    let mut d = DlgCtx::new(&wdm::layouts::D280);
    assert_eq!(d.spin_buddy(0, 1543), Some(1542));
    assert_eq!(d.spin_buddy(0, 1544), Some(1040));
    assert_eq!(d.spin_buddy(0, 1545), Some(1070));
    d.ud_range(1543, 1, 9999);
    d.ud_set(1543, 42);
    assert_eq!(d.txt(1542), "42", "UDM_SETPOS wrote the buddy");
    // clamp writes the clamped value, not the raw one
    d.ud_set(1543, 99999);
    assert_eq!(d.ud_pos(1543), 9999);
    assert_eq!(d.txt(1542), "9999");
    // a spin WITHOUT both style bits has no buddy
    let c1545 = wdm::layouts::D280
        .ctls
        .iter()
        .find(|c| c.id == 1545)
        .unwrap();
    assert_eq!(
        c1545.st & (style::UDS_AUTOBUDDY | style::UDS_SETBUDDYINT),
        style::UDS_AUTOBUDDY | style::UDS_SETBUDDYINT
    );
}

#[test]
fn act_close_then_open_replaces_dialog() {
    struct Swap;
    impl DialogLogic for Swap {
        fn init(&mut self, _d: &mut DlgCtx, _c: &mut AppCore) {}
        fn event(&mut self, _d: &mut DlgCtx, _c: &mut AppCore, ev: DEvent) -> Act {
            match ev {
                DEvent::Cmd { id: 1, .. } => Act::CloseThenOpen {
                    tpl: &wdm::layouts::D310,
                    title: "Replacement".into(),
                    modal: false,
                    logic: Box::new(NullLogic),
                },
                _ => Act::None,
            }
        }
    }
    let mut core = mk_core();
    let mut m = DialogManager::new();
    let uid = m.open(
        &wdm::layouts::D148,
        "First",
        false,
        Box::new(Swap),
        &mut core,
    );
    m.send_event(uid, DEvent::cmd(1), &mut core);
    let top = m.top().unwrap();
    assert_eq!(top.tpl.id, 310);
    assert_eq!(top.title, "Replacement");
    // the old dialog is gone — only the replacement remains
    assert_ne!(top.uid, uid);
    assert_eq!(m.nth_title(0).as_deref(), Some("Replacement"));
    assert!(m.nth_title(1).is_none(), "old dialog was removed, not kept");
}

// -------------------------------------------- H5c: Options property sheet

/// TCS_MULTILINE row packing: the Options strip's eight captions wrap
/// at the strip's edge; a narrow strip wraps more. Also proves the
/// selected row is reported for the bottom-row placement the renderer
/// does (comctl32 draws the selected row next to the page).
#[test]
fn multiline_tabs_wrap_rows() {
    let items: Vec<String> = crate::dialogs::options::PAGES
        .iter()
        .map(|p| p.0.to_string())
        .collect();
    // comctl32's two passes, verified against a live SysTabControl32:
    // N = ceil(total_nat/inner) then each row fills until it passes
    // total/N. Headless font_px is 11 -> est widths ~442px total, so
    // a 529px-inner strip holds all eight in ONE row, 396 -> [5][3],
    // 196 -> three rows.
    assert_eq!(tab_rows(&items, 533.0).len(), 1, "533px fits one row");
    let rows = tab_rows(&items, 400.0);
    assert_eq!(rows.len(), 2, "400px-inner wraps to two rows");
    assert_eq!(rows[0].len(), 5);
    assert_eq!(rows[1], vec![5, 6, 7]);
    // Narrower strip -> more rows; each row non-empty.
    let narrow = tab_rows(&items, 200.0);
    assert!(narrow.len() >= 3);
    assert!(narrow.iter().all(|r| !r.is_empty()));
    // Tab strip without TCS_MULTILINE stays single-row.
    let def = Ctl {
        k: K::Tabs,
        id: 0x9300,
        x: 4,
        y: 4,
        w: 355,
        h: 296,
        t: "",
        st: 0x50000000, // WS_CHILD|WS_VISIBLE, no TCS_MULTILINE
    };
    assert_eq!(tab_row_count(&def, &items, 533.0), 1);
    let def_ml = Ctl {
        st: def.st | style::TCS_MULTILINE,
        ..def
    };
    assert_eq!(tab_row_count(&def_ml, &items, 400.0), 2);
}

/// TCM_SETCURSEL selects without firing TCN_SELCHANGE; the display
/// rect drops one row per wrap (comctl32 AdjustRect).
#[test]
fn tab_set_sel_and_multiline_display_rect() {
    let mut d = DlgCtx::new(&crate::dialogs::options::OPTS);
    for (name, _) in crate::dialogs::options::PAGES {
        d.tab_add(crate::dialogs::options::TAB, name);
    }
    d.tab_set_sel(crate::dialogs::options::TAB, 3);
    assert_eq!(d.tab_sel(crate::dialogs::options::TAB), 3);
    d.tab_set_sel(crate::dialogs::options::TAB, 99);
    assert_eq!(d.tab_sel(crate::dialogs::options::TAB), 7, "clamped");
    let (x, y, w, h) = d.tab_display_rect(crate::dialogs::options::TAB);
    // Sheet geometry: tab def (4,4,276,296) -> px (6,7,414,481) at
    // Windows' 96-dpi Tahoma base du(1.5,1.625). The 8 pages wrap onto
    // two rows (17px each), so TCM_ADJUSTRECT puts the top at
    // 7+38, 4px in from the other edges.
    assert_eq!((x, y), (10, 45));
    assert_eq!((w, h), (406, 439));
    // More pages eventually wrap onto a third row: the display rect drops
    // by exactly one 17px row.
    let mut n = 0;
    let (y2, h2) = loop {
        d.tab_add(crate::dialogs::options::TAB, &format!("Extra page {n}"));
        n += 1;
        let (_, y2, _, h2) = d.tab_display_rect(crate::dialogs::options::TAB);
        if y2 != y || n > 30 {
            break (y2, h2);
        }
    };
    assert_eq!((y2, h2), (y + 17, h - 17));
}

/// The Options fill_sc port: `add_page_stretched` scales the page's
/// fitted rects by (display_w/du_x(tpl.w), display_h/du_y(tpl.h)) so
/// the page FILLS the tab display rect — dlg.rs options_at:2258-2268.
/// A plain `add_page` page is translated, not scaled (regression wall
/// between the two layouts).
#[test]
fn stretched_page_fills_tab_display_rect() {
    let opts = &crate::dialogs::options::OPTS;
    let mut d = open_dialog(opts);
    let mut scope = 0usize;
    for (name, tpl) in crate::dialogs::options::PAGES {
        d.ctx.tab_add(crate::dialogs::options::TAB, name);
        scope = d.ctx.add_page_stretched(crate::dialogs::options::TAB, tpl);
    }
    d.ctx.tab_set_sel(crate::dialogs::options::TAB, 0);
    d.ctx.select_page(0);
    let _ = scope;

    // Page-space fits for the shown page (D139), then a render pass.
    let page_tpl = &wdm::layouts::D139;
    let mut page_fits = HashMap::new();
    let mut out = RenderOut::default();
    let d = std::cell::RefCell::new(d);
    run_frame(|gctx, ui| {
        page_fits = render::fitted_rects(gctx, page_tpl);
        render_body(ui, gctx, &mut d.borrow_mut(), &mut out);
    });
    let d = d.into_inner();

    let (dx, dy, dw, dh) = d.ctx.tab_display_rect(crate::dialogs::options::TAB);
    let nat = dialog_size(page_tpl);
    let (sx, sy) = (dw as f32 / nat.x, dh as f32 / nat.y);
    assert!(
        sx > 1.0 && sy > 1.0,
        "page is smaller than the display rect -> it must grow (sx={sx}, sy={sy})"
    );
    let page_scope = 1usize; // first page added = scope 1
    for (i, c) in page_tpl.ctls.iter().enumerate() {
        let Some(base) = page_fits.get(&i) else {
            continue;
        };
        let got = d.fitted[&(page_scope, i as i32)];
        // Shared authored edges must round to the same device pixel.
        let want = egui::Rect::from_min_max(
            egui::pos2(
                dx as f32 + (base.min.x * sx).round(),
                dy as f32 + (base.min.y * sy).round(),
            ),
            egui::pos2(
                dx as f32 + (base.max.x * sx).round(),
                dy as f32 + (base.max.y * sy).round(),
            ),
        );
        let diff = (got.min - want.min).abs() + (got.max - want.max).abs();
        assert!(
            diff.x < 0.6 && diff.y < 0.6,
            "ctl {} scaled rect {got:?} != expected {want:?}",
            c.id
        );
    }
    // The fill is real growth, not a translate — General's checkbox
    // 1056 grows with the display rect, even when the page nearly fits as-is.
    let i1056 = page_tpl.ctls.iter().position(|c| c.id == 1056).unwrap();
    let r1056 = d.fitted[&(page_scope, i1056 as i32)];
    let disp = egui::Rect::from_min_size(
        egui::pos2(dx as f32, dy as f32),
        egui::vec2(dw as f32, dh as f32),
    );
    assert!(disp.contains_rect(r1056));
    assert!(
        r1056.width() > page_fits[&i1056].width(),
        "stretched {}px -> {}px",
        page_fits[&i1056].width(),
        r1056.width()
    );

    // Unstretched page: translated, not scaled — the old behaviour.
    let mut d2 = open_dialog(opts);
    for (name, _) in crate::dialogs::options::PAGES {
        d2.ctx.tab_add(crate::dialogs::options::TAB, name);
    }
    let s = d2
        .ctx
        .add_page(crate::dialogs::options::TAB, &wdm::layouts::D139);
    d2.ctx.select_page(0);
    let d2 = std::cell::RefCell::new(d2);
    run_frame(|gctx, ui| {
        render_body(ui, gctx, &mut d2.borrow_mut(), &mut RenderOut::default());
    });
    let d2 = d2.into_inner();
    let base = page_fits[&i1056];
    let got = d2.fitted[&(s, i1056 as i32)];
    assert_eq!(
        got,
        base.translate(egui::vec2(dx as f32, dy as f32)),
        "unstretched page is only translated"
    );
}

#[test]
fn scheduler_shift_click_moves_the_group_and_keeps_it_selected() {
    let dir = std::env::temp_dir().join(format!("wdm-scheduler-selection-{}", std::process::id()));
    let mut core = mk_core();
    core.settings.download_dir = dir.clone();
    core.settings.temp_dir = dir.join("work");
    for cat in &mut core.settings.categories {
        cat.dir = Some(dir.clone());
    }
    let ids: Vec<_> = (0..4)
        .map(|i| {
            core.add_download_queued(
                &format!("https://example.invalid/{i}"),
                None,
                1,
                Default::default(),
            )
        })
        .collect();
    let mut d = open_dialog(&wdm::layouts::D308);
    d.logic = Box::new(crate::dialogs::Scheduler::new(1, Some(1)));
    d.logic.init(&mut d.ctx, &mut core);
    let scope = *d.ctx.draggable_rows.keys().next().unwrap();
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    for _ in 0..2 {
        input_frame(&ctx, &mut d, vec![], egui::Modifiers::NONE);
    }
    for (i, modifiers) in [(1usize, egui::Modifiers::NONE), (2, egui::Modifiers::SHIFT)] {
        let row = egui::Id::unique(("lvr", d.ctx.uid(), scope.0, scope.1, i));
        let pos = ctx.read_response(row).unwrap().rect.center();
        for pressed in [true, false] {
            let out = input_frame(
                &ctx,
                &mut d,
                vec![
                    egui::Event::PointerMoved(pos),
                    egui::Event::PointerButton {
                        pos,
                        button: egui::PointerButton::Primary,
                        pressed,
                        modifiers,
                    },
                ],
                modifiers,
            );
            for ev in out.events {
                d.logic.event(&mut d.ctx, &mut core, ev);
            }
        }
    }
    for (button, expected) in [
        (1230, vec![ids[0], ids[3], ids[1], ids[2]]),
        (1229, ids.clone()),
    ] {
        d.logic.event(
            &mut d.ctx,
            &mut core,
            DEvent::Cmd {
                scope: scope.0,
                id: button,
            },
        );
        assert_eq!(core.queues[0].items, expected);
        assert_eq!(d.ctx.draggable_rows[&scope].selected_ids(), ids[1..=2]);
    }
}

#[test]
fn scheduler_row_drop_reorders_and_moves_the_same_download() {
    let root = std::env::temp_dir().join(format!("wdm-scheduler-drop-{}", std::process::id()));
    let mut core = mk_core();
    core.settings.download_dir = root.clone();
    core.settings.temp_dir = root.join("work");
    for category in &mut core.settings.categories {
        category.dir = Some(root.clone());
    }
    let dest = core.create_queue("Later").unwrap();
    let ids: Vec<_> = (0..3)
        .map(|n| {
            core.add_download_queued(
                &format!("https://example.invalid/{n}"),
                None,
                1,
                Default::default(),
            )
        })
        .collect();
    let mut d = DlgCtx::new(&wdm::layouts::D308);
    let mut logic = crate::dialogs::Scheduler::new(1, Some(1));
    logic.init(&mut d, &mut core);
    let scope = *d.draggable_rows.keys().find(|(_, id)| *id == 1025).unwrap();
    d.row_drop = Some((ids[0], ids[2]));
    logic.event(
        &mut d,
        &mut core,
        DEvent::Notify {
            scope: scope.0,
            id: 1025,
            code: ROW_DROPPED,
        },
    );
    assert_eq!(core.queues[0].items, [ids[1], ids[2], ids[0]]);
    d.row_drop = Some((ids[2], dest));
    logic.event(
        &mut d,
        &mut core,
        DEvent::Notify {
            scope: 0,
            id: 1682,
            code: ROW_DROPPED,
        },
    );
    assert_eq!(core.queues[0].items, [ids[1], ids[0]]);
    assert_eq!(core.item(ids[2]).unwrap().queue, Some(dest));
}

#[test]
fn switching_desktop_language_updates_the_dialog_action_and_preserves_the_filename() {
    use wdm::model::DesktopLanguage::*;
    let mut dlg = open_dialog(&wdm::layouts::D130);
    dlg.ctx.set_txt(1008, "Start Download");
    let mut core = mk_core();
    let mut shell = crate::shell::ShellState::new(Box::new(NullPlatform));
    for (language, action) in [
        (Spanish, "Descargar"),
        (French, "Télécharger"),
        (German, "Download starten"),
        (Italian, "Avvia download"),
        (Dutch, "Download starten"),
        (BrazilianPortuguese, "Baixar"),
        (English, "Start Download"),
    ] {
        crate::cmd::dispatch(&mut shell, &mut core, crate::cmd::Cmd::Language(language));
        for &(option, _) in crate::language::CHOICES {
            assert_eq!(
                crate::cmd::checked(
                    &crate::cmd::Cmd::Language(option),
                    &core.settings,
                    false,
                    false
                ),
                Some(option == language)
            );
        }
        run_frame(|ctx, ui| {
            crate::language::apply(ctx, core.settings.desktop_language);
            let mut out = RenderOut::default();
            let (size, off) = render::client_geometry(&dlg);
            let view = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            render::render_client(ui, &mut dlg, &mut out, view, size, off, true);
            assert!(out
                .drawn
                .iter()
                .any(|c| c.id == 1006 && crate::winmenu::strip(&c.text) == action));
            assert!(out
                .drawn
                .iter()
                .any(|c| c.id == 1008 && c.text == "Start Download"));
        });
    }
}

#[test]
fn toolbar_customization_footer_is_inside_the_client_at_render_dpi() {
    let mut dialog = open_dialog(&wdm::layouts::D147);
    crate::dialogs::ToolbarCustomize::default().init(&mut dialog.ctx, &mut mk_core());
    let ctx = egui::Context::default();
    theme::apply(&ctx);
    let mut input = egui::RawInput::default();
    input
        .viewports
        .get_mut(&egui::ViewportId::ROOT)
        .unwrap()
        .native_pixels_per_point = Some(1.5);
    let mut output = ctx.run_ui(input, |ui| {
        theme::ensure_du_scales(ui.ctx());
        let (size, off) = render::client_geometry(&dialog);
        let view = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
        let mut out = RenderOut::default();
        render::render_client(ui, &mut dialog, &mut out, view, size, off, true);
        for id in [1163, 1202, 0xb100] {
            let control = out.drawn.iter().find(|c| c.id == id).unwrap();
            let spec = dialog
                .ctx
                .template()
                .ctls
                .iter()
                .chain(dialog.ctx.spawned_ctls(0))
                .find(|ctl| ctl.id == id)
                .unwrap();
            let face = effective_rect(spec, control.rect);
            assert!(
                view.contains_rect(face),
                "footer control {id} extends beyond {view:?}: {face:?}"
            );
        }
    });
    output.textures_delta.clear();
}

/// Static `#` image textures are dialog-owned: decoded once per
/// control, re-decoded only when the requested size changes, and freed
/// when the dialog dies — never re-uploaded frame over frame.
#[test]
fn static_images_cache_per_control_and_free_with_the_dialog() {
    static TPL: Dlg = Dlg {
        id: 9991,
        cap: "img",
        w: 120,
        h: 60,
        font: "Tahoma",
        ctls: &[
            Ctl { k: K::Icon, id: 11, x: 4, y: 4, w: 24, h: 24, t: "#APP", st: 0x50000000 },
            Ctl { k: K::Bmp, id: 12, x: 60, y: 4, w: 24, h: 24, t: "#APP", st: 0x50000000 },
        ],
    };

    fn render_delta(ctx: &egui::Context, d: &mut OpenDialog) -> egui::TexturesDelta {
        ctx.run_ui(egui::RawInput::default(), |ui| {
            theme::ensure_du_scales(ui.ctx());
            let (size, offset) = render::client_geometry(d);
            let client = egui::Rect::from_min_size(ui.max_rect().min, size);
            let mut out = RenderOut::default();
            render::render_client(ui, d, &mut out, client, size, offset, true);
        })
        .textures_delta
    }

    fn image_id(d: &OpenDialog, key: i32) -> egui::TextureId {
        match &d.ctx.scopes[0].static_images[&key].1 {
            StaticImage::Scaled(t) | StaticImage::Native(t) => t.id(),
        }
    }

    let ctx = egui::Context::default();
    theme::apply(&ctx);
    // Warm the font atlas: egui updates it partially under the same
    // texture id, so any upload with a warmed id in later frames is
    // font noise, not an image upload.
    let mut warm = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.label("warm");
    });
    let warm_ids: std::collections::HashSet<egui::TextureId> =
        warm.textures_delta.set.keys().copied().collect();
    warm.textures_delta.clear();

    let mut d = open_dialog(&TPL);
    let mut frame1 = render_delta(&ctx, &mut d);
    assert_eq!(
        d.ctx.scopes[0].static_images.len(),
        2,
        "one texture per image control"
    );
    let icon = image_id(&d, 11);
    let bmp = image_id(&d, 12);
    let uploads1: Vec<egui::TextureId> = frame1
        .set.keys().copied()
        .filter(|id| !warm_ids.contains(id))
        .collect();
    frame1.clear();
    assert_eq!(uploads1.len(), 2, "first frame uploads both images");
    assert!(uploads1.contains(&icon) && uploads1.contains(&bmp));

    // Next frame: cached — no image uploads at all.
    let mut frame2 = render_delta(&ctx, &mut d);
    assert!(
        !frame2.set.iter().any(|(id, _)| [icon, bmp].contains(id)),
        "cached images are not re-uploaded"
    );
    frame2.clear();
    assert_eq!(image_id(&d, 11), icon, "same textures still cached");
    assert_eq!(image_id(&d, 12), bmp);

    // Resize the icon control: exactly one replacement upload, and the
    // old handle is dropped inside the same frame.
    d.ctx.move_ctl(0, 11, 4, 4, 12, 12);
    let mut frame3 = render_delta(&ctx, &mut d);
    let uploads3: Vec<egui::TextureId> = frame3
        .set.keys().copied()
        .filter(|id| !warm_ids.contains(id))
        .collect();
    let freed3 = frame3.free.clone();
    frame3.clear();
    assert_eq!(uploads3.len(), 1, "only the resized control re-uploads");
    assert!(freed3.contains(&icon), "the replaced texture is freed");
    assert_eq!(image_id(&d, 12), bmp, "the untouched bitmap is kept");
    assert_ne!(image_id(&d, 11), icon, "the icon entry was replaced");

    // Dropping the dialog frees both current textures on the next frame.
    let survivors = [image_id(&d, 11), image_id(&d, 12)];
    drop(d);
    let mut frame4 = ctx
        .run_ui(egui::RawInput::default(), |ui| {
            ui.label("x");
        })
        .textures_delta;
    let freed4 = frame4.free.clone();
    frame4.clear();
    for id in &survivors {
        assert!(freed4.contains(id), "dialog-owned texture freed");
    }
}
