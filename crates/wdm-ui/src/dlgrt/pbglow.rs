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

//! The progress bar's ripple choreography: the fill does not grow the
//! instant data says so. When progress arrives, a single bright crest
//! enters at the fill's left edge, travels right at whatever speed
//! crosses in CROSS seconds, and the moment it reaches the fill's right
//! edge the fill commits the pending growth — the wave visibly pushes
//! the bar forward. After committing, the crest dissipates in a short
//! fade and the bar sits dormant until the next increase. Continuous
//! progress coalesces: the commit always lands on the latest width, so
//! fast downloads never queue a backlog of ripples.

use eframe::egui::{self, Color32, Rect};

/// Ripple target: a luminous light green. Must contrast against the
/// fill in BOTH themes — the dark-mode output hook luminance-inverts
/// the flat fill (15,123,15 -> 83,191,83) but cannot touch this baked
/// texture. A light sheen reads on the dark fill and on the light fill.
const GLOW: [u8; 3] = [0x96, 0xF0, 0x96];
const AMP: f32 = 0.55;
/// Constant crossing time regardless of fill length, and the fade.
const CROSS: f64 = 0.7;
const FADE: f64 = 0.25;

const DORMANT: u8 = 0;
const RIPPLING: u8 = 1;
const FADING: u8 = 2;

/// Per-bar choreography state, kept in egui's temp data.
#[derive(Clone, Copy)]
pub(super) struct Choreo {
    /// The width currently on screen; lags the data width while a
    /// ripple is carrying the increase across the fill.
    pub committed: f32,
    state: u8,
    /// Phase clock: ripple start while RIPPLING, fade start while FADING.
    t0: f64,
    /// Ripple start and the fill width it was launched against — frozen
    /// at trigger time, because the commit widens the fill underneath
    /// the dissipating crest and the path must not bend when it does.
    ripple_t0: f64,
    ripple_fw: f32,
    init: bool,
}

impl Choreo {
    fn fresh(target: f32) -> Self {
        Choreo {
            committed: target,
            state: DORMANT,
            t0: 0.0,
            ripple_t0: 0.0,
            ripple_fw: target,
            init: true,
        }
    }
}

/// Crest centre at time `t` for a ripple started at `t0` crossing a
/// fill of `fw` px with crest half-width `sigma`: enters fully
/// offscreen left and reaches the right edge exactly at `t0 + CROSS`.
fn crest_x(t: f64, t0: f64, fw: f32, sigma: f32) -> f32 {
    let f = ((t - t0) / CROSS) as f32;
    -2.0 * sigma + (fw + 2.0 * sigma) * f
}

/// Advance the machine for this frame and return the fill width to
/// paint. `target` is the width the data asks for; `fw` the width the
/// bar can cross — the visible fill — so the crest arrives exactly at
/// the edge the user is watching.
fn advance(a: &mut Choreo, target: f32, fw: f32, sigma: f32, t: f64) -> f32 {
    let _ = fw;
    if target < a.committed - 0.5 {
        // Backward motion (restart/reset): snap, cancel the theatre.
        a.committed = target;
        a.state = DORMANT;
    }
    loop {
        match a.state {
            DORMANT => {
                if target > a.committed + 0.5 {
                    a.state = RIPPLING;
                    a.t0 = t;
                    a.ripple_t0 = t;
                    a.ripple_fw = a.committed;
                }
            }
            RIPPLING => {
                if crest_x(t, a.ripple_t0, a.ripple_fw, sigma) >= a.ripple_fw {
                    a.committed = target;
                    a.state = FADING;
                    a.t0 = t;
                }
            }
            FADING => {
                if t - a.t0 >= FADE {
                    a.state = DORMANT;
                    continue; // retrigger immediately if more arrived
                }
            }
            _ => a.state = DORMANT,
        }
        break;
    }
    a.committed
}

/// Amplitude scale for the travelling crest: full while rippling,
/// linearly decaying through the fade, zero when dormant.
fn amplitude(a: &Choreo, t: f64) -> f32 {
    match a.state {
        RIPPLING => 1.0,
        FADING => (1.0 - ((t - a.t0) / FADE) as f32).max(0.0),
        _ => 0.0,
    }
}

/// Frame driver called from the progress-control painter before the
/// fill is drawn: advances the state machine and reports the width the
/// fill may paint this frame. The overlay `paint` below then reads the
/// same state — one advancement per bar per frame.
pub(super) fn choreograph(ui: &egui::Ui, id: egui::Id, target_w: f32) -> f32 {
    let ctx = ui.ctx();
    // Reduced motion: progress commits at once and the crest never runs.
    let key = id.with("pb_choreo");
    if crate::motion::reduced(ctx) {
        ctx.data_mut(|d| d.remove::<Choreo>(key));
        return target_w;
    }
    let s = crate::theme::m(ctx);
    let sigma = 22.0 * s / 1.5;
    let t = ctx.input(|i| i.time);
    let mut a = ctx
        .data(|d| d.get_temp::<Choreo>(key))
        .unwrap_or(Choreo::fresh(target_w));
    if !a.init {
        a = Choreo::fresh(target_w);
    }
    let out = advance(&mut a, target_w, target_w, sigma, t);
    let active = a.state != DORMANT;
    ctx.data_mut(|d| d.insert_temp(key, a));
    if active {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64(1.0 / 60.0));
    }
    out
}

/// Paint the travelling crest over the fill. Dormant bars paint nothing
/// and schedule nothing — zero cost while progress is flat.
pub(super) fn paint(ui: &egui::Ui, id: egui::Id, inner: Rect, fill_w: f32) {
    if fill_w <= 2.0 {
        return;
    }
    let ctx = ui.ctx();
    let key = id.with("pb_choreo");
    let Some(a) = ctx.data(|d| d.get_temp::<Choreo>(key)) else {
        return;
    };
    let t = ctx.input(|i| i.time);
    let amp = amplitude(&a, t) * AMP;
    if amp <= 0.01 {
        return;
    }
    let s = crate::theme::m(ctx);
    let sigma = 22.0 * s / 1.5;
    // Always against the frozen launch geometry: while fading the
    // crest simply continues past the edge into the newly committed
    // growth, one continuous path.
    let cx = crest_x(t, a.ripple_t0, a.ripple_fw, sigma);
    let x0 = inner.min.x.round();
    let x1 = (inner.min.x + fill_w).round();
    let (y0, y1) = (inner.min.y.round(), inner.max.y.round());
    let (fw, fh) = ((x1 - x0) as i32, (y1 - y0) as i32);
    if fw <= 2 || fh <= 2 {
        return;
    }
    let mut img = egui::ColorImage::new(
        [fw as usize, fh as usize],
        vec![Color32::TRANSPARENT; (fw * fh) as usize],
    );
    for y in 0..fh {
        let vshape = 0.35
            + 0.65
                * (std::f32::consts::PI * (y as f32 + 0.5) / fh as f32)
                    .sin()
                    .powf(0.7);
        for x in 0..fw {
            let dx = (x as f32 - cx) / sigma;
            if dx.abs() > 2.5 {
                continue;
            }
            let al = amp * (-dx * dx).exp() * vshape;
            if al <= 0.004 {
                continue;
            }
            img[(x as usize, y as usize)] = Color32::from_rgba_premultiplied(
                (GLOW[0] as f32 * al) as u8,
                (GLOW[1] as f32 * al) as u8,
                (GLOW[2] as f32 * al) as u8,
                (al * 255.0) as u8,
            );
        }
    }
    let tkey = id.with("pb_glow_tex");
    let tex = match ctx.data(|d| d.get_temp::<egui::TextureHandle>(tkey)) {
        Some(mut tex) => {
            tex.set(img, egui::TextureOptions::NEAREST);
            tex
        }
        None => ctx.load_texture("pb-glow", img, egui::TextureOptions::NEAREST),
    };
    ctx.data_mut(|d| d.insert_temp(tkey, tex.clone()));
    ui.painter().image(
        tex.id(),
        Rect::from_min_size(egui::pos2(x0, y0), egui::vec2(fw as f32, fh as f32)),
        Rect::from_min_max(egui::pos2(0.0, 0.0), egui::pos2(1.0, 1.0)),
        Color32::WHITE,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Dormant while flat, a ripple fires on increase, growth commits
    /// exactly when the crest reaches the right edge, and further
    /// progress during the ripple coalesces into the same commit.
    #[test]
    fn ripple_carries_the_increase() {
        let (fw, sigma) = (200.0f32, 15.0f32);
        let mut a = Choreo::fresh(100.0);
        // Flat data: nothing happens.
        assert_eq!(advance(&mut a, 100.0, fw, sigma, 1.0), 100.0);
        assert_eq!(a.state, DORMANT);
        // Progress arrives: the ripple starts, the fill still waits.
        assert_eq!(advance(&mut a, 108.0, fw, sigma, 2.0), 100.0);
        assert_eq!(a.state, RIPPLING);
        // Mid-crossing the target moves again — no second ripple.
        assert_eq!(advance(&mut a, 113.0, fw, sigma, 2.3), 100.0);
        assert_eq!(a.state, RIPPLING);
        // Before the crest arrives the fill has still not grown.
        assert_eq!(advance(&mut a, 113.0, fw, sigma, 2.6), 100.0);
        // Crest reaches the right edge at t0 + CROSS: commit the latest.
        assert_eq!(advance(&mut a, 113.0, fw, sigma, 2.0 + CROSS + 0.001), 113.0);
        assert_eq!(a.state, FADING);
        // After the fade the machine is dormant again.
        advance(&mut a, 113.0, fw, sigma, 2.0 + CROSS + FADE + 0.01);
        assert_eq!(a.state, DORMANT);
        // And a backward jump snaps instantly without theatre.
        assert_eq!(advance(&mut a, 40.0, fw, sigma, 5.0), 40.0);
        assert_eq!(a.state, DORMANT);
    }

    /// With reduced motion on, growth commits in the same frame it is
    /// reported — no ripple wait, no crest state left behind.
    #[test]
    fn reduced_motion_never_holds_progress_back() {
        let ctx = egui::Context::default();
        let id = egui::Id::unique("wdm-pb-test-reduced-motion");
        let run = |ctx: &egui::Context, target: f32| {
            let mut width = 0.0;
            let mut full = ctx.run_ui(egui::RawInput::default(), |ui| {
                width = choreograph(ui, id, target);
            });
            full.textures_delta.clear();
            width
        };
        // Without the preference the fill waits for the crest, as designed.
        assert_eq!(run(&ctx, 16.0), 16.0);
        assert_eq!(run(&ctx, 64.0), 16.0);
        // Switching the preference on commits pending growth immediately.
        crate::motion::force_reduced(&ctx, true);
        assert_eq!(run(&ctx, 64.0), 64.0);
        // And no choreography state survives to paint a crest.
        assert!(ctx.data(|d| d.get_temp::<Choreo>(id.with("pb_choreo"))).is_none());
    }

    /// The crest reaches the fill's right edge exactly CROSS after the
    /// ripple starts, regardless of fill width.
    #[test]
    fn crest_arrives_at_cross_time() {
        for fw in [40.0f32, 200.0, 480.0] {
            let x = crest_x(CROSS, 0.0, fw, 15.0);
            assert!((x - fw).abs() < 0.01, "fw {fw}: crest at {x}");
        }
    }
}
