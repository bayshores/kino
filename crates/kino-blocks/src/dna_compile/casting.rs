//! Which part of which clip each shot shows.

use super::*;
use crate::footage_plan::input::Clip;
use crate::footage_plan::moments::visual_moments;

pub(super) fn pick_weighted<T: Copy + Ord>(
    weights: &BTreeMap<T, f32>,
    fallback: T,
    roll: f64,
) -> T {
    let total: f64 = weights
        .values()
        .copied()
        .filter(|w| w.is_finite() && *w > 0.0)
        .map(f64::from)
        .sum();
    if total <= 1e-6 {
        return fallback;
    }
    let mut target = (roll.clamp(0.0, 0.9999)) * total;
    for (&k, &w) in weights {
        if !w.is_finite() || w <= 0.0 {
            continue;
        }
        target -= f64::from(w);
        if target <= 0.0 {
            return k;
        }
    }
    weights.keys().next().copied().unwrap_or(fallback)
}

pub(super) fn target_scale_for_slot(
    act_role: ActRole,
    idx: usize,
    dna: &DirectionDna,
) -> ShotScale {
    if let Some(mv) = dna.moves.iter().find(|m| m.act_role == act_role) {
        return mv.shot_scale;
    }
    match (act_role, idx % 3) {
        (ActRole::Intro | ActRole::Outro, 0) => ShotScale::Ws,
        (ActRole::Intro | ActRole::Breath, _) => ShotScale::Ms,
        (ActRole::Drop | ActRole::Climax, 0) => ShotScale::Cu,
        (ActRole::Drop | ActRole::Climax, 1) => ShotScale::Ecu,
        (ActRole::Turn, _) => ShotScale::Ui,
        _ => ShotScale::Mcu,
    }
}

pub(super) fn scale_affinity(wanted: ShotScale, have: ShotScale, has_face: bool) -> f64 {
    if wanted == have {
        return 1.0;
    }
    let rank = |s: ShotScale| match s {
        ShotScale::Ecu => 0i32,
        ShotScale::Cu => 1,
        ShotScale::Mcu => 2,
        ShotScale::Ms => 3,
        ShotScale::Ws => 4,
        ShotScale::Ui => 5,
        ShotScale::Graphic => 6,
        ShotScale::TextCard => 7,
    };
    let diff = (rank(wanted) - rank(have)).abs();
    let base: f64 = match diff {
        0 => 1.0,
        1 => 0.72,
        2 => 0.45,
        _ => 0.22,
    };
    let face_bonus: f64 =
        if matches!(wanted, ShotScale::Cu | ShotScale::Mcu | ShotScale::Ecu) && has_face {
            0.18
        } else if matches!(wanted, ShotScale::Ui | ShotScale::Graphic) && !has_face {
            0.15
        } else {
            0.0
        };
    (base + face_bonus).min(1.0)
}

impl DnaClipMeta {
    /// The part of the file the cut may use. A picture lasts as long as its shot.
    pub(super) fn usable(&self) -> (f64, f64) {
        if self.picture {
            return (0.0, f64::INFINITY);
        }
        let start = self.in_s.unwrap_or(0.0).max(0.0);
        (start, self.out_s.unwrap_or(self.dur_s).min(self.dur_s))
    }
}

/// The parts of a measured clip worth showing, the best first, as `(from, until)`: never a dark
/// one, and each inside one camera shot of the file.
pub fn parts_worth_showing(measured: &Value) -> Vec<(f64, f64)> {
    let mut parts = visual_moments(&Clip::read(measured), 3.0, 8);
    parts.sort_by(|a, b| b.score.total_cmp(&a.score));
    (parts.iter())
        .map(|part| (part.in_, part.until.unwrap_or(part.out)))
        .collect()
}

/// A picture at most this bright (0 to 1) is black.
const BLACK: f64 = 0.02;

/// The stretches of a measured clip that are black for half a second or more.
pub fn black_parts(measured: &Value) -> Vec<(f64, f64)> {
    black_in(&Clip::read(measured))
}

pub(super) fn black_in(clip: &Clip) -> Vec<(f64, f64)> {
    let mut parts: Vec<(f64, f64)> = Vec::new();
    let mut inside = false;
    for (index, sample) in clip.samples.iter().enumerate() {
        let black = sample.luma <= BLACK;
        let until = (clip.samples.get(index + 1)).map_or(clip.duration, |next| next.t);
        match parts.last_mut() {
            Some(part) if black && inside => part.1 = until,
            _ if black => parts.push((sample.t, until)),
            _ => {}
        }
        inside = black;
    }
    parts.retain(|(from, until)| until - from >= 0.5);
    parts
}

/// Track consumed intervals per clip so no clip span is reused while another is still unseen.
pub(super) struct ClipSpanAllocator {
    pub(super) used: Vec<Vec<(f64, f64)>>,
    /// Each clip's black stretches: never free.
    black: Vec<Vec<(f64, f64)>>,
    pub(super) clip_use_count: Vec<usize>,
}

impl ClipSpanAllocator {
    pub(super) fn new(clips: &[DnaClipMeta]) -> Self {
        let black: Vec<Vec<(f64, f64)>> = clips.iter().map(|clip| clip.black.clone()).collect();
        Self {
            used: black.clone(),
            black,
            clip_use_count: vec![0; clips.len()],
        }
    }

    /// The best part of `clip` that is `need` long and was not shown yet.
    pub(super) fn find_best_part(
        &self,
        clip_idx: usize,
        clip: &DnaClipMeta,
        need: f64,
    ) -> Option<f64> {
        let (clip_in, clip_out) = clip.usable();
        let free = |&(a, b): &(f64, f64), from: f64| b <= from + 1e-4 || a >= from + need - 1e-4;
        let mid_speech = |&(a, b): &(f64, f64), from: f64| from > a + 0.05 && from < b - 0.05;
        (clip.best.iter())
            .find(|&&(from, until)| {
                from >= clip_in
                    && from + need <= until.min(clip_out) + 1e-4
                    && self.used[clip_idx].iter().all(|span| free(span, from))
                    && !clip.speech_spans.iter().any(|span| mid_speech(span, from))
            })
            .map(|&(from, _)| round3(from))
    }

    /// Find an unused non-overlapping span `[start, start + need]` inside `clip` avoiding mid-speech cuts.
    pub(super) fn find_free_span(
        &self,
        clip_idx: usize,
        clip: &DnaClipMeta,
        need: f64,
    ) -> Option<f64> {
        if clip.picture {
            return self.used[clip_idx].is_empty().then_some(0.0);
        }
        let (clip_in, clip_out) = clip.usable();
        let usable = clip_out - clip_in;
        if usable + 1e-4 < need {
            return None;
        }
        let mut occupied = self.used[clip_idx].clone();
        occupied.sort_by(|a, b| a.0.total_cmp(&b.0));

        // Enumerate free gaps between occupied spans.
        let mut gaps = Vec::new();
        let mut cur = clip_in;
        for (u0, u1) in occupied {
            if u0 - cur >= need {
                gaps.push((cur, u0));
            }
            cur = cur.max(u1);
        }
        if clip_out - cur >= need {
            gaps.push((cur, clip_out));
        }

        // Pick the gap start that avoids cutting mid-speech (prefers clean onset or outside speech).
        for (g0, g1) in gaps {
            let mut candidate = g0;
            for &(s0, s1) in &clip.speech_spans {
                if candidate > s0 + 0.05 && candidate < s1 - 0.05 && s1 + need <= g1 {
                    candidate = s1;
                }
            }
            if candidate + need <= g1 + 1e-4 {
                return Some(round3(candidate));
            }
        }
        None
    }

    /// Every part was shown: each clip may be used again, but never a part in `keep`.
    pub(super) fn start_over(&mut self, keep: &[SpokenLine]) {
        self.used.clone_from(&self.black);
        self.clip_use_count.fill(0);
        for line in keep {
            self.used[line.clip].push((line.in_s, line.out_s));
        }
    }

    /// Nothing else is long enough: from here on a shot may run through a black stretch.
    pub(super) fn allow_black(&mut self) {
        self.black.iter_mut().for_each(Vec::clear);
        self.start_over(&[]);
    }

    /// A sped up shot shows more of the file than its time: takes the part after `start + dur` too
    /// when it is there and not shown elsewhere.
    pub(super) fn reserve_faster(
        &mut self,
        clip_idx: usize,
        clip: &DnaClipMeta,
        (start, dur, speed): (f64, f64, f64),
    ) -> bool {
        let (from, to) = (start + dur, start + dur * speed);
        let free = |&(a, b): &(f64, f64)| b <= from + 1e-4 || a >= to - 1e-4;
        let fits = !clip.picture && to <= clip.usable().1 && self.used[clip_idx].iter().all(free);
        if fits {
            self.used[clip_idx].push((from, to));
        }
        fits
    }

    pub(super) fn reserve(&mut self, clip_idx: usize, start: f64, dur: f64) {
        self.used[clip_idx].push((start, start + dur));
        self.clip_use_count[clip_idx] += 1;
    }
}

pub(super) fn cast_clip_for_slot(
    clips: &[DnaClipMeta],
    allocator: &mut ClipSpanAllocator,
    target_scale: ShotScale,
    target_motion: f32,
    target_luma: f32,
    need_dur: f64,
    last_clip_idx: Option<usize>,
) -> Option<(usize, f64)> {
    let mut best: Option<(usize, f64, f64)> = None;
    for (idx, clip) in clips.iter().enumerate() {
        let best_part = allocator.find_best_part(idx, clip, need_dur);
        let Some(offset) = best_part.or_else(|| allocator.find_free_span(idx, clip, need_dur))
        else {
            continue;
        };
        // What is left of a measured clip is dark, or runs over a cut inside the file.
        let leftover_penalty = if best_part.is_none() && !clip.best.is_empty() {
            0.9
        } else {
            0.0
        };
        let scale_s = scale_affinity(target_scale, clip.scale, !clip.faces.is_empty());
        let motion_s = 1.0 - f64::from((clip.motion - target_motion).abs()).clamp(0.0, 1.0);
        let luma_s = 1.0 - f64::from((clip.luma - target_luma).abs()).clamp(0.0, 1.0);
        // Strong preference for completely unused clips first, and avoid back-to-back same clip.
        let unused_bonus = if allocator.clip_use_count[idx] == 0 {
            1.2
        } else {
            0.0
        };
        let back_to_back_penalty = if last_clip_idx == Some(idx) {
            0.45
        } else {
            0.0
        };
        let score = 0.45 * scale_s + 0.30 * motion_s + 0.25 * luma_s + unused_bonus
            - back_to_back_penalty
            - leftover_penalty;
        if best.is_none_or(|(_, _, bs)| score > bs) {
            best = Some((idx, offset, score));
        }
    }
    if let Some((idx, offset, _)) = best {
        allocator.reserve(idx, offset, need_dur);
        return Some((idx, offset));
    }
    None
}
