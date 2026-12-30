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

//! Desktop popup layout, painting and keyboard navigation.

use std::time::{Duration, Instant};

use eframe::egui::{self, Color32, Pos2, Rect, Vec2};

use crate::win32m::{self, Geo};
use crate::wintext::{self, Face};

/// One resolved menu row.
#[derive(Clone, Debug)]
pub enum Entry {
    Item {
        text: String,
        accel: String,
        enabled: bool,
        checked: bool,
        /// Caller-defined id returned when the item is picked.
        id: usize,
    },
    Sep,
    Sub {
        text: String,
        enabled: bool,
        children: Vec<Entry>,
    },
}

/// Open-menu state (one per open menu tree).
#[derive(Clone, Debug, Default)]
pub struct State {
    /// Index path of the open submenus (level 0 = the root popup).
    pub path: Vec<usize>,
    /// Hot item per level.
    pub hot: Vec<Option<usize>>,
    /// Submenu-open delay tracking: (level, item, since).
    pub hover: Option<(usize, usize, Instant)>,
    /// Opened from the keyboard: mnemonic underlines shown and the first
    /// item starts hot (TrackPopupMenu's keyboard cues).
    pub kb: bool,
}

fn enabled(entry: &Entry) -> bool {
    matches!(
        entry,
        Entry::Item { enabled: true, .. } | Entry::Sub { enabled: true, .. }
    )
}

fn key_action(ctx: &egui::Context, entries: &[Entry], st: &mut State) -> Option<usize> {
    let level = st.path.len();
    let mut rows = entries;
    for &index in &st.path {
        let Some(Entry::Sub {
            children,
            enabled: true,
            ..
        }) = rows.get(index)
        else {
            st.path.clear();
            st.hot.clear();
            return None;
        };
        rows = children;
    }
    let keys = ctx.input(|i| (i.keys_down.clone(), i.modifiers));
    if keys.1.alt || keys.1.ctrl || keys.1.command {
        return None;
    }
    let pressed = |key| keys.0.contains(&key) && ctx.input(|i| i.key_pressed(key));
    use egui::Key::{ArrowDown, ArrowLeft, ArrowRight, ArrowUp, End, Enter, Home};
    if pressed(ArrowLeft) && level > 0 {
        st.path.pop();
        st.hot.truncate(level);
        st.kb = true;
        st.hover = None;
        return None;
    }
    let choices: Vec<_> = rows
        .iter()
        .enumerate()
        .filter(|(_, e)| enabled(e))
        .map(|(n, _)| n)
        .collect();
    if choices.is_empty() {
        return None;
    }
    let cur = st
        .hot
        .get(level)
        .copied()
        .flatten()
        .filter(|&i| rows.get(i).is_some_and(enabled));
    let at = cur.and_then(|n| choices.iter().position(|&i| i == n));
    let new = if pressed(ArrowDown) {
        choices[at.map_or(0, |i| (i + 1) % choices.len())]
    } else if pressed(ArrowUp) {
        choices[at.map_or(choices.len() - 1, |i| {
            (i + choices.len() - 1) % choices.len()
        })]
    } else if pressed(Home) {
        choices[0]
    } else if pressed(End) {
        choices[choices.len() - 1]
    } else {
        let mnemonic = choices.iter().copied().find(|&i| {
            let text = match &rows[i] {
                Entry::Item { text, .. } | Entry::Sub { text, .. } => text,
                Entry::Sep => return false,
            };
            crate::dlgrt::render::mnemonic(text)
                .and_then(crate::dlgrt::key_of)
                .is_some_and(pressed)
        });
        let i = mnemonic.or_else(|| {
            (pressed(Enter) || pressed(ArrowRight))
                .then_some(cur)
                .flatten()
        })?;
        match &rows[i] {
            Entry::Item {
                id, enabled: true, ..
            } if mnemonic.is_some() || pressed(Enter) => return Some(*id),
            Entry::Sub {
                children,
                enabled: true,
                ..
            } => {
                st.path.push(i);
                st.hot.resize(level + 1, None);
                st.hot[level] = Some(i);
                st.hot.push(children.iter().position(enabled));
                st.kb = true;
                st.hover = None;
            }
            _ => {}
        }
        return None;
    };
    st.hot.resize(level + 1, None);
    st.hot[level] = Some(new);
    st.kb = true;
    st.hover = None;
    None
}

/// SPI_GETMENUSHOWDELAY default.
const SHOW_DELAY: Duration = Duration::from_millis(400);

const BG: Color32 = Color32::from_rgb(0xF9, 0xF9, 0xF9);
const FRAME: Color32 = Color32::from_rgb(0xE5, 0xE5, 0xE5);
const HOT: Color32 = Color32::from_rgb(0xF0, 0xF0, 0xF0);
const SEP: Color32 = Color32::from_rgb(0xD7, 0xD7, 0xD7);
const TEXT_DIS: Color32 = Color32::from_rgb(0x9F, 0x9F, 0x9F);

struct M {
    item_h: f32,
    sep_h: f32,
    pad: f32,
    text_x: f32,
    gap: f32,
    right: f32,
    hot_inset: f32,
    sep_inset: f32,
}

fn metrics(s: f32) -> M {
    M {
        item_h: (23.34 * s).round(),
        sep_h: (7.34 * s).round(),
        pad: (1.34 * s).round(),
        text_x: (37.34 * s).round(),
        gap: (26.67 * s).round(),
        right: (24.0 * s).round(),
        hot_inset: (5.34 * s).round(),
        sep_inset: (8.67 * s).round(),
    }
}

/// `&`-mnemonic label -> display text.
pub fn strip(label: &str) -> String {
    let mut chars = label.chars();
    let mut text = String::with_capacity(label.len());
    while let Some(c) = chars.next() {
        if c == '&' {
            text.extend(chars.next());
        } else {
            text.push(c);
        }
    }
    text
}

fn entry_h(m: &M, e: &Entry) -> f32 {
    match e {
        Entry::Sep => m.sep_h,
        _ => m.item_h,
    }
}

/// The popup's window size.
pub fn size(ctx: &egui::Context, g: &Geo, entries: &[Entry]) -> Vec2 {
    let m = metrics(g.s);
    let face = Face::segoe(g.sys.menu_em);
    let mut tw = 0f32;
    let mut aw = 0f32;
    let mut h = 2.0 + 2.0 * m.pad;
    for e in entries {
        h += entry_h(&m, e);
        match e {
            Entry::Item { text, accel, .. } => {
                tw = tw.max(wintext::width(ctx, &face, &strip(text)));
                if !accel.is_empty() {
                    aw = aw.max(wintext::width(ctx, &face, accel));
                }
            }
            Entry::Sub { text, .. } => tw = tw.max(wintext::width(ctx, &face, &strip(text))),
            Entry::Sep => {}
        }
    }
    Vec2::new(m.text_x + tw + m.gap + aw + m.right + 2.0 * 0.0, h)
}

/// Check mark and chevron alpha masks, as Segoe Fluent renders them at
/// 144 dpi (black ink over the menu body).
const CHECK: [[u8; 14]; 10] = [
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 57, 71],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 85, 228, 100],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 85, 228, 114, 0],
    [0, 0, 0, 0, 0, 0, 0, 0, 0, 85, 228, 114, 0, 0],
    [43, 71, 0, 0, 0, 0, 0, 0, 85, 228, 114, 0, 0, 0],
    [100, 228, 85, 0, 0, 0, 0, 85, 228, 114, 0, 0, 0, 0],
    [0, 114, 228, 85, 0, 0, 85, 228, 114, 0, 0, 0, 0, 0],
    [0, 0, 114, 228, 85, 85, 228, 114, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 114, 228, 228, 114, 0, 0, 0, 0, 0, 0, 0],
    [0, 0, 0, 0, 114, 114, 0, 0, 0, 0, 0, 0, 0, 0],
];
const CHEVRON: [[u8; 7]; 12] = [
    [86, 43, 0, 0, 0, 0, 0],
    [185, 214, 43, 0, 0, 0, 0],
    [29, 200, 214, 43, 0, 0, 0],
    [0, 29, 200, 214, 43, 0, 0],
    [0, 0, 29, 200, 214, 43, 0],
    [0, 0, 0, 29, 200, 214, 43],
    [0, 0, 0, 29, 200, 214, 28],
    [0, 0, 29, 200, 214, 43, 0],
    [0, 29, 200, 214, 43, 0, 0],
    [29, 200, 214, 43, 0, 0, 0],
    [185, 214, 43, 0, 0, 0, 0],
    [86, 43, 0, 0, 0, 0, 0],
];

/// Paint an alpha-mask glyph in `fg` over `bg`.
fn glyph<const W: usize>(
    p: &egui::Painter,
    rows: &[[u8; W]],
    x0: f32,
    y0: f32,
    fg: Color32,
    bg: Color32,
) {
    for (j, row) in rows.iter().enumerate() {
        for (i, &a8) in row.iter().enumerate() {
            if a8 == 0 {
                continue;
            }
            let a = a8 as f32 / 255.0;
            let mix = |b: u8, f: u8| (b as f32 + (f as f32 - b as f32) * a).round() as u8;
            win32m::dot(
                p,
                x0 + i as f32,
                y0 + j as f32,
                Color32::from_rgb(
                    mix(bg.r(), fg.r()),
                    mix(bg.g(), fg.g()),
                    mix(bg.b(), fg.b()),
                ),
            );
        }
    }
}

/// Paint one popup level at `rect`; returns the clicked leaf id and the
/// screen rect of the hot submenu item, for child placement.
fn paint_level(
    ui: &mut egui::Ui,
    g: &Geo,
    rect: Rect,
    entries: &[Entry],
    level: usize,
    st: &mut State,
) -> (Option<usize>, Option<(usize, Rect)>) {
    let ctx = ui.ctx().clone();
    let s = g.s;
    let m = metrics(s);
    let face = Face::segoe(g.sys.menu_em);
    let cell = wintext::height(&ctx, &face);
    let p = ui.painter().clone();
    // Body + 1px frame; the Win11 small rounding and DWM shadow are
    // approximated (soft 1px rings) — the window itself is square.
    let r = rect;
    // Soft DWM-style drop shadow, offset down (none above).
    for (k, a) in [(3.0, 8u8), (2.0, 14), (1.0, 22)] {
        p.rect_filled(
            Rect::from_min_max(
                Pos2::new(r.min.x - k + 1.0, r.min.y + k),
                Pos2::new(r.max.x + k, r.max.y + k),
            ),
            (4.0 * s / 1.5).round() + k,
            Color32::from_black_alpha(a),
        );
    }
    win32m::fill(&p, r, FRAME);
    win32m::fill(&p, r.shrink(1.0), BG);
    while st.hot.len() <= level {
        // Keyboard-opened menus start with the first enabled item hot.
        let first = st.kb.then(|| entries.iter().position(enabled)).flatten();
        st.hot.push(first);
    }
    let mut clicked = None;
    let mut sub_rect = None;
    let mut y = r.min.y + 1.0 + m.pad;
    let pointer = ctx.input(|i| {
        if st.kb && i.pointer.delta() == Vec2::ZERO && !i.pointer.any_pressed() {
            None
        } else {
            i.pointer.hover_pos()
        }
    });
    for (i, e) in entries.iter().enumerate() {
        let h = entry_h(&m, e);
        let ir = Rect::from_min_size(Pos2::new(r.min.x, y), Vec2::new(r.width(), h));
        y += h;
        if let Entry::Sep = e {
            win32m::hline(
                &p,
                r.min.x + 1.0 + m.sep_inset,
                r.max.x - 1.0 - m.sep_inset,
                ir.min.y + ((h - 1.0) / 2.0).floor(),
                SEP,
            );
            continue;
        }
        let resp = ui.interact(
            ir,
            ui.scope_id().with(("wm_item", level, i)),
            egui::Sense::click(),
        );
        let hovered = pointer.is_some_and(|pp| ir.contains(pp) && ui.clip_rect().contains(pp));
        if hovered {
            st.hot[level] = Some(i);
            let open_now = st.path.get(level).copied();
            if open_now != Some(i) {
                match st.hover {
                    Some((l, k, t)) if l == level && k == i => {
                        if t.elapsed() >= SHOW_DELAY {
                            st.path.truncate(level);
                            if matches!(e, Entry::Sub { enabled: true, .. }) {
                                st.path.push(i);
                            }
                        } else {
                            ctx.request_repaint_after(SHOW_DELAY - t.elapsed());
                        }
                    }
                    _ => st.hover = Some((level, i, Instant::now())),
                }
            }
        }
        let open_sub = st.path.get(level) == Some(&i);
        let hot = st.hot[level] == Some(i) || open_sub;
        if hot
            && st.kb
            && ctx.input(|i| {
                [
                    egui::Key::ArrowUp,
                    egui::Key::ArrowDown,
                    egui::Key::Home,
                    egui::Key::End,
                ]
                .iter()
                .any(|key| i.key_pressed(*key))
            })
        {
            ui.scroll_to_rect(ir, None);
        }
        let (text, enabled, accel, checked, is_sub) = match e {
            Entry::Item {
                text,
                accel,
                enabled,
                checked,
                ..
            } => (text.as_str(), *enabled, accel.as_str(), *checked, false),
            Entry::Sub { text, enabled, .. } => (text.as_str(), *enabled, "", false, true),
            Entry::Sep => unreachable!(),
        };
        let bg = if hot { HOT } else { BG };
        if hot {
            let hr = Rect::from_min_max(
                Pos2::new(r.min.x + m.hot_inset + 1.0 + 1.0, ir.min.y),
                Pos2::new(r.max.x - m.hot_inset - 1.0 - 1.0, ir.max.y),
            );
            p.rect_filled(hr, (4.0 * s / 1.5).round(), HOT);
        }
        let fg = if enabled { win32m::TEXT } else { TEXT_DIS };
        let ty = ir.min.y + ((h - cell) / 2.0).floor();
        let label_width = (r.width() - m.text_x - m.right).max(0.0);
        let accel_width = wintext::width(&ctx, &face, accel);
        let show_accel = !accel.is_empty() && label_width > accel_width + m.gap;
        let text_width = label_width - if show_accel { accel_width + m.gap } else { 0.0 };
        let label = crate::menus::split_label(text).0;
        let shortened = wintext::width(&ctx, &face, &label) > text_width;
        let display = if shortened {
            wintext::ellipsize(&ctx, &face, &label, text_width).replace('&', "&&")
        } else {
            text.to_owned()
        };
        wintext::paint_aa(
            &ui.painter_at(ir.shrink2(Vec2::new(m.hot_inset + 4.0, 0.0))),
            &face,
            Pos2::new(r.min.x + m.text_x, ty),
            &display,
            fg,
            bg,
            if st.kb {
                wintext::Aa::PrefixShown
            } else {
                wintext::Aa::PrefixHidden
            },
        );
        if show_accel {
            wintext::paint_on(
                &ui.painter_at(ir.shrink2(Vec2::new(m.hot_inset + 4.0, 0.0))),
                &face,
                Pos2::new(r.max.x - m.right - accel_width, ty),
                accel,
                fg,
                bg,
            );
        }
        if checked {
            glyph(
                &p,
                &CHECK,
                r.min.x + (12.67 * s).round(),
                ir.min.y + (8.0 * s).round(),
                fg,
                bg,
            );
        }
        if is_sub {
            glyph(
                &p,
                &CHEVRON,
                r.max.x - (19.34 * s).round(),
                ir.min.y + (7.34 * s).round(),
                fg,
                bg,
            );
            if open_sub && ui.clip_rect().intersects(ir) {
                sub_rect = Some((i, ir));
            }
        }
        if resp.clicked() && enabled {
            match e {
                Entry::Item { id, .. } => clicked = Some(*id),
                Entry::Sub { .. } => {
                    st.path.truncate(level);
                    st.path.push(i);
                }
                Entry::Sep => {}
            }
        }
        if shortened {
            resp.on_hover_text(label);
        }
    }
    // Leaving the popup drops the hot item unless a submenu holds it.
    if !st.kb && pointer.is_none_or(|pp| !r.contains(pp)) && st.path.len() <= level {
        st.hot[level] = None;
    }
    (clicked, sub_rect)
}

/// Show a popup menu tree with its top-left at `pos` (viewport coords).
/// `Some(Some(id))` = an item was picked, `Some(None)` = close (outside
/// click / Escape), `None` = still open.
pub fn show(
    ctx: &egui::Context,
    g: &Geo,
    salt: impl std::hash::Hash + std::fmt::Debug,
    pos: Pos2,
    entries: &[Entry],
    st: &mut State,
    ignore_click_in: Option<Rect>,
) -> Option<Option<usize>> {
    let view = g.view;
    if let Some(id) = key_action(ctx, entries, st) {
        return Some(Some(id));
    }
    let mut rects: Vec<Rect> = Vec::new();
    let mut picked = None;
    let mut level_entries: &[Entry] = entries;
    let mut origin = pos;
    let id = egui::Id::unique(("wdm_winmenu", salt));
    for level in 0..8 {
        let natural_size = size(ctx, g, level_entries);
        let sz = natural_size.min(view.size());
        // TrackPopupMenu keeps the menu on screen: flip left/up.
        let mut o = origin;
        if o.x + sz.x > view.max.x {
            o.x = if level == 0 {
                (view.max.x - sz.x).max(view.min.x)
            } else {
                (rects[level - 1].min.x - sz.x + (2.0 * g.s).round()).max(view.min.x)
            };
        }
        if o.y + sz.y > view.max.y {
            o.y = (view.max.y - sz.y).max(view.min.y);
        }
        let rect = Rect::from_min_size(o, sz);
        rects.push(rect);
        let mut out = (None, None);
        egui::Area::new(id.with(level))
            .order(egui::Order::Tooltip)
            .fixed_pos(rect.min)
            .fade_in(false)
            .interactable(true)
            .show(ctx, |ui| {
                ui.set_min_size(sz);
                ui.set_max_size(sz);
                if natural_size.y > sz.y {
                    ui.spacing_mut().scroll = egui::style::ScrollStyle::solid();
                    egui::ScrollArea::vertical()
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            let body = Rect::from_min_size(
                                ui.max_rect().min,
                                Vec2::new(ui.available_width(), natural_size.y),
                            );
                            ui.set_min_height(natural_size.y);
                            out = paint_level(ui, g, body, level_entries, level, st);
                        });
                } else {
                    out = paint_level(ui, g, rect, level_entries, level, st);
                }
            });
        if out.0.is_some() {
            picked = out.0;
        }
        let Some((si, sr)) = out.1 else { break };
        let Some(Entry::Sub { children, .. }) = level_entries.get(si) else {
            break;
        };
        level_entries = children;
        // Submenus open beside the parent, top aligned with the item minus
        // the frame and padding.
        origin = Pos2::new(
            rect.max.x - (2.0 * g.s).round(),
            sr.min.y - 1.0 - (1.34 * g.s).round(),
        );
    }
    if let Some(id) = picked {
        return Some(Some(id));
    }
    let outside = ctx.input(|i| {
        i.pointer.any_pressed()
            && i.pointer.interact_pos().is_some_and(|pp| {
                !rects.iter().any(|r| r.contains(pp))
                    && !ignore_click_in.is_some_and(|r| r.contains(pp))
            })
    });
    if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
        return Some(None);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyboard_navigation_skips_disabled_rows_and_opens_submenus() {
        let item = |text: &str, enabled, id| Entry::Item {
            text: text.to_owned(),
            accel: String::new(),
            enabled,
            checked: false,
            id,
        };
        let entries = [
            item("&Disabled", false, 0),
            Entry::Sep,
            Entry::Sub {
                text: "&Queues".to_owned(),
                enabled: true,
                children: vec![item("&Start", true, 5)],
            },
            item("E&xit", true, 6),
        ];
        let ctx = egui::Context::default();
        let mut state = State::default();
        let mut send = |key| {
            let mut picked = None;
            let mut input = egui::RawInput::default();
            input.events.push(egui::Event::Key {
                key,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: Default::default(),
            });
            let mut output = ctx.run_ui(input, |ui| {
                picked = key_action(ui.ctx(), &entries, &mut state)
            });
            output.textures_delta.clear();
            (picked, state.hot.clone(), state.path.clone())
        };
        assert_eq!(send(egui::Key::ArrowDown), (None, vec![Some(2)], vec![]));
        assert_eq!(
            send(egui::Key::ArrowRight),
            (None, vec![Some(2), Some(0)], vec![2])
        );
        assert_eq!(send(egui::Key::Enter).0, Some(5));
        assert_eq!(send(egui::Key::ArrowLeft).2, Vec::<usize>::new());
        assert_eq!(send(egui::Key::X).0, Some(6));
    }
}
