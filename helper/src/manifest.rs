// SPDX-License-Identifier: Apache-2.0
// Copyright (C) 2026 MOSSLS

//! EffectCraft API 2 manifest and flat-parameter parser for `mos.vignette`.

use crate::engine::{self, BlendMode, Params};
use serde_json::{json, Value};

pub const EFFECT_ID: &str = "mos.vignette";

// Flat parameter indices (16 f64 values total)
pub const I_OPACITY: usize = 0;
pub const I_RADIUS: usize = 1;
pub const I_FEATHER: usize = 2;
pub const I_ROUNDNESS: usize = 3;

pub const I_CENTER_X: usize = 4;
pub const I_CENTER_Y: usize = 5;
pub const I_ASPECT_RATIO: usize = 6;

pub const I_BLEND_MODE: usize = 7;
pub const I_COLOR_R: usize = 8;
pub const I_COLOR_G: usize = 9;
pub const I_COLOR_B: usize = 10;
pub const I_COLOR_A: usize = 11;
pub const I_EXPOSURE_DARKEN: usize = 12;
pub const I_INVERT: usize = 13;

pub const I_PRESERVE_ALPHA: usize = 14;
pub const I_MIX: usize = 15;

pub fn manifest() -> Value {
    json!({
        "api": 2,
        "id": EFFECT_ID,
        "name": "mos_暗角",
        "category": "MOS 风格化",
        "version": "1.0.0",
        "author": "MOSSLS",
        "description": "复刻 S_Vignette 的风格化光学暗角：超椭圆圆度调节（圆角矩形到正圆/椭圆）、半径、羽化、宽高比、偏心位置、正常/正片叠底/柔光/真实线性曝光压暗（保护 HDR 色相饱和度）与反相聚光框。",
        "params": [
            // Shape (形态)
            {"id": "opacity", "name": "不透明度 %", "type": "slider", "default": 75.0, "min": 0.0, "max": 100.0, "decimals": 1, "group": "形态"},
            {"id": "radius", "name": "半径 %", "type": "slider", "default": 75.0, "min": 0.0, "max": 200.0, "sliderMin": 0.0, "sliderMax": 150.0, "decimals": 1, "group": "形态"},
            {"id": "feather", "name": "羽化 %", "type": "slider", "default": 45.0, "min": 1.0, "max": 100.0, "decimals": 1, "group": "形态"},
            {"id": "roundness", "name": "圆度 %", "type": "slider", "default": 100.0, "min": 0.0, "max": 100.0, "decimals": 1, "group": "形态"},
            {"id": "center", "name": "中心位置", "type": "point", "default": [0.5, 0.5], "group": "形态"},
            {"id": "aspect_ratio", "name": "宽高比", "type": "slider", "default": 1.0, "min": 0.2, "max": 5.0, "sliderMin": 0.25, "sliderMax": 4.0, "decimals": 2, "group": "形态"},

            // Appearance (外观)
            {
                "id": "blend_mode",
                "name": "混合模式",
                "type": "popup",
                "options": ["正常 (Normal)", "正片叠底 (Multiply)", "柔光 (Soft Light)", "曝光压暗 (Exposure Darken)"],
                "default": 0,
                "group": "外观"
            },
            {"id": "color", "name": "暗角颜色", "type": "color", "default": [0.0, 0.0, 0.0, 1.0], "group": "外观"},
            {"id": "exposure_darken", "name": "曝光压暗 (EV)", "type": "slider", "default": -2.0, "min": -6.0, "max": 2.0, "sliderMin": -5.0, "sliderMax": 1.0, "decimals": 2, "group": "外观"},
            {"id": "invert", "name": "反相 (聚光框)", "type": "checkbox", "default": false, "group": "外观"},

            // Output (输出)
            {"id": "preserve_alpha", "name": "保留透明通道", "type": "checkbox", "default": true, "group": "输出"},
            {"id": "mix", "name": "总体混合 %", "type": "slider", "default": 100.0, "min": 0.0, "max": 100.0, "decimals": 1, "group": "输出"}
        ]
    })
}

#[inline]
fn get_f(flat: &[f64], idx: usize, default: f32) -> f32 {
    flat.get(idx)
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| v as f32)
        .unwrap_or(default)
}

#[inline]
fn get_i(flat: &[f64], idx: usize, default: i32) -> i32 {
    flat.get(idx)
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| v.round() as i32)
        .unwrap_or(default)
}

#[inline]
fn get_b(flat: &[f64], idx: usize, default: bool) -> bool {
    flat.get(idx)
        .copied()
        .filter(|v| v.is_finite())
        .map(|v| v >= 0.5)
        .unwrap_or(default)
}

pub fn parse_params(
    flat: &[f64],
    _texts: &[String],
    origin: [f64; 2],
    layer_size: [f64; 2],
    scale: f64,
) -> Params {
    let s = if scale.is_finite() && scale > 0.0 {
        scale
    } else {
        1.0
    };
    let ox = if origin[0].is_finite() { origin[0] } else { 0.0 };
    let oy = if origin[1].is_finite() { origin[1] } else { 0.0 };
    let def_cx = if layer_size[0].is_finite() && layer_size[0] > 0.0 {
        (ox + layer_size[0] * s * 0.5) as f32
    } else {
        f32::NAN
    };
    let def_cy = if layer_size[1].is_finite() && layer_size[1] > 0.0 {
        (oy + layer_size[1] * s * 0.5) as f32
    } else {
        f32::NAN
    };

    Params {
        opacity: (get_f(flat, I_OPACITY, 75.0) / 100.0).clamp(0.0, 1.0),
        radius: (get_f(flat, I_RADIUS, 75.0) / 100.0).clamp(0.0, 2.0),
        feather: (get_f(flat, I_FEATHER, 45.0) / 100.0).clamp(0.01, 1.0),
        roundness: (get_f(flat, I_ROUNDNESS, 100.0) / 100.0).clamp(0.0, 1.0),
        center: [
            get_f(flat, I_CENTER_X, def_cx),
            get_f(flat, I_CENTER_Y, def_cy),
        ],
        aspect_ratio: get_f(flat, I_ASPECT_RATIO, 1.0).clamp(0.2, 5.0),
        blend_mode: BlendMode::from_index(get_i(flat, I_BLEND_MODE, 0).clamp(0, 3)),
        color: [
            get_f(flat, I_COLOR_R, 0.0).max(0.0),
            get_f(flat, I_COLOR_G, 0.0).max(0.0),
            get_f(flat, I_COLOR_B, 0.0).max(0.0),
            get_f(flat, I_COLOR_A, 1.0).clamp(0.0, 1.0),
        ],
        exposure_darken: get_f(flat, I_EXPOSURE_DARKEN, -2.0).clamp(-6.0, 2.0),
        invert: get_b(flat, I_INVERT, false),
        preserve_alpha: get_b(flat, I_PRESERVE_ALPHA, true),
        mix: (get_f(flat, I_MIX, 100.0) / 100.0).clamp(0.0, 1.0),
    }
}

pub fn padding_from_flat(flat: &[f64], scale: f64) -> u32 {
    let params = parse_params(flat, &[], [0.0, 0.0], [0.0, 0.0], scale);
    engine::padding(&params, scale)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifest_flat_slots_and_sliders_are_valid() {
        let m = manifest();
        assert_eq!(m["api"], 2);
        assert_eq!(m["id"], EFFECT_ID);
        let params = m["params"].as_array().unwrap();
        let mut slots = 0usize;
        for p in params {
            match p["type"].as_str().unwrap() {
                "slider" => {
                    let min = p["min"].as_f64().unwrap();
                    let max = p["max"].as_f64().unwrap();
                    let def = p["default"].as_f64().unwrap();
                    assert!(min <= def && def <= max, "bad slider default: {p}");
                    if let (Some(smin), Some(smax)) = (
                        p.get("sliderMin").and_then(|v| v.as_f64()),
                        p.get("sliderMax").and_then(|v| v.as_f64()),
                    ) {
                        assert!(smin <= smax, "bad slider range: {p}");
                    }
                    slots += 1;
                }
                "angle" | "checkbox" | "layer" => slots += 1,
                "popup" => {
                    let opts = p["options"].as_array().unwrap();
                    let def = p["default"].as_u64().unwrap() as usize;
                    assert!(def < opts.len(), "bad popup default: {p}");
                    slots += 1;
                }
                "point" => slots += 2,
                "point3" => slots += 3,
                "color" => slots += 4,
                "text" | "hidden" => {}
                other => panic!("unknown param type {other}"),
            }
        }
        assert_eq!(slots, 16);
    }
}
