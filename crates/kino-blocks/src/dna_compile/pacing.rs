//! Where the cuts fall: the acts laid over the music, the beat grid and the shot lengths.

use super::*;
use crate::footage_plan::plan::END_CARD;

pub(super) fn default_acts() -> Vec<ActDna> {
    vec![
        ActDna {
            role: ActRole::Intro,
            start_frac: 0.0,
            end_frac: 0.32,
            cuts_per_10s: 3.5,
            shot_len_p10: 1.8,
            shot_len_p50: 2.8,
            shot_len_p90: 3.8,
            motion_energy: 0.25,
            graphic_ratio: 0.15,
            loudness_lufs: -16.0,
        },
        ActDna {
            role: ActRole::Build,
            start_frac: 0.32,
            end_frac: 0.66,
            cuts_per_10s: 6.5,
            shot_len_p10: 0.8,
            shot_len_p50: 1.4,
            shot_len_p90: 2.2,
            motion_energy: 0.55,
            graphic_ratio: 0.25,
            loudness_lufs: -13.0,
        },
        ActDna {
            role: ActRole::Drop,
            start_frac: 0.66,
            end_frac: 1.0,
            cuts_per_10s: 11.0,
            shot_len_p10: 0.45,
            shot_len_p50: 0.85,
            shot_len_p90: 1.5,
            motion_energy: 0.85,
            graphic_ratio: 0.3,
            loudness_lufs: -10.5,
        },
    ]
}

pub(super) fn build_beat_grid(
    music: &MusicPlan,
    sound: &SoundDna,
    duration_s: f64,
) -> (Vec<f64>, Vec<f64>) {
    if !music.beats.is_empty() {
        let beats: Vec<f64> = music
            .beats
            .iter()
            .copied()
            .filter(|t| t.is_finite() && *t >= 0.0 && *t <= duration_s + 0.05)
            .collect();
        let downbeats = if !music.downbeats.is_empty() {
            music
                .downbeats
                .iter()
                .copied()
                .filter(|t| t.is_finite() && *t >= 0.0 && *t <= duration_s + 0.05)
                .collect()
        } else {
            beats.iter().step_by(4).copied().collect()
        };
        return (beats, downbeats);
    }
    let bpm = if music.bpm.is_finite() && music.bpm > 40.0 {
        f64::from(music.bpm)
    } else if sound.bpm.is_finite() && sound.bpm > 40.0 {
        f64::from(sound.bpm)
    } else {
        118.0
    };
    let step = (60.0 / bpm).clamp(0.25, 1.2);
    let mut beats = Vec::new();
    let mut downbeats = Vec::new();
    let mut t = 0.0;
    let mut idx = 0usize;
    while t <= duration_s + 1e-6 {
        beats.push(round3(t));
        if idx.is_multiple_of(4) {
            downbeats.push(round3(t));
        }
        t += step;
        idx += 1;
    }
    (beats, downbeats)
}

#[derive(Debug, Clone)]
pub(super) struct ProjectedAct {
    pub(super) role: ActRole,
    pub(super) start_s: f64,
    pub(super) end_s: f64,
    pub(super) p10: f64,
    pub(super) p50: f64,
    pub(super) p90: f64,
    pub(super) motion_energy: f32,
}

pub(super) fn project_acts_to_music(
    arc: &[ActDna],
    music: &MusicPlan,
    duration_s: f64,
) -> Vec<ProjectedAct> {
    let source = if arc.is_empty() {
        default_acts()
    } else {
        arc.to_vec()
    };
    let n = source.len();
    let mut acts = Vec::with_capacity(n);
    let mut cursor: f64 = 0.0;
    for (idx, act) in source.iter().enumerate() {
        let raw_start = if idx == 0 {
            0.0
        } else {
            cursor.max((f64::from(act.start_frac).clamp(0.0, 0.95)) * duration_s)
        };
        let mut raw_end = if idx + 1 == n {
            duration_s
        } else {
            let f_end = f64::from(act.end_frac);
            if f_end > f64::from(act.start_frac) + 0.04 {
                (f_end.clamp(0.05, 1.0)) * duration_s
            } else {
                duration_s * ((idx + 1) as f64 / n as f64)
            }
        };
        // Align internal act boundary with matching or nearby music section start/end when close.
        if idx + 1 < n && !music.sections.is_empty() {
            let next_role = source[idx + 1].role;
            if let Some(sec) = music
                .sections
                .iter()
                .find(|s| s.role == next_role && (s.start_s - raw_end).abs() <= duration_s * 0.22)
            {
                raw_end = sec.start_s.clamp(raw_start + 1.0, duration_s - 0.8);
            } else if let Some(nearest) = music
                .sections
                .iter()
                .map(|s| s.end_s)
                .filter(|&t| t > raw_start + 1.0 && t < duration_s - 0.8)
                .min_by(|a, b| (a - raw_end).abs().total_cmp(&(b - raw_end).abs()))
                && (nearest - raw_end).abs() <= duration_s * 0.14
            {
                raw_end = nearest;
            }
        }
        raw_end = raw_end.max(raw_start + 0.8).min(duration_s);
        let p50 = if act.shot_len_p50 > 0.2 {
            f64::from(act.shot_len_p50)
        } else if act.cuts_per_10s > 0.5 {
            10.0 / f64::from(act.cuts_per_10s)
        } else {
            1.6
        }
        .clamp(MIN_SHOT_SECONDS, 6.0);
        let p10 = if act.shot_len_p10 > 0.2 {
            f64::from(act.shot_len_p10).min(p50)
        } else {
            (p50 * 0.48).max(MIN_SHOT_SECONDS)
        }
        .clamp(MIN_SHOT_SECONDS, p50);
        let p90 = if f64::from(act.shot_len_p90) > p50 {
            f64::from(act.shot_len_p90)
        } else {
            (p50 * 1.75).min(6.5)
        }
        .clamp(p50, 6.5);
        acts.push(ProjectedAct {
            role: act.role,
            start_s: round3(raw_start),
            end_s: round3(raw_end),
            p10,
            p50,
            p90,
            motion_energy: act.motion_energy.clamp(0.0, 1.0),
        });
        cursor = raw_end;
    }
    if let Some(last) = acts.last_mut() {
        last.end_s = round3(duration_s);
    }
    acts
}

#[derive(Debug, Clone)]
pub(super) struct RawSlot {
    pub(super) start_s: f64,
    pub(super) end_s: f64,
    pub(super) act_role: ActRole,
    pub(super) motion_energy: f32,
    /// The spoken line this shot carries, by its place in the lines.
    pub(super) line: Option<usize>,
}

pub(super) fn nearest_beat(target: f64, beats: &[f64], max_pull: f64) -> Option<f64> {
    beats
        .iter()
        .copied()
        .min_by(|a, b| (a - target).abs().total_cmp(&(b - target).abs()))
        .filter(|b| (b - target).abs() <= max_pull)
}

/// Project act distributions onto the beat grid, then enforce:
/// 1) anti-metronome phrase contrast (`CV >= 0.45`), and
/// 2) anti-copy jitter so no cut timestamp clones `reference_cuts_s` within `ANTI_COPY_MIN_DELTA_S`.
pub(super) fn build_pacing_slots(
    acts: &[ProjectedAct],
    beats: &[f64],
    sound: &SoundDna,
    reference_cuts_s: &[f64],
    duration_s: f64,
    fps: f64,
    rng: &mut Rng,
) -> Vec<RawSlot> {
    let lock = f64::from(sound.beat_lock_ratio).clamp(0.0, 1.0);
    let phase_s = (f64::from(sound.beat_phase_ms) / 1000.0).clamp(-0.08, 0.08);
    let mut slots: Vec<RawSlot> = Vec::new();

    for act in acts {
        let mut cursor = act.start_s;
        let act_dur = (act.end_s - act.start_s).max(MIN_SHOT_SECONDS);
        // Phrase contour pattern inside each act so shots breathe and punctuate instead of marching.
        let pattern: &[f64] = match act.role {
            ActRole::Intro | ActRole::Breath | ActRole::Outro => &[1.0, 0.55, 0.85, 0.25],
            ActRole::Build | ActRole::Turn => &[0.85, 0.5, 0.3, 0.12, 0.7],
            ActRole::Drop | ActRole::Climax => &[0.15, 0.05, 0.45, 0.08, 0.05, 0.75],
        };
        let mut step_idx = 0usize;
        while cursor + MIN_SHOT_SECONDS < act.end_s - 0.05 {
            let remaining = act.end_s - cursor;
            if remaining <= act.p90 * 1.15 && remaining <= (act_dur * 0.65).max(1.4) {
                slots.push(RawSlot {
                    start_s: cursor,
                    end_s: act.end_s,
                    act_role: act.role,
                    motion_energy: act.motion_energy,
                    line: None,
                });
                cursor = act.end_s;
                break;
            }
            let w = pattern[step_idx % pattern.len()];
            let raw_len = if w >= 0.5 {
                let t = (w - 0.5) * 2.0;
                act.p50 + (act.p90 - act.p50) * t
            } else {
                let t = w * 2.0;
                act.p10 + (act.p50 - act.p10) * t
            };
            let jitter = 0.92 + rng.next_f64() * 0.16;
            let mut next_cut = (cursor + (raw_len * jitter).max(MIN_SHOT_SECONDS)).min(act.end_s);
            if act.end_s - next_cut < MIN_SHOT_SECONDS {
                next_cut = act.end_s;
            } else if lock > 0.15 {
                let max_pull = 0.12 + 0.24 * lock;
                if let Some(beat) = nearest_beat(next_cut, beats, max_pull) {
                    let snapped = (beat + phase_s)
                        .clamp(cursor + MIN_SHOT_SECONDS, act.end_s - MIN_SHOT_SECONDS);
                    next_cut = next_cut + (snapped - next_cut) * lock;
                }
            }
            slots.push(RawSlot {
                start_s: cursor,
                end_s: next_cut,
                act_role: act.role,
                motion_energy: act.motion_energy,
                line: None,
            });
            cursor = next_cut;
            step_idx += 1;
        }
        if cursor < act.end_s - 0.05 {
            slots.push(RawSlot {
                start_s: cursor,
                end_s: act.end_s,
                act_role: act.role,
                motion_energy: act.motion_energy,
                line: None,
            });
        }
    }

    if slots.is_empty() {
        slots.push(RawSlot {
            start_s: 0.0,
            end_s: duration_s,
            act_role: ActRole::Intro,
            motion_energy: 0.4,
            line: None,
        });
    }

    // Enforce anti-metronome rhythm contrast (CV >= 0.45) while preserving total duration and act contour.
    let mut durs: Vec<f64> = slots.iter().map(|s| s.end_s - s.start_s).collect();
    if durs.len() >= 3 && shot_duration_cv(&durs) < ANTI_METRONOME_MIN_CV {
        for _ in 0..8 {
            if shot_duration_cv(&durs) >= ANTI_METRONOME_MIN_CV + 0.03 {
                break;
            }
            // Identify longest/establishing candidates vs shortest/burst candidates.
            let mut order: Vec<usize> = (0..durs.len()).collect();
            order.sort_by(|&a, &b| {
                let role_bias = |r: ActRole| match r {
                    ActRole::Intro | ActRole::Breath | ActRole::Outro => 0.35,
                    ActRole::Build | ActRole::Turn => 0.0,
                    ActRole::Drop | ActRole::Climax => -0.35,
                };
                let sa = durs[a] + role_bias(slots[a].act_role);
                let sb = durs[b] + role_bias(slots[b].act_role);
                sb.total_cmp(&sa)
            });
            let half = (durs.len() / 2).max(1);
            let mut budget = 0.0;
            for &idx in &order[half..] {
                let shrink = (durs[idx] - MIN_SHOT_SECONDS).max(0.0) * 0.36;
                durs[idx] -= shrink;
                budget += shrink;
            }
            let expand_count = half.clamp(1, 2);
            let per_long = budget / expand_count as f64;
            for &idx in &order[..expand_count] {
                durs[idx] += per_long;
            }
        }
        // Re-accumulate boundaries.
        let mut t = 0.0;
        for (slot, dur) in slots.iter_mut().zip(durs.iter()) {
            slot.start_s = t;
            t += *dur;
            slot.end_s = t;
        }
        if let Some(last) = slots.last_mut() {
            last.end_s = duration_s;
        }
    }

    // Enforce anti-copy jitter so exact reference cut timestamps are never cloned verbatim.
    if !reference_cuts_s.is_empty() && slots.len() >= 2 {
        for i in 0..slots.len() - 1 {
            let cut = slots[i].end_s;
            let too_close = reference_cuts_s
                .iter()
                .any(|&rc| (cut - rc).abs() < ANTI_COPY_MIN_DELTA_S);
            if too_close {
                let min_cut = slots[i].start_s + MIN_SHOT_SECONDS;
                let max_cut = slots[i + 1].end_s - MIN_SHOT_SECONDS;
                if max_cut > min_cut + 0.05 {
                    let sign = if rng.next_u64().is_multiple_of(2) {
                        1.0
                    } else {
                        -1.0
                    };
                    let shift = sign * (0.14 + rng.next_f64() * 0.14);
                    let mut candidate = (cut + shift).clamp(min_cut, max_cut);
                    if reference_cuts_s
                        .iter()
                        .any(|&rc| (candidate - rc).abs() < ANTI_COPY_MIN_DELTA_S)
                    {
                        candidate = (cut - shift).clamp(min_cut, max_cut);
                    }
                    slots[i].end_s = candidate;
                    slots[i + 1].start_s = candidate;
                }
            }
        }
    }

    // Quantize boundaries cleanly to scene frames.
    for i in 0..slots.len() {
        slots[i].start_s = if i == 0 {
            0.0
        } else {
            quantize_frame(slots[i].start_s, fps)
        };
        slots[i].end_s = if i + 1 == slots.len() {
            round3(duration_s)
        } else {
            quantize_frame(slots[i].end_s, fps)
        };
        if i + 1 < slots.len() {
            slots[i + 1].start_s = slots[i].end_s;
        }
    }
    slots
}

/// The quiet kept between two spoken lines that do not run on into each other.
const LINE_REST: f64 = 1.0;

/// Gives every spoken line a shot of its own length, spread over the cut after the title, and cuts
/// the other shots around them. A line with no room left is not placed.
pub(super) fn place_lines(slots: Vec<RawSlot>, lines: &[SpokenLine], fps: f64) -> Vec<RawSlot> {
    let Some(end_s) = slots.last().map(|s| s.end_s).filter(|_| !lines.is_empty()) else {
        return slots;
    };
    let spoken: f64 = lines.iter().map(SpokenLine::length).sum();
    let rest = (end_s - END_CARD - TITLE_ROOM - spoken).max(0.0) / lines.len() as f64;
    let mut windows: Vec<(f64, f64, usize)> = Vec::new();
    let mut free = TITLE_ROOM.min(end_s * 0.25);
    for (index, line) in lines.iter().enumerate() {
        let wanted = if index == 0 { free } else { free + rest };
        let start = (slots.iter().map(|s| s.start_s))
            .filter(|at| *at >= free && (at - wanted).abs() <= rest / 2.0)
            .min_by(|a, b| (a - wanted).abs().total_cmp(&(b - wanted).abs()))
            .unwrap_or(wanted);
        let start = if start - free < LINE_REST && index > 0 {
            free
        } else {
            quantize_frame(start, fps)
        };
        let stop = round3(((start + line.length()) * fps).ceil() / fps);
        if stop > end_s - MIN_SHOT_SECONDS {
            break;
        }
        windows.push((start, stop, index));
        free = stop;
    }
    let act_at = |at: f64| {
        (slots.iter().find(|s| at < s.end_s))
            .or(slots.last())
            .map_or((ActRole::Build, 0.4), |s| (s.act_role, s.motion_energy))
    };
    let mut out = Vec::new();
    let mut push = |start_s: f64, end_s: f64, line: Option<usize>| {
        let (act_role, motion_energy) = act_at((start_s + end_s) / 2.0);
        out.push(RawSlot {
            start_s,
            end_s,
            act_role,
            motion_energy,
            line,
        });
    };
    let mut from = 0.0;
    let closing = (end_s, end_s, usize::MAX);
    for &(start, stop, index) in windows.iter().chain([&closing]) {
        let mut cursor = from;
        for cut in slots.iter().skip(1).map(|s| s.start_s) {
            if cut >= cursor + MIN_SHOT_SECONDS && cut <= start - MIN_SHOT_SECONDS {
                push(cursor, cut, None);
                cursor = cut;
            }
        }
        if start > cursor {
            push(cursor, start, None);
        }
        if index != usize::MAX {
            push(start, stop, Some(index));
        }
        from = stop;
    }
    out
}

/// Cuts every shot longer than `longest` (the longest part any clip has) into equal parts.
pub(super) fn split_long(slots: Vec<RawSlot>, longest: f64, fps: f64) -> Vec<RawSlot> {
    let most = (longest - 1.0 / fps).max(MIN_SHOT_SECONDS);
    let mut out = Vec::with_capacity(slots.len());
    for slot in slots {
        let length = slot.end_s - slot.start_s;
        if slot.line.is_some() || length <= longest {
            out.push(slot);
            continue;
        }
        let parts = (length / most).ceil();
        let mut start_s = slot.start_s;
        for part in 1..=parts as usize {
            let end_s = if part as f64 == parts {
                slot.end_s
            } else {
                quantize_frame(slot.start_s + length * part as f64 / parts, fps)
            };
            out.push(RawSlot {
                start_s,
                end_s,
                ..slot.clone()
            });
            start_s = end_s;
        }
    }
    out
}
