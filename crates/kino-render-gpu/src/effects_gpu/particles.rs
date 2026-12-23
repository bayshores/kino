//! Particles, drawn on the processor into a picture the effect then uses.

use super::*;

/// Evaluates the `field` effect's user expression(s) over a `grid x grid` RGBA8 texture using
/// `kino_geom::expr::compile_expression`.
#[allow(clippy::too_many_arguments)]
pub(super) fn evaluate_field_grid(
    grid: u32,
    expr_x: &str,
    expr_y: &str,
    t: f64,
    seed: f64,
    a: f64,
    b: f64,
    c: f64,
) -> Vec<u8> {
    let inputs = ["u", "v", "t", "seed", "a", "b", "c"];
    let compiled_x = compile_expression(expr_x, &inputs, seed).ok();
    let compiled_y = if expr_y.trim().is_empty() {
        None
    } else {
        compile_expression(expr_y, &inputs, seed).ok()
    };
    let n = grid as usize;
    let mut out = vec![128u8; n * n * 4];
    for iy in 0..n {
        let v = (iy as f64 + 0.5) / n as f64;
        for ix in 0..n {
            let u = (ix as f64 + 0.5) / n as f64;
            let env = [u, v, t, seed, a, b, c];
            let vx = compiled_x
                .as_ref()
                .map_or(0.5_f64, |e| e.run(&env).clamp(0.0, 1.0));
            let vy = compiled_y
                .as_ref()
                .map_or(vx, |e| e.run(&env).clamp(0.0, 1.0));
            let idx = (iy * n + ix) * 4;
            out[idx] = (vx * 255.0).round() as u8;
            out[idx + 1] = (vy * 255.0).round() as u8;
            out[idx + 2] = 0;
            out[idx + 3] = 255;
        }
    }
    out
}

/// Deterministic CPU particle & atmosphere rasterizer for all 9 `Generate` effects:
/// `embers`, `sparks`, `snow`, `dust`, `rain`, `streaks`, `bokeh`, `fog`, `light-leaks`.
pub fn render_particles_rgba(
    effect_key: &str,
    params: &BTreeMap<String, Value>,
    time: f64,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let w = width.max(1) as usize;
    let h = height.max(1) as usize;
    let mut buf = vec![0u8; w * h * 4];

    let count = (num(params, "count", 120.0) as usize).clamp(0, 2000);
    if count == 0 {
        return buf;
    }
    let size = num(params, "size", 8.0).max(0.5);
    let speed = num(params, "speed", 120.0);
    let dir_deg = num(params, "direction", 0.0);
    let spread_deg = num(params, "spread", 30.0);
    let gravity = num(params, "gravity", 0.0);
    let wind = num(params, "wind", 0.0);
    let turbulence = num(params, "turbulence", 20.0);
    let lifetime = num(params, "lifetime", 5.0).max(0.1);
    let opacity = num(params, "opacity", 0.85).clamp(0.0, 1.0);
    let soft = match effect_key {
        "rain" => 0.0,
        "streaks" => 0.3,
        _ => 0.5,
    };
    let softness = num(params, "softness", soft).clamp(0.0, 1.0);
    let flicker = num(params, "flicker", 0.2).clamp(0.0, 1.0);
    let trail = num(params, "trail", 0.0).max(0.0);
    let emitter = string(params, "emitter", "area");
    let origin_x = num(params, "originX", 0.5);
    let origin_y = num(params, "originY", 0.5);
    let prewarm = boolean(params, "prewarm", true);
    let loop_s = num(params, "loop", 0.0);
    let seed = (num(params, "seed", 1.0) as u32).wrapping_add(0x9E37_79B9);
    let c1 = color4(params, "color", "#FFD36B");
    let c2 = color4(params, "color2", "#FF4A12");

    let mut rng = Mulberry32::new(seed);
    let t = time.max(0.0) as f32;
    let fw = w as f32;
    let fh = h as f32;

    let is_cloud = matches!(effect_key, "fog" | "light-leaks");
    let is_ring_bokeh = effect_key == "bokeh";
    let is_streak = matches!(effect_key, "rain" | "streaks" | "sparks") && trail > 0.001;

    for _ in 0..count {
        let phase = rng.next_f64() as f32;
        let life_var = 0.65 + 0.7 * rng.next_f64() as f32;
        let mut p_life = (lifetime * life_var).max(0.1);
        if loop_s > 0.0 {
            // Whole lives fit the loop, so the picture repeats exactly.
            p_life = loop_s / (loop_s / p_life).round().max(1.0);
        }
        let age_raw = if prewarm {
            (t + phase * p_life).rem_euclid(p_life)
        } else {
            let born = phase * p_life;
            if t < born {
                continue;
            }
            (t - born).rem_euclid(p_life)
        };
        let life_u = (age_raw / p_life).clamp(0.0, 1.0);

        let rx = rng.next_f64() as f32;
        let ry = rng.next_f64() as f32;
        let (x0, y0) = match emitter {
            "bottom" => (rx * fw, fh + size),
            "top" => (rx * fw, -size),
            "left" => (-size, ry * fh),
            "right" => (fw + size, ry * fh),
            "point" => (origin_x * fw, origin_y * fh),
            _ => (rx * fw, ry * fh),
        };

        let angle_deg = dir_deg - 90.0 + (rng.next_f64() as f32 - 0.5) * spread_deg;
        let rad = angle_deg.to_radians();
        let spd = speed * (0.55 + 0.9 * rng.next_f64() as f32);
        let vx = rad.cos() * spd + wind;
        let vy = rad.sin() * spd;

        let turb_phase = rng.next_f64() as f32 * 6.283_185_5;
        let x = x0 + vx * age_raw + (age_raw * 2.1 + turb_phase).sin() * turbulence;
        let y = y0
            + vy * age_raw
            + 0.5 * gravity * age_raw * age_raw
            + (age_raw * 1.7 + turb_phase * 1.3).cos() * turbulence * 0.6;

        let sz =
            (size * (0.5 + rng.next_f64() as f32)).clamp(1.0, if is_cloud { 320.0 } else { 96.0 });
        let fade_in = (life_u / 0.12).min(1.0);
        let fade_out = ((1.0 - life_u) / 0.22).min(1.0);
        let flick = 1.0 - flicker * 0.5 * (1.0 + (age_raw * 18.0 + turb_phase).sin());
        let alpha = (opacity * fade_in * fade_out * flick).clamp(0.0, 1.0);
        if alpha <= 0.004 {
            continue;
        }
        let cmix = rng.next_f64() as f32;
        let col = [
            c1[0] + (c2[0] - c1[0]) * cmix,
            c1[1] + (c2[1] - c1[1]) * cmix,
            c1[2] + (c2[2] - c1[2]) * cmix,
        ];

        if is_streak {
            let x_prev = x - vx * trail;
            let y_prev = y - (vy + gravity * age_raw) * trail;
            splat_segment(&mut buf, w, h, x_prev, y_prev, x, y, sz * 0.6, col, alpha);
        } else {
            let r = sz * 0.5;
            splat_disc(
                &mut buf,
                w,
                h,
                x,
                y,
                r,
                col,
                alpha,
                if is_cloud { 0.95 } else { softness },
                is_ring_bokeh,
            );
        }
    }
    buf
}

#[allow(clippy::too_many_arguments)]
pub(super) fn splat_disc(
    buf: &mut [u8],
    w: usize,
    h: usize,
    cx: f32,
    cy: f32,
    radius: f32,
    col: [f32; 3],
    alpha: f32,
    softness: f32,
    ring_bokeh: bool,
) {
    let r = radius.max(0.75);
    let x0 = ((cx - r).floor() as isize).max(0) as usize;
    let y0 = ((cy - r).floor() as isize).max(0) as usize;
    let x1 = ((cx + r).ceil() as isize).min((w - 1) as isize);
    let y1 = ((cy + r).ceil() as isize).min((h - 1) as isize);
    if x1 < x0 as isize || y1 < y0 as isize {
        return;
    }
    let inv_r = 1.0 / r;
    for py in y0..=(y1 as usize) {
        let dy = (py as f32 + 0.5 - cy) * inv_r;
        let dy2 = dy * dy;
        for px in x0..=(x1 as usize) {
            let dx = (px as f32 + 0.5 - cx) * inv_r;
            let d2 = dx * dx + dy2;
            if d2 >= 1.0 {
                continue;
            }
            let d = d2.sqrt();
            let falloff = if ring_bokeh {
                let rim = 0.65 + 0.35 * (d * d);
                let edge =
                    1.0 - ((d - (1.0 - softness * 0.4)) / (softness * 0.4 + 0.05)).clamp(0.0, 1.0);
                rim * edge
            } else {
                let edge_start = (1.0 - softness).clamp(0.0, 0.95);
                if d <= edge_start {
                    1.0
                } else {
                    let t = ((d - edge_start) / (1.0 - edge_start)).clamp(0.0, 1.0);
                    1.0 - t * t * (3.0 - 2.0 * t)
                }
            };
            let a = (alpha * falloff).clamp(0.0, 1.0);
            if a <= 0.002 {
                continue;
            }
            blend_premul_pixel(buf, (py * w + px) * 4, col, a);
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn splat_segment(
    buf: &mut [u8],
    w: usize,
    h: usize,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    radius: f32,
    col: [f32; 3],
    alpha: f32,
) {
    let steps = ((x1 - x0).hypot(y1 - y0) / (radius.max(0.8)))
        .ceil()
        .clamp(1.0, 40.0) as usize;
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = x0 + (x1 - x0) * t;
        let y = y0 + (y1 - y0) * t;
        splat_disc(
            buf,
            w,
            h,
            x,
            y,
            radius,
            col,
            alpha * (0.3 + 0.7 * t),
            0.4,
            false,
        );
    }
}

#[inline]
pub(super) fn blend_premul_pixel(buf: &mut [u8], idx: usize, col: [f32; 3], a: f32) {
    let inv = 1.0 - a;
    let nr = (col[0] * a + (buf[idx] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    let ng = (col[1] * a + (buf[idx + 1] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    let nb = (col[2] * a + (buf[idx + 2] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    let na = (a + (buf[idx + 3] as f32 / 255.0) * inv).clamp(0.0, 1.0);
    buf[idx] = (nr * 255.0).round() as u8;
    buf[idx + 1] = (ng * 255.0).round() as u8;
    buf[idx + 2] = (nb * 255.0).round() as u8;
    buf[idx + 3] = (na * 255.0).round() as u8;
}
