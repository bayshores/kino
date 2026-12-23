//! Reference-video Directing DNA decomposer (`RefDna`), compact agent readout, and structural
//! `look versus` delta formatter.
//!
//! Combines per-shot optical-flow camera trajectories and cut transition classifications
//! (`kino_quality::flow`), 7-flag Apple Vision keyframe metadata (`ref_text`), Oklab 3-band
//! tonal/optical analysis, strip OCR ink geometry, and serialized audio/beat/J-L/CLAP analysis
//! (`ref_heard`) into a versioned [`kino_schema::RefDna`] persisted through
//! [`kino_store::dna_cache::save_ref_dna`].

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::time::UNIX_EPOCH;

use image::RgbaImage;
use kino_quality::flow::{
    ShotTrajectorySummary, classify_cut_transitions, summarize_shot_trajectories,
};
use kino_quality::pixels::RgbaFrame;
use kino_schema::{
    ActDna, ActRole, CameraMoveKind, Document, ExtractedMove, GradeActTint, GradeDna,
    GradePolarity, OklabBand, REF_DNA_VERSION, RefDna, ShotDna, ShotScale, SoundDna, TransitionDna,
    TransitionKind, TypeAnchorZone, TypeBackdropStyle, TypeDna, TypeRevealKind,
    camera_distribution, transition_distribution,
};
use serde_json::{Value, json};

use crate::ref_heard::MusicSectionSummary;
use crate::ref_purpose::Purpose;
use crate::ref_text::{RefText, Sample, VisionExtract, VisionKeyframe, track_text};
use crate::references::{RefRecord, Strip};

const NORMAL_INK_HEIGHT: f64 = 64.0;
const DOTTED_SHARE: f64 = 0.4;
const MAX_INK_CROPS: usize = 8;
const MAX_EXTRACTED_MOVES: usize = 8;
const STRIP_FRAMES: u32 = 6;

// --------------------------------------------------------------------------- Oklab & optics math

/// Linear sRGB to perceptual Oklab `[L, a, b]` (Bjorn Ottosson, 2020).
pub(crate) fn linear_rgb_to_oklab(rgb: [f64; 3]) -> [f64; 3] {
    let [r, g, b] = rgb.map(|v| v.max(0.0));
    let l = (0.41222147 * r + 0.53633255 * g + 0.051445995 * b).cbrt();
    let m = (0.2119035 * r + 0.6806995 * g + 0.10739696 * b).cbrt();
    let s = (0.08830246 * r + 0.28171885 * g + 0.6299787 * b).cbrt();
    [
        0.21045426 * l + 0.7936178 * m - 0.004072047 * s,
        1.9779985 * l - 2.4285922 * m + 0.4505937 * s,
        0.025904037 * l + 0.78277177 * m - 0.80867577 * s,
    ]
}

fn srgb_u8_to_linear(v: u8) -> f64 {
    let f = f64::from(v) / 255.0;
    if f <= 0.04045 {
        f / 12.92
    } else {
        ((f + 0.055) / 1.055).powf(2.4)
    }
}

fn smoothstep(edge0: f64, edge1: f64, x: f64) -> f64 {
    let t = ((x - edge0) / (edge1 - edge0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn tonal_weights(lightness: f64) -> [f64; 3] {
    let shadows = smoothstep(0.55, 0.15, lightness);
    let highlights = smoothstep(0.45, 0.85, lightness);
    [shadows, (1.0 - shadows - highlights).max(0.0), highlights]
}

fn percentile_f64(values: &mut [f64], p: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.sort_by(f64::total_cmp);
    let idx = ((values.len() - 1) as f64 * p.clamp(0.0, 1.0)).round() as usize;
    values[idx.min(values.len() - 1)]
}

fn median_f64(values: &mut [f64]) -> f64 {
    percentile_f64(values, 0.5)
}

fn round3(v: f64) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    ((v * 1000.0).round() / 1000.0) as f32
}

fn round2(v: f64) -> f32 {
    if !v.is_finite() {
        return 0.0;
    }
    ((v * 100.0).round() / 100.0) as f32
}

/// Compact per-frame Oklab and optical summary for shot-level and global grade aggregation.
#[derive(Debug, Clone, Copy, Default)]
pub struct FrameGradeSample {
    pub t: f64,
    pub shadows: OklabBand,
    pub midtones: OklabBand,
    pub highlights: OklabBand,
    pub mean_l: f64,
    pub mean_a: f64,
    pub mean_b: f64,
    pub chroma: f64,
    pub black_lift: f64,
    pub white_rolloff: f64,
    pub contrast_s: f64,
    pub softness: f64,
    pub halation: f64,
    pub grain: f64,
    pub flat_share: f64,
}

/// Analyze one RGBA frame into Oklab 3-band color stats and optical atmosphere metrics
/// (`softness`, `halation`, `grain`).
pub(crate) fn analyze_frame_grade(t: f64, frame: &RgbaFrame) -> FrameGradeSample {
    let w = frame.width as usize;
    let h = frame.height as usize;
    if w < 4 || h < 4 || frame.pixels.len() < w * h * 4 {
        return FrameGradeSample {
            t,
            ..FrameGradeSample::default()
        };
    }

    let step = ((w.min(h)) / 96).max(1);
    let mut sums = [[0.0_f64; 4]; 3]; // [weight, L, a, b] per band
    let mut lumas = Vec::with_capacity((w / step + 1) * (h / step + 1));
    let (mut mean_l, mut mean_a, mut mean_b, mut chroma_sum) = (0.0, 0.0, 0.0, 0.0);
    let mut count = 0usize;

    for y in (0..h).step_by(step) {
        for x in (0..w).step_by(step) {
            let at = (y * w + x) * 4;
            if frame.pixels[at + 3] < 8 {
                continue;
            }
            let lab = linear_rgb_to_oklab([
                srgb_u8_to_linear(frame.pixels[at]),
                srgb_u8_to_linear(frame.pixels[at + 1]),
                srgb_u8_to_linear(frame.pixels[at + 2]),
            ]);
            let weights = tonal_weights(lab[0]);
            for band in 0..3 {
                let wt = weights[band];
                sums[band][0] += wt;
                sums[band][1] += wt * lab[0];
                sums[band][2] += wt * lab[1];
                sums[band][3] += wt * lab[2];
            }
            mean_l += lab[0];
            mean_a += lab[1];
            mean_b += lab[2];
            chroma_sum += lab[1].hypot(lab[2]);
            lumas.push(lab[0]);
            count += 1;
        }
    }

    if count == 0 {
        return FrameGradeSample {
            t,
            ..FrameGradeSample::default()
        };
    }

    let n = count as f64;
    mean_l /= n;
    mean_a /= n;
    mean_b /= n;
    let chroma = chroma_sum / n;

    let band_of = |b: usize, fallback_l: f64| -> OklabBand {
        let wt = sums[b][0];
        if wt > 1e-6 {
            OklabBand::new(
                round3(sums[b][1] / wt),
                round3(sums[b][2] / wt),
                round3(sums[b][3] / wt),
            )
        } else {
            OklabBand::new(round3(fallback_l), round3(mean_a), round3(mean_b))
        }
    };

    let p02 = percentile_f64(&mut lumas, 0.02);
    let p05 = percentile_f64(&mut lumas, 0.05);
    let p10 = percentile_f64(&mut lumas, 0.10);
    let p90 = percentile_f64(&mut lumas, 0.90);
    let p95 = percentile_f64(&mut lumas, 0.95);
    let p98 = percentile_f64(&mut lumas, 0.98);
    let black_lift = p02.clamp(0.0, 0.4);
    let white_rolloff = (1.0 - p98).clamp(0.0, 0.5);
    let contrast_s = (p95 - p05).clamp(0.0, 1.0);

    // Optical estimators on pixel grid: softness (HF/MF gradient ratio), halation (warm halo
    // around bright pixels), grain (residual variance inside low-gradient patches).
    let luma_px = |x: usize, y: usize| -> f64 {
        let at = (y * w + x) * 4;
        (0.2126 * f64::from(frame.pixels[at])
            + 0.7152 * f64::from(frame.pixels[at + 1])
            + 0.0722 * f64::from(frame.pixels[at + 2]))
            / 255.0
    };
    let mut hf_sum = 0.0;
    let mut mf_sum = 0.0;
    let mut grad_count = 0usize;
    let mut grain_var_sum = 0.0;
    let mut flat_patches = 0usize;
    let mut total_patches = 0usize;
    let mut halo_warm_sum = 0.0;
    let mut halo_count = 0usize;

    let gstep = ((w.min(h)) / 80).max(1);
    for y in (2..h.saturating_sub(2)).step_by(gstep) {
        for x in (2..w.saturating_sub(2)).step_by(gstep) {
            let c = luma_px(x, y);
            let gx1 = (luma_px(x + 1, y) - luma_px(x - 1, y)).abs();
            let gy1 = (luma_px(x, y + 1) - luma_px(x, y - 1)).abs();
            let hf = gx1.hypot(gy1);
            let gx2 = (luma_px(x + 2, y) - luma_px(x - 2, y)).abs();
            let gy2 = (luma_px(x, y + 2) - luma_px(x, y - 2)).abs();
            let mf = gx2.hypot(gy2);
            hf_sum += hf;
            mf_sum += mf;
            grad_count += 1;

            total_patches += 1;
            if mf < 0.035 {
                flat_patches += 1;
                // High-pass residual inside locally flat area captures film grain.
                let mean4 = 0.25
                    * (luma_px(x - 1, y)
                        + luma_px(x + 1, y)
                        + luma_px(x, y - 1)
                        + luma_px(x, y + 1));
                grain_var_sum += (c - mean4).abs();
            }

            // Halation: warm red/orange fringe around bright highlight cores.
            if c >= 0.84 {
                for (dx, dy) in [(-2isize, 0), (2, 0), (0, -2), (0, 2)] {
                    let nx = (x as isize + dx) as usize;
                    let ny = (y as isize + dy) as usize;
                    let nl = luma_px(nx, ny);
                    if nl < 0.78 && nl > 0.12 {
                        let at = (ny * w + nx) * 4;
                        let r = f64::from(frame.pixels[at]) / 255.0;
                        let b = f64::from(frame.pixels[at + 2]) / 255.0;
                        halo_warm_sum += (r - b).max(0.0);
                        halo_count += 1;
                    }
                }
            }
        }
    }

    let softness = if mf_sum > 1e-4 && grad_count > 0 {
        // Crisp digital edges have hf/mf near 0.9-1.0; optical softness drops hf relative to mf.
        let sharpness = (hf_sum / mf_sum).clamp(0.0, 1.0);
        (1.0 - sharpness).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let grain = if flat_patches > 0 {
        ((grain_var_sum / flat_patches as f64) * 18.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let halation = if halo_count >= 4 {
        ((halo_warm_sum / halo_count as f64) * 3.0).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let flat_share = if total_patches > 0 {
        flat_patches as f64 / total_patches as f64
    } else {
        0.0
    };

    FrameGradeSample {
        t,
        shadows: band_of(0, p10),
        midtones: band_of(1, mean_l),
        highlights: band_of(2, p90),
        mean_l,
        mean_a,
        mean_b,
        chroma,
        black_lift,
        white_rolloff,
        contrast_s,
        softness,
        halation,
        grain,
        flat_share,
    }
}

/// Extract global and per-act Oklab 3-band [`GradeDna`] from sampled strip midframes.
pub fn extract_grade_dna_from_frames(
    frames: &[(f64, RgbaFrame)],
    duration_s: f64,
    acts: &[ActDna],
) -> (GradeDna, Vec<FrameGradeSample>) {
    let samples: Vec<FrameGradeSample> = frames
        .iter()
        .map(|(t, f)| analyze_frame_grade(*t, f))
        .collect();
    if samples.is_empty() {
        return (GradeDna::default(), samples);
    }

    let med_band = |get: fn(&FrameGradeSample) -> OklabBand| -> OklabBand {
        let mut ls: Vec<f64> = samples.iter().map(|s| f64::from(get(s).l)).collect();
        let mut a_s: Vec<f64> = samples.iter().map(|s| f64::from(get(s).a)).collect();
        let mut bs: Vec<f64> = samples.iter().map(|s| f64::from(get(s).b)).collect();
        OklabBand::new(
            round3(median_f64(&mut ls)),
            round3(median_f64(&mut a_s)),
            round3(median_f64(&mut bs)),
        )
    };
    let med_scalar = |get: fn(&FrameGradeSample) -> f64| -> f32 {
        let mut vals: Vec<f64> = samples.iter().map(get).collect();
        round3(median_f64(&mut vals))
    };

    let shadows = med_band(|s| s.shadows);
    let midtones = med_band(|s| s.midtones);
    let highlights = med_band(|s| s.highlights);
    let chroma = med_scalar(|s| s.chroma);
    let black_lift = med_scalar(|s| s.black_lift);
    let white_rolloff = med_scalar(|s| s.white_rolloff);
    let contrast_s = med_scalar(|s| s.contrast_s);
    let softness = med_scalar(|s| s.softness);
    let halation = med_scalar(|s| s.halation);
    let grain = med_scalar(|s| s.grain);

    let da = f64::from(highlights.a - shadows.a);
    let db = f64::from(highlights.b - shadows.b);
    let split_tone_hue_deg = if da.hypot(db) > 0.005 {
        let deg = db.atan2(da).to_degrees();
        round2(if deg < 0.0 { deg + 360.0 } else { deg })
    } else {
        0.0
    };

    let polarity = if midtones.l < 0.38 {
        GradePolarity::Dark
    } else if midtones.l > 0.66 {
        GradePolarity::Light
    } else if chroma >= 0.12 {
        GradePolarity::Chromatic
    } else {
        GradePolarity::Neutral
    };

    let mut per_act = Vec::new();
    if duration_s > 0.0 {
        for act in acts {
            let from = f64::from(act.start_frac) * duration_s;
            let to = f64::from(act.end_frac) * duration_s;
            let subset: Vec<&FrameGradeSample> = samples
                .iter()
                .filter(|s| s.t >= from - 0.15 && s.t <= to + 0.15)
                .collect();
            if subset.is_empty() {
                continue;
            }
            let avg_b = |get: fn(&FrameGradeSample) -> OklabBand| -> OklabBand {
                let n = subset.len() as f64;
                OklabBand::new(
                    round3(subset.iter().map(|s| f64::from(get(s).l)).sum::<f64>() / n),
                    round3(subset.iter().map(|s| f64::from(get(s).a)).sum::<f64>() / n),
                    round3(subset.iter().map(|s| f64::from(get(s).b)).sum::<f64>() / n),
                )
            };
            let n = subset.len() as f64;
            per_act.push(GradeActTint {
                role: act.role,
                shadows: avg_b(|s| s.shadows),
                midtones: avg_b(|s| s.midtones),
                highlights: avg_b(|s| s.highlights),
                chroma: round3(subset.iter().map(|s| s.chroma).sum::<f64>() / n),
                contrast_s: round3(subset.iter().map(|s| s.contrast_s).sum::<f64>() / n),
            });
        }
    }

    let grade = GradeDna {
        shadows,
        midtones,
        highlights,
        chroma,
        black_lift,
        white_rolloff,
        split_tone_hue_deg,
        contrast_s,
        softness,
        halation,
        grain,
        polarity,
        per_act,
        own_colors: false,
    };
    (grade, samples)
}

// --------------------------------------------------------------------------- Ink geometry math

struct InkMask {
    ink: Vec<u8>,
    width: usize,
    height: usize,
}

impl InkMask {
    fn at(&self, x: i64, y: i64) -> u8 {
        if x >= 0 && y >= 0 && (x as usize) < self.width && (y as usize) < self.height {
            self.ink[y as usize * self.width + x as usize]
        } else {
            0
        }
    }
}

/// Seven pure ink-geometry metrics matching `font_like.rs` (`weight`, `width`, `slant`, `corners`,
/// `contrast`, `rough`, `dots`) computed directly on a cropped text RGBA image.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub(crate) struct InkGeometry {
    pub weight: f64,
    pub width: f64,
    pub slant: f64,
    pub corners: f64,
    pub contrast: f64,
    pub rough: f64,
    pub dots: f64,
}

fn otsu_threshold(gray: &[u8]) -> u8 {
    let mut hist = [0.0_f64; 256];
    for &v in gray {
        hist[v as usize] += 1.0;
    }
    let total = gray.len().max(1) as f64;
    let sum: f64 = (0..256).map(|i| i as f64 * hist[i]).sum();
    let (mut below, mut sum_below, mut best, mut thresh) = (0.0, 0.0, 0.0, 128u8);
    for (i, &count) in hist.iter().enumerate() {
        below += count;
        if below <= 0.0 || below >= total {
            continue;
        }
        sum_below += i as f64 * count;
        let above = total - below;
        let between = below * above * (sum_below / below - (sum - sum_below) / above).powi(2);
        if between > best {
            best = between;
            thresh = i as u8;
        }
    }
    thresh
}

fn crop_to_ink_mask(img: &RgbaImage) -> Option<InkMask> {
    let (w, h) = (img.width() as usize, img.height() as usize);
    if w < 6 || h < 6 {
        return None;
    }
    let gray: Vec<u8> = img
        .pixels()
        .map(|p| {
            (0.299 * f64::from(p[0]) + 0.587 * f64::from(p[1]) + 0.114 * f64::from(p[2])).round()
                as u8
        })
        .collect();
    let thresh = otsu_threshold(&gray);
    let (mut border, mut bright) = (0usize, 0usize);
    for x in 0..w {
        for y in [0, h - 1] {
            border += 1;
            bright += usize::from(gray[y * w + x] > thresh);
        }
    }
    for y in 0..h {
        for x in [0, w - 1] {
            border += 1;
            bright += usize::from(gray[y * w + x] > thresh);
        }
    }
    let ink_is_dark = bright * 2 >= border;
    let raw: Vec<u8> = gray
        .iter()
        .map(|&v| u8::from(if ink_is_dark { v <= thresh } else { v > thresh }))
        .collect();

    // Tight ink bounds.
    let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0usize, 0usize);
    let mut any = false;
    for y in 0..h {
        for x in 0..w {
            if raw[y * w + x] != 0 {
                any = true;
                x0 = x0.min(x);
                x1 = x1.max(x);
                y0 = y0.min(y);
                y1 = y1.max(y);
            }
        }
    }
    if !any {
        return None;
    }
    let bw = x1 - x0 + 1;
    let bh = y1 - y0 + 1;
    if bh < 4 || bw < 4 {
        return None;
    }

    // Normalize ink height to NORMAL_INK_HEIGHT (64 px) with 4 px padding.
    let scale = NORMAL_INK_HEIGHT / bh as f64;
    let nw = ((bw as f64 * scale).round() as usize + 8).clamp(8, 1024);
    let nh = ((bh as f64 * scale).round() as usize + 8).clamp(8, 256);
    let mut ink = vec![0u8; nw * nh];
    for y in 4..nh.saturating_sub(4) {
        let sy = (((y - 4) as f64 / scale).floor() as usize).min(bh - 1);
        for x in 4..nw.saturating_sub(4) {
            let sx = (((x - 4) as f64 / scale).floor() as usize).min(bw - 1);
            ink[y * nw + x] = raw[(y0 + sy) * w + (x0 + sx)];
        }
    }
    Some(InkMask {
        ink,
        width: nw,
        height: nh,
    })
}

/// Measure 7 pure ink-geometry metrics directly from a cropped RGBA lettering image.
pub(crate) fn measure_ink_crop(
    img: &RgbaImage,
    letter_count: Option<usize>,
) -> Option<InkGeometry> {
    let mask = crop_to_ink_mask(img)?;
    let (width, height) = (mask.width as i64, mask.height as i64);
    let line_height = height as f64;
    let at = |x: i64, y: i64| mask.at(x, y);

    let mut smooth = vec![0u8; mask.ink.len()];
    for y in 0..height {
        for x in 0..width {
            let mut c = 0u8;
            for dy in -1..=1 {
                for dx in -1..=1 {
                    c += at(x + dx, y + dy);
                }
            }
            smooth[(y * width + x) as usize] = u8::from(c >= 5);
        }
    }
    let smooth_mask = InkMask {
        ink: smooth,
        width: mask.width,
        height: mask.height,
    };

    let (mut area, mut edge, mut smooth_edge) = (0usize, 0usize, 0usize);
    for y in 0..height {
        for x in 0..width {
            if at(x, y) != 0 {
                area += 1;
                if at(x - 1, y) == 0 || at(x + 1, y) == 0 || at(x, y - 1) == 0 || at(x, y + 1) == 0
                {
                    edge += 1;
                }
            }
            if smooth_mask.at(x, y) != 0
                && (smooth_mask.at(x - 1, y) == 0
                    || smooth_mask.at(x + 1, y) == 0
                    || smooth_mask.at(x, y - 1) == 0
                    || smooth_mask.at(x, y + 1) == 0)
            {
                smooth_edge += 1;
            }
        }
    }
    if area < 12 {
        return None;
    }

    let stroke = (2 * area) as f64 / edge.max(1) as f64;
    let run_median = |horizontal: bool| -> f64 {
        let mut runs = Vec::new();
        let (outer, inner) = if horizontal {
            (height, width)
        } else {
            (width, height)
        };
        for o in 0..outer {
            let mut r = 0.0;
            for i in 0..=inner {
                let on = i < inner && (if horizontal { at(i, o) } else { at(o, i) }) != 0;
                if on {
                    r += 1.0;
                } else if r > 0.0 {
                    runs.push(r);
                    r = 0.0;
                }
            }
        }
        median_f64(&mut runs)
    };
    let (stems, bars) = (run_median(true), run_median(false));
    let contrast = if stems > 0.0 && bars > 0.0 {
        (1.0 - stems.min(bars) / stems.max(bars)).clamp(0.0, 1.0)
    } else {
        0.0
    };

    // Connected components for dot share.
    let mut visited = vec![false; mask.ink.len()];
    let mut dot_area = 0usize;
    let mut stack = Vec::new();
    for start in 0..mask.ink.len() {
        if mask.ink[start] == 0 || visited[start] {
            continue;
        }
        visited[start] = true;
        stack.push(start);
        let (mut p_area, mut px0, mut py0, mut px1, mut py1) =
            (0usize, mask.width, mask.height, 0usize, 0usize);
        while let Some(cur) = stack.pop() {
            let (x, y) = (cur % mask.width, cur / mask.width);
            p_area += 1;
            px0 = px0.min(x);
            px1 = px1.max(x);
            py0 = py0.min(y);
            py1 = py1.max(y);
            for next in [
                (x > 0).then(|| cur - 1),
                (x + 1 < mask.width).then(|| cur + 1),
                (y > 0).then(|| cur - mask.width),
                (y + 1 < mask.height).then(|| cur + mask.width),
            ]
            .into_iter()
            .flatten()
            {
                if mask.ink[next] != 0 && !visited[next] {
                    visited[next] = true;
                    stack.push(next);
                }
            }
        }
        let pw = (px1 - px0 + 1) as f64;
        let ph = (py1 - py0 + 1) as f64;
        if pw < 0.3 * line_height
            && ph < 0.3 * line_height
            && pw / ph > 0.5
            && pw / ph < 2.0
            && p_area as f64 / (pw * ph) > 0.55
            && p_area > 3
        {
            dot_area += p_area;
        }
    }
    let dots = (dot_area as f64 / area as f64).clamp(0.0, 1.0);

    // Column runs for letter width & corners.
    let has_col: Vec<bool> = (0..mask.width)
        .map(|x| (0..mask.height).any(|y| mask.ink[y * mask.width + x] != 0))
        .collect();
    let join_px = if dots >= DOTTED_SHARE {
        0.1 * line_height
    } else {
        0.0
    };
    let mut col_runs = Vec::new();
    let mut cx = 0usize;
    while cx < mask.width {
        if !has_col[cx] {
            cx += 1;
            continue;
        }
        let mut end = cx;
        loop {
            while end + 1 < mask.width && has_col[end + 1] {
                end += 1;
            }
            let mut gap = end + 1;
            while gap < mask.width && !has_col[gap] {
                gap += 1;
            }
            if gap < mask.width && ((gap - end - 1) as f64) < join_px {
                end = gap;
                continue;
            }
            break;
        }
        col_runs.push((cx, end));
        cx = end + 1;
    }

    let count = letter_count
        .filter(|n| *n > 0)
        .unwrap_or(col_runs.len())
        .max(1) as f64;
    let ink_w: usize = col_runs.iter().map(|(a, b)| b - a + 1).sum();
    let width_ratio = (ink_w as f64 / count / line_height).clamp(0.15, 2.0);

    // Slant shear sweep (-30..=30 deg).
    let (mut slant_deg, mut sharpest) = (0i32, -1.0_f64);
    let mut profile = vec![0.0_f64; (width + 2 * height) as usize];
    for i in 0..61i32 {
        let deg = if i % 2 == 1 { (i + 1) / 2 } else { -i / 2 };
        let shear = (f64::from(deg) * std::f64::consts::PI / 180.0).tan();
        profile.fill(0.0);
        for y in 0..height {
            for x in 0..width {
                if at(x, y) != 0 {
                    let idx =
                        (x as f64 + (y as f64 - line_height * 0.5) * shear + line_height).round();
                    if idx >= 0.0 && (idx as usize) < profile.len() {
                        profile[idx as usize] += 1.0;
                    }
                }
            }
        }
        let score: f64 = profile.iter().map(|v| v * v).sum();
        if score > sharpest * 1.001 {
            sharpest = score;
            slant_deg = deg;
        }
    }

    // Corner squareness per letter run.
    let mut corners = Vec::new();
    for &(a, b) in &col_runs {
        let (a, b) = (a as i64, b as i64);
        let (mut n, mut y0, mut y1) = (0usize, height, 0i64);
        for y in 0..height {
            for x in a..=b {
                if at(x, y) != 0 {
                    n += 1;
                    y0 = y0.min(y);
                    y1 = y1.max(y);
                }
            }
        }
        if n < 10 {
            continue;
        }
        let (rw, rh) = (b - a + 1, y1 - y0 + 1);
        let side = (0.2 * rw.min(rh) as f64).round().max(2.0) as i64;
        let mut in_c = 0usize;
        for (ox, oy) in [
            (a, y0),
            (b - side + 1, y0),
            (a, y1 - side + 1),
            (b - side + 1, y1 - side + 1),
        ] {
            for y in oy..oy + side {
                for x in ox..ox + side {
                    in_c += usize::from(at(x, y));
                }
            }
        }
        let density = n as f64 / (rw * rh) as f64;
        corners.push(in_c as f64 / (4 * side * side) as f64 / density.max(0.05));
    }

    let rough = if smooth_edge > 0 {
        (edge as f64 / smooth_edge as f64 - 1.0).clamp(0.0, 1.0)
    } else {
        0.0
    };

    Some(InkGeometry {
        weight: (stroke / line_height).clamp(0.02, 0.95),
        width: width_ratio,
        slant: f64::from(slant_deg),
        corners: (median_f64(&mut corners).min(2.0) / 2.0).clamp(0.0, 1.0),
        contrast,
        rough,
        dots,
    })
}

/// Extract [`TypeDna`] from OCR samples, [`RefText`], and strip midframes.
pub(crate) fn extract_type_dna(
    samples: &[Sample],
    ref_text: Option<&RefText>,
    strip_frames: &[(f64, RgbaFrame)],
) -> TypeDna {
    let mut inks = Vec::new();
    let mut scrim_votes = 0usize;
    let mut crop_checks = 0usize;

    for (strip_t, frame) in strip_frames {
        if inks.len() >= MAX_INK_CROPS {
            break;
        }
        let Some(sample) = samples
            .iter()
            .filter(|s| (s.t - *strip_t).abs() <= 0.65 && !s.lines.is_empty())
            .min_by(|a, b| (a.t - *strip_t).abs().total_cmp(&(b.t - *strip_t).abs()))
        else {
            continue;
        };
        let Some(rgba_img) = RgbaImage::from_raw(frame.width, frame.height, frame.pixels.clone())
        else {
            continue;
        };
        // Pick the tallest readable line in this sample for ink geometry.
        let Some(best_line) = sample
            .lines
            .iter()
            .filter(|l| l.bx[3] >= 0.025 && l.s.chars().filter(|c| !c.is_whitespace()).count() >= 2)
            .max_by(|a, b| a.bx[3].total_cmp(&b.bx[3]))
        else {
            continue;
        };
        let [bx, by, bw, bh] = best_line.bx;
        let pad_x = (bw * 0.08).max(0.01);
        let pad_y = (bh * 0.12).max(0.01);
        let x0 = ((bx - pad_x).max(0.0) * f64::from(frame.width)).floor() as u32;
        let y0 = ((by - pad_y).max(0.0) * f64::from(frame.height)).floor() as u32;
        let x1 =
            (((bx + bw + pad_x).min(1.0) * f64::from(frame.width)).ceil() as u32).min(frame.width);
        let y1 = (((by + bh + pad_y).min(1.0) * f64::from(frame.height)).ceil() as u32)
            .min(frame.height);
        if x1 <= x0 + 6 || y1 <= y0 + 6 {
            continue;
        }
        let crop = image::imageops::crop_imm(&rgba_img, x0, y0, x1 - x0, y1 - y0).to_image();
        let chars = best_line.s.chars().filter(|c| !c.is_whitespace()).count();
        if let Some(geom) = measure_ink_crop(&crop, Some(chars)) {
            inks.push(geom);
            crop_checks += 1;
            // Check if crop background is markedly darker than overall frame (scrim indicator).
            let crop_luma: f64 = crop
                .pixels()
                .step_by(4)
                .map(|p| {
                    (0.2126 * f64::from(p[0]) + 0.7152 * f64::from(p[1]) + 0.0722 * f64::from(p[2]))
                        / 255.0
                })
                .sum::<f64>()
                / (crop.pixels().len() / 4).max(1) as f64;
            let frame_luma = kino_quality::pixels::brightness(frame, None) / 255.0;
            if frame_luma - crop_luma > 0.14 && crop_luma < 0.28 {
                scrim_votes += 1;
            }
        }
    }

    let med_ink = |f: fn(&InkGeometry) -> f64, fallback: f32| -> f32 {
        if inks.is_empty() {
            return fallback;
        }
        let mut vals: Vec<f64> = inks.iter().map(f).collect();
        round3(median_f64(&mut vals))
    };

    let mut heights: Vec<f64> = samples
        .iter()
        .flat_map(|s| &s.lines)
        .filter(|l| l.bx[3] >= 0.015 && l.s.chars().filter(|c| !c.is_whitespace()).count() >= 2)
        .map(|l| l.bx[3])
        .collect();
    let display_height_frac = if heights.is_empty() {
        ref_text
            .and_then(|t| t.limits.as_ref())
            .map_or(0.0, |l| l.height as f32)
    } else {
        round3(percentile_f64(&mut heights, 0.85))
    };
    let caption_height_frac = if heights.is_empty() {
        0.0
    } else {
        round3(percentile_f64(&mut heights, 0.25))
    };

    // Anchor zone from median center of readable lines.
    let mut xs = Vec::new();
    let mut ys = Vec::new();
    let mut edge_dists = Vec::new();
    for s in samples {
        for l in &s.lines {
            if l.bx[3] >= 0.02 {
                xs.push(l.bx[0] + l.bx[2] * 0.5);
                ys.push(l.bx[1] + l.bx[3] * 0.5);
                let d = l.bx[0]
                    .min(l.bx[1])
                    .min(1.0 - l.bx[0] - l.bx[2])
                    .min(1.0 - l.bx[1] - l.bx[3])
                    .max(0.0);
                edge_dists.push(d);
            }
        }
    }
    let anchor_zone = if xs.is_empty() {
        TypeAnchorZone::Center
    } else {
        let mx = median_f64(&mut xs);
        let my = median_f64(&mut ys);
        let med_edge = median_f64(&mut edge_dists);
        if my < 0.28 {
            TypeAnchorZone::Top
        } else if my > 0.72 {
            TypeAnchorZone::Bottom
        } else if mx < 0.28 {
            TypeAnchorZone::Left
        } else if mx > 0.72 {
            TypeAnchorZone::Right
        } else if med_edge < 0.06 {
            TypeAnchorZone::Edge
        } else {
            TypeAnchorZone::Center
        }
    };

    let backdrop_style = if ref_text.is_some_and(|t| t.on_plain >= 0.55) {
        TypeBackdropStyle::Card
    } else if crop_checks > 0 && scrim_votes * 2 >= crop_checks {
        TypeBackdropStyle::Scrim
    } else if ref_text.is_some_and(|t| t.on_plain >= 0.25) {
        TypeBackdropStyle::Cutout
    } else {
        TypeBackdropStyle::None
    };

    let dominant_reveal = match ref_text.and_then(|t| t.dominant.as_deref()) {
        Some("words") => TypeRevealKind::Words,
        Some("letters") => TypeRevealKind::Letters,
        Some("slides") => TypeRevealKind::Slides,
        Some("grows") => TypeRevealKind::Grows,
        Some("clip") => TypeRevealKind::Clip,
        _ => TypeRevealKind::Whole,
    };

    // Hold median from tracked lines, falling back to RefText.limits.hold.
    let tracks = track_text(samples);
    let spacing = ref_text.map_or(0.25, |t| 1.0 / t.per_second.max(1.0));
    let mut holds: Vec<f64> = tracks.iter().map(|tr| tr.hold_seconds(spacing)).collect();
    let hold_median_s = if !holds.is_empty() {
        round2(median_f64(&mut holds))
    } else {
        ref_text
            .and_then(|t| t.limits.as_ref())
            .map_or(0.0, |l| l.hold as f32)
    };

    TypeDna {
        weight: med_ink(|g| g.weight, 0.16),
        width: med_ink(|g| g.width, 0.62),
        slant: med_ink(|g| g.slant, 0.0),
        corners: med_ink(|g| g.corners, 0.4),
        contrast: med_ink(|g| g.contrast, 0.2),
        rough: med_ink(|g| g.rough, 0.05),
        dots: med_ink(|g| g.dots, 0.0),
        display_height_frac,
        caption_height_frac,
        lowercase_share: ref_text.and_then(|t| t.lowercase).unwrap_or(0.0) as f32,
        anchor_zone,
        backdrop_style,
        dominant_reveal,
        text_share: ref_text.map_or(0.0, |t| t.share as f32),
        hold_median_s,
    }
}

// --------------------------------------------------------------------------- Shot, Act & Move DNA

fn classify_shot_scale(
    kf: Option<&VisionKeyframe>,
    sample: Option<&Sample>,
    grade: Option<&FrameGradeSample>,
) -> (ShotScale, f32, f32, f32, f32, f32) {
    let (mut sal_x, mut sal_y) = (0.5_f64, 0.5_f64);
    let mut face_cover = 0.0_f64;
    let mut max_face_h = 0.0_f64;
    let mut subject_cover = 0.0_f64;
    let mut max_person_h = 0.0_f64;

    if let Some(k) = kf {
        if !k.saliency.is_empty() {
            let (mut wx, mut wy, mut wa) = (0.0, 0.0, 0.0);
            for b in &k.saliency {
                let area = (b[2] * b[3]).max(1e-4);
                wx += (b[0] + b[2] * 0.5) * area;
                wy += (b[1] + b[3] * 0.5) * area;
                wa += area;
            }
            if wa > 0.0 {
                sal_x = (wx / wa).clamp(0.0, 1.0);
                sal_y = (wy / wa).clamp(0.0, 1.0);
            }
        }
        for f in &k.faces {
            face_cover += (f[2] * f[3]).max(0.0);
            max_face_h = max_face_h.max(f[3]);
        }
        face_cover = face_cover.clamp(0.0, 1.0);
        for p in &k.people {
            subject_cover = subject_cover.max((p[2] * p[3]).clamp(0.0, 1.0));
            max_person_h = max_person_h.max(p[3]);
        }
        if k.foreground_cover > 0.0 {
            subject_cover = subject_cover.max(k.foreground_cover);
        } else {
            for fg in &k.foreground {
                subject_cover = subject_cover.max((fg[2] * fg[3]).clamp(0.0, 1.0));
            }
        }
        if k.saliency.is_empty()
            && let Some(first) = k.faces.first().or_else(|| k.people.first())
        {
            sal_x = (first[0] + first[2] * 0.5).clamp(0.0, 1.0);
            sal_y = (first[1] + first[3] * 0.5).clamp(0.0, 1.0);
        }
    }

    let (text_lines, text_area, small_lines, is_plain) = match sample {
        Some(s) => {
            let area: f64 = s
                .lines
                .iter()
                .filter(|l| l.bx[3] >= 0.02)
                .map(|l| l.bx[2] * l.bx[3])
                .sum();
            let small = s.lines.iter().filter(|l| l.bx[3] < 0.045).count();
            (s.lines.len(), area, small, s.plain)
        }
        None => (0, 0.0, 0, false),
    };

    let flat_share = grade.map_or(0.0, |g| g.flat_share);
    let graphic_ratio =
        ((if is_plain { 0.55 } else { 0.0 }) + (flat_share * 0.45) + (text_area * 1.4).min(0.45))
            .clamp(0.0, 1.0);

    let scale = if (is_plain && text_area >= 0.02) || (text_area >= 0.16 && face_cover < 0.03) {
        ShotScale::TextCard
    } else if text_lines >= 4 && small_lines >= 3 && face_cover < 0.03 {
        ShotScale::Ui
    } else if graphic_ratio >= 0.68 && face_cover < 0.02 && subject_cover < 0.15 {
        ShotScale::Graphic
    } else if face_cover >= 0.22 || max_face_h >= 0.45 {
        ShotScale::Ecu
    } else if face_cover >= 0.09 || max_face_h >= 0.28 {
        ShotScale::Cu
    } else if face_cover >= 0.035 || (max_person_h >= 0.65 && face_cover > 0.0) {
        ShotScale::Mcu
    } else if subject_cover >= 0.22 || max_person_h >= 0.35 {
        ShotScale::Ms
    } else {
        ShotScale::Ws
    };

    (
        scale,
        round3(sal_x),
        round3(sal_y),
        round3(subject_cover),
        round3(face_cover),
        round3(graphic_ratio),
    )
}

fn build_shots_dna(
    trajectories: &[ShotTrajectorySummary],
    keyframes: &[VisionKeyframe],
    text_samples: &[Sample],
    grade_samples: &[FrameGradeSample],
    fallback_grade: &GradeDna,
) -> Vec<ShotDna> {
    trajectories
        .iter()
        .map(|traj| {
            let mid = (traj.start_s + traj.end_s) * 0.5;
            let dur = (traj.end_s - traj.start_s).max(0.04);
            let kf = keyframes
                .iter()
                .filter(|k| k.t >= traj.start_s - 0.5 && k.t <= traj.end_s + 0.5)
                .min_by(|a, b| (a.t - mid).abs().total_cmp(&(b.t - mid).abs()));
            let sample = text_samples
                .iter()
                .filter(|s| s.t >= traj.start_s - 0.35 && s.t <= traj.end_s + 0.35)
                .min_by(|a, b| (a.t - mid).abs().total_cmp(&(b.t - mid).abs()));
            let g = grade_samples
                .iter()
                .min_by(|a, b| (a.t - mid).abs().total_cmp(&(b.t - mid).abs()));
            let (scale, sal_x, sal_y, subj, face, graphic) = classify_shot_scale(kf, sample, g);
            let (l, a, b, contrast) = match g {
                Some(g) => (
                    round3(g.mean_l),
                    round3(g.mean_a),
                    round3(g.mean_b),
                    round3(g.contrast_s),
                ),
                None => (
                    fallback_grade.midtones.l,
                    fallback_grade.midtones.a,
                    fallback_grade.midtones.b,
                    fallback_grade.contrast_s,
                ),
            };
            ShotDna {
                start_s: round3(traj.start_s),
                dur_s: round3(dur),
                scale,
                saliency_x: sal_x,
                saliency_y: sal_y,
                subject_cover: subj,
                face_cover: face,
                graphic_ratio: graphic,
                camera: traj.to_camera_curve_dna(),
                oklab_l: l,
                oklab_a: a,
                oklab_b: b,
                contrast,
            }
        })
        .collect()
}

fn map_music_section_role(kind: &str, frac: f64) -> ActRole {
    match kind.to_ascii_lowercase().as_str() {
        "intro" => ActRole::Intro,
        "outro" => ActRole::Outro,
        "drop" => ActRole::Drop,
        "lift" | "build" => ActRole::Build,
        "switch" | "turn" => ActRole::Turn,
        "breath" | "break" | "rest" => ActRole::Breath,
        "climax" | "peak" => ActRole::Climax,
        _ => {
            if frac < 0.2 {
                ActRole::Intro
            } else if frac > 0.8 {
                ActRole::Outro
            } else if frac > 0.55 {
                ActRole::Drop
            } else {
                ActRole::Build
            }
        }
    }
}

fn build_act_arc(
    duration_s: f64,
    shots: &[ShotDna],
    trajectories: &[ShotTrajectorySummary],
    sections: &[MusicSectionSummary],
    integrated_lufs: f32,
) -> Vec<ActDna> {
    if duration_s <= 0.0 {
        return Vec::new();
    }
    let mut bounds: Vec<(f64, f64, ActRole)> = Vec::new();
    let usable_sections: Vec<&MusicSectionSummary> = sections
        .iter()
        .filter(|s| s.at >= 0.0 && s.at < duration_s - 0.5)
        .collect();

    if usable_sections.len() >= 2 {
        for (i, sec) in usable_sections.iter().take(5).enumerate() {
            let start = sec.at.clamp(0.0, duration_s);
            let end = usable_sections
                .get(i + 1)
                .map_or(duration_s, |n| n.at.clamp(start + 0.2, duration_s));
            if end - start >= 0.4 {
                bounds.push((
                    start / duration_s,
                    end / duration_s,
                    map_music_section_role(&sec.kind, start / duration_s),
                ));
            }
        }
    }

    if bounds.is_empty() {
        // Default 3- or 4-act structural arc based on duration.
        if duration_s < 12.0 {
            bounds.push((0.0, 0.35, ActRole::Intro));
            bounds.push((0.35, 1.0, ActRole::Drop));
        } else {
            bounds.push((0.0, 0.20, ActRole::Intro));
            bounds.push((0.20, 0.50, ActRole::Build));
            bounds.push((0.50, 0.85, ActRole::Drop));
            bounds.push((0.85, 1.0, ActRole::Outro));
        }
    }

    bounds
        .into_iter()
        .map(|(sf, ef, role)| {
            let from_s = sf * duration_s;
            let to_s = ef * duration_s;
            let span_s = (to_s - from_s).max(0.5);
            let act_shots: Vec<&ShotDna> = shots
                .iter()
                .filter(|s| {
                    let mid = f64::from(s.start_s + s.dur_s * 0.5);
                    mid >= from_s && mid <= to_s
                })
                .collect();
            let mut durs: Vec<f64> = act_shots.iter().map(|s| f64::from(s.dur_s)).collect();
            let cuts_in_act = act_shots.len().saturating_sub(1);
            let cuts_per_10s = (cuts_in_act as f64 / span_s) * 10.0;
            let p10 = percentile_f64(&mut durs, 0.10);
            let p50 = percentile_f64(&mut durs, 0.50);
            let p90 = percentile_f64(&mut durs, 0.90);
            let act_trajs: Vec<&ShotTrajectorySummary> = trajectories
                .iter()
                .filter(|t| {
                    let mid = (t.start_s + t.end_s) * 0.5;
                    mid >= from_s && mid <= to_s
                })
                .collect();
            let motion_energy = if act_trajs.is_empty() {
                0.0
            } else {
                act_trajs.iter().map(|t| t.motion_energy).sum::<f64>() / act_trajs.len() as f64
            };
            let graphic_ratio = if act_shots.is_empty() {
                0.0
            } else {
                act_shots
                    .iter()
                    .map(|s| f64::from(s.graphic_ratio))
                    .sum::<f64>()
                    / act_shots.len() as f64
            };
            let lufs_offset = match role {
                ActRole::Intro | ActRole::Breath | ActRole::Outro => -2.5_f32,
                ActRole::Drop | ActRole::Climax => 1.5_f32,
                ActRole::Build | ActRole::Turn => 0.0_f32,
            };
            ActDna {
                role,
                start_frac: round3(sf),
                end_frac: round3(ef),
                cuts_per_10s: round2(cuts_per_10s),
                shot_len_p10: round2(p10),
                shot_len_p50: round2(p50),
                shot_len_p90: round2(p90),
                motion_energy: round3(motion_energy),
                graphic_ratio: round3(graphic_ratio),
                loudness_lufs: round2(f64::from(integrated_lufs + lufs_offset)),
            }
        })
        .collect()
}

fn extract_moves(
    duration_s: f64,
    arc: &[ActDna],
    shots: &[ShotDna],
    transitions: &[TransitionDna],
    grade: &GradeDna,
    typography: &TypeDna,
    sound: &SoundDna,
) -> Vec<ExtractedMove> {
    let mut fx_tags = Vec::new();
    if grade.halation >= 0.20 {
        fx_tags.push("halation".to_string());
    }
    if grade.grain >= 0.18 {
        fx_tags.push("grain".to_string());
    }
    if grade.softness >= 0.28 {
        fx_tags.push("soft-glow".to_string());
    }
    if grade.contrast_s >= 0.62 {
        fx_tags.push("high-contrast".to_string());
    }

    let role_at = |t_s: f32| -> ActRole {
        let frac = if duration_s > 0.0 {
            t_s / duration_s as f32
        } else {
            0.0
        };
        arc.iter()
            .find(|a| frac >= a.start_frac && frac <= a.end_frac)
            .map_or(ActRole::Drop, |a| a.role)
    };

    // Rank shots by salience (optical transitions, dynamic camera, short kinetic beats).
    let mut scored: Vec<(f32, usize, TransitionKind, String)> = shots
        .iter()
        .enumerate()
        .map(|(idx, shot)| {
            let trans = transitions
                .iter()
                .find(|t| (t.at_s - shot.start_s).abs() <= 0.18)
                .map_or(TransitionKind::HardCut, |t| t.kind);
            let mut salience = 0.2_f32;
            if trans.is_optical() {
                salience += 0.45;
            } else if trans == TransitionKind::CutInMotion {
                salience += 0.25;
            }
            if shot.camera.kind != CameraMoveKind::Static {
                salience += 0.25;
            }
            if matches!(
                shot.scale,
                ShotScale::TextCard | ShotScale::Ecu | ShotScale::Graphic
            ) {
                salience += 0.15;
            }
            let sfx = sound
                .accents
                .get(idx % sound.accents.len().max(1))
                .map(|a| a.label.clone())
                .unwrap_or_default();
            (salience, idx, trans, sfx)
        })
        .collect();
    scored.sort_by(|a, b| b.0.total_cmp(&a.0));

    let mut moves = Vec::new();
    for (_, idx, trans, sfx_label) in scored.into_iter().take(MAX_EXTRACTED_MOVES) {
        let shot = &shots[idx];
        let act_role = role_at(shot.start_s);
        let beat_role = if trans.is_optical() || shot.camera.kind == CameraMoveKind::Whip {
            "impact-turn"
        } else if shot.scale == ShotScale::TextCard {
            "title-beat"
        } else if sound.beat_lock_ratio >= 0.65 {
            "downbeat"
        } else {
            "phrase"
        };
        moves.push(ExtractedMove {
            act_role,
            beat_role: beat_role.to_string(),
            shot_scale: shot.scale,
            camera_kind: shot.camera.kind,
            transition_kind: trans,
            fx_tags: fx_tags.clone(),
            type_reveal: typography.dominant_reveal,
            sfx_label,
        });
    }
    moves
}

/// Compute a deterministic `[0.0, 1.0]` richness score for a [`RefDna`] rewarding real editing
/// craft (pacing variety, framing diversity, camera motion, transition craft, tonal depth, audio
/// lock) and penalizing static/single-shot loops.
pub fn compute_richness_score(dna: &RefDna) -> f32 {
    if dna.shots.is_empty() || dna.duration_s <= 0.0 {
        return 0.0;
    }
    // 1. Pacing & shot count diversity (0..0.25).
    let shot_count_score = ((dna.shots.len() as f64 - 1.0).max(0.0) / 14.0).clamp(0.0, 1.0);
    let mut durs: Vec<f64> = dna.shots.iter().map(|s| f64::from(s.dur_s)).collect();
    let med = median_f64(&mut durs).max(0.1);
    let spread = (percentile_f64(&mut durs, 0.90) - percentile_f64(&mut durs, 0.10)).max(0.0);
    let pacing_variety = (spread / med / 1.5).clamp(0.0, 1.0);
    let pacing_pts = 0.25 * (0.55 * shot_count_score + 0.45 * pacing_variety);

    // 2. Framing / scale variety (0..0.20).
    let unique_scales: std::collections::HashSet<ShotScale> =
        dna.shots.iter().map(|s| s.scale).collect();
    let scale_pts = 0.20 * ((unique_scales.len() as f64 - 1.0).max(0.0) / 4.0).clamp(0.0, 1.0);

    // 3. Camera & transition craft (0..0.20).
    let unique_cams: std::collections::HashSet<CameraMoveKind> =
        dna.shots.iter().map(|s| s.camera.kind).collect();
    let non_hard = dna
        .transitions
        .iter()
        .filter(|t| t.kind != TransitionKind::HardCut)
        .count();
    let trans_ratio = if dna.transitions.is_empty() {
        0.0
    } else {
        (non_hard as f64 / dna.transitions.len() as f64).clamp(0.0, 1.0)
    };
    let cam_pts = 0.20
        * (0.5 * ((unique_cams.len() as f64 - 1.0).max(0.0) / 3.0).clamp(0.0, 1.0)
            + 0.5 * trans_ratio);

    // 4. Tonal & optical grade depth (0..0.15).
    let grade_depth = (f64::from(dna.grade.contrast_s) * 0.6
        + f64::from(dna.grade.chroma) * 1.5
        + f64::from(dna.grade.halation + dna.grade.grain + dna.grade.softness) * 0.25)
        .clamp(0.0, 1.0);
    let grade_pts = 0.15 * grade_depth;

    // 5. Sound & rhythm craft (0..0.20).
    let bpm_ok = if (60.0..=200.0).contains(&dna.sound.bpm) {
        0.35
    } else {
        0.0
    };
    let lock_ok = f64::from(dna.sound.beat_lock_ratio) * 0.35;
    let accent_ok = (dna.sound.accents.len() as f64 / 4.0).clamp(0.0, 1.0) * 0.30;
    let sound_pts = 0.20 * (bpm_ok + lock_ok + accent_ok);

    round3((pacing_pts + scale_pts + cam_pts + grade_pts + sound_pts).clamp(0.0, 1.0))
}

/// Decode strip midframes (index 3 of 6 frames, i.e., the cut/moment frame) for Oklab & OCR ink.
pub(crate) fn decode_strip_midframes(strips: &[Strip]) -> Vec<(f64, RgbaFrame)> {
    let mut frames = Vec::with_capacity(strips.len());
    for strip in strips {
        let Ok(img) = image::open(&strip.file) else {
            continue;
        };
        let rgba = img.to_rgba8();
        let frame_w = rgba.width() / STRIP_FRAMES;
        let h = rgba.height();
        if frame_w == 0 || h == 0 {
            continue;
        }
        let idx = (STRIP_FRAMES / 2).min(STRIP_FRAMES.saturating_sub(1));
        let raw = rgba.as_raw();
        let mut pixels = Vec::with_capacity((frame_w * h * 4) as usize);
        for y in 0..h {
            let at = ((y * rgba.width() + idx * frame_w) * 4) as usize;
            let end = at + (frame_w * 4) as usize;
            if end <= raw.len() {
                pixels.extend_from_slice(&raw[at..end]);
            }
        }
        if pixels.len() == (frame_w * h * 4) as usize {
            frames.push((
                strip.at,
                RgbaFrame {
                    width: frame_w,
                    height: h,
                    pixels,
                    cover: None,
                    script_issues: Vec::new(),
                },
            ));
        }
    }
    frames
}

/// Inputs for assembling a complete [`RefDna`] from extracted video, Vision, strip, and audio data.
pub(crate) struct RefDnaBuildInput<'a> {
    pub ref_id: &'a str,
    pub source_size: u64,
    pub source_mtime: i64,
    pub duration_s: f64,
    pub fps: f64,
    pub cuts: &'a [f64],
    pub vision: &'a VisionExtract,
    pub ref_text: Option<&'a RefText>,
    pub strip_frames: &'a [(f64, RgbaFrame)],
    pub sound: SoundDna,
    pub music_sections: &'a [MusicSectionSummary],
}

/// Assemble a complete [`RefDna`] (arc, per-shot framing/camera, transitions, Oklab grade,
/// ink-geometry typography, sound blueprint, extracted move bank, style vector, richness score).
pub(crate) fn build_ref_dna(input: RefDnaBuildInput<'_>) -> RefDna {
    let duration_s = input.duration_s.max(0.0);
    let trajectories =
        summarize_shot_trajectories(&input.vision.transforms, input.cuts, duration_s);
    let transitions = classify_cut_transitions(
        &input.vision.transforms,
        input.cuts,
        &input.vision.frame_lumas,
        input.vision.fps.max(12.0),
        &input.vision.cut_feature_sims,
    );

    // First pass global grade + per-frame samples so shot Oklab stats are populated before acts.
    let (mut grade, grade_samples) =
        extract_grade_dna_from_frames(input.strip_frames, duration_s, &[]);
    let shots = build_shots_dna(
        &trajectories,
        &input.vision.keyframes,
        &input.vision.text_samples,
        &grade_samples,
        &grade,
    );
    let arc = build_act_arc(
        duration_s,
        &shots,
        &trajectories,
        input.music_sections,
        input.sound.integrated_lufs,
    );
    // Compute per-act Oklab tints now that the act arc is established.
    if !arc.is_empty() && !input.strip_frames.is_empty() {
        let (with_acts, _) = extract_grade_dna_from_frames(input.strip_frames, duration_s, &arc);
        grade = with_acts;
    }

    let typography = extract_type_dna(
        &input.vision.text_samples,
        input.ref_text,
        input.strip_frames,
    );
    let moves = extract_moves(
        duration_s,
        &arc,
        &shots,
        &transitions,
        &grade,
        &typography,
        &input.sound,
    );

    let mut dna = RefDna {
        version: REF_DNA_VERSION,
        ref_id: input.ref_id.to_string(),
        source_size: input.source_size,
        source_mtime: input.source_mtime,
        duration_s: round2(duration_s),
        fps: round2(input.fps),
        arc,
        shots,
        transitions,
        grade,
        typography,
        sound: input.sound,
        moves,
        style_vec: Default::default(),
        richness_score: 0.0,
    };
    dna.richness_score = compute_richness_score(&dna);
    dna.refresh_style_vec();
    dna
}

/// File `(size, mtime_epoch_s)` stamp used as the `kino_store::dna_cache` key.
pub(crate) fn file_stamp(path: &Path) -> (u64, i64) {
    let Ok(meta) = std::fs::metadata(path) else {
        return (0, 0);
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0, |d| d.as_secs() as i64);
    (meta.len(), mtime)
}

/// Persist `RefDna` via `kino_store::dna_cache::save_ref_dna`.
pub(crate) fn save_ref_dna_cached(data_dir: &Path, dna: &RefDna) -> Result<(), String> {
    kino_store::dna_cache::save_ref_dna(data_dir, dna)
        .map(|_| ())
        .map_err(|e| e.to_string())
}

/// Load a cached [`RefDna`] for a [`RefRecord`] using its stored `dna_stamp` or `file` metadata.
pub(crate) fn load_cached_ref_dna_for_record(
    data_dir: &Path,
    record: &RefRecord,
) -> Option<RefDna> {
    let (size, mtime) = record
        .dna_stamp
        .or_else(|| {
            record
                .file
                .as_deref()
                .map(Path::new)
                .filter(|p| p.is_file())
                .map(file_stamp)
        })
        .unwrap_or((0, 0));
    if size > 0
        && let Ok(Some(dna)) =
            kino_store::dna_cache::load_ref_dna(data_dir, &record.id, size, mtime)
    {
        return Some(dna);
    }
    // Fallback: if the clip file was pruned from the 512 MiB LRU cache, read the cached JSON by id
    // when its schema version matches REF_DNA_VERSION.
    let path = kino_store::dna_cache::ref_dna_path(data_dir, &record.id).ok()?;
    let bytes = std::fs::read(path).ok()?;
    let dna: RefDna = serde_json::from_slice(&bytes).ok()?;
    (dna.version == REF_DNA_VERSION && dna.ref_id == record.id).then_some(dna)
}

// --------------------------------------------------------------------------- Compact DNA Readout

fn top_distribution<K: Copy + Ord>(
    map: &BTreeMap<K, f32>,
    name: fn(K) -> &'static str,
    limit: usize,
) -> Vec<(String, f32)> {
    let mut items: Vec<(String, f32)> = map
        .iter()
        .map(|(&k, &v)| (name(k).to_string(), round2(f64::from(v))))
        .collect();
    items.sort_by(|a, b| b.1.total_cmp(&a.1));
    items.truncate(limit);
    items
}

fn scale_distribution(shots: &[ShotDna]) -> BTreeMap<ShotScale, f32> {
    let mut counts: BTreeMap<ShotScale, u32> = BTreeMap::new();
    for s in shots {
        *counts.entry(s.scale).or_insert(0) += 1;
    }
    let total = shots.len() as f32;
    if total <= 0.0 {
        return BTreeMap::new();
    }
    counts
        .into_iter()
        .map(|(k, c)| (k, c as f32 / total))
        .collect()
}

fn fmt_mix(items: &[(String, f32)]) -> String {
    if items.is_empty() {
        return "none".to_string();
    }
    items
        .iter()
        .map(|(k, v)| format!("{k} {}%", (v * 100.0).round() as i32))
        .collect::<Vec<_>>()
        .join(", ")
}

fn anchor_zone_str(zone: TypeAnchorZone) -> &'static str {
    match zone {
        TypeAnchorZone::Top => "top",
        TypeAnchorZone::Center => "center",
        TypeAnchorZone::Bottom => "bottom",
        TypeAnchorZone::Left => "left",
        TypeAnchorZone::Right => "right",
        TypeAnchorZone::Edge => "edge",
    }
}

fn backdrop_style_str(style: TypeBackdropStyle) -> &'static str {
    match style {
        TypeBackdropStyle::None => "none",
        TypeBackdropStyle::Scrim => "scrim",
        TypeBackdropStyle::Cutout => "cutout",
        TypeBackdropStyle::Card => "card",
    }
}

fn shot_len_stats(durs: &[f64]) -> (f64, f64, f64, f64) {
    if durs.is_empty() {
        return (0.0, 0.0, 0.0, 0.0);
    }
    let mut sorted = durs.to_vec();
    sorted.sort_by(f64::total_cmp);
    let min = sorted[0];
    let max = *sorted.last().unwrap_or(&min);
    let p50 = median_f64(&mut sorted);
    let mean = durs.iter().sum::<f64>() / durs.len() as f64;
    let cv = if durs.len() >= 2 && mean > 1e-4 {
        let var = durs.iter().map(|d| (d - mean).powi(2)).sum::<f64>() / durs.len() as f64;
        var.sqrt() / mean
    } else {
        0.0
    };
    (min, p50, max, cv)
}

fn classify_pacing_cv(cv: f64, shot_count: usize) -> &'static str {
    if cv >= 0.45 {
        "high-contrast bursts & holds"
    } else if cv >= 0.25 {
        "varied rhythm"
    } else if cv < 0.22 && shot_count >= 4 {
        "WARNING: monotonous pacing"
    } else {
        "steady pacing"
    }
}

fn transition_at_shot(dna: &RefDna, start_s: f32) -> Option<TransitionKind> {
    dna.transitions
        .iter()
        .find(|t| (t.at_s - start_s).abs() <= 0.18)
        .map(|t| t.kind)
}

fn sample_storyboard_indices(len: usize, limit: usize) -> Vec<usize> {
    if len == 0 || limit == 0 {
        return Vec::new();
    }
    if len <= limit {
        return (0..len).collect();
    }
    if limit == 1 {
        return vec![0];
    }
    let mut indices = Vec::with_capacity(limit);
    for i in 0..limit {
        let raw = (i as f64 * (len - 1) as f64) / (limit - 1) as f64;
        let idx = raw.round() as usize;
        if indices.last().copied() != Some(idx) {
            indices.push(idx);
        }
    }
    indices
}

fn collect_text_beats(record: Option<&RefRecord>) -> Vec<(f64, String)> {
    let Some(fp) = record.and_then(|r| r.fingerprint.as_ref()) else {
        return Vec::new();
    };
    let mut seen = std::collections::HashSet::new();
    let mut beats = Vec::new();
    for hit in crate::ref_text::clear_text(&fp.text_hits) {
        let clean = hit.text.split_whitespace().collect::<Vec<_>>().join(" ");
        if clean.is_empty() {
            continue;
        }
        let key = clean.to_ascii_lowercase();
        if !seen.insert(key) {
            continue;
        }
        let clipped: String = if clean.chars().count() > 36 {
            let head: String = clean.chars().take(33).collect();
            format!("{head}...")
        } else {
            clean
        };
        beats.push((round2(hit.t) as f64, clipped));
        if beats.len() >= 4 {
            break;
        }
    }
    beats
}

fn build_craft_diagnosis(
    dna: &RefDna,
    pacing_cv: f64,
    unique_cams: usize,
    text_card_share: f64,
) -> (Vec<String>, Vec<String>) {
    let mut steal = Vec::new();
    let mut caution = Vec::new();
    let s = &dna.sound;
    let g = &dna.grade;

    if s.beat_lock_ratio >= 0.65 {
        steal.push(format!("beat-lock {:.0}%", s.beat_lock_ratio * 100.0));
    }
    if s.dropout_before_drop >= 0.15 {
        steal.push(format!("pre-drop silence {:.2}s", s.dropout_before_drop));
    }
    let optical_count = dna
        .transitions
        .iter()
        .filter(|t| t.kind.is_optical())
        .count();
    if optical_count > 0 {
        steal.push(format!("optical transitions ({optical_count})"));
    }
    if text_card_share >= 0.15 {
        steal.push(format!("intertitle rhythm {:.0}%", text_card_share * 100.0));
    }
    if pacing_cv >= 0.45 {
        steal.push(format!("high pacing variance (cv={pacing_cv:.2})"));
    }
    if unique_cams >= 3 {
        steal.push(format!("camera variety ({unique_cams} moves)"));
    }
    if s.jl_lead_ms >= 80.0 || s.jl_trail_ms >= 80.0 {
        steal.push(format!(
            "J/L overlaps (+{:.0}/-{:.0}ms)",
            s.jl_lead_ms, s.jl_trail_ms
        ));
    }
    if g.halation >= 0.20 || g.grain >= 0.18 || g.softness >= 0.28 {
        steal.push("film optics".to_string());
    }
    if steal.is_empty() && !dna.shots.is_empty() {
        steal.push("clean pacing baseline".to_string());
    }

    if pacing_cv < 0.22 && dna.shots.len() >= 4 {
        caution.push(format!(
            "flat pacing (cv={pacing_cv:.2}), vary bursts & holds"
        ));
    }
    if dna.shots.len() >= 4 && unique_cams <= 1 {
        caution.push("low camera variety (single move class)".to_string());
    }
    let non_hard = dna
        .transitions
        .iter()
        .filter(|t| t.kind != TransitionKind::HardCut)
        .count();
    if dna.transitions.len() >= 4 && non_hard == 0 {
        caution.push("hard-cuts only, add motion bridges".to_string());
    }
    if dna.richness_score < 0.35 && !dna.shots.is_empty() {
        caution.push(format!(
            "low richness ({:.2}), borrow selectively",
            dna.richness_score
        ));
    }

    (steal, caution)
}

/// Format a compact human/agent DNA summary (~250-850 tokens). NEVER dumps raw shot arrays or
/// 512-d CLAP vectors into tool replies.
pub fn format_compact_dna_summary(dna: &RefDna) -> (String, Value) {
    format_compact_dna_summary_with_record(dna, None)
}

/// Format a compact DNA summary enriched with record-level OCR text beats when available.
pub(crate) fn format_compact_dna_summary_with_record(
    dna: &RefDna,
    record: Option<&RefRecord>,
) -> (String, Value) {
    let scale_map = scale_distribution(&dna.shots);
    let cam_map = camera_distribution(&dna.shots);
    let scales = top_distribution(&scale_map, ShotScale::as_str, 4);
    let cameras = top_distribution(&cam_map, CameraMoveKind::as_str, 4);
    let transitions = top_distribution(
        &transition_distribution(&dna.transitions),
        TransitionKind::as_str,
        4,
    );

    // Hook anatomy (0..3.5s).
    let hook_cuts = dna
        .shots
        .iter()
        .filter(|sh| sh.start_s > 0.01 && sh.start_s <= 3.5)
        .count();
    let hook_steps: Vec<String> = dna
        .shots
        .iter()
        .filter(|sh| sh.start_s < 3.5)
        .take(4)
        .map(|sh| {
            let end = sh.start_s + sh.dur_s;
            let trans = transition_at_shot(dna, sh.start_s)
                .filter(|k| *k != TransitionKind::HardCut)
                .map(|k| format!("({})", k.as_str()))
                .unwrap_or_default();
            format!(
                "{:.1}-{:.1}s {}/{}{trans}",
                sh.start_s,
                end,
                sh.scale.as_str(),
                sh.camera.kind.as_str()
            )
        })
        .collect();
    let hook_summary = if hook_steps.is_empty() {
        "none".to_string()
    } else {
        format!("{hook_cuts} cuts [{}]", hook_steps.join(" -> "))
    };

    // Pacing signature & rhythm contrast.
    let shot_durs: Vec<f64> = dna.shots.iter().map(|sh| f64::from(sh.dur_s)).collect();
    let (dur_min, dur_p50, dur_max, pacing_cv) = shot_len_stats(&shot_durs);
    let pacing_label = classify_pacing_cv(pacing_cv, dna.shots.len());

    // Chronological storyboard recipe (up to 6 structural shots across the video).
    let storyboard_steps: Vec<String> = sample_storyboard_indices(dna.shots.len(), 6)
        .into_iter()
        .map(|idx| {
            let sh = &dna.shots[idx];
            let end = sh.start_s + sh.dur_s;
            let trans = transition_at_shot(dna, sh.start_s)
                .filter(|k| *k != TransitionKind::HardCut)
                .map(|k| format!(" via {}", k.as_str()))
                .unwrap_or_default();
            format!(
                "{:.1}-{:.1}s [{}/{}{trans}]",
                sh.start_s,
                end,
                sh.scale.as_str(),
                sh.camera.kind.as_str()
            )
        })
        .collect();

    let text_beats = collect_text_beats(record);
    let text_card_share = f64::from(*scale_map.get(&ShotScale::TextCard).unwrap_or(&0.0));
    let (craft_steal, craft_caution) =
        build_craft_diagnosis(dna, pacing_cv, cam_map.len(), text_card_share);

    let arc_str = if dna.arc.is_empty() {
        "none".to_string()
    } else {
        dna.arc
            .iter()
            .take(5)
            .map(|a| {
                format!(
                    "{}({}-{}% {:.1}/10s p50={:.2}s)",
                    a.role.as_str(),
                    (a.start_frac * 100.0).round() as i32,
                    (a.end_frac * 100.0).round() as i32,
                    a.cuts_per_10s,
                    a.shot_len_p50
                )
            })
            .collect::<Vec<_>>()
            .join(" | ")
    };

    let accent_labels: Vec<String> = dna
        .sound
        .accents
        .iter()
        .take(5)
        .map(|a| format!("{}({:+.2}s)", a.label, a.offset_from_cut_s))
        .collect();
    let clap_count = dna
        .sound
        .accents
        .iter()
        .filter(|a| !a.clap_vec.is_empty())
        .count();

    let move_lines: Vec<String> = dna
        .moves
        .iter()
        .take(4)
        .map(|m| {
            format!(
                "{}:{}/{}/{}",
                m.act_role.as_str(),
                m.shot_scale.as_str(),
                m.camera_kind.as_str(),
                m.transition_kind.as_str()
            )
        })
        .collect();

    let g = &dna.grade;
    let t = &dna.typography;
    let s = &dna.sound;

    let mut lines = vec![
        format!(
            "dna {} ({:.1}s, {} shots, {} transitions, richness {:.2}):",
            dna.ref_id,
            dna.duration_s,
            dna.shots.len(),
            dna.transitions.len(),
            dna.richness_score
        ),
        format!("  hook(0-3.5s): {hook_summary}"),
        format!(
            "  pacing: cv={pacing_cv:.2} ({pacing_label}) min={dur_min:.2}s p50={dur_p50:.2}s max={dur_max:.2}s | arc: {arc_str}"
        ),
        format!(
            "  framing: {} | camera: {} | transitions: {}",
            fmt_mix(&scales),
            fmt_mix(&cameras),
            fmt_mix(&transitions)
        ),
        format!(
            "  grade: {} L={:.2}/{:.2}/{:.2} a={:+.2} b={:+.2} chroma={:.2} contrast={:.2} split={:.0}deg optics(soft={:.2} hal={:.2} grain={:.2})",
            g.polarity.as_str(),
            g.shadows.l,
            g.midtones.l,
            g.highlights.l,
            g.midtones.a,
            g.midtones.b,
            g.chroma,
            g.contrast_s,
            g.split_tone_hue_deg,
            g.softness,
            g.halation,
            g.grain
        ),
        format!(
            "  type: share={:.0}% display={:.2}h zone={} backdrop={} lower={:.0}% weight={:.2} width={:.2} contrast={:.2} reveal={:?} hold={:.2}s",
            t.text_share * 100.0,
            t.display_height_frac,
            anchor_zone_str(t.anchor_zone),
            backdrop_style_str(t.backdrop_style),
            t.lowercase_share * 100.0,
            t.weight,
            t.width,
            t.contrast,
            t.dominant_reveal,
            t.hold_median_s
        ),
    ];
    if !text_beats.is_empty() {
        let formatted_beats: Vec<String> = text_beats
            .iter()
            .map(|(at, txt)| format!("@{at:.1}s \"{txt}\""))
            .collect();
        lines.push(format!("  text beats: {}", formatted_beats.join(" · ")));
    }
    if !storyboard_steps.is_empty() {
        lines.push(format!("  storyboard: {}", storyboard_steps.join(" -> ")));
    }
    lines.push(format!(
        "  sound: {:.0}bpm lock={:.0}% phase={:+.0}ms jl=+{:.0}/-{:.0}ms drop-silence={:.2}s lufs={:.1} accents=[{}] ({clap_count} clap)",
        s.bpm,
        s.beat_lock_ratio * 100.0,
        s.beat_phase_ms,
        s.jl_lead_ms,
        s.jl_trail_ms,
        s.dropout_before_drop,
        s.integrated_lufs,
        if accent_labels.is_empty() {
            "none".to_string()
        } else {
            accent_labels.join(", ")
        }
    ));
    let mut diag = format!("  steal: {}", craft_steal.join(", "));
    if !craft_caution.is_empty() {
        diag.push_str(&format!(" | caution: {}", craft_caution.join("; ")));
    }
    lines.push(diag);
    if !move_lines.is_empty() {
        lines.push(format!("  moves: {}", move_lines.join(" · ")));
    }
    lines.push(format!(
        "  transfer: compose {{from:\"dna\", ref:\"{}\"}} | color_match {{to:\"dna\", optics:true}} | set_font {{from:\"dna\"}} | place_sounds {{from:\"dna\"}}",
        dna.ref_id
    ));

    let arc_json: Vec<Value> = dna
        .arc
        .iter()
        .take(4)
        .map(|a| {
            json!({
                "role": a.role.as_str(),
                "cuts": round2(f64::from(a.cuts_per_10s)),
                "p50": round2(f64::from(a.shot_len_p50)),
            })
        })
        .collect();
    let moves_json: Vec<String> = dna
        .moves
        .iter()
        .take(4)
        .map(|m| {
            format!(
                "{}:{}/{}/{}",
                m.act_role.as_str(),
                m.shot_scale.as_str(),
                m.camera_kind.as_str(),
                m.transition_kind.as_str()
            )
        })
        .collect();
    let text_beats_json: Vec<Value> = text_beats
        .iter()
        .map(|(at, txt)| json!({ "t": at, "text": txt }))
        .collect();
    let compact_json = json!({
        "v": dna.version,
        "refId": dna.ref_id,
        "durS": dna.duration_s,
        "rich": dna.richness_score,
        "nShots": dna.shots.len(),
        "nTrans": dna.transitions.len(),
        "hook": { "cuts": hook_cuts, "seq": hook_steps },
        "pacingCv": round2(pacing_cv),
        "storyboard": storyboard_steps,
        "textBeats": text_beats_json,
        "craftSteal": craft_steal,
        "craftCaution": craft_caution,
        "arc": arc_json,
        "scales": scales,
        "cams": cameras,
        "trans": transitions,
        "grade": {
            "pol": g.polarity.as_str(),
            "l": [g.shadows.l, g.midtones.l, g.highlights.l],
            "ab": [g.midtones.a, g.midtones.b],
            "c": g.chroma,
            "k": g.contrast_s,
            "opt": [g.softness, g.halation, g.grain],
        },
        "type": {
            "share": t.text_share,
            "h": t.display_height_frac,
            "zone": anchor_zone_str(t.anchor_zone),
            "bg": backdrop_style_str(t.backdrop_style),
            "lower": t.lowercase_share,
            "rev": format!("{:?}", t.dominant_reveal),
            "hold": t.hold_median_s,
        },
        "sound": {
            "bpm": s.bpm,
            "lock": s.beat_lock_ratio,
            "jl": [s.jl_lead_ms, s.jl_trail_ms],
            "dropSil": s.dropout_before_drop,
            "lufs": s.integrated_lufs,
            "clap": clap_count,
        },
        "moves": moves_json,
    });

    (lines.join("\n"), compact_json)
}

/// Rebuild and cache a [`RefDna`] directly from an already-measured [`RefRecord`] (strips, cuts,
/// fingerprint, heard sound) when the source clip file is no longer on disk.
pub(crate) fn rebuild_ref_dna_from_record(data_dir: &Path, record: &RefRecord) -> Option<RefDna> {
    let cuts = record.cuts.as_deref()?;
    if record.duration <= 0.0 || record.strips.is_empty() {
        return None;
    }
    let strip_frames = decode_strip_midframes(&record.strips);
    if strip_frames.is_empty() {
        return None;
    }
    let mut vision = VisionExtract {
        fps: 12.0,
        ..VisionExtract::default()
    };
    let ref_text = record.fingerprint.as_ref().and_then(|f| f.text.as_ref());
    if let Some(fp) = record.fingerprint.as_ref() {
        for hit in crate::ref_text::clear_text(&fp.text_hits) {
            vision.text_samples.push(Sample {
                t: hit.t,
                lines: vec![crate::ref_text::Line {
                    bx: [0.1, 0.4, 0.8, 0.1],
                    s: hit.text.clone(),
                }],
                plain: hit.plain,
            });
        }
    }
    let sound = record
        .heard
        .as_ref()
        .map(sound_dna_from_heard)
        .unwrap_or_default();
    let (source_size, source_mtime) = record.dna_stamp.unwrap_or((0, 0));
    let mut dna = build_ref_dna(RefDnaBuildInput {
        ref_id: &record.id,
        source_size,
        source_mtime,
        duration_s: record.duration,
        fps: record.fps.unwrap_or(24.0),
        cuts,
        vision: &vision,
        ref_text,
        strip_frames: &strip_frames,
        sound,
        music_sections: &[],
    });
    if crate::inspire::check_frames_static_loop(&strip_frames) {
        dna.richness_score = dna.richness_score.min(0.15);
    }
    let _ = save_ref_dna_cached(data_dir, &dna);
    Some(dna)
}

fn sound_dna_from_heard(heard: &Value) -> SoundDna {
    SoundDna {
        bpm: heard.get("bpm").and_then(Value::as_f64).unwrap_or(0.0) as f32,
        beat_lock_ratio: heard.get("beatLock").and_then(Value::as_f64).unwrap_or(0.0) as f32,
        integrated_lufs: heard.get("lufs").and_then(Value::as_f64).unwrap_or(-16.0) as f32,
        ..SoundDna::default()
    }
}

// --------------------------------------------------------------------------- look versus DNA deltas

#[derive(Default)]
struct EditCameraStats {
    media_layers: usize,
    slow_scale_drags: usize,
    tilts_3d: usize,
    fast_snaps: usize,
    static_holds: usize,
    /// Clips a program reads, or draws over for most of their time.
    drawn: usize,
}

fn inspect_animation_motion(
    anim: &kino_schema::Animation,
    stats: &mut EditCameraStats,
    saw_any: &mut bool,
) {
    match anim {
        kino_schema::Animation::In(t)
        | kino_schema::Animation::Out(t)
        | kino_schema::Animation::Custom(t) => {
            let has_key = |keys: &[&str]| {
                keys.iter().any(|k| {
                    t.from.contains_key(*k)
                        || t.to.contains_key(*k)
                        || t.keys
                            .as_ref()
                            .is_some_and(|ks| ks.iter().any(|kv| kv.value.contains_key(*k)))
                })
            };
            let has_scale = has_key(&["scale", "scaleX", "scaleY"]);
            let has_move = has_key(&["x", "y", "rotation"]);
            let has_3d = has_key(&["rotateX", "rotateY"]);
            if !has_scale && !has_move && !has_3d {
                return;
            }
            *saw_any = true;
            if has_3d {
                stats.tilts_3d += 1;
            }
            if t.duration > 0.0 && t.duration < 0.45 {
                stats.fast_snaps += 1;
            } else if has_scale && !has_move && !has_3d && t.duration >= 0.8 {
                stats.slow_scale_drags += 1;
            }
        }
        kino_schema::Animation::Composed(c) => {
            for child in &c.animations {
                inspect_animation_motion(child, stats, saw_any);
            }
        }
        kino_schema::Animation::Effect(e) => {
            let eff = e.effect.to_ascii_lowercase();
            let is_zoom = eff.contains("zoom") || eff.contains("scale");
            let is_tilt = eff.contains("tilt") || eff.contains("flip") || eff.contains("rotate");
            let is_move = eff.contains("pan") || eff.contains("slide") || eff.contains("whip");
            if !is_zoom && !is_tilt && !is_move {
                return;
            }
            *saw_any = true;
            if is_tilt {
                stats.tilts_3d += 1;
            }
            if e.duration > 0.0 && e.duration < 0.45 {
                stats.fast_snaps += 1;
            } else if is_zoom && !is_tilt && !is_move && e.duration >= 0.8 {
                stats.slow_scale_drags += 1;
            }
        }
        _ => {}
    }
}

/// A program over most of the frame, or on one layer, and when it is on.
struct Drawing<'a> {
    layer: &'a kino_schema::Layer,
    full: bool,
    from: f64,
    to: f64,
}

impl Drawing<'_> {
    /// Whether it draws `layer` for at least half of the layer's time.
    fn covers(&self, layer: &kino_schema::Layer, duration: f64) -> bool {
        if self.layer.id != layer.id && !self.full {
            return false;
        }
        kino_anim::shown_range(layer, duration).is_some_and(|(start, end)| {
            self.to.min(end) - self.from.max(start) >= (end - start) / 2.0
        })
    }
}

/// The programs of a scene's visible layers, and the ids of the layers they read.
fn drawing_programs(scene: &kino_schema::Scene) -> (Vec<Drawing<'_>>, HashSet<String>) {
    let mut found = Vec::new();
    let mut read = HashSet::new();
    let frame = scene.width * scene.height;
    for layer in scene.layers.iter().filter(|layer| layer.visible) {
        let Some((start, end)) = kino_anim::shown_range(layer, scene.duration) else {
            continue;
        };
        for effect in crate::drawn_film::programs_in(&layer.animations) {
            read.extend(effect.inputs.values().cloned());
            let to = if kino_anim::runs_on(&effect) {
                end
            } else {
                effect.start + effect.duration
            };
            let media = layer.layer_type == kino_schema::LayerType::Video
                || layer.layer_type == kino_schema::LayerType::Image;
            found.push(Drawing {
                layer,
                full: !media && layer.width * layer.height >= frame * 0.9,
                from: effect.start.max(start),
                to: to.min(end),
            });
        }
    }
    (found, read)
}

fn measure_edit_camera_stats(doc: &Document) -> EditCameraStats {
    let mut stats = EditCameraStats::default();
    let mut programs = 0;
    for scene in doc.scenes.iter().filter(|s| !s.is_component) {
        let (printed_on, read) = drawing_programs(scene);
        for layer in &scene.layers {
            if !matches!(
                layer.layer_type,
                kino_schema::LayerType::Video
                    | kino_schema::LayerType::Image
                    | kino_schema::LayerType::Component
            ) {
                continue;
            }
            let inside = printed_on.iter().any(|by| by.covers(layer, scene.duration));
            if !layer.visible {
                // Off screen unless a program reads it, and then the program moves it.
                stats.drawn += usize::from(read.contains(&layer.id));
                continue;
            }
            stats.media_layers += 1;
            let mut saw_any = false;
            if layer.rotate_x.is_some_and(|v| v.abs() > 0.5)
                || layer.rotate_y.is_some_and(|v| v.abs() > 0.5)
            {
                stats.tilts_3d += 1;
                saw_any = true;
            }
            for anim in &layer.animations {
                inspect_animation_motion(anim, &mut stats, &mut saw_any);
            }
            if !saw_any && (inside || read.contains(&layer.id)) {
                stats.drawn += 1;
            } else if !saw_any {
                stats.static_holds += 1;
            }
        }
        programs += printed_on.len();
    }
    if stats.media_layers == 0 && stats.drawn == 0 {
        stats.drawn = programs;
    }
    stats
}

#[derive(Default)]
struct EditTypographyStats {
    /// Texts on screen as they are.
    text_layers: usize,
    /// Texts a program draws in its own way, wherever their own boxes are.
    printed: usize,
    full_bleed_titles: usize,
    corner_captions: usize,
}

fn measure_edit_typography_stats(doc: &Document) -> EditTypographyStats {
    let mut stats = EditTypographyStats::default();
    for scene in doc.scenes.iter().filter(|s| !s.is_component) {
        let sw = scene.width.max(1.0);
        let sh = scene.height.max(1.0);
        let find = |id: &str| scene.layers.iter().find(|layer| layer.id == id);
        let hidden = |layer: &kino_schema::Layer| {
            let mut item = Some(layer);
            for _ in 0..=scene.layers.len() {
                match item {
                    Some(one) if one.visible => item = one.parent_id.as_deref().and_then(find),
                    other => return other.is_some(),
                }
            }
            true
        };
        let printed: std::collections::HashSet<String> = kino_quality::printed_texts(scene)
            .into_iter()
            .filter(|(program, _)| find(program).is_some_and(|layer| !hidden(layer)))
            .map(|(_, text)| text)
            .collect();
        for layer in &scene.layers {
            if layer.layer_type != kino_schema::LayerType::Text {
                continue;
            }
            if hidden(layer) {
                stats.printed += usize::from(printed.contains(&layer.id));
                continue;
            }
            stats.text_layers += 1;
            let cx = (layer.x + layer.width * 0.5) / sw;
            let cy = (layer.y + layer.height * 0.5) / sh;
            let is_large = layer.font_size >= sh * 0.06
                || (layer.width >= sw * 0.55 && layer.height >= sh * 0.12);
            let is_centered = (0.25..=0.75).contains(&cx) && (0.20..=0.80).contains(&cy);
            let is_corner = cx < 0.30 || cx > 0.70 || cy < 0.25 || cy > 0.78;
            if is_large && is_centered {
                stats.full_bleed_titles += 1;
            } else if is_corner && layer.font_size < sh * 0.055 {
                stats.corner_captions += 1;
            }
        }
    }
    stats
}

/// Structural DNA deltas between the current edit and a saved reference [`RefDna`], paired with
/// ready 1-call transfer ops. `drawn_cuts` are the cuts the edit's programs draw.
pub(crate) fn format_versus_dna_deltas(
    doc: &Document,
    drawn_cuts: &[f64],
    edit_tiles: &[RgbaFrame],
    ref_dnas: &[RefDna],
    purpose: Purpose,
) -> (Vec<String>, Value) {
    if ref_dnas.is_empty() {
        return (Vec::new(), Value::Null);
    }

    // Current edit pacing metrics from board shots or scene cuts.
    let edit_shots = crate::skeleton::edit_shots(doc, drawn_cuts);
    let edit_dur: f64 = doc
        .scenes
        .iter()
        .filter(|s| !s.is_component)
        .map(|s| s.duration)
        .sum();
    let edit_cuts_per_10s = if edit_dur > 0.5 && edit_shots.len() > 1 {
        ((edit_shots.len() - 1) as f64 / edit_dur) * 10.0
    } else {
        0.0
    };
    let edit_durs: Vec<f64> = edit_shots.iter().map(|s| s.len).collect();
    let (_, edit_p50, _, edit_cv) = shot_len_stats(&edit_durs);
    let mut cursor = 0.0_f64;
    let mut edit_hook_cuts = 0usize;
    for shot in &edit_shots {
        if cursor > 0.01 && cursor <= 3.5 {
            edit_hook_cuts += 1;
        }
        cursor += shot.len.max(0.0);
    }

    // Current edit Oklab tonal palette from rendered versus tiles.
    let tile_pairs: Vec<(f64, RgbaFrame)> = edit_tiles
        .iter()
        .enumerate()
        .map(|(i, f)| (i as f64, f.clone()))
        .collect();
    let (edit_grade, edit_samples) = extract_grade_dna_from_frames(&tile_pairs, edit_dur, &[]);
    let edit_graphic = if edit_samples.is_empty() {
        0.0
    } else {
        edit_samples.iter().map(|s| s.flat_share).sum::<f64>() / edit_samples.len() as f64
    };

    // Count edit audio layers / J-L cuts.
    let mut edit_audio_layers = 0usize;
    let mut edit_jl_layers = 0usize;
    for scene in doc.scenes.iter().filter(|s| !s.is_component) {
        for layer in &scene.layers {
            if matches!(
                layer.layer_type,
                kino_schema::LayerType::Audio | kino_schema::LayerType::Video
            ) {
                edit_audio_layers += 1;
                if layer.audio_lead_s > 0.0 || layer.audio_trail_s > 0.0 {
                    edit_jl_layers += 1;
                }
            }
        }
    }

    let primary = &ref_dnas[0];
    let ref_durs: Vec<f64> = primary.shots.iter().map(|s| f64::from(s.dur_s)).collect();
    let (_, _, _, ref_cv) = shot_len_stats(&ref_durs);
    let ref_hook_cuts = primary
        .shots
        .iter()
        .filter(|s| s.start_s > 0.01 && s.start_s <= 3.5)
        .count();
    let ref_scale_map = scale_distribution(&primary.shots);
    let ref_cam_map = camera_distribution(&primary.shots);
    let ref_cams = top_distribution(&ref_cam_map, CameraMoveKind::as_str, 3);
    let ref_text_card_share = f64::from(*ref_scale_map.get(&ShotScale::TextCard).unwrap_or(&0.0));
    let edit_cam = measure_edit_camera_stats(doc);
    let edit_type = measure_edit_typography_stats(doc);
    let zoom_drift_warning = edit_cam.slow_scale_drags >= 2
        && edit_cam.slow_scale_drags >= edit_cam.fast_snaps + edit_cam.tilts_3d;
    let corner_caption_warning = edit_type.corner_captions > 0
        && edit_type.full_bleed_titles == 0
        && (ref_text_card_share >= 0.12
            || matches!(primary.typography.anchor_zone, TypeAnchorZone::Center));
    let ref_cuts_per_10s = if primary.arc.is_empty() {
        if primary.duration_s > 0.0 {
            primary.shots.len().saturating_sub(1) as f64 / f64::from(primary.duration_s) * 10.0
        } else {
            0.0
        }
    } else {
        primary
            .arc
            .iter()
            .map(|a| f64::from(a.cuts_per_10s))
            .sum::<f64>()
            / primary.arc.len() as f64
    };
    let ref_graphic = if primary.shots.is_empty() {
        0.0
    } else {
        primary
            .shots
            .iter()
            .map(|s| f64::from(s.graphic_ratio))
            .sum::<f64>()
            / primary.shots.len() as f64
    };
    let ref_scales = top_distribution(&scale_distribution(&primary.shots), ShotScale::as_str, 3);
    let ref_trans = top_distribution(
        &transition_distribution(&primary.transitions),
        TransitionKind::as_str,
        3,
    );

    let l_delta = f64::from(edit_grade.midtones.l - primary.grade.midtones.l);
    let chroma_delta = f64::from(edit_grade.chroma - primary.grade.chroma);
    let contrast_delta = f64::from(edit_grade.contrast_s - primary.grade.contrast_s);

    let mut lines = Vec::new();
    let mut ops = Vec::new();
    lines.push(format!(
        "dna delta vs {} (richness {:.2}):",
        primary.ref_id, primary.richness_score
    ));
    lines.push(format!(
        "  pacing: yours {:.1} cuts/10s (p50={:.2}s, cv={:.2}) vs theirs {:.1} cuts/10s (cv={:.2}, arc: {})",
        edit_cuts_per_10s,
        edit_p50,
        edit_cv,
        ref_cuts_per_10s,
        ref_cv,
        primary
            .arc
            .iter()
            .take(4)
            .map(|a| format!("{}:{:.1}", a.role.as_str(), a.cuts_per_10s))
            .collect::<Vec<_>>()
            .join("->")
    ));
    lines.push(format!(
        "  hook(0-3.5s): yours {edit_hook_cuts} cuts (cv={edit_cv:.2}) vs theirs {ref_hook_cuts} cuts (cv={ref_cv:.2})"
    ));
    let mut cam_line = format!(
        "  camera variety: yours slow-zoom={} 3d-tilt={} fast-snap={} static={} (of {} media{}) vs theirs {}",
        edit_cam.slow_scale_drags,
        edit_cam.tilts_3d,
        edit_cam.fast_snaps,
        edit_cam.static_holds,
        edit_cam.media_layers,
        match edit_cam.drawn {
            0 => String::new(),
            count => format!(", {count} drawn by programs, their moves not read"),
        },
        fmt_mix(&ref_cams)
    );
    if zoom_drift_warning {
        cam_line.push_str(" | WARNING: repetitive slow zoom drift");
    }
    if purpose.pacing || purpose.structure {
        lines.push(cam_line);
    }
    let mut type_line = format!(
        "  typography layout: yours full-bleed={} corner-caption={} (of {} text{}) vs theirs text-card {:.0}% zone={} backdrop={}",
        edit_type.full_bleed_titles,
        edit_type.corner_captions,
        edit_type.text_layers,
        match edit_type.printed {
            0 => String::new(),
            count => format!(", {count} more printed by programs, layout not read"),
        },
        ref_text_card_share * 100.0,
        anchor_zone_str(primary.typography.anchor_zone),
        backdrop_style_str(primary.typography.backdrop_style)
    );
    if corner_caption_warning {
        type_line.push_str(" | WARNING: monotone corner captions vs reference title cards");
    }
    if purpose.words {
        lines.push(type_line);
    }
    let has_footage = crate::ref_purpose::has_footage(doc);
    if has_footage && ((edit_cuts_per_10s - ref_cuts_per_10s).abs() >= 2.0 || edit_shots.len() <= 2)
    {
        ops.push(format!(
            "compose {{from:\"dna\", ref:\"{}\"}}",
            primary.ref_id
        ));
    }

    lines.push(format!(
        "  framing/graphic: yours graphic {:.0}% vs theirs {:.0}% (scales: {}; transitions: {})",
        edit_graphic * 100.0,
        ref_graphic * 100.0,
        fmt_mix(&ref_scales),
        fmt_mix(&ref_trans)
    ));

    let palette = format!(
        "  oklab palette: yours {} L={:.2} chroma={:.2} contrast={:.2} vs theirs {} L={:.2} chroma={:.2} contrast={:.2} (dL={:+.2}, dC={:+.2}, dK={:+.2}; optics hal={:.2} grain={:.2})",
        edit_grade.polarity.as_str(),
        edit_grade.midtones.l,
        edit_grade.chroma,
        edit_grade.contrast_s,
        primary.grade.polarity.as_str(),
        primary.grade.midtones.l,
        primary.grade.chroma,
        primary.grade.contrast_s,
        l_delta,
        chroma_delta,
        contrast_delta,
        primary.grade.halation,
        primary.grade.grain
    );
    if purpose.color {
        lines.push(palette);
    }
    if !purpose.color {
        // Nothing asks this film for the reference's light.
    } else if l_delta.abs() >= 0.08
        || chroma_delta.abs() >= 0.04
        || contrast_delta.abs() >= 0.12
        || edit_grade.polarity != primary.grade.polarity
    {
        ops.push("color_match {to:\"dna\", optics:true}".to_string());
    }

    let lock = format!(
        "  motion/sound lock: theirs {:.0}bpm beat-lock {:.0}% (phase {:+.0}ms), J/L +{:.0}/-{:.0}ms (yours {} J/L layers of {} media), {} accents",
        primary.sound.bpm,
        primary.sound.beat_lock_ratio * 100.0,
        primary.sound.beat_phase_ms,
        primary.sound.jl_lead_ms,
        primary.sound.jl_trail_ms,
        edit_jl_layers,
        edit_audio_layers,
        primary.sound.accents.len()
    );
    if purpose.sound {
        lines.push(lock);
    }

    let compose = format!("compose {{from:\"dna\", ref:\"{}\"}}", primary.ref_id);
    let ready_ops: Vec<String> = [
        (
            // It assembles footage: a drawn film has none to assemble.
            has_footage && (purpose.pacing || purpose.structure),
            compose.as_str(),
        ),
        (purpose.color, "color_match {to:\"dna\", optics:true}"),
        (purpose.words, "set_font {from:\"dna\"}"),
        (purpose.sound, "place_sounds {from:\"dna\"}"),
    ]
    .into_iter()
    .filter(|(wanted, _)| *wanted)
    .map(|(_, op)| op.to_string())
    .collect();
    if !ready_ops.is_empty() {
        lines.push(format!("  transfer ops: {}", ready_ops.join(" | ")));
    }

    let data = json!({
        "refId": primary.ref_id,
        "pacing": {
            "yoursCutsPer10s": round2(edit_cuts_per_10s),
            "theirsCutsPer10s": round2(ref_cuts_per_10s),
            "yoursP50": round2(edit_p50),
            "yoursVar": round2(edit_cv),
            "theirsCv": round2(ref_cv),
        },
        "hookContrast": {
            "yoursHookCuts": edit_hook_cuts,
            "theirsHookCuts": ref_hook_cuts,
            "yoursCv": round2(edit_cv),
            "theirsCv": round2(ref_cv),
        },
        "cameraVariety": {
            "mediaLayers": edit_cam.media_layers,
            "slowScaleDrags": edit_cam.slow_scale_drags,
            "tilts3d": edit_cam.tilts_3d,
            "fastSnaps": edit_cam.fast_snaps,
            "staticHolds": edit_cam.static_holds,
            "drawnByPrograms": edit_cam.drawn,
            "theirsMix": ref_cams,
            "zoomDriftWarning": zoom_drift_warning,
        },
        "typographyLayout": {
            "textLayers": edit_type.text_layers,
            "printedByPrograms": edit_type.printed,
            "fullBleedTitles": edit_type.full_bleed_titles,
            "cornerCaptions": edit_type.corner_captions,
            "theirsTextCardShare": round2(ref_text_card_share),
            "theirsAnchorZone": anchor_zone_str(primary.typography.anchor_zone),
            "theirsBackdropStyle": backdrop_style_str(primary.typography.backdrop_style),
            "cornerCaptionWarning": corner_caption_warning,
        },
        "graphicRatio": {
            "yours": round2(edit_graphic),
            "theirs": round2(ref_graphic),
        },
        "oklab": {
            "yoursPolarity": edit_grade.polarity,
            "theirsPolarity": primary.grade.polarity,
            "deltaL": round3(l_delta),
            "deltaChroma": round3(chroma_delta),
            "deltaContrast": round3(contrast_delta),
        },
        "soundLock": {
            "theirsBpm": primary.sound.bpm,
            "theirsBeatLock": primary.sound.beat_lock_ratio,
            "theirsAccents": primary.sound.accents.len(),
        },
        "recommendedOps": ops,
        "transferOps": ready_ops,
    });

    (lines, data)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_quality::flow::{FlowGrid, pair_transform};
    use kino_schema::AccentDna;

    fn solid_frame(w: u32, h: u32, rgb: [u8; 3]) -> RgbaFrame {
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for _ in 0..(w * h) {
            pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
        RgbaFrame {
            width: w,
            height: h,
            pixels,
            cover: None,
            script_issues: Vec::new(),
        }
    }

    fn cool_dark_high_contrast_frame(w: u32, h: u32) -> RgbaFrame {
        let mut pixels = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                // Dark cool navy shadow backdrop with bright cyan subject strip (~20% area).
                let bright = (x > w / 4 && x < w * 3 / 4) && (y > h / 4 && y < h * 2 / 3);
                let rgb = if bright {
                    [210, 235, 255]
                } else {
                    [10, 18, 36]
                };
                pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
            }
        }
        RgbaFrame {
            width: w,
            height: h,
            pixels,
            cover: None,
            script_issues: Vec::new(),
        }
    }

    #[test]
    fn oklab_grade_dna_distinguishes_warm_daylight_paper_vs_cool_dark_high_contrast() {
        // Warm daylight paper frames (ivory/cream paper with soft warm ink).
        let warm_frames = vec![
            (1.0, solid_frame(96, 54, [245, 236, 214])),
            (4.0, solid_frame(96, 54, [238, 224, 198])),
            (8.0, solid_frame(96, 54, [242, 231, 206])),
        ];
        // Cool dark high-contrast frames.
        let dark_frames = vec![
            (1.0, cool_dark_high_contrast_frame(96, 54)),
            (4.0, cool_dark_high_contrast_frame(96, 54)),
            (8.0, cool_dark_high_contrast_frame(96, 54)),
        ];
        let acts = vec![
            ActDna {
                role: ActRole::Intro,
                start_frac: 0.0,
                end_frac: 0.5,
                ..ActDna::default()
            },
            ActDna {
                role: ActRole::Drop,
                start_frac: 0.5,
                end_frac: 1.0,
                ..ActDna::default()
            },
        ];

        let (warm, _) = extract_grade_dna_from_frames(&warm_frames, 10.0, &acts);
        let (dark, _) = extract_grade_dna_from_frames(&dark_frames, 10.0, &acts);

        assert_eq!(warm.polarity, GradePolarity::Light, "warm={warm:?}");
        assert_eq!(dark.polarity, GradePolarity::Dark, "dark={dark:?}");
        assert!(warm.midtones.l > 0.80, "warm L={}", warm.midtones.l);
        assert!(warm.midtones.b > 0.015, "warm b={}", warm.midtones.b);
        assert!(dark.midtones.l < 0.35, "dark L={}", dark.midtones.l);
        assert!(dark.shadows.b < -0.01, "dark shadow b={}", dark.shadows.b);
        assert!(
            dark.contrast_s > warm.contrast_s + 0.4,
            "dark contrast {} should beat warm {}",
            dark.contrast_s,
            warm.contrast_s
        );
        assert_eq!(warm.per_act.len(), 2);
        assert_eq!(dark.per_act.len(), 2);
    }

    #[test]
    fn ref_dna_builds_divergent_style_vectors_roundtrips_cache_and_formats_compactly() {
        let size = (640.0, 360.0);
        let dt = 1.0 / 12.0;

        // Ref A: bright daylight slow Swiss editorial print film.
        let static_grid = FlowGrid {
            cols: 16,
            rows: 9,
            u: vec![0.0; 144],
            v: vec![0.0; 144],
        };
        let vision_a = VisionExtract {
            fps: 12.0,
            transforms: (1..=120)
                .map(|i| pair_transform(&static_grid, size, f64::from(i) * dt, dt))
                .collect(),
            frame_lumas: vec![0.90; 121],
            text_samples: vec![Sample {
                t: 2.0,
                lines: vec![crate::ref_text::Line {
                    bx: [0.1, 0.4, 0.8, 0.14],
                    s: "EDITORIAL PRINT".into(),
                }],
                plain: true,
            }],
            keyframes: vec![VisionKeyframe {
                t: 2.0,
                frame_index: 24,
                saliency: vec![[0.2, 0.3, 0.6, 0.4]],
                ..VisionKeyframe::default()
            }],
            cut_feature_sims: vec![Some(0.3); 2],
        };
        let frames_a = vec![
            (2.0, solid_frame(96, 54, [244, 236, 218])),
            (7.0, solid_frame(96, 54, [240, 230, 210])),
        ];
        let sound_a = SoundDna {
            bpm: 88.0,
            beat_lock_ratio: 0.35,
            beat_phase_ms: 10.0,
            jl_lead_ms: 420.0,
            jl_trail_ms: 350.0,
            dropout_before_drop: 0.0,
            integrated_lufs: -17.0,
            dynamic_range_lu: 9.5,
            accents: vec![AccentDna {
                offset_from_cut_s: 0.0,
                dur_s: 0.15,
                rel_db: 6.5,
                label: "tactile-click".into(),
                clap_vec: vec![0.25; 512],
            }],
        };
        let dna_a = build_ref_dna(RefDnaBuildInput {
            ref_id: "yt:editorial01",
            source_size: 2_500_000,
            source_mtime: 1_735_000_010,
            duration_s: 10.0,
            fps: 24.0,
            cuts: &[4.0, 7.5],
            vision: &vision_a,
            ref_text: Some(&RefText {
                share: 0.65,
                on_plain: 0.80,
                dominant: Some("whole".into()),
                lowercase: Some(0.15),
                ..RefText::default()
            }),
            strip_frames: &frames_a,
            sound: sound_a,
            music_sections: &[],
        });

        // Ref B: dark kinetic whip-pan montage with rapid cuts and high BPM beat lock.
        let whip_grid = FlowGrid {
            cols: 16,
            rows: 9,
            u: vec![38.0; 144],
            v: vec![0.0; 144],
        };
        let cuts_b = vec![1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0];
        let vision_b = VisionExtract {
            fps: 12.0,
            transforms: (1..=120)
                .map(|i| pair_transform(&whip_grid, size, f64::from(i) * dt, dt))
                .collect(),
            frame_lumas: vec![0.18; 121],
            text_samples: Vec::new(),
            keyframes: vec![VisionKeyframe {
                t: 1.5,
                frame_index: 18,
                faces: vec![[0.25, 0.15, 0.5, 0.5]],
                ..VisionKeyframe::default()
            }],
            cut_feature_sims: vec![Some(0.2); cuts_b.len()],
        };
        let frames_b = vec![
            (1.5, cool_dark_high_contrast_frame(96, 54)),
            (5.5, cool_dark_high_contrast_frame(96, 54)),
            (8.5, cool_dark_high_contrast_frame(96, 54)),
        ];
        let sound_b = SoundDna {
            bpm: 144.0,
            beat_lock_ratio: 0.94,
            beat_phase_ms: -18.0,
            jl_lead_ms: 0.0,
            jl_trail_ms: 0.0,
            dropout_before_drop: 0.4,
            integrated_lufs: -10.5,
            dynamic_range_lu: 4.5,
            accents: vec![AccentDna {
                offset_from_cut_s: -0.06,
                dur_s: 0.45,
                rel_db: 12.0,
                label: "sub-whoosh".into(),
                clap_vec: vec![-0.3; 512],
            }],
        };
        let dna_b = build_ref_dna(RefDnaBuildInput {
            ref_id: "yt:kinetic0002",
            source_size: 4_800_000,
            source_mtime: 1_735_000_020,
            duration_s: 10.0,
            fps: 30.0,
            cuts: &cuts_b,
            vision: &vision_b,
            ref_text: None,
            strip_frames: &frames_b,
            sound: sound_b,
            music_sections: &[],
        });

        // Contrasting references diverge sharply in 24-d style space.
        let dist = dna_a.style_vec.distance(&dna_b.style_vec);
        assert!(
            dist > 0.35,
            "expected large distance between editorial paper and kinetic dark montage, got {dist}"
        );
        assert!(dna_b.richness_score > 0.25);
        assert!(
            dna_b
                .transitions
                .iter()
                .any(|t| t.kind == TransitionKind::WhipPan)
        );

        // Round-trip through kino_store::dna_cache.
        let tmp = std::env::temp_dir().join(format!("kino-refdna-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&tmp).unwrap();
        save_ref_dna_cached(&tmp, &dna_a).expect("save dna_a");
        let loaded =
            kino_store::dna_cache::load_ref_dna(&tmp, "yt:editorial01", 2_500_000, 1_735_000_010)
                .expect("load result")
                .expect("cache hit");
        assert_eq!(loaded, dna_a);
        let _ = std::fs::remove_dir_all(&tmp);

        // Compact DNA summary stays compact (< 1,000 tokens) and never leaks raw shot arrays or CLAP vectors.
        let (summary_text, summary_json) = format_compact_dna_summary(&dna_b);
        let approx_tokens = (summary_text.len() + summary_json.to_string().len()) / 4;
        assert!(
            approx_tokens < 1_000,
            "compact summary too large: ~{approx_tokens} tokens"
        );
        let json_str = summary_json.to_string();
        assert!(!json_str.contains("clapVec"));
        assert!(summary_json.get("shots").is_none());
        assert!(summary_text.contains("compose {from:\"dna\""));

        // Structural look versus DNA deltas report pacing, Oklab palette, and all 4 1-call ops;
        // with no footage there is nothing to compose.
        let mut doc = kino_schema::create_document();
        let deltas = |doc: &Document| {
            format_versus_dna_deltas(
                doc,
                &[],
                std::slice::from_ref(&frames_a[0].1),
                std::slice::from_ref(&dna_b),
                Purpose::ALL,
            )
        };
        assert!(!deltas(&doc).0.join("\n").contains("compose {"));
        let clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        doc.scenes[0].layers.push(clip);
        let (delta_lines, delta_json) = deltas(&doc);
        let joined = delta_lines.join("\n");
        assert!(joined.contains("oklab palette:"), "{joined}");
        assert!(joined.contains("compose {from:\"dna\""), "{joined}");
        assert!(
            joined.contains("color_match {to:\"dna\", optics:true}"),
            "{joined}"
        );
        assert!(joined.contains("set_font {from:\"dna\"}"), "{joined}");
        assert!(joined.contains("place_sounds {from:\"dna\"}"), "{joined}");
        assert_eq!(delta_json["refId"], "yt:kinetic0002");

        // Ink geometry distinguishes bold heavy bars from thin strokes.
        let mut bold_img = RgbaImage::from_pixel(120, 48, image::Rgba([255, 255, 255, 255]));
        let mut thin_img = RgbaImage::from_pixel(120, 48, image::Rgba([255, 255, 255, 255]));
        for glyph in 0..4u32 {
            let gx = 10 + glyph * 26;
            for y in 8..40 {
                for x in gx..(gx + 14) {
                    bold_img.put_pixel(x, y, image::Rgba([10, 10, 10, 255]));
                }
                for x in gx..(gx + 3) {
                    thin_img.put_pixel(x, y, image::Rgba([10, 10, 10, 255]));
                }
            }
        }
        let bold_geom = measure_ink_crop(&bold_img, Some(4)).expect("bold ink");
        let thin_geom = measure_ink_crop(&thin_img, Some(4)).expect("thin ink");
        assert!(
            bold_geom.weight > thin_geom.weight * 2.0,
            "bold weight {} should exceed 2x thin {}",
            bold_geom.weight,
            thin_geom.weight
        );
    }

    #[test]
    fn compact_dna_summary_includes_hook_cv_storyboard_text_beats_and_diagnosis() {
        let dna = RefDna {
            version: REF_DNA_VERSION,
            ref_id: "yt:craft000001".to_string(),
            duration_s: 20.0,
            fps: 24.0,
            shots: vec![
                ShotDna {
                    start_s: 0.0,
                    dur_s: 1.0,
                    scale: ShotScale::TextCard,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Static,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 1.0,
                    dur_s: 1.2,
                    scale: ShotScale::Ui,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Push,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 2.2,
                    dur_s: 0.9,
                    scale: ShotScale::Cu,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Whip,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 3.1,
                    dur_s: 4.9,
                    scale: ShotScale::Ws,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Pan,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 8.0,
                    dur_s: 1.0,
                    scale: ShotScale::TextCard,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Static,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 9.0,
                    dur_s: 11.0,
                    scale: ShotScale::Ecu,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Pull,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            transitions: vec![
                TransitionDna {
                    at_s: 1.0,
                    kind: TransitionKind::WhipPan,
                    ..Default::default()
                },
                TransitionDna {
                    at_s: 8.0,
                    kind: TransitionKind::Flash,
                    ..Default::default()
                },
            ],
            typography: TypeDna {
                text_share: 0.35,
                display_height_frac: 0.14,
                lowercase_share: 0.25,
                anchor_zone: TypeAnchorZone::Center,
                backdrop_style: TypeBackdropStyle::Card,
                ..Default::default()
            },
            sound: SoundDna {
                bpm: 128.0,
                beat_lock_ratio: 0.82,
                dropout_before_drop: 0.4,
                ..Default::default()
            },
            richness_score: 0.86,
            ..Default::default()
        };
        let record = RefRecord {
            id: "yt:craft000001".to_string(),
            title: "Launch Film".to_string(),
            channel: "Studio".to_string(),
            file: None,
            duration: 20.0,
            shots: 6,
            strips: Vec::new(),
            no_strips: None,
            pictures: None,
            cuts: Some(vec![1.0, 2.2, 3.1, 8.0, 9.0]),
            fps: Some(24.0),
            look: None,
            heard: None,
            fingerprint: Some(crate::ref_text::RefFingerprint {
                text_hits: vec![
                    crate::ref_text::TextHit {
                        t: 0.6,
                        text: "Introducing Kino".to_string(),
                        plain: true,
                    },
                    crate::ref_text::TextHit {
                        t: 0.9,
                        text: "introducing kino".to_string(),
                        plain: true,
                    },
                    crate::ref_text::TextHit {
                        t: 8.2,
                        text: "Built for real motion designers everywhere right now".to_string(),
                        plain: true,
                    },
                    crate::ref_text::TextHit {
                        t: 8.45,
                        text: "Built for real motion designers everywhere right now".to_string(),
                        plain: true,
                    },
                ],
                ..Default::default()
            }),
            dna_stamp: None,
        };

        let (text, data) = format_compact_dna_summary_with_record(&dna, Some(&record));
        assert!(text.contains("hook(0-3.5s): 3 cuts"), "{text}");
        assert!(text.contains("high-contrast bursts & holds"), "{text}");
        assert!(
            text.contains("zone=center backdrop=card lower=25%"),
            "{text}"
        );
        assert!(
            text.contains("text beats: @0.6s \"Introducing Kino\""),
            "{text}"
        );
        assert_eq!(data["textBeats"].as_array().unwrap().len(), 2);
        assert!(text.contains("storyboard:"), "{text}");
        assert!(text.contains("via whip-pan"), "{text}");
        assert!(text.contains("steal:"), "{text}");
        assert!(text.contains("beat-lock 82%"), "{text}");
        assert!(text.contains("pre-drop silence 0.40s"), "{text}");
        assert!(data["pacingCv"].as_f64().unwrap() >= 0.45);
        assert!(!data["craftSteal"].as_array().unwrap().is_empty());

        // Weak/monotonous reference triggers WARNING and caution.
        let flat_dna = RefDna {
            version: REF_DNA_VERSION,
            ref_id: "yt:flat0000001".to_string(),
            duration_s: 8.0,
            shots: (0..4)
                .map(|i| ShotDna {
                    start_s: i as f32 * 2.0,
                    dur_s: 2.0,
                    scale: ShotScale::Ws,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Static,
                        ..Default::default()
                    },
                    ..Default::default()
                })
                .collect(),
            richness_score: 0.2,
            ..Default::default()
        };
        let (flat_text, flat_data) = format_compact_dna_summary(&flat_dna);
        assert!(
            flat_text.contains("WARNING: monotonous pacing"),
            "{flat_text}"
        );
        assert!(flat_text.contains("caution:"), "{flat_text}");
        assert!(!flat_data["craftCaution"].as_array().unwrap().is_empty());
    }

    #[test]
    fn versus_dna_deltas_flags_zoom_drift_and_corner_captions() {
        let mut doc = kino_schema::create_document();
        let scene = doc.scenes.first_mut().unwrap();
        scene.width = 1920.0;
        scene.height = 1080.0;
        scene.duration = 10.0;

        // Add two video layers with slow scale-only drags.
        for i in 0..2 {
            let mut layer = kino_schema::create_layer(kino_schema::LayerType::Video);
            layer.id = format!("vid-{i}");
            layer.animations.push(kino_schema::Animation::Custom(
                kino_schema::TimedAnimation {
                    id: format!("zoom-{i}"),
                    name: "Slow zoom".to_string(),
                    start: i as f64 * 4.0,
                    duration: 3.0,
                    easing: kino_schema::EasingSpec::Named("linear".to_string()),
                    intensity: None,
                    from: std::collections::BTreeMap::from([("scale".to_string(), json!(1.0))]),
                    to: std::collections::BTreeMap::from([("scale".to_string(), json!(1.08))]),
                    unit: None,
                    stagger: None,
                    delays: None,
                    order: None,
                    order_seed: None,
                    scatter: None,
                    range: None,
                    smoothing: None,
                    smoothing_intensity: None,
                    text_anchor: None,
                    text_clip: None,
                    anchor: None,
                    motion_path: None,
                    enabled: None,
                    shadow_channels: None,
                    from_current: None,
                    preset: None,
                    discrete: None,
                    keys: None,
                    behavior: None,
                    fill: None,
                    extra: Default::default(),
                },
            ));
            scene.layers.push(layer);
        }

        // Add one small bottom-left corner caption.
        let mut cap = kino_schema::create_layer(kino_schema::LayerType::Text);
        cap.id = "cap-1".to_string();
        cap.x = 40.0;
        cap.y = 960.0;
        cap.width = 300.0;
        cap.height = 48.0;
        cap.font_size = 28.0;
        scene.layers.push(cap);

        let ref_dna = RefDna {
            version: REF_DNA_VERSION,
            ref_id: "yt:varied00001".to_string(),
            duration_s: 12.0,
            shots: vec![
                ShotDna {
                    start_s: 0.0,
                    dur_s: 1.0,
                    scale: ShotScale::TextCard,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Static,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 1.0,
                    dur_s: 1.5,
                    scale: ShotScale::Cu,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Whip,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 2.5,
                    dur_s: 4.5,
                    scale: ShotScale::Ws,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Push,
                        ..Default::default()
                    },
                    ..Default::default()
                },
                ShotDna {
                    start_s: 7.0,
                    dur_s: 5.0,
                    scale: ShotScale::TextCard,
                    camera: kino_schema::CameraCurveDna {
                        kind: CameraMoveKind::Pan,
                        ..Default::default()
                    },
                    ..Default::default()
                },
            ],
            typography: TypeDna {
                anchor_zone: TypeAnchorZone::Center,
                backdrop_style: TypeBackdropStyle::Card,
                ..Default::default()
            },
            ..Default::default()
        };

        let frame = solid_frame(96, 54, [40, 40, 48]);
        let (lines, data) = format_versus_dna_deltas(
            &doc,
            &[],
            &[frame],
            std::slice::from_ref(&ref_dna),
            Purpose::ALL,
        );
        let joined = lines.join("\n");
        assert!(joined.contains("hook(0-3.5s):"), "{joined}");
        assert!(
            joined.contains("WARNING: repetitive slow zoom drift"),
            "{joined}"
        );
        assert!(
            joined.contains("WARNING: monotone corner captions vs reference title cards"),
            "{joined}"
        );
        assert_eq!(data["cameraVariety"]["zoomDriftWarning"], true);
        assert_eq!(data["typographyLayout"]["cornerCaptionWarning"], true);
        assert_eq!(data["hookContrast"]["theirsHookCuts"], 2);

        // A hidden text is not on screen: no corner caption to warn about.
        if let Some(cap) = doc.scenes[0].layers.last_mut() {
            cap.visible = false;
        }
        let pacing = Purpose::of("pacing: bursts, then a hold", true);
        let (lines, data) = format_versus_dna_deltas(&doc, &[], &[], &[ref_dna], pacing);
        let joined = lines.join("\n");
        assert!(joined.contains("  pacing: yours"), "{joined}");
        assert!(
            !joined.contains("oklab") && !joined.contains("color_match"),
            "a reference saved for its pacing says nothing about light: {joined}"
        );
        assert_eq!(data["typographyLayout"]["textLayers"], 0);
        assert_eq!(data["typographyLayout"]["cornerCaptionWarning"], false);
    }
}
