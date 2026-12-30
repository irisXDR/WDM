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

//! Shell icons at their exact device size.
//!
//! The Win32 shell scales every toolbar/tree/list PNG with WIC's cubic
//! filter straight to the image-list size and blits it 1:1. Letting the GPU
//! minify a 48px texture into a 36px quad is visibly softer and differently
//! placed, so the same resample happens here on the CPU: premultiplied
//! RGBA, a 4x4 Catmull-Rom kernel at the mapped pixel centres, one texture
//! per device size, painted texel-aligned with NEAREST sampling. Filtering
//! and texture uploads use premultiplied RGBA throughout.
//!
//! Disabled toolbar images: comctl32 greys them itself. Fitted against the
//! live shell, the grey level is `0.1563 R + 0.5102 G + 0.1044 B + 20.6`
//! (opaque pixels, +/-1.5 levels), alpha unchanged.

use eframe::egui::{self, Color32, ImageSource, Pos2, Rect, TextureHandle, Vec2};
use std::collections::HashMap;

fn cubic(t: f32) -> f32 {
    // Catmull-Rom (a = -0.5).
    let a = -0.5f32;
    let t = t.abs();
    if t <= 1.0 {
        (a + 2.0) * t * t * t - (a + 3.0) * t * t + 1.0
    } else if t < 2.0 {
        a * t * t * t - 5.0 * a * t * t + 8.0 * a * t - 4.0 * a
    } else {
        0.0
    }
}

/// WIC-cubic resample of straight RGBA8 to `n`x`n`, returned premultiplied
/// (what the image list holds after `as_bitmap`).
pub fn resample_premul(src: &image::RgbaImage, n: u32) -> Vec<[f32; 4]> {
    let (w, h) = src.dimensions();
    let pm: Vec<[f32; 4]> = src
        .pixels()
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            [
                p[0] as f32 / 255.0 * a,
                p[1] as f32 / 255.0 * a,
                p[2] as f32 / 255.0 * a,
                a,
            ]
        })
        .collect();
    let at = |x: i64, y: i64| -> [f32; 4] {
        let x = x.clamp(0, w as i64 - 1) as u32;
        let y = y.clamp(0, h as i64 - 1) as u32;
        pm[(y * w + x) as usize]
    };
    let (sx, sy) = (w as f32 / n as f32, h as f32 / n as f32);
    let mut out = Vec::with_capacity((n * n) as usize);
    for oy in 0..n {
        let fy = (oy as f32 + 0.5) * sy - 0.5;
        let iy = fy.floor() as i64;
        for ox in 0..n {
            let fx = (ox as f32 + 0.5) * sx - 0.5;
            let ix = fx.floor() as i64;
            let mut acc = [0f32; 4];
            let mut wsum = 0f32;
            for j in (iy - 1)..=(iy + 2) {
                let wy = cubic(fy - j as f32);
                for i in (ix - 1)..=(ix + 2) {
                    let wgt = cubic(fx - i as f32) * wy;
                    let p = at(i, j);
                    for k in 0..4 {
                        acc[k] += p[k] * wgt;
                    }
                    wsum += wgt;
                }
            }
            let a = (acc[3] / wsum).clamp(0.0, 1.0);
            let mut px = [0f32; 4];
            for k in 0..3 {
                px[k] = (acc[k] / wsum).clamp(0.0, a);
            }
            px[3] = a;
            out.push(px);
        }
    }
    out
}

/// comctl32's synthesized disabled image (see module docs).
fn gray_premul(p: [f32; 4]) -> [f32; 4] {
    let a = p[3];
    if a <= 0.0 {
        return [0.0; 4];
    }
    let (r, g, b) = (p[0] / a * 255.0, p[1] / a * 255.0, p[2] / a * 255.0);
    let l = ((0.1563 * r + 0.5102 * g + 0.1044 * b + 20.63) / 255.0).clamp(0.0, 1.0);
    [l * a, l * a, l * a, a]
}

/// Image-list draw mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mode {
    Normal,
    /// comctl32's synthesized grayed image.
    Disabled,
    /// ILD_BLEND: `pct`% of `rgb` mixed into the image (ILD_SELECTED = 50%
    /// COLOR_HIGHLIGHT on a focused selection, ILD_BLEND25 = 25% unfocused).
    Blend([u8; 3], u8),
}

type IconTextures = HashMap<(u32, Mode), TextureHandle>;

fn texture_source(uri: &str) -> egui::Id {
    egui::Id::unique(("wdm_icon", uri))
}

pub(crate) fn forget(ctx: &egui::Context, source: &ImageSource<'_>) {
    if let ImageSource::Bytes { uri, .. } = source {
        ctx.data_mut(|d| d.remove::<IconTextures>(texture_source(uri)));
    }
}

/// ILD_BLENDxx on a premultiplied pixel: the straight colour moves `k` of
/// the way to `rgb`; alpha unchanged.
fn blend_premul(p: [f32; 4], rgb: [u8; 3], k: f32) -> [f32; 4] {
    let a = p[3];
    if a <= 0.0 {
        return [0.0; 4];
    }
    let mut o = [0f32; 4];
    for i in 0..3 {
        let c = p[i] / a;
        o[i] = (c * (1.0 - k) + rgb[i] as f32 / 255.0 * k) * a;
    }
    o[3] = a;
    o
}
/// The `px`-sized texture of an embedded icon (`disabled` = comctl32's
/// greyed variant). `None` for non-byte sources or undecodable data.
pub fn tex(
    ctx: &egui::Context,
    src: &ImageSource<'static>,
    px: u32,
    disabled: bool,
) -> Option<TextureHandle> {
    tex_mode(
        ctx,
        src,
        px,
        if disabled {
            Mode::Disabled
        } else {
            Mode::Normal
        },
    )
}

pub fn tex_mode(
    ctx: &egui::Context,
    src: &ImageSource<'static>,
    px: u32,
    mode: Mode,
) -> Option<TextureHandle> {
    let ImageSource::Bytes { uri, bytes } = src else {
        return None;
    };
    let key = texture_source(uri);
    if let Some(t) = ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<IconTextures>(key)
            .get(&(px, mode))
            .cloned()
    }) {
        return Some(t);
    }
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let px_n = px.max(1);
    let data = resample_premul(&img, px_n);
    let pixels: Vec<Color32> = data
        .into_iter()
        .map(|p| {
            let p = match mode {
                Mode::Normal => p,
                Mode::Disabled => gray_premul(p),
                Mode::Blend(rgb, pct) => blend_premul(p, rgb, pct as f32 / 100.0),
            };
            premul_color(p)
        })
        .collect();
    let tex = ctx.load_texture(
        format!("{uri}@{px}{mode:?}"),
        egui::ColorImage::new([px_n as usize, px_n as usize], pixels),
        egui::TextureOptions::NEAREST,
    );
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<IconTextures>(key)
            .insert((px, mode), tex.clone());
    });
    Some(tex)
}

/// One frame of an .ico by size — rebuilt as a single-entry .ico so
/// `image`'s ICO decoder (which always picks the largest) decodes it.
pub fn ico_frame(ico: &[u8], size: u32) -> Option<image::DynamicImage> {
    let n = u16::from_le_bytes([*ico.get(4)?, *ico.get(5)?]) as usize;
    for i in 0..n {
        let e = ico.get(6 + i * 16..6 + i * 16 + 16)?;
        let w = if e[0] == 0 { 256 } else { e[0] as u32 };
        if w != size {
            continue;
        }
        let len = u32::from_le_bytes([e[8], e[9], e[10], e[11]]) as usize;
        let off = u32::from_le_bytes([e[12], e[13], e[14], e[15]]) as usize;
        let data = ico.get(off..off + len)?;
        let mut one = Vec::with_capacity(22 + len);
        one.extend_from_slice(&[0, 0, 1, 0, 1, 0]);
        one.extend_from_slice(&e[..12]);
        one.extend_from_slice(&22u32.to_le_bytes());
        one.extend_from_slice(data);
        return image::load_from_memory_with_format(&one, image::ImageFormat::Ico).ok();
    }
    None
}

/// Frame sizes present in an .ico directory.
pub fn ico_sizes(ico: &[u8]) -> Vec<u32> {
    let n = ico
        .get(4..6)
        .map(|b| u16::from_le_bytes([b[0], b[1]]) as usize)
        .unwrap_or(0);
    (0..n)
        .filter_map(|i| {
            ico.get(6 + i * 16)
                .map(|&w| if w == 0 { 256 } else { w as u32 })
        })
        .collect()
}

/// Bilinear with corner-aligned sampling (output pixel `o` reads source
/// `o * (S-1)/(n-1)`), in premultiplied space: the scaler a dialog
/// SS_ICON static's LoadImage/CopyImage goes through.
pub fn bilinear_corner_premul(src: &image::RgbaImage, n: u32) -> Vec<[f32; 4]> {
    let (w, h) = src.dimensions();
    let pm: Vec<[f32; 4]> = src
        .pixels()
        .map(|p| {
            let a = p[3] as f32 / 255.0;
            [
                p[0] as f32 / 255.0 * a,
                p[1] as f32 / 255.0 * a,
                p[2] as f32 / 255.0 * a,
                a,
            ]
        })
        .collect();
    let at = |x: i64, y: i64| -> [f32; 4] {
        let x = x.clamp(0, w as i64 - 1) as u32;
        let y = y.clamp(0, h as i64 - 1) as u32;
        pm[(y * w + x) as usize]
    };
    let n = n.max(1);
    let sx = if n > 1 {
        (w as f32 - 1.0) / (n as f32 - 1.0)
    } else {
        0.0
    };
    let sy = if n > 1 {
        (h as f32 - 1.0) / (n as f32 - 1.0)
    } else {
        0.0
    };
    let mut out = Vec::with_capacity((n * n) as usize);
    for oy in 0..n {
        let fy = oy as f32 * sy;
        let y0 = fy.floor() as i64;
        let ty = fy - y0 as f32;
        for ox in 0..n {
            let fx = ox as f32 * sx;
            let x0 = fx.floor() as i64;
            let tx = fx - x0 as f32;
            let mut acc = [0f32; 4];
            for (yy, wy) in [(y0, 1.0 - ty), (y0 + 1, ty)] {
                for (xx, wx) in [(x0, 1.0 - tx), (x0 + 1, tx)] {
                    let p = at(xx, yy);
                    for k in 0..4 {
                        acc[k] += wx * wy * p[k];
                    }
                }
            }
            out.push(acc);
        }
    }
    out
}

fn premul_color(rgba: [f32; 4]) -> Color32 {
    let [r, g, b, a] = rgba.map(|c| (c * 255.0).round() as u8);
    Color32::from_rgba_premultiplied(r, g, b, a)
}

/// An SS_ICON static's image at `n`x`n` device px: `ico`'s `frame`
/// resampled in premultiplied space to preserve translucent edges.
pub(crate) fn static_icon(
    ctx: &egui::Context,
    key: &str,
    ico: &[u8],
    frame: u32,
    n: u32,
) -> Option<TextureHandle> {
    let img = ico_frame(ico, frame)?.to_rgba8();
    let pixels: Vec<Color32> = bilinear_corner_premul(&img, n)
        .into_iter()
        .map(premul_color)
        .collect();
    Some(ctx.load_texture(
        format!("static_icon_{key}_{frame}_{n}"),
        egui::ColorImage::new([n as usize, n as usize], pixels),
        egui::TextureOptions::NEAREST,
    ))
}

/// Blit an icon 1:1 with its top-left at `pos`, snapped to pixels.
pub fn paint(
    painter: &egui::Painter,
    src: &ImageSource<'static>,
    pos: Pos2,
    px: u32,
    disabled: bool,
) {
    paint_mode(
        painter,
        src,
        pos,
        px,
        if disabled {
            Mode::Disabled
        } else {
            Mode::Normal
        },
    )
}

pub fn paint_mode(
    painter: &egui::Painter,
    src: &ImageSource<'static>,
    pos: Pos2,
    px: u32,
    mode: Mode,
) {
    if let Some(t) = tex_mode(painter.ctx(), src, px, mode) {
        let r = Rect::from_min_size(
            Pos2::new(pos.x.round(), pos.y.round()),
            Vec2::splat(px as f32),
        );
        painter.image(
            t.id(),
            r,
            Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
            Color32::WHITE,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn forgetting_an_icon_frees_all_sizes_and_modes() {
        let ctx = egui::Context::default();
        let image = egui::include_image!("../../../res/icons/add.png");
        let mut old_ids = Vec::new();
        let mut out = ctx.run_ui(Default::default(), |ui| {
            for (size, disabled) in [(24, false), (36, true), (48, false)] {
                old_ids.push(tex(ui.ctx(), &image, size, disabled).unwrap().id());
            }
            forget(ui.ctx(), &image);
            let new = tex(ui.ctx(), &image, 24, false).unwrap().id();
            assert!(!old_ids.contains(&new));
        });
        assert!(old_ids
            .iter()
            .all(|id| out.textures_delta.free.contains(id)));
        out.textures_delta.clear();
    }

    #[test]
    fn translucent_edges_keep_resampled_color() {
        assert_eq!(
            premul_color([0.5, 0.25, 0.0, 0.5]).to_array(),
            [128, 64, 0, 128]
        );
    }

    #[test]
    fn resample_preserves_opaque_flat_color() {
        let mut img = image::RgbaImage::new(48, 48);
        for p in img.pixels_mut() {
            *p = image::Rgba([30, 136, 229, 255]);
        }
        let out = resample_premul(&img, 36);
        assert_eq!(out.len(), 36 * 36);
        for p in out {
            assert!((p[3] - 1.0).abs() < 1e-4);
            assert!((p[2] * 255.0 - 229.0).abs() < 0.5);
        }
    }

    #[test]
    fn disabled_gray_matches_fit() {
        // Measured on the live shell: #1E88E5 → 119, #E53935 → 91.
        let blue = gray_premul([30.0 / 255.0, 136.0 / 255.0, 229.0 / 255.0, 1.0]);
        let red = gray_premul([229.0 / 255.0, 57.0 / 255.0, 53.0 / 255.0, 1.0]);
        assert!((blue[0] * 255.0 - 119.0).abs() < 2.5, "{}", blue[0] * 255.0);
        assert!((red[0] * 255.0 - 91.0).abs() < 2.5, "{}", red[0] * 255.0);
    }
}
