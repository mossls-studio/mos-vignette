// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! Pure-Rust rendering engine for `mos_暗角` / `mos_vignette` (S_Vignette replica).
//!
//! Strictly decoupled from protocol, JSON, I/O, and localization code so it can
//! be lifted cleanly into future EffectCraft native plug-in targets.

use std::thread;

/// Supported vignette compositing modes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlendMode {
    /// Linearly blends edges toward `color`.
    Normal,
    /// Multiplies edges by `color` for rich colored optical vignetting.
    Multiply,
    /// W3C Soft Light (HDR-continuous) for gentle filmic shading.
    SoftLight,
    /// True linear-light EV exposure gain (`2^(ev * mask)`), preserving HDR hue and saturation.
    ExposureDarken,
}

impl BlendMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Multiply,
            2 => Self::SoftLight,
            3 => Self::ExposureDarken,
            _ => Self::Normal,
        }
    }
}

/// Typed parameters for the vignette renderer.
#[derive(Clone, Copy, Debug)]
pub struct Params {
    /// Vignette opacity in `[0.0, 1.0]`.
    pub opacity: f32,
    /// Vignette radius fraction (0.0..=2.0; 1.0 reaches layer edge midpoints).
    pub radius: f32,
    /// Soft falloff fraction (0.01..=1.0).
    pub feather: f32,
    /// Superellipse roundness (0.0 = rectangle box, 0.5 = squircle, 1.0 = ellipse/circle).
    pub roundness: f32,
    /// Center position in buffer pixels (already aligned to `frame.origin` space).
    pub center: [f32; 2],
    /// Horizontal-to-vertical aspect ratio multiplier in `[0.2, 5.0]`.
    pub aspect_ratio: f32,
    /// Blending mode applied to the vignetted region.
    pub blend_mode: BlendMode,
    /// Vignette tint RGBA (RGB >= 0.0, A in `[0.0, 1.0]`).
    pub color: [f32; 4],
    /// Exposure shift in stops (EV) for `BlendMode::ExposureDarken`, in `[-6.0, 2.0]`.
    pub exposure_darken: f32,
    /// When true, inverts the matte so the center is affected instead of the edges.
    pub invert: bool,
    /// When true, leaves layer alpha unchanged; when false, composites vignette over transparent pixels.
    pub preserve_alpha: bool,
    /// Global wet/dry mix in `[0.0, 1.0]`. `0.0` is a bit-exact identity.
    pub mix: f32,
}

impl Default for Params {
    fn default() -> Self {
        Self {
            opacity: 0.75,
            radius: 0.75,
            feather: 0.45,
            roundness: 1.0,
            center: [0.0, 0.0],
            aspect_ratio: 1.0,
            blend_mode: BlendMode::Normal,
            color: [0.0, 0.0, 0.0, 1.0],
            exposure_darken: -2.0,
            invert: false,
            preserve_alpha: true,
            mix: 1.0,
        }
    }
}

/// Vignette modifies pixels in place without expanding layer bounds.
pub fn padding(_params: &Params, _scale: f64) -> u32 {
    0
}

#[inline]
fn sanitize(v: f32) -> f32 {
    if v.is_finite() {
        v
    } else {
        0.0
    }
}

#[inline]
fn smootherstep(t: f32) -> f32 {
    let x = t.clamp(0.0, 1.0);
    x * x * x * (x * (x * 6.0 - 15.0) + 10.0)
}

/// Overflow-safe superellipse (L_p norm) distance field from `(0, 0)`.
///
/// - `roundness = 1.0` -> Euclidean circle/ellipse (`p = 2`)
/// - `roundness = 0.5` -> classic squircle (`p = 4`)
/// - `roundness = 0.0` -> exact rectangle/box (`L_inf = max(|x|, |y|)`)
#[inline]
fn superellipse_dist(ax: f32, ay: f32, roundness: f32) -> f32 {
    let m = ax.max(ay);
    if m <= 0.0 {
        return 0.0;
    }
    let r = roundness.clamp(0.0, 1.0);
    if r >= 0.9999 {
        return ax.hypot(ay);
    }
    if r <= 0.001 {
        return m;
    }
    let p = (2.0 / r).min(64.0);
    // Factoring out m keeps mn in [0, 1], eliminating overflow even for huge coordinates and high p.
    let mn = ax.min(ay) / m;
    let norm = if (p - 4.0).abs() < 1e-3 {
        let mn2 = mn * mn;
        m * (1.0 + mn2 * mn2).sqrt().sqrt()
    } else {
        m * (1.0 + mn.powf(p)).powf(1.0 / p)
    };
    if r < 0.02 {
        let w = (r - 0.001) / (0.02 - 0.001);
        m + (norm - m) * w
    } else {
        norm
    }
}

/// HDR-continuous W3C Soft Light blend per channel.
#[inline]
fn soft_light_channel(base: f32, blend: f32) -> f32 {
    let hdr_excess = (base - 1.0).max(0.0);
    let b = base.clamp(0.0, 1.0);
    let s = blend.clamp(0.0, 1.0);
    let out = if s <= 0.5 {
        b - (1.0 - 2.0 * s) * b * (1.0 - b)
    } else {
        let d = if b <= 0.25 {
            ((16.0 * b - 12.0) * b + 4.0) * b
        } else {
            b.sqrt()
        };
        b + (2.0 * s - 1.0) * (d - b)
    };
    // Keeps s = 0.5 as exact identity across HDR values and remains C0 continuous at base = 1.0.
    out + hdr_excess * (0.5 + s)
}

/// Precomputed per-frame invariants shared by worker threads.
#[derive(Clone, Copy)]
struct FrameConfig {
    cx: f32,
    cy: f32,
    inv_rx: f32,
    inv_ry: f32,
    inner: f32,
    inv_span: f32,
    roundness: f32,
    opacity: f32,
    blend_mode: BlendMode,
    color_rgb: [f32; 3],
    color_a: f32,
    exposure_darken: f32,
    exp_alpha_factor: f32,
    invert: bool,
    preserve_alpha: bool,
    mix: f32,
}

#[inline]
fn shade_pixel(p: &mut [f32], x: usize, y: usize, cfg: &FrameConfig) {
    let nx = ((x as f32 + 0.5) - cfg.cx) * cfg.inv_rx;
    let ny = ((y as f32 + 0.5) - cfg.cy) * cfg.inv_ry;
    let dist = superellipse_dist(nx.abs(), ny.abs(), cfg.roundness);

    let mut mask = smootherstep((dist - cfg.inner) * cfg.inv_span);
    if cfg.invert {
        mask = 1.0 - mask;
    }

    let pr_in = sanitize(p[0]);
    let pg_in = sanitize(p[1]);
    let pb_in = sanitize(p[2]);
    let a_in = sanitize(p[3]).clamp(0.0, 1.0);

    let (sr, sg, sb) = if a_in > 1e-6 {
        (
            sanitize(pr_in / a_in),
            sanitize(pg_in / a_in),
            sanitize(pb_in / a_in),
        )
    } else {
        (0.0, 0.0, 0.0)
    };

    let (res_r, res_g, res_b, res_a) = match cfg.blend_mode {
        BlendMode::Normal => {
            let w = (mask * cfg.opacity * cfg.color_a).clamp(0.0, 1.0);
            let [cr, cg, cb] = cfg.color_rgb;
            let br = sr + (cr - sr) * w;
            let bg = sg + (cg - sg) * w;
            let bb = sb + (cb - sb) * w;
            if cfg.preserve_alpha {
                (br * a_in, bg * a_in, bb * a_in, a_in)
            } else {
                let tail = w * (1.0 - a_in);
                (
                    br * a_in + cr * tail,
                    bg * a_in + cg * tail,
                    bb * a_in + cb * tail,
                    (a_in + tail).clamp(0.0, 1.0),
                )
            }
        }
        BlendMode::Multiply => {
            let w = (mask * cfg.opacity * cfg.color_a).clamp(0.0, 1.0);
            let [cr, cg, cb] = cfg.color_rgb;
            let mr = sr.max(0.0) * cr;
            let mg = sg.max(0.0) * cg;
            let mb = sb.max(0.0) * cb;
            let br = sr + (mr - sr) * w;
            let bg = sg + (mg - sg) * w;
            let bb = sb + (mb - sb) * w;
            if cfg.preserve_alpha {
                (br * a_in, bg * a_in, bb * a_in, a_in)
            } else {
                let tail = w * (1.0 - a_in);
                (
                    br * a_in + cr * tail,
                    bg * a_in + cg * tail,
                    bb * a_in + cb * tail,
                    (a_in + tail).clamp(0.0, 1.0),
                )
            }
        }
        BlendMode::SoftLight => {
            let w = (mask * cfg.opacity * cfg.color_a).clamp(0.0, 1.0);
            let [cr, cg, cb] = cfg.color_rgb;
            let sl_r = soft_light_channel(sr, cr);
            let sl_g = soft_light_channel(sg, cg);
            let sl_b = soft_light_channel(sb, cb);
            let br = sr + (sl_r - sr) * w;
            let bg = sg + (sl_g - sg) * w;
            let bb = sb + (sl_b - sb) * w;
            if cfg.preserve_alpha {
                (br * a_in, bg * a_in, bb * a_in, a_in)
            } else {
                let tail = w * (1.0 - a_in);
                (
                    br * a_in + cr * tail,
                    bg * a_in + cg * tail,
                    bb * a_in + cb * tail,
                    (a_in + tail).clamp(0.0, 1.0),
                )
            }
        }
        BlendMode::ExposureDarken => {
            let w = (mask * cfg.opacity).clamp(0.0, 1.0);
            // Logarithmic EV interpolation yields uniform photographic stop falloff across the feather
            // while multiplying RGB by a single scalar to preserve HDR hue and saturation exactly.
            let gain = sanitize(2.0f32.powf(cfg.exposure_darken * w)).max(0.0);
            let br = sr * gain;
            let bg = sg * gain;
            let bb = sb * gain;
            if cfg.preserve_alpha {
                (br * a_in, bg * a_in, bb * a_in, a_in)
            } else {
                let a_fg = (w * cfg.exp_alpha_factor).clamp(0.0, 1.0);
                let a_out = (a_in + a_fg * (1.0 - a_in)).clamp(0.0, 1.0);
                (br * a_in, bg * a_in, bb * a_in, a_out)
            }
        }
    };

    let m = cfg.mix;
    p[0] = sanitize(pr_in + (res_r - pr_in) * m);
    p[1] = sanitize(pg_in + (res_g - pg_in) * m);
    p[2] = sanitize(pb_in + (res_b - pb_in) * m);
    p[3] = sanitize(a_in + (res_a - a_in) * m).clamp(0.0, 1.0);
}

/// Applies the vignette effect in place to a premultiplied RGBA `f32` buffer.
pub fn render(
    px: &mut [f32],
    w: usize,
    h: usize,
    origin: [f64; 2],
    layer_size: [f64; 2],
    scale: f64,
    params: &Params,
) -> Result<(), String> {
    if w == 0 || h == 0 {
        return Ok(());
    }
    let expected = w
        .checked_mul(h)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "frame buffer size overflow".to_string())?;
    if px.len() < expected {
        return Err(format!(
            "frame buffer too small: got {} floats, need {expected}",
            px.len()
        ));
    }

    let mix = sanitize(params.mix).clamp(0.0, 1.0);
    // Bit-exact identity at mix = 0.
    if mix <= 0.0 {
        return Ok(());
    }
    let opacity = sanitize(params.opacity).clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return Ok(());
    }

    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let lw = if layer_size[0].is_finite() && layer_size[0] > 0.0 {
        layer_size[0] * s
    } else {
        w as f64
    };
    let lh = if layer_size[1].is_finite() && layer_size[1] > 0.0 {
        layer_size[1] * s
    } else {
        h as f64
    };

    let half_w = (lw * 0.5).max(0.5) as f32;
    let half_h = (lh * 0.5).max(0.5) as f32;
    let aspect = sanitize(params.aspect_ratio).clamp(0.2, 5.0);

    let ox = if origin[0].is_finite() {
        origin[0] as f32
    } else {
        0.0
    };
    let oy = if origin[1].is_finite() {
        origin[1] as f32
    } else {
        0.0
    };
    let cx = if params.center[0].is_finite() {
        params.center[0]
    } else {
        ox + half_w
    };
    let cy = if params.center[1].is_finite() {
        params.center[1]
    } else {
        oy + half_h
    };

    let rad = sanitize(params.radius).clamp(0.0, 2.0);
    let fth = sanitize(params.feather).clamp(0.01, 1.0);
    let inner = (rad * (1.0 - fth * 0.65)).max(0.0);
    let outer = (rad + fth * 0.85).max(inner + 1e-4);

    let ev = sanitize(params.exposure_darken).clamp(-6.0, 2.0);
    let exp_alpha_factor = if ev < 0.0 {
        (1.0 - 2.0f32.powf(ev)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    let cfg = FrameConfig {
        cx,
        cy,
        inv_rx: 1.0 / (half_w * aspect).max(0.5),
        inv_ry: 1.0 / half_h.max(0.5),
        inner,
        inv_span: 1.0 / (outer - inner),
        roundness: sanitize(params.roundness).clamp(0.0, 1.0),
        opacity,
        blend_mode: params.blend_mode,
        color_rgb: [
            sanitize(params.color[0]).max(0.0),
            sanitize(params.color[1]).max(0.0),
            sanitize(params.color[2]).max(0.0),
        ],
        color_a: sanitize(params.color[3]).clamp(0.0, 1.0),
        exposure_darken: ev,
        exp_alpha_factor,
        invert: params.invert,
        preserve_alpha: params.preserve_alpha,
        mix,
    };

    let buf = &mut px[..expected];
    let row_stride = w * 4;
    let threads = thread::available_parallelism()
        .map(|t| t.get())
        .unwrap_or(1)
        .min(h)
        .max(1);

    if threads == 1 || expected < 16_384 {
        for y in 0..h {
            let row = &mut buf[y * row_stride..(y + 1) * row_stride];
            for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                shade_pixel(pixel, x, y, &cfg);
            }
        }
        return Ok(());
    }

    let chunk_rows = h.div_ceil(threads);
    thread::scope(|scope| {
        for (ci, chunk) in buf.chunks_mut(chunk_rows * row_stride).enumerate() {
            let y_start = ci * chunk_rows;
            scope.spawn(move || {
                for (ry, row) in chunk.chunks_exact_mut(row_stride).enumerate() {
                    let y = y_start + ry;
                    for (x, pixel) in row.chunks_exact_mut(4).enumerate() {
                        shade_pixel(pixel, x, y, &cfg);
                    }
                }
            });
        }
    });

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn solid_buf(w: usize, h: usize, rgba: [f32; 4]) -> Vec<f32> {
        let mut buf = Vec::with_capacity(w * h * 4);
        for _ in 0..(w * h) {
            buf.extend_from_slice(&rgba);
        }
        buf
    }

    fn px_at(buf: &[f32], w: usize, x: usize, y: usize) -> [f32; 4] {
        let i = (y * w + x) * 4;
        [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
    }

    #[test]
    fn mix_zero_is_bit_exact_identity() {
        let mut buf = vec![0.123456, 0.789, 2.5, 0.65, f32::NAN, f32::INFINITY, -0.1, 1.0];
        let before: Vec<u32> = buf.iter().map(|v| v.to_bits()).collect();
        let params = Params {
            mix: 0.0,
            ..Params::default()
        };
        render(&mut buf, 2, 1, [0.0, 0.0], [2.0, 1.0], 1.0, &params).unwrap();
        let after: Vec<u32> = buf.iter().map(|v| v.to_bits()).collect();
        assert_eq!(before, after);
    }

    #[test]
    fn normal_mode_keeps_center_and_tints_corners() {
        let (w, h) = (101, 101);
        let mut buf = solid_buf(w, h, [0.8, 0.8, 0.8, 1.0]);
        let params = Params {
            opacity: 1.0,
            radius: 0.75,
            feather: 0.45,
            roundness: 1.0,
            center: [50.5, 50.5],
            blend_mode: BlendMode::Normal,
            color: [0.2, 0.0, 0.4, 1.0],
            ..Params::default()
        };
        render(&mut buf, w, h, [0.0, 0.0], [w as f64, h as f64], 1.0, &params).unwrap();

        let center = px_at(&buf, w, 50, 50);
        let corner = px_at(&buf, w, 0, 0);
        assert!((center[0] - 0.8).abs() < 1e-5);
        assert!((center[1] - 0.8).abs() < 1e-5);
        assert!((center[2] - 0.8).abs() < 1e-5);
        assert!((corner[0] - 0.2).abs() < 1e-5);
        assert!(corner[1].abs() < 1e-5);
        assert!((corner[2] - 0.4).abs() < 1e-5);
    }

    #[test]
    fn roundness_distinguishes_box_squircle_and_circle() {
        let (w, h) = (100, 100);
        let run = |roundness| {
            let mut buf = solid_buf(w, h, [1.0, 1.0, 1.0, 1.0]);
            let params = Params {
                opacity: 1.0,
                radius: 0.90,
                feather: 0.15,
                roundness,
                center: [50.0, 50.0],
                color: [0.0, 0.0, 0.0, 1.0],
                ..Params::default()
            };
            render(&mut buf, w, h, [0.0, 0.0], [100.0, 100.0], 1.0, &params).unwrap();
            // Point at normalized ~(|0.75|, |0.75|):
            //   box d=0.75 (bright), squircle d=0.892 (partial), circle d=1.06 (dark)
            px_at(&buf, w, 87, 87)[0]
        };

        let box_v = run(0.0);
        let squircle_v = run(0.5);
        let circle_v = run(1.0);
        assert!(box_v > 0.95, "expected bright box corner, got {box_v}");
        assert!(squircle_v < box_v && squircle_v > circle_v, "order failed: {box_v} > {squircle_v} > {circle_v}");
        assert!(circle_v < 0.05, "expected dark circle corner, got {circle_v}");
    }

    #[test]
    fn exposure_darken_preserves_hdr_hue_and_saturation() {
        let (w, h) = (64, 64);
        let hdr = [4.0, 1.0, 0.5, 1.0];
        let mut buf = solid_buf(w, h, hdr);
        let params = Params {
            opacity: 1.0,
            radius: 0.4,
            feather: 0.2,
            center: [32.0, 32.0],
            blend_mode: BlendMode::ExposureDarken,
            exposure_darken: -2.0, // exact 0.25x gain at full mask
            ..Params::default()
        };
        render(&mut buf, w, h, [0.0, 0.0], [64.0, 64.0], 1.0, &params).unwrap();

        let center = px_at(&buf, w, 32, 32);
        let corner = px_at(&buf, w, 0, 0);
        assert!((center[0] - 4.0).abs() < 1e-4);
        assert!((corner[0] - 1.0).abs() < 1e-4);
        assert!((corner[1] - 0.25).abs() < 1e-4);
        assert!((corner[2] - 0.125).abs() < 1e-4);
        // Exact channel ratios preserved:
        assert!((corner[0] / corner[1] - 4.0).abs() < 1e-4);
        assert!((corner[1] / corner[2] - 2.0).abs() < 1e-4);
    }

    #[test]
    fn soft_light_neutral_gray_is_identity_even_in_hdr() {
        let (w, h) = (32, 32);
        let hdr = [2.2, 0.5, 0.15, 1.0];
        let mut buf = solid_buf(w, h, hdr);
        let params = Params {
            opacity: 1.0,
            radius: 0.3,
            feather: 0.2,
            center: [16.0, 16.0],
            blend_mode: BlendMode::SoftLight,
            color: [0.5, 0.5, 0.5, 1.0],
            ..Params::default()
        };
        render(&mut buf, w, h, [0.0, 0.0], [32.0, 32.0], 1.0, &params).unwrap();
        let corner = px_at(&buf, w, 0, 0);
        assert!((corner[0] - hdr[0]).abs() < 1e-5);
        assert!((corner[1] - hdr[1]).abs() < 1e-5);
        assert!((corner[2] - hdr[2]).abs() < 1e-5);
    }

    #[test]
    fn multiply_mode_scales_hdr_linearly() {
        let (w, h) = (32, 32);
        let mut buf = solid_buf(w, h, [2.0, 1.5, 0.5, 1.0]);
        let params = Params {
            opacity: 1.0,
            radius: 0.3,
            feather: 0.2,
            center: [16.0, 16.0],
            blend_mode: BlendMode::Multiply,
            color: [0.5, 0.2, 1.0, 1.0],
            ..Params::default()
        };
        render(&mut buf, w, h, [0.0, 0.0], [32.0, 32.0], 1.0, &params).unwrap();
        let corner = px_at(&buf, w, 0, 0);
        assert!((corner[0] - 1.0).abs() < 1e-5);
        assert!((corner[1] - 0.3).abs() < 1e-5);
        assert!((corner[2] - 0.5).abs() < 1e-5);
    }

    #[test]
    fn invert_and_preserve_alpha_behavior() {
        let (w, h) = (64, 64);
        // Invert swaps center vs corner.
        let mut buf = solid_buf(w, h, [1.0, 1.0, 1.0, 1.0]);
        let inv = Params {
            opacity: 1.0,
            radius: 0.5,
            feather: 0.2,
            center: [32.0, 32.0],
            invert: true,
            color: [0.0, 0.0, 0.0, 1.0],
            ..Params::default()
        };
        render(&mut buf, w, h, [0.0, 0.0], [64.0, 64.0], 1.0, &inv).unwrap();
        assert!(px_at(&buf, w, 32, 32)[0] < 1e-4);
        assert!(px_at(&buf, w, 0, 0)[0] > 0.999);

        // Preserve alpha = true keeps transparent corners transparent.
        let mut t1 = solid_buf(w, h, [0.0, 0.0, 0.0, 0.0]);
        let keep = Params {
            opacity: 0.8,
            radius: 0.5,
            feather: 0.2,
            center: [32.0, 32.0],
            color: [0.4, 0.1, 0.2, 1.0],
            preserve_alpha: true,
            ..Params::default()
        };
        render(&mut t1, w, h, [0.0, 0.0], [64.0, 64.0], 1.0, &keep).unwrap();
        assert_eq!(px_at(&t1, w, 0, 0), [0.0, 0.0, 0.0, 0.0]);

        // Preserve alpha = false fills transparent corners with premultiplied vignette.
        let mut t2 = solid_buf(w, h, [0.0, 0.0, 0.0, 0.0]);
        let fill = Params {
            preserve_alpha: false,
            ..keep
        };
        render(&mut t2, w, h, [0.0, 0.0], [64.0, 64.0], 1.0, &fill).unwrap();
        let c = px_at(&t2, w, 0, 0);
        assert!((c[3] - 0.8).abs() < 1e-5);
        assert!((c[0] - 0.32).abs() < 1e-5);
        assert!((c[1] - 0.08).abs() < 1e-5);
        assert!((c[2] - 0.16).abs() < 1e-5);
    }

    #[test]
    fn scale_and_aspect_ratio_and_center_offset() {
        // Half-scale render must match full-scale fractional positions.
        let mut full = solid_buf(100, 60, [1.0, 1.0, 1.0, 1.0]);
        let mut half = solid_buf(50, 30, [1.0, 1.0, 1.0, 1.0]);
        let p_full = Params {
            center: [30.0, 20.0],
            aspect_ratio: 2.0,
            ..Params::default()
        };
        let p_half = Params {
            center: [15.0, 10.0],
            aspect_ratio: 2.0,
            ..Params::default()
        };
        render(&mut full, 100, 60, [0.0, 0.0], [100.0, 60.0], 1.0, &p_full).unwrap();
        render(&mut half, 50, 30, [0.0, 0.0], [100.0, 60.0], 0.5, &p_half).unwrap();
        let f_edge = px_at(&full, 100, 99, 20)[0];
        let h_edge = px_at(&half, 50, 49, 10)[0];
        assert!((f_edge - h_edge).abs() < 0.03, "full={f_edge} half={h_edge}");

        // Wide aspect ratio keeps horizontal edges brighter than vertical edges (same fractional dist).
        let mut sq = solid_buf(100, 100, [1.0, 1.0, 1.0, 1.0]);
        let wide = Params {
            opacity: 1.0,
            radius: 0.75,
            feather: 0.45,
            center: [50.0, 50.0],
            aspect_ratio: 2.0,
            ..Params::default()
        };
        render(&mut sq, 100, 100, [0.0, 0.0], [100.0, 100.0], 1.0, &wide).unwrap();
        let right = px_at(&sq, 100, 99, 50)[0];
        let bottom = px_at(&sq, 100, 50, 99)[0];
        assert!(right > bottom + 0.5, "right={right} bottom={bottom}");
    }

    #[test]
    fn sanitizes_nan_inf_and_negative_alpha() {
        let mut buf = vec![
            f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 1.0,
            1.0, 2.0, 3.0, f32::NAN,
            0.5, 0.5, 0.5, -0.5,
            0.5, 0.5, 0.5, 2.0,
        ];
        for mode in [
            BlendMode::Normal,
            BlendMode::Multiply,
            BlendMode::SoftLight,
            BlendMode::ExposureDarken,
        ] {
            let mut copy = buf.clone();
            let params = Params {
                blend_mode: mode,
                radius: 0.0,
                feather: 0.2,
                opacity: 1.0,
                color: [f32::NAN, 0.3, f32::INFINITY, 1.0],
                exposure_darken: -2.0,
                preserve_alpha: false,
                ..Params::default()
            };
            render(&mut copy, 2, 2, [0.0, 0.0], [2.0, 2.0], 1.0, &params).unwrap();
            for v in copy {
                assert!(v.is_finite(), "non-finite output in {mode:?}: {v}");
            }
        }
        // Also ensure empty/undersized buffers behave safely.
        assert!(render(&mut [], 0, 0, [0.0, 0.0], [0.0, 0.0], 1.0, &Params::default()).is_ok());
        assert!(render(&mut buf[..4], 2, 2, [0.0, 0.0], [2.0, 2.0], 1.0, &Params::default()).is_err());
    }
}
