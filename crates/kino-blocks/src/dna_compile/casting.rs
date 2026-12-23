//! Which part of which clip each shot shows.

use super::*;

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

/// Track consumed intervals per clip so no clip span is reused while another is still unseen.
pub(super) struct ClipSpanAllocator {
    pub(super) used: Vec<Vec<(f64, f64)>>,
    pub(super) clip_use_count: Vec<usize>,
}

impl ClipSpanAllocator {
    pub(super) fn new(clip_count: usize) -> Self {
        Self {
            used: vec![Vec::new(); clip_count],
            clip_use_count: vec![0; clip_count],
        }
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
        *self = Self::new(self.used.len());
        for line in keep {
            self.used[line.clip].push((line.in_s, line.out_s));
        }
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
        let Some(offset) = allocator.find_free_span(idx, clip, need_dur) else {
            continue;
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
        let score =
            0.45 * scale_s + 0.30 * motion_s + 0.25 * luma_s + unused_bonus - back_to_back_penalty;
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
