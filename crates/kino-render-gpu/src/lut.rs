//! Adobe `.cube` 1D/3D LUT parser, Apple Log to Rec.709 3D LUT generator, built-in color-look
//! 3D LUTs, PCHIP monotone cubic curve tables, and `wgpu` `texture_3d` upload cache.

use std::collections::HashMap;
use std::num::NonZeroUsize;
use std::path::Path;

use lru::LruCache;

use crate::RenderError;

pub const MAX_LUT_3D_SIZE: usize = 65;
pub const MAX_LUT_1D_SIZE: usize = 65_536;
pub const DEFAULT_GENERATED_LUT_SIZE: usize = 17;

/// Kind of parsed `.cube` lookup table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CubeLutKind {
    Lut1D,
    Lut3D,
}

/// Parsed Adobe `.cube` LUT (`engine/effects/colorMath.js parseCubeLut`).
#[derive(Debug, Clone, PartialEq)]
pub struct CubeLut {
    pub title: String,
    pub kind: CubeLutKind,
    pub size: usize,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    /// Flat RGB triples in `[0.0, 1.0]`; for 3D LUTs red varies fastest, then green, then blue.
    pub table: Vec<f32>,
}

impl CubeLut {
    /// Creates an identity 3D LUT of `size`^3 entries.
    pub fn identity_3d(size: usize) -> Self {
        let n = size.clamp(2, MAX_LUT_3D_SIZE);
        let mut table = Vec::with_capacity(n * n * n * 3);
        let denom = (n - 1) as f32;
        for b in 0..n {
            for g in 0..n {
                for r in 0..n {
                    table.push(r as f32 / denom);
                    table.push(g as f32 / denom);
                    table.push(b as f32 / denom);
                }
            }
        }
        Self {
            title: "Identity".to_string(),
            kind: CubeLutKind::Lut3D,
            size: n,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
            table,
        }
    }

    /// Generates an Apple Log -> Rec.709 / sRGB 3D LUT (based on Apple Log Profile white paper).
    pub fn apple_log_to_rec709(size: usize) -> Self {
        let n = size.clamp(2, MAX_LUT_3D_SIZE);
        let mut table = Vec::with_capacity(n * n * n * 3);
        let denom = (n - 1) as f32;
        for b_idx in 0..n {
            let b = b_idx as f32 / denom;
            for g_idx in 0..n {
                let g = g_idx as f32 / denom;
                for r_idx in 0..n {
                    let r = r_idx as f32 / denom;
                    let lr = apple_log_to_linear(r);
                    let lg = apple_log_to_linear(g);
                    let lb = apple_log_to_linear(b);
                    // Rec.2020 linear -> Rec.709 linear matrix
                    let r709 = 1.660_491 * lr - 0.587_641 * lg - 0.072_850 * lb;
                    let g709 = -0.124_55 * lr + 1.132_9 * lg - 0.008_349 * lb;
                    let b709 = -0.018_151 * lr - 0.100_579 * lg + 1.118_73 * lb;
                    // Gentle filmic tone-map shoulder into sRGB display
                    let tone = |v: f32| {
                        let x = v.max(0.0);
                        let mapped = (x * (2.51 * x + 0.03)) / (x * (2.43 * x + 0.59) + 0.14);
                        linear_to_srgb(mapped.clamp(0.0, 1.0))
                    };
                    table.push(tone(r709));
                    table.push(tone(g709));
                    table.push(tone(b709));
                }
            }
        }
        Self {
            title: "Apple Log to Rec.709".to_string(),
            kind: CubeLutKind::Lut3D,
            size: n,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
            table,
        }
    }

    /// Generates a built-in cinematic film 3D LUT for testing and named looks.
    pub fn cinematic_look(name: &str, size: usize) -> Self {
        let n = size.clamp(2, MAX_LUT_3D_SIZE);
        let mut table = Vec::with_capacity(n * n * n * 3);
        let denom = (n - 1) as f32;
        for b_idx in 0..n {
            let b = b_idx as f32 / denom;
            for g_idx in 0..n {
                let g = g_idx as f32 / denom;
                for r_idx in 0..n {
                    let r = r_idx as f32 / denom;
                    let [ro, go, bo] = apply_named_look_rgb(name, [r, g, b]);
                    table.push(ro.clamp(0.0, 1.0));
                    table.push(go.clamp(0.0, 1.0));
                    table.push(bo.clamp(0.0, 1.0));
                }
            }
        }
        Self {
            title: format!("Look: {name}"),
            kind: CubeLutKind::Lut3D,
            size: n,
            domain_min: [0.0, 0.0, 0.0],
            domain_max: [1.0, 1.0, 1.0],
            table,
        }
    }

    /// Reads the RGB triple at lattice coordinate `(r, g, b)` of a 3D LUT.
    #[inline]
    pub fn entry_3d(&self, r: usize, g: usize, b: usize) -> [f32; 3] {
        let at = 3 * (r + self.size * (g + self.size * b));
        [self.table[at], self.table[at + 1], self.table[at + 2]]
    }

    /// Maps a channel value through `domain_min..domain_max` into `[0, 1]`.
    #[inline]
    pub fn domain_pos(&self, value: f32, channel: usize) -> f32 {
        let span = (self.domain_max[channel] - self.domain_min[channel]).max(1e-6);
        ((value - self.domain_min[channel]) / span).clamp(0.0, 1.0)
    }

    /// CPU reference evaluation (linear for 1D, trilinear for 3D).
    pub fn sample(&self, rgb: [f32; 3]) -> [f32; 3] {
        let last = self.size - 1;
        let cell = |pos: f32| -> (usize, f32) {
            let scaled = pos * last as f32;
            let idx = (scaled.floor() as usize).min(last.saturating_sub(1));
            (idx, scaled - idx as f32)
        };
        match self.kind {
            CubeLutKind::Lut1D => {
                let mut out = [0.0f32; 3];
                for c in 0..3 {
                    let (idx, frac) = cell(self.domain_pos(rgb[c], c));
                    let lo = self.table[3 * idx + c];
                    let hi = self.table[3 * (idx + 1) + c];
                    out[c] = (lo + (hi - lo) * frac).clamp(0.0, 1.0);
                }
                out
            }
            CubeLutKind::Lut3D => {
                let (ri, rf) = cell(self.domain_pos(rgb[0], 0));
                let (gi, gf) = cell(self.domain_pos(rgb[1], 1));
                let (bi, bf) = cell(self.domain_pos(rgb[2], 2));
                let mut out = [0.0f32; 3];
                for (bs, bw) in [(0usize, 1.0 - bf), (1usize, bf)] {
                    for (gs, gw) in [(0usize, 1.0 - gf), (1usize, gf)] {
                        for (rs, rw) in [(0usize, 1.0 - rf), (1usize, rf)] {
                            let w = rw * gw * bw;
                            if w == 0.0 {
                                continue;
                            }
                            let e = self.entry_3d(ri + rs, gi + gs, bi + bs);
                            out[0] += w * e[0];
                            out[1] += w * e[1];
                            out[2] += w * e[2];
                        }
                    }
                }
                [
                    out[0].clamp(0.0, 1.0),
                    out[1].clamp(0.0, 1.0),
                    out[2].clamp(0.0, 1.0),
                ]
            }
        }
    }

    /// Converts either a 1D or 3D LUT into a packed `size x size x size` RGBA8 3D texture payload
    /// ready for single-pass `wgpu::TextureDimension::D3` trilinear sampling.
    pub fn to_rgba8_3d(&self) -> (u32, Vec<u8>) {
        match self.kind {
            CubeLutKind::Lut3D => {
                let n = self.size;
                let mut out = Vec::with_capacity(n * n * n * 4);
                for chunk in self.table.as_chunks::<3>().0 {
                    out.push((chunk[0].clamp(0.0, 1.0) * 255.0).round() as u8);
                    out.push((chunk[1].clamp(0.0, 1.0) * 255.0).round() as u8);
                    out.push((chunk[2].clamp(0.0, 1.0) * 255.0).round() as u8);
                    out.push(255);
                }
                (n as u32, out)
            }
            CubeLutKind::Lut1D => {
                let n = 33usize;
                let mut out = Vec::with_capacity(n * n * n * 4);
                let denom = (n - 1) as f32;
                for b in 0..n {
                    for g in 0..n {
                        for r in 0..n {
                            let sampled = self.sample([
                                r as f32 / denom,
                                g as f32 / denom,
                                b as f32 / denom,
                            ]);
                            out.push((sampled[0] * 255.0).round() as u8);
                            out.push((sampled[1] * 255.0).round() as u8);
                            out.push((sampled[2] * 255.0).round() as u8);
                            out.push(255);
                        }
                    }
                }
                (n as u32, out)
            }
        }
    }
}

/// Parses an Adobe `.cube` LUT file string (`engine/effects/colorMath.js parseCubeLut`).
pub fn parse_cube_lut(text: &str) -> Result<CubeLut, RenderError> {
    if text.contains('\0') {
        return Err(RenderError::Render(
            "This is not a .cube LUT: it contains binary data, but a .cube file is plain text."
                .to_string(),
        ));
    }
    let mut title = String::new();
    let mut kind: Option<CubeLutKind> = None;
    let mut size: usize = 0;
    let mut domain_min = [0.0f32; 3];
    let mut domain_max = [1.0f32; 3];
    let mut table: Vec<f32> = Vec::new();
    let mut expected_floats: usize = 0;
    let mut seen_keywords = std::collections::HashSet::new();

    for (idx, raw_line) in text.lines().enumerate() {
        let line_no = idx + 1;
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let words: Vec<&str> = line.split_whitespace().collect();
        let first = words[0];
        if first
            .as_bytes()
            .first()
            .is_some_and(|b| b.is_ascii_alphabetic() || *b == b'_')
        {
            if !table.is_empty() {
                return Err(RenderError::Render(format!(
                    ".cube LUT line {line_no} has keyword {first} after table data started"
                )));
            }
            if !seen_keywords.insert(first.to_string()) {
                return Err(RenderError::Render(format!(
                    ".cube LUT line {line_no} repeats keyword {first}"
                )));
            }
            match first {
                "TITLE" => {
                    let rest = line["TITLE".len()..].trim();
                    if !(rest.starts_with('"') && rest.ends_with('"') && rest.len() >= 2) {
                        return Err(RenderError::Render(format!(
                            ".cube LUT line {line_no}: TITLE needs double quotes"
                        )));
                    }
                    title = rest[1..rest.len() - 1].to_string();
                }
                "LUT_1D_SIZE" | "LUT_3D_SIZE" => {
                    if kind.is_some() {
                        return Err(RenderError::Render(format!(
                            ".cube LUT line {line_no}: duplicate LUT size keyword"
                        )));
                    }
                    if words.len() != 2 {
                        return Err(RenderError::Render(format!(
                            ".cube LUT line {line_no}: {first} expects one integer"
                        )));
                    }
                    let parsed: usize = words[1].parse().map_err(|_| {
                        RenderError::Render(format!(
                            ".cube LUT line {line_no}: invalid {first} value"
                        ))
                    })?;
                    let is_1d = first == "LUT_1D_SIZE";
                    let max = if is_1d {
                        MAX_LUT_1D_SIZE
                    } else {
                        MAX_LUT_3D_SIZE
                    };
                    if parsed < 2 || parsed > max {
                        return Err(RenderError::Render(format!(
                            ".cube LUT line {line_no}: {first} must be between 2 and {max}"
                        )));
                    }
                    kind = Some(if is_1d {
                        CubeLutKind::Lut1D
                    } else {
                        CubeLutKind::Lut3D
                    });
                    size = parsed;
                    expected_floats = if is_1d {
                        size * 3
                    } else {
                        size * size * size * 3
                    };
                    table = Vec::with_capacity(expected_floats);
                }
                "DOMAIN_MIN" | "DOMAIN_MAX" => {
                    if words.len() != 4 {
                        return Err(RenderError::Render(format!(
                            ".cube LUT line {line_no}: {first} needs three numbers"
                        )));
                    }
                    let vals = [
                        parse_finite_f32(words[1], line_no)?,
                        parse_finite_f32(words[2], line_no)?,
                        parse_finite_f32(words[3], line_no)?,
                    ];
                    if first == "DOMAIN_MIN" {
                        domain_min = vals;
                    } else {
                        domain_max = vals;
                    }
                }
                "LUT_1D_INPUT_RANGE" | "LUT_3D_INPUT_RANGE" => {
                    if words.len() != 3 {
                        return Err(RenderError::Render(format!(
                            ".cube LUT line {line_no}: {first} needs two numbers"
                        )));
                    }
                    let lo = parse_finite_f32(words[1], line_no)?;
                    let hi = parse_finite_f32(words[2], line_no)?;
                    domain_min = [lo, lo, lo];
                    domain_max = [hi, hi, hi];
                }
                _ => {
                    return Err(RenderError::Render(format!(
                        ".cube LUT line {line_no}: unsupported keyword {first}"
                    )));
                }
            }
            continue;
        }

        if kind.is_none() {
            return Err(RenderError::Render(format!(
                ".cube LUT line {line_no}: table numbers before LUT_1D_SIZE or LUT_3D_SIZE"
            )));
        }
        if words.len() != 3 {
            return Err(RenderError::Render(format!(
                ".cube LUT line {line_no}: each table line needs three RGB floats"
            )));
        }
        if table.len() >= expected_floats {
            return Err(RenderError::Render(format!(
                ".cube LUT line {line_no}: too many table entries for size {size}"
            )));
        }
        table.push(parse_finite_f32(words[0], line_no)?);
        table.push(parse_finite_f32(words[1], line_no)?);
        table.push(parse_finite_f32(words[2], line_no)?);
    }

    let kind = kind.ok_or_else(|| {
        RenderError::Render(".cube LUT has no LUT_1D_SIZE or LUT_3D_SIZE line".to_string())
    })?;
    if table.len() != expected_floats {
        return Err(RenderError::Render(format!(
            ".cube LUT expected {} entries, found {}",
            expected_floats / 3,
            table.len() / 3
        )));
    }
    for c in 0..3 {
        if domain_max[c].partial_cmp(&domain_min[c]) != Some(std::cmp::Ordering::Greater) {
            return Err(RenderError::Render(
                ".cube LUT DOMAIN_MAX must exceed DOMAIN_MIN".to_string(),
            ));
        }
    }

    Ok(CubeLut {
        title,
        kind,
        size,
        domain_min,
        domain_max,
        table,
    })
}

/// Formats a `CubeLut` back to valid `.cube` text.
pub fn format_cube_lut(lut: &CubeLut) -> String {
    let mut lines = Vec::new();
    if !lut.title.is_empty() {
        lines.push(format!("TITLE \"{}\"", lut.title));
    }
    match lut.kind {
        CubeLutKind::Lut1D => lines.push(format!("LUT_1D_SIZE {}", lut.size)),
        CubeLutKind::Lut3D => lines.push(format!("LUT_3D_SIZE {}", lut.size)),
    }
    if lut.domain_min != [0.0, 0.0, 0.0] {
        lines.push(format!(
            "DOMAIN_MIN {:.6} {:.6} {:.6}",
            lut.domain_min[0], lut.domain_min[1], lut.domain_min[2]
        ));
    }
    if lut.domain_max != [1.0, 1.0, 1.0] {
        lines.push(format!(
            "DOMAIN_MAX {:.6} {:.6} {:.6}",
            lut.domain_max[0], lut.domain_max[1], lut.domain_max[2]
        ));
    }
    for chunk in lut.table.as_chunks::<3>().0 {
        lines.push(format!("{:.6} {:.6} {:.6}", chunk[0], chunk[1], chunk[2]));
    }
    lines.join("\n") + "\n"
}

fn parse_finite_f32(word: &str, line_no: usize) -> Result<f32, RenderError> {
    let v: f32 = word.parse().map_err(|_| {
        RenderError::Render(format!(".cube LUT line {line_no}: invalid float '{word}'"))
    })?;
    if !v.is_finite() {
        return Err(RenderError::Render(format!(
            ".cube LUT line {line_no}: non-finite float '{word}'"
        )));
    }
    Ok(v)
}

/// Official Apple Log transfer decode (Apple Log Profile white paper).
fn apple_log_to_linear(p: f32) -> f32 {
    const R_0: f32 = -0.056_410_88;
    const R_T: f32 = 0.01;
    const C: f32 = 47.287_113;
    const BETA: f32 = 0.009_640_52;
    const GAMMA: f32 = 0.085_504_79;
    const DELTA: f32 = 0.693_369_45;
    let p_t = C * (R_T - R_0).powi(2);
    if p < 0.0 {
        R_0
    } else if p < p_t {
        (p / C).sqrt() + R_0
    } else {
        2.0_f32.powf((p - DELTA) / GAMMA) - BETA
    }
}

#[inline]
pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

#[inline]
pub fn linear_to_srgb(v: f32) -> f32 {
    let x = v.clamp(0.0, 1.0);
    if x <= 0.003_130_8 {
        x * 12.92
    } else {
        1.055 * x.powf(1.0 / 2.4) - 0.055
    }
}

/// Named look color transforms matching `engine/effects/colorLook.js` looks.
pub fn apply_named_look_rgb(look: &str, rgb: [f32; 3]) -> [f32; 3] {
    let [r, g, b] = rgb;
    let luma = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    let s_curve = |v: f32, amt: f32| {
        let s = v * v * (3.0 - 2.0 * v);
        v * (1.0 - amt) + s * amt
    };
    let shadow_w = (1.0 - luma).powi(2);
    let high_w = luma.powi(2);
    match look {
        "matte" => {
            let lift = 0.05;
            let sat = 0.84;
            let cr = lift + (1.0 - lift * 1.4) * (luma + (r - luma) * sat);
            let cg = lift + (1.0 - lift * 1.4) * (luma + (g - luma) * sat);
            let cb = lift + 0.015 + (1.0 - lift * 1.4) * (luma + (b - luma) * sat);
            [cr, cg, cb]
        }
        "ember" => [
            s_curve(r, 0.30) + high_w * 0.09 + shadow_w * 0.02,
            s_curve(g, 0.25) + high_w * 0.03 - shadow_w * 0.01,
            s_curve(b, 0.30) - high_w * 0.07 - shadow_w * 0.02,
        ],
        "frost" => [
            s_curve(r, 0.20) - shadow_w * 0.05 - high_w * 0.02,
            s_curve(g, 0.20) + shadow_w * 0.02 + high_w * 0.01,
            s_curve(b, 0.22) + shadow_w * 0.10 + high_w * 0.05,
        ],
        "ink" => {
            let contrast = s_curve(luma, 0.45);
            [
                contrast * 0.94 + shadow_w * 0.02,
                contrast * 0.96 + shadow_w * 0.025,
                contrast * 1.02 + shadow_w * 0.05,
            ]
        }
        "dusk" => [
            s_curve(r, 0.28) + shadow_w * 0.05 + high_w * 0.04,
            s_curve(g, 0.28) - shadow_w * 0.02 + high_w * 0.01,
            s_curve(b, 0.28) + shadow_w * 0.11 - high_w * 0.03,
        ],
        "meadow" => [
            s_curve(r, 0.18) - shadow_w * 0.02 + high_w * 0.03,
            s_curve(g, 0.18) + 0.035 + high_w * 0.02,
            s_curve(b, 0.18) - 0.02 + shadow_w * 0.01,
        ],
        "harbor" => [
            s_curve(r, 0.26) + high_w * 0.055 - shadow_w * 0.035,
            s_curve(g, 0.26) + high_w * 0.02 + shadow_w * 0.015,
            s_curve(b, 0.26) - high_w * 0.04 + shadow_w * 0.075,
        ],
        "punch" => {
            let sat = 1.28;
            let sr = s_curve(r, 0.40);
            let sg = s_curve(g, 0.40);
            let sb = s_curve(b, 0.40);
            let sl = 0.2126 * sr + 0.7152 * sg + 0.0722 * sb;
            [
                sl + (sr - sl) * sat,
                sl + (sg - sl) * sat,
                sl + (sb - sl) * sat,
            ]
        }
        _ => [
            s_curve(r, 0.28) + high_w * 0.055 - shadow_w * 0.020,
            s_curve(g, 0.28) + high_w * 0.025 + shadow_w * 0.010,
            s_curve(b, 0.28) - high_w * 0.035 + shadow_w * 0.055,
        ],
    }
}

/// Evaluates a PCHIP monotone cubic curve (`engine/effects/colorMath.js curveFunction`).
pub fn eval_pchip_curve(points: &[[f64; 2]], value: f64) -> f64 {
    let n = points.len();
    if n < 2 {
        return value.clamp(0.0, 1.0);
    }
    if value <= points[0][0] {
        return points[0][1].clamp(0.0, 1.0);
    }
    if value >= points[n - 1][0] {
        return points[n - 1][1].clamp(0.0, 1.0);
    }
    let mut widths = Vec::with_capacity(n - 1);
    let mut slopes = Vec::with_capacity(n - 1);
    for i in 0..(n - 1) {
        let w = (points[i + 1][0] - points[i][0]).max(1e-9);
        widths.push(w);
        slopes.push((points[i + 1][1] - points[i][1]) / w);
    }
    let mut tangents = vec![0.0_f64; n];
    if n == 2 {
        tangents[0] = slopes[0];
        tangents[1] = slopes[0];
    } else {
        for i in 1..(n - 1) {
            let before = slopes[i - 1];
            let after = slopes[i];
            if before == 0.0 || after == 0.0 || before.signum() != after.signum() {
                continue;
            }
            let first = 2.0 * widths[i] + widths[i - 1];
            let second = widths[i] + 2.0 * widths[i - 1];
            tangents[i] = (first + second) / (first / before + second / after);
        }
        let end_tangent = |w0: f64, w1: f64, s0: f64, s1: f64| -> f64 {
            let mut t = ((2.0 * w0 + w1) * s0 - w0 * s1) / (w0 + w1);
            if t.signum() != s0.signum() {
                t = 0.0;
            } else if s0.signum() != s1.signum() && t.abs() > 3.0 * s0.abs() {
                t = 3.0 * s0;
            }
            t
        };
        tangents[0] = end_tangent(widths[0], widths[1], slopes[0], slopes[1]);
        tangents[n - 1] = end_tangent(widths[n - 2], widths[n - 3], slopes[n - 2], slopes[n - 3]);
    }

    let mut idx = 0usize;
    while idx + 1 < n - 1 && value > points[idx + 1][0] {
        idx += 1;
    }
    let w = widths[idx];
    let t = (value - points[idx][0]) / w;
    let t2 = t * t;
    let t3 = t2 * t;
    let res = (2.0 * t3 - 3.0 * t2 + 1.0) * points[idx][1]
        + (t3 - 2.0 * t2 + t) * w * tangents[idx]
        + (-2.0 * t3 + 3.0 * t2) * points[idx + 1][1]
        + (t3 - t2) * w * tangents[idx + 1];
    res.clamp(0.0, 1.0)
}

/// Builds a 256-entry RGBA8 lookup table encoding `(R, G, B, 255)` for the `curves` effect
/// (`engine/effects/colorMath.js curvesTables`).
pub fn build_curves_lut_256(
    master: &[[f64; 2]],
    red: &[[f64; 2]],
    green: &[[f64; 2]],
    blue: &[[f64; 2]],
    strength: f64,
) -> Vec<u8> {
    let mut rgba = Vec::with_capacity(256 * 4);
    let s = strength.clamp(0.0, 1.0);
    for i in 0..256 {
        let v = i as f64 / 255.0;
        let r = v + s * (eval_pchip_curve(master, eval_pchip_curve(red, v)) - v);
        let g = v + s * (eval_pchip_curve(master, eval_pchip_curve(green, v)) - v);
        let b = v + s * (eval_pchip_curve(master, eval_pchip_curve(blue, v)) - v);
        rgba.push((r.clamp(0.0, 1.0) * 255.0).round() as u8);
        rgba.push((g.clamp(0.0, 1.0) * 255.0).round() as u8);
        rgba.push((b.clamp(0.0, 1.0) * 255.0).round() as u8);
        rgba.push(255);
    }
    rgba
}

/// Uploaded GPU `texture_3d` resource for single-pass trilinear 3D LUT sampling.
pub struct Lut3dGpu {
    pub size: u32,
    pub domain_min: [f32; 3],
    pub domain_max: [f32; 3],
    pub texture: wgpu::Texture,
    pub view: wgpu::TextureView,
}

impl Lut3dGpu {
    /// Uploads a `CubeLut` to a `wgpu::TextureDimension::D3` (`Rgba8Unorm`) texture.
    pub fn upload(device: &wgpu::Device, queue: &wgpu::Queue, lut: &CubeLut, label: &str) -> Self {
        let (size, bytes) = lut.to_rgba8_3d();
        let texture = device.create_texture(&wgpu::TextureDescriptor {
            label: Some(label),
            size: wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
            mip_level_count: 1,
            sample_count: 1,
            dimension: wgpu::TextureDimension::D3,
            format: wgpu::TextureFormat::Rgba8Unorm,
            usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
            view_formats: &[],
            texture_binding_view_dimension: None,
        });
        queue.write_texture(
            wgpu::TexelCopyTextureInfo {
                texture: &texture,
                mip_level: 0,
                origin: wgpu::Origin3d::ZERO,
                aspect: wgpu::TextureAspect::All,
            },
            &bytes,
            wgpu::TexelCopyBufferLayout {
                offset: 0,
                bytes_per_row: Some(size * 4),
                rows_per_image: Some(size),
            },
            wgpu::Extent3d {
                width: size,
                height: size,
                depth_or_array_layers: size,
            },
        );
        let view = texture.create_view(&wgpu::TextureViewDescriptor::default());
        Self {
            size,
            domain_min: lut.domain_min,
            domain_max: lut.domain_max,
            texture,
            view,
        }
    }
}

/// Bounded LRU cache of parsed & GPU-uploaded 3D LUTs keyed by media src or built-in name.
pub struct LutCache {
    parsed: HashMap<String, CubeLut>,
    gpu: LruCache<String, Lut3dGpu>,
}

impl LutCache {
    pub fn new(max_gpu_entries: usize) -> Self {
        let cap = NonZeroUsize::new(max_gpu_entries.max(1)).expect("non-zero cap");
        Self {
            parsed: HashMap::new(),
            gpu: LruCache::new(cap),
        }
    }

    /// Registers an in-memory `.cube` LUT under `key` (such as `/api/media/abc.cube`).
    pub fn register_cube_text(&mut self, key: impl Into<String>, text: &str) -> Result<(), RenderError> {
        let lut = parse_cube_lut(text)?;
        let k = key.into();
        self.gpu.pop(&k);
        self.parsed.insert(k, lut);
        Ok(())
    }

    /// Registers a pre-built `CubeLut` directly under `key`.
    pub fn register_lut(&mut self, key: impl Into<String>, lut: CubeLut) {
        let k = key.into();
        self.gpu.pop(&k);
        self.parsed.insert(k, lut);
    }

    /// Loads a `.cube` file from disk into the cache.
    pub fn register_cube_file(&mut self, key: impl Into<String>, path: &Path) -> Result<(), RenderError> {
        let text = std::fs::read_to_string(path)?;
        self.register_cube_text(key, &text)
    }

    /// Fetches or uploads the GPU `Lut3dGpu` for `key`. Falls back to built-in looks or identity.
    pub fn get_or_upload(
        &mut self,
        device: &wgpu::Device,
        queue: &wgpu::Queue,
        key: &str,
    ) -> &Lut3dGpu {
        if !self.gpu.contains(key) {
            let lut = if let Some(found) = self.parsed.get(key) {
                found.clone()
            } else if key == "apple-log" || key.ends_with("/apple-log.cube") {
                CubeLut::apple_log_to_rec709(DEFAULT_GENERATED_LUT_SIZE)
            } else if let Some(look_name) = key.strip_prefix("look:") {
                CubeLut::cinematic_look(look_name, DEFAULT_GENERATED_LUT_SIZE)
            } else {
                CubeLut::identity_3d(DEFAULT_GENERATED_LUT_SIZE)
            };
            let uploaded = Lut3dGpu::upload(device, queue, &lut, key);
            self.gpu.put(key.to_string(), uploaded);
        }
        self.gpu.get(key).expect("just inserted")
    }
}
