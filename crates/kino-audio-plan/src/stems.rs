//! Pure Layer-1 planning helpers for stem-aware music mixing, vocal-only ducking under
//! voiceover, and beat-locked pre-drop drum dropouts (`Layer::stem_mix`).

use kino_schema::{Layer, MAX_STEM_DROPOUT_WINDOWS, StemMixSpec};
use serde::{Deserialize, Serialize};

use crate::AudioPlanError;

/// One of the four parts kino splits a song into.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SongPart {
    Drums,
    Bass,
    Vocals,
    Other,
}

impl SongPart {
    pub const ALL: [Self; 4] = [Self::Drums, Self::Bass, Self::Vocals, Self::Other];

    pub fn name(self) -> &'static str {
        match self {
            Self::Drums => "drums",
            Self::Bass => "bass",
            Self::Vocals => "vocals",
            Self::Other => "other",
        }
    }
}

/// Default vocal-stem ducking depth (in dB) when a song with vocals plays underneath voiceover.
pub const DEFAULT_VOCAL_DUCK_UNDER_VOICE_DB: f64 = 12.0;
/// Default number of beats before a beat drop during which drums drop out.
pub const DEFAULT_DRUM_DROPOUT_BEATS: f64 = 2.0;
/// Default tempo (BPM) used when no beat grid / BPM is supplied.
pub const DEFAULT_STEM_PLAN_BPM: f64 = 120.0;
/// Minimum drum dropout window duration in seconds (leaves room for 15 ms micro-crossfades).
pub const MIN_DRUM_DROPOUT_SECONDS: f64 = 0.05;

/// Pure planning input for [`plan_stem_mix`].
#[derive(Debug, Clone, PartialEq)]
pub struct StemMixPlanInput {
    /// True when the scene has spoken voiceover overlapping this music track.
    pub has_voiceover: bool,
    /// Optional explicit vocal stem gain in dB (`-60.0..=12.0`).
    pub vocals_db: Option<f64>,
    /// Optional explicit drum stem gain in dB (`-60.0..=12.0`).
    pub drums_db: Option<f64>,
    /// Optional explicit bass stem gain in dB (`-60.0..=12.0`).
    pub bass_db: Option<f64>,
    /// Optional explicit other/instruments stem gain in dB (`-60.0..=12.0`).
    pub other_db: Option<f64>,
    /// Optional explicit vocal-only ducking depth under voiceover in dB.
    pub duck_vocals_under_voice_db: Option<f64>,
    /// Scene timestamps (seconds) of musical drops that should get a pre-drop drum dropout.
    pub drop_times_s: Vec<f64>,
    /// Number of beats before each drop to mute drums (default: `2.0` beats).
    pub dropout_beats_before_drop: f64,
    /// Track tempo in BPM (used to size beat-locked dropouts; defaults to `120.0`).
    pub bpm: Option<f64>,
    /// Additional explicit `(start_s, end_s)` drum dropout windows in scene seconds.
    pub extra_dropout_windows: Vec<(f64, f64)>,
    /// Scene duration in seconds used to clamp dropout windows cleanly.
    pub scene_duration_s: f64,
    /// Optional existing `StemMixSpec` whose overrides are preserved unless replaced above.
    pub existing: Option<StemMixSpec>,
}

impl Default for StemMixPlanInput {
    fn default() -> Self {
        Self {
            has_voiceover: false,
            vocals_db: None,
            drums_db: None,
            bass_db: None,
            other_db: None,
            duck_vocals_under_voice_db: None,
            drop_times_s: Vec::new(),
            dropout_beats_before_drop: DEFAULT_DRUM_DROPOUT_BEATS,
            bpm: None,
            extra_dropout_windows: Vec::new(),
            scene_duration_s: 0.0,
            existing: None,
        }
    }
}

/// Output of [`plan_stem_mix`]: a validated [`StemMixSpec`] plus human-readable notes.
#[derive(Debug, Clone, PartialEq)]
pub struct StemMixPlan {
    pub spec: StemMixSpec,
    pub notes: Vec<String>,
}

/// Computes a beat-aligned pre-drop drum dropout window `(start_s, end_s)` ending directly on
/// `drop_time_s` so drums cut out cleanly before the drop and slam back in on the downbeat.
///
/// Returns `None` if the resulting window would be shorter than [`MIN_DRUM_DROPOUT_SECONDS`].
pub fn plan_drum_dropout_before_drop(
    drop_time_s: f64,
    beats_before: f64,
    bpm: f64,
    min_start_s: f64,
) -> Option<(f64, f64)> {
    if !drop_time_s.is_finite() || drop_time_s <= 0.0 {
        return None;
    }
    let clean_bpm = if bpm.is_finite() && bpm > 0.0 {
        bpm.clamp(40.0, 260.0)
    } else {
        DEFAULT_STEM_PLAN_BPM
    };
    let clean_beats = if beats_before.is_finite() && beats_before > 0.0 {
        beats_before.clamp(0.25, 8.0)
    } else {
        DEFAULT_DRUM_DROPOUT_BEATS
    };
    let beat_seconds = 60.0 / clean_bpm;
    let duration_s = clean_beats * beat_seconds;
    let floor_start = if min_start_s.is_finite() {
        min_start_s.max(0.0)
    } else {
        0.0
    };
    let start_s = (drop_time_s - duration_s).max(floor_start);
    if drop_time_s - start_s < MIN_DRUM_DROPOUT_SECONDS {
        return None;
    }
    Some((start_s, drop_time_s))
}

/// Sorts, clamps, deduplicates, and merges overlapping or near-adjacent drum dropout windows.
pub fn merge_dropout_windows(windows: &[(f64, f64)], max_time_s: f64) -> Vec<(f64, f64)> {
    let limit = if max_time_s.is_finite() && max_time_s > 0.0 {
        max_time_s
    } else {
        f64::INFINITY
    };

    let mut clean: Vec<(f64, f64)> = windows
        .iter()
        .copied()
        .filter(|(s, e)| s.is_finite() && e.is_finite())
        .map(|(s, e)| (s.clamp(0.0, limit), e.clamp(0.0, limit)))
        .filter(|(s, e)| *e - *s >= MIN_DRUM_DROPOUT_SECONDS)
        .collect();

    clean.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.total_cmp(&b.1)));

    let mut merged: Vec<(f64, f64)> = Vec::with_capacity(clean.len());
    for (start, end) in clean {
        if let Some(last) = merged.last_mut()
            && start <= last.1 + 0.01
        {
            last.1 = last.1.max(end);
            continue;
        }
        merged.push((start, end));
        if merged.len() >= MAX_STEM_DROPOUT_WINDOWS {
            break;
        }
    }
    merged
}

/// Plans a validated [`StemMixSpec`] for a music layer, coordinating per-stem levels,
/// vocal-only ducking under voiceover, and beat-locked pre-drop drum dropouts.
pub fn plan_stem_mix(input: &StemMixPlanInput) -> Result<StemMixPlan, AudioPlanError> {
    let base = input.existing.clone().unwrap_or_default();
    let mut notes = Vec::new();

    let vocals_db = input.vocals_db.unwrap_or(base.vocals_db).clamp(-60.0, 12.0);
    let drums_db = input.drums_db.unwrap_or(base.drums_db).clamp(-60.0, 12.0);
    let bass_db = input.bass_db.unwrap_or(base.bass_db).clamp(-60.0, 12.0);
    let other_db = input.other_db.unwrap_or(base.other_db).clamp(-60.0, 12.0);

    let duck_vocals_under_voice_db = if let Some(explicit) = input.duck_vocals_under_voice_db {
        explicit.clamp(-60.0, 36.0)
    } else if base.duck_vocals_under_voice_db.abs() > 1e-6 {
        base.duck_vocals_under_voice_db.clamp(-60.0, 36.0)
    } else if input.has_voiceover {
        notes.push(format!(
            "enabled vocal-only stem ducking ({DEFAULT_VOCAL_DUCK_UNDER_VOICE_DB:.1} dB) under voiceover"
        ));
        DEFAULT_VOCAL_DUCK_UNDER_VOICE_DB
    } else {
        0.0
    };

    let bpm = input.bpm.unwrap_or(DEFAULT_STEM_PLAN_BPM);
    let mut windows = base.drum_dropout_windows;
    windows.extend_from_slice(&input.extra_dropout_windows);

    for &drop_time in &input.drop_times_s {
        if let Some(win) =
            plan_drum_dropout_before_drop(drop_time, input.dropout_beats_before_drop, bpm, 0.0)
        {
            notes.push(format!(
                "planned pre-drop drum dropout {:.2}s..{:.2}s ({:.1} beats at {:.0} BPM)",
                win.0, win.1, input.dropout_beats_before_drop, bpm
            ));
            windows.push(win);
        }
    }

    let max_time = if input.scene_duration_s > 0.0 {
        input.scene_duration_s
    } else {
        f64::INFINITY
    };
    let drum_dropout_windows = merge_dropout_windows(&windows, max_time);

    let spec = StemMixSpec {
        vocals_db,
        drums_db,
        bass_db,
        other_db,
        duck_vocals_under_voice_db,
        drum_dropout_windows,
    };
    spec.validate().map_err(AudioPlanError::Plan)?;

    Ok(StemMixPlan { spec, notes })
}

/// Validates and attaches a planned [`StemMixSpec`] onto `layer.stem_mix`.
pub fn apply_stem_mix_plan(layer: &mut Layer, plan: &StemMixPlan) -> Result<(), AudioPlanError> {
    plan.spec.validate().map_err(AudioPlanError::Plan)?;
    layer.stem_mix = Some(plan.spec.clone());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drum_dropout_before_drop_aligns_to_tempo() {
        // 2 beats before a drop at 4.0s at 120 BPM = 1.0s dropout window [3.0, 4.0].
        let win = plan_drum_dropout_before_drop(4.0, 2.0, 120.0, 0.0).expect("valid window");
        assert!((win.0 - 3.0).abs() < 1e-6);
        assert!((win.1 - 4.0).abs() < 1e-6);

        // Very early drop clamps to min_start_s and rejects windows < 50 ms.
        assert!(plan_drum_dropout_before_drop(0.02, 2.0, 120.0, 0.0).is_none());
    }

    #[test]
    fn plan_stem_mix_enables_vocal_ducking_and_merges_dropouts() {
        let plan = plan_stem_mix(&StemMixPlanInput {
            has_voiceover: true,
            drop_times_s: vec![4.0, 8.0],
            dropout_beats_before_drop: 2.0,
            bpm: Some(120.0),
            extra_dropout_windows: vec![(3.5, 4.0)],
            scene_duration_s: 10.0,
            ..Default::default()
        })
        .expect("plan stem mix");

        assert!((plan.spec.duck_vocals_under_voice_db - 12.0).abs() < 1e-6);
        assert_eq!(plan.spec.drum_dropout_windows.len(), 2);
        assert!((plan.spec.drum_dropout_windows[0].0 - 3.0).abs() < 1e-6);
        assert!((plan.spec.drum_dropout_windows[0].1 - 4.0).abs() < 1e-6);
        assert!((plan.spec.drum_dropout_windows[1].0 - 7.0).abs() < 1e-6);
        assert!((plan.spec.drum_dropout_windows[1].1 - 8.0).abs() < 1e-6);
    }
}
