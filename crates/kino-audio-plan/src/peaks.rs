//! Where a mix passes the master limiter, and the words that say so, ported from
//! `backend/audio-levels.mjs` (limiterPlaces, placeText, describeMixPeaks, describeMixFix,
//! restCallFor, dipCall, peakOver), `backend/export-audio.mjs` (shiftedLimiterSummary) and
//! `backend/agent/service-edit-sound.mjs` (roomLine). The measuring itself (the mix's 0.1 s peaks)
//! is the app's; everything here reads those peaks.

use kino_anim::volume_at;
use kino_schema::Layer;
use serde_json::{Value, json};

use crate::mix::keep_line_stretches;
use crate::music::{PeakPlace, PeakPlayingClip, PeakTrimPlaceSummary, PeakTrimsResult, follow_dip};

/// The master limiter's ceiling the mix lines name (dBFS): the one the native render limits at
/// (`kino_audio::TRUE_PEAK_TARGET_DBTP`, the mixer's default), so the `mix:` line and the `cue:`
/// lines name one number. The original's ffmpeg render limited at -1.5.
pub const LIMITER_CEILING_DB: f64 = -1.0;
/// Windows over the ceiling this close (s) are one place.
const PLACE_GAP: f64 = 0.3;
/// A dip's ramp in and out (s), as check {fix:"auto"} makes it.
const RAMP: f64 = 0.05;

/// One 0.1 s window of the mix: its start (s), its peak (dBFS) and its momentary loudness (LUFS).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct PeakWindow {
    pub t: f64,
    pub peak: f64,
    pub m: f64,
}

/// A layer playing at a place: its name, id and volume there, and its own peak there when the
/// layer was measured alone (check {fix:"auto"}).
#[derive(Debug, Clone, PartialEq)]
pub struct Playing {
    pub name: String,
    pub layer_id: String,
    pub volume: f64,
    pub peak_dbfs: Option<f64>,
}

/// A stretch of the mix over the limiter's ceiling: where it peaks (`at`), how far over, and the
/// factor that clears it.
#[derive(Debug, Clone, PartialEq)]
pub struct LimiterPlace {
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub peak_dbtp: f64,
    pub over_db: f64,
    pub factor: f64,
    pub playing: Vec<Playing>,
    pub rest_dbfs: Vec<Option<f64>>,
}

/// What the default render's "auto" loudness does to the same peaks.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoGain {
    pub target: String,
    pub target_lufs: f64,
    pub gain_db: f64,
    pub held: bool,
    /// Places the limiter works at after the gain, and the worst (`at`, `over_db`).
    pub places: usize,
    pub worst: Option<(f64, f64)>,
    /// When fitted trials moved the gain: (trials, the first trial's gain in dB).
    pub fitted: Option<(usize, f64)>,
    /// Why the target was picked (the lead's why); the "mix:" line says it after a
    /// `references` target.
    pub why: Option<String>,
}

/// The mix as a default render plays it (`measureMixPeaks`' `heard`): "auto"'s gain, then the
/// limiter at its ceiling, read every 0.1 s.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct HeardMix {
    pub gain_db: f64,
    pub ceiling_db: f64,
    pub windows: Vec<PeakWindow>,
    /// The gain's fitted trials: (trials, the first trial's gain in dB).
    pub fitted: Option<(usize, f64)>,
}

/// " (fitted as a render fits it: 3 trials from +2.1 dB)" after a gain fitted in more than one
/// trial (`describeMixPeaks`' autoText), with `db` writing the first gain.
pub fn fitted_text(fitted: Option<(usize, f64)>, db: impl Fn(f64) -> String) -> String {
    match fitted {
        Some((trials, first)) if trials > 1 => {
            format!(
                " (fitted as a render fits it: {trials} trials from {})",
                db(first)
            )
        }
        _ => String::new(),
    }
}

/// A scene's mix measured without the limiter (`measureMixPeaks`).
#[derive(Debug, Clone, PartialEq, Default)]
pub struct MixPeaks {
    pub integrated_lufs: Option<f64>,
    pub true_peak_dbtp: Option<f64>,
    /// The same mix after the limiter (integrated LUFS).
    pub limited_lufs: Option<f64>,
    pub places: Vec<LimiterPlace>,
    pub auto: Option<AutoGain>,
    pub windows: Vec<PeakWindow>,
    /// The momentary loudness as a default render plays the mix (the cue readout).
    pub heard: Option<HeardMix>,
}

impl MixPeaks {
    /// Whether "auto" alone keeps every peak under the ceiling (its gain is not held by them).
    pub fn auto_clears(&self) -> bool {
        self.auto.as_ref().is_some_and(|a| a.places == 0 && !a.held)
    }
}

/// JavaScript's Math.round to `places` decimals (halves toward +infinity), without a -0.
pub fn js_round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    let r = (value * scale + 0.5).floor() / scale;
    if r == 0.0 { 0.0 } else { r }
}

/// A number with its sign when over 0 (`signed` in audio-levels.mjs).
pub fn signed(value: f64) -> String {
    if value > 0.0 {
        format!("+{value}")
    } else {
        format!("{value}")
    }
}

fn plural(n: usize) -> &'static str {
    if n == 1 { "place" } else { "places" }
}

fn short(name: &str) -> String {
    name.chars().take(24).collect()
}

/// The windows over `ceiling`, joined when under 0.3 s apart (`limiterPlaces`).
pub fn limiter_places(windows: &[PeakWindow], ceiling: f64) -> Vec<LimiterPlace> {
    let mut groups: Vec<Vec<PeakWindow>> = Vec::new();
    for window in windows {
        // A NaN peak is never over the ceiling.
        if window.peak.partial_cmp(&ceiling) != Some(std::cmp::Ordering::Greater) {
            continue;
        }
        match groups.last_mut() {
            Some(last) if window.t - last[last.len() - 1].t - 0.1 <= PLACE_GAP => {
                last.push(*window)
            }
            _ => groups.push(vec![*window]),
        }
    }
    groups
        .into_iter()
        .map(|group| {
            let peak = group
                .iter()
                .map(|w| w.peak)
                .fold(f64::NEG_INFINITY, f64::max);
            let at = group
                .iter()
                .find(|w| w.peak >= peak - 0.1)
                .map_or(group[0].t, |w| w.t);
            LimiterPlace {
                at: js_round(at, 1),
                from: js_round(group[0].t, 1),
                to: js_round(group[group.len() - 1].t + 0.1, 1),
                peak_dbtp: js_round(peak, 1),
                over_db: js_round(peak - ceiling, 1),
                factor: (100.0 * 10f64.powf((ceiling - peak) / 20.0)).floor() / 100.0,
                playing: Vec::new(),
                rest_dbfs: Vec::new(),
            }
        })
        .collect()
}

/// The places "auto"'s gain leaves the limiter (`shiftedLimiterSummary`): their count and the
/// worst (`at`, `over_db`).
pub fn shifted_limiter_summary(
    windows: &[PeakWindow],
    gain_db: f64,
) -> (usize, Option<(f64, f64)>) {
    let shifted = limiter_places(windows, LIMITER_CEILING_DB - gain_db);
    let worst = shifted
        .iter()
        .fold(None::<&LimiterPlace>, |most, place| match most {
            Some(m) if place.over_db <= m.over_db => Some(m),
            _ => Some(place),
        });
    (shifted.len(), worst.map(|w| (w.at, w.over_db)))
}

/// The loudest window from `from` to `to` (s), or `None` when none is there (`peakOver`).
pub fn peak_over(windows: &[PeakWindow], from: f64, to: f64) -> Option<f64> {
    windows
        .iter()
        .filter(|w| w.t > from - 0.05 && w.t < to - 0.05)
        .map(|w| w.peak)
        .reduce(f64::max)
        .map(|peak| js_round(peak, 1))
}

/// One place: "4.2 s +0.8 dBTP, 2.3 dB over (Song 1, Hit 0.8) x0.76" (`placeText`).
pub fn place_text(place: &LimiterPlace) -> String {
    let mut shown: Vec<String> = place
        .playing
        .iter()
        .take(4)
        .map(|clip| format!("{} {}", short(&clip.name), clip.volume))
        .collect();
    if place.playing.len() > 4 {
        shown.push(format!("{} more", place.playing.len() - 4));
    }
    format!(
        "{} s {} dBTP, {} dB over{} x{}",
        place.at,
        signed(place.peak_dbtp),
        place.over_db,
        if shown.is_empty() {
            String::new()
        } else {
            format!(" ({})", shown.join(", "))
        },
        place.factor
    )
}

/// The mix in one line (`describeMixPeaks`): its level, where the limiter works, and what "auto"
/// does to it. `limit` places are named; `tail` follows them when some are left out.
pub fn describe_mix_peaks(mix: &MixPeaks, limit: usize, tail: &str, label: &str) -> String {
    let limited = match (mix.limited_lufs, mix.integrated_lufs) {
        (Some(limited), Some(_)) if limited.is_finite() => format!(
            " (after the limiter {limited} LUFS, the file's level at \"off\" unless the encode pushes peaks over -1 dBTP and the ceiling drops: the render receipt measures the file)"
        ),
        _ => String::new(),
    };
    let level = format!(
        "{label}: {}, true peak {} with render loudness \"off\"{limited}",
        mix.integrated_lufs
            .map_or("too short to measure LUFS".to_string(), |l| format!(
                "{l} LUFS"
            )),
        mix.true_peak_dbtp
            .map_or("silent".to_string(), |p| format!("{} dBTP", signed(p)))
    );
    let auto_text = mix.auto.as_ref().map_or(String::new(), |auto| {
        format!(
            "; loudness \"auto\" (the render default, target {} {}{}) adds {} dB first{}{}, then the limiter {}",
            auto.target_lufs,
            auto.target,
            match &auto.why {
                Some(why) if auto.target == "references" && !why.is_empty() => format!(": {why}"),
                _ => String::new(),
            },
            signed(auto.gain_db),
            fitted_text(auto.fitted, |db| format!("{} dB", signed(db))),
            if auto.held { " (held by the peaks)" } else { "" },
            match (auto.places, auto.worst) {
                (n, Some((at, over))) if n > 0 => {
                    format!("works at {n} {}, most {over} dB at {at} s", plural(n))
                }
                _ => "never works".to_string(),
            }
        )
    });
    if mix.places.is_empty() {
        return format!(
            "{level}; the limiter (ceiling {LIMITER_CEILING_DB} dBFS) never works{auto_text}"
        );
    }
    let all = limit >= mix.places.len();
    let shown: Vec<&LimiterPlace> = if all {
        mix.places.iter().collect()
    } else {
        let mut sorted: Vec<&LimiterPlace> = mix.places.iter().collect();
        sorted.sort_by(|a, b| b.over_db.total_cmp(&a.over_db).then(a.at.total_cmp(&b.at)));
        sorted.truncate(limit);
        sorted
    };
    format!(
        "{level}; the limiter (ceiling {LIMITER_CEILING_DB} dBFS) works at {} {}{}: {} (xN: multiply the volumes playing there by N to clear it){auto_text}{}",
        mix.places.len(),
        plural(mix.places.len()),
        if all {
            String::new()
        } else {
            format!(", worst {}", shown.len())
        },
        shown
            .iter()
            .map(|p| place_text(p))
            .collect::<Vec<_>>()
            .join(" · "),
        if all { "" } else { tail }
    )
}

/// What check {fix:"auto"} did to the mix, measured before and after it (`describeMixFix`).
pub fn describe_mix_fix(
    before: &MixPeaks,
    after: &MixPeaks,
    trimmed: &[PeakTrimPlaceSummary],
    rest_call: &str,
) -> String {
    let most = |mix: &MixPeaks| mix.places.iter().map(|p| p.over_db).fold(0.0_f64, f64::max);
    let level = |mix: &MixPeaks| {
        mix.integrated_lufs
            .map_or("too short".to_string(), |l| l.to_string())
    };
    let peak = |mix: &MixPeaks| mix.true_peak_dbtp.map_or("silent".to_string(), signed);
    let auto = match (&before.auto, &after.auto) {
        (Some(b), Some(a)) => format!(
            "; \"auto\" adds {} -> {} dB, then the limiter works at {} -> {} places",
            signed(b.gain_db),
            signed(a.gain_db),
            b.places,
            a.places
        ),
        _ => String::new(),
    };
    let mut places: Vec<String> = trimmed
        .iter()
        .take(3)
        .map(|place| {
            let now = peak_over(&after.windows, place.from, place.to);
            format!(
                "{} s {}: {} -> {} dBFS",
                place.at,
                place
                    .layers
                    .iter()
                    .map(|l| format!(
                        "{} x{}{}",
                        short(&l.name),
                        l.factor,
                        if l.whole { " whole" } else { "" }
                    ))
                    .collect::<Vec<_>>()
                    .join(", "),
                place.peak_dbtp.map_or("null".to_string(), signed),
                now.map_or("silent".to_string(), signed)
            )
        })
        .collect();
    if trimmed.len() > 3 {
        places.push(format!("{} more under fixed", trimmed.len() - 3));
    }
    let mut done: Vec<f64> = Vec::new();
    for place in trimmed {
        if !done.contains(&place.at) {
            done.push(place.at);
        }
    }
    let skipped: Vec<String> = before
        .places
        .iter()
        .filter(|p| !done.contains(&p.at))
        .map(|p| format!("{} s", p.at))
        .collect();
    let applied = format!(
        "; turned down at {} of {} {}{}",
        done.len(),
        before.places.len(),
        plural(before.places.len()),
        if skipped.is_empty() {
            String::new()
        } else {
            format!(
                " (not at {}{}: see not applied)",
                skipped
                    .iter()
                    .take(4)
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
                if skipped.len() > 4 { ", ..." } else { "" }
            )
        }
    );
    let worst = after
        .places
        .iter()
        .fold(None::<&LimiterPlace>, |high, p| match high {
            Some(h) if p.over_db <= h.over_db => Some(h),
            _ => Some(p),
        });
    let left = match worst {
        Some(worst) => format!(
            "; left: {} {}, worst {}{}",
            after.places.len(),
            plural(after.places.len()),
            place_text(worst),
            if rest_call.is_empty() {
                String::new()
            } else {
                format!("; clears the rest: {rest_call}")
            }
        ),
        None => "; left: none".to_string(),
    };
    format!(
        "mix fix: the limiter works at {} -> {} places (most {} -> {} dB over); {} -> {} LUFS, true peak {} -> {} dBTP with loudness \"off\"{auto}{}{applied}{left}",
        before.places.len(),
        after.places.len(),
        most(before),
        most(after),
        level(before),
        level(after),
        peak(before),
        peak(after),
        if places.is_empty() {
            String::new()
        } else {
            format!("; places: {}", places.join(" · "))
        }
    )
}

/// The one call that clears the places left (`restCallFor`): check {fix:"auto"} again when `plan`
/// turns the worst one down, else one edit over every layer playing at the worst place.
pub fn rest_call_for(
    places: &[LimiterPlace],
    plan: Option<&PeakTrimsResult>,
    layers: &[Layer],
    bed: impl Fn(&Layer) -> bool,
    duration: f64,
) -> String {
    let Some(worst) = places
        .iter()
        .fold(None::<&LimiterPlace>, |high, p| match high {
            Some(h) if p.over_db <= h.over_db => Some(h),
            _ => Some(p),
        })
    else {
        return String::new();
    };
    if let Some(plan) = plan
        && !plan.ops.is_empty()
        && plan.trimmed.iter().any(|p| p.at == worst.at)
    {
        return "check {fix:\"auto\"}".to_string();
    }
    let mut ids: Vec<&str> = Vec::new();
    for clip in &worst.playing {
        if !clip.layer_id.is_empty() && !ids.contains(&clip.layer_id.as_str()) {
            ids.push(&clip.layer_id);
        }
    }
    let found: Vec<&Layer> = ids
        .iter()
        .filter_map(|id| layers.iter().find(|l| l.id == *id))
        .collect();
    let ops: Vec<String> = found
        .iter()
        .map(|layer| {
            let dip = if bed(layer) {
                dip_call(layer, worst, duration)
            } else {
                String::new()
            };
            if dip.is_empty() {
                format!(
                    "{{op:\"update_layer\", layer:{}, properties:{{volume:{}}}}}",
                    json!(layer.name),
                    js_round(layer.volume * worst.factor, 3)
                )
            } else {
                dip
            }
        })
        .collect();
    if ops.is_empty() {
        return String::new();
    }
    let kept: Vec<&str> = found
        .iter()
        .filter(|layer| {
            layer.voice_level.is_some_and(f64::is_finite)
                && keep_line_stretches(layer)
                    .iter()
                    .any(|line| line.start < worst.to && line.end > worst.from)
        })
        .map(|layer| layer.name.as_str())
        .collect();
    format!(
        "edit {{ops:[{}]}}{}",
        ops.join(", "),
        if kept.is_empty() {
            String::new()
        } else {
            format!(
                " (it lowers {} under the level keep_line set)",
                kept.join(", ")
            )
        }
    )
}

/// A dip at `place` only on a song or bed (`dipCall`), or "" when it cannot be one.
fn dip_call(layer: &Layer, place: &LimiterPlace, duration: f64) -> String {
    let start = (place.from - RAMP).max(0.0);
    let level = volume_at(layer, start);
    let r3 = |v: f64| js_round(v, 3);
    let name = json!(layer.name);
    let piece = |title: &str, at: f64, length: f64, from: f64, to: f64, easing: &str| {
        format!(
            "{{op:\"add_animation\", layer:{name}, animation:{{name:\"{title}\", kind:\"custom\", easing:\"{easing}\", start:{}, duration:{}, from:{{volume:{from}}}, to:{{volume:{to}}}}}}}",
            r3(at),
            r3(length)
        )
    };
    if level > 0.0
        && [place.at, place.to + RAMP]
            .iter()
            .all(|&time| (volume_at(layer, time) - level).abs() <= 0.001)
    {
        let low = r3(level * place.factor);
        return format!(
            "{}, {}",
            piece("Peak down", start, RAMP, r3(level), low, "smooth"),
            piece("Peak up", place.to, RAMP, low, r3(level), "smooth")
        );
    }
    let Some(pieces) = follow_dip(layer, &[(place.from, place.to, place.factor)], duration)
        .filter(|p| !p.is_empty() && p.len() <= 12)
    else {
        return String::new();
    };
    pieces
        .iter()
        .filter_map(|anim| serde_json::to_value(anim).ok())
        .map(|v| {
            piece(
                v["name"].as_str().unwrap_or_default(),
                v["start"].as_f64().unwrap_or(0.0),
                v["duration"].as_f64().unwrap_or(0.0),
                v["from"]["volume"].as_f64().unwrap_or(0.0),
                v["to"]["volume"].as_f64().unwrap_or(0.0),
                v["easing"].as_str().unwrap_or("smooth"),
            )
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// A place as `peak_trims` reads it.
pub fn trim_place(place: &LimiterPlace) -> PeakPlace {
    PeakPlace {
        at: place.at,
        from: place.from,
        to: place.to,
        factor: place.factor,
        over_db: place.over_db,
        peak_dbtp: Some(place.peak_dbtp),
        rest_dbfs: place.rest_dbfs.clone(),
        playing: place
            .playing
            .iter()
            .map(|clip| PeakPlayingClip {
                layer_id: clip.layer_id.clone(),
                name: Some(clip.name.clone()),
                peak_dbfs: clip.peak_dbfs,
            })
            .collect(),
    }
}

/// A dip place_sounds put under a new effect: how deep, how long, where, and on which layers.
#[derive(Debug, Clone, PartialEq)]
pub struct RoomDip {
    pub db: f64,
    pub seconds: f64,
    pub from: f64,
    pub to: f64,
    pub layers: Vec<String>,
}

/// One new effect's room in the mix (`roomForPlaced`'s entries).
#[derive(Debug, Clone, PartialEq)]
pub struct RoomEntry {
    pub layer: String,
    pub at: f64,
    pub own_dbfs: Option<f64>,
    /// The rest of the mix there, or `None` when it is silent.
    pub rest_dbfs: Option<f64>,
    pub over_db: Option<f64>,
    pub factor: f64,
    pub volume: f64,
    pub dip: Option<RoomDip>,
    pub why: Option<String>,
}

impl RoomEntry {
    /// The receipt's stored shape: `{layer, at, ownDbfs, restDbfs, overDb, factor, volume, dip?, why?}`.
    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "layer": self.layer,
            "at": self.at,
            "ownDbfs": self.own_dbfs,
            "restDbfs": self.rest_dbfs.map_or(json!("silent"), |r| json!(r)),
            "overDb": self.over_db,
            "factor": self.factor,
            "volume": self.volume,
        });
        if let Some(dip) = &self.dip {
            out["dip"] = json!({
                "db": dip.db, "seconds": dip.seconds, "from": dip.from, "to": dip.to,
                "layers": dip.layers,
            });
        }
        if let Some(why) = &self.why {
            out["why"] = json!(why);
        }
        out
    }
}

/// How far keep_line's peak cap brought a lifted line down (`capLinePeak`'s `lowered`): the dB,
/// its voiceLevel before and after, and the peak the lift sent the mix to (dBFS).
#[derive(Debug, Clone, PartialEq)]
pub struct LineLowered {
    pub db: f64,
    pub from: f64,
    pub to: f64,
    pub before_dbfs: f64,
}

/// The peak of a scene's mix at a line keep_line lifted (`capLinePeak`): the peak after any cap,
/// the "auto" gain the render adds first (or 0), the limiter's ceiling, and what the cap did.
/// `rest`: the rest of the mix alone is over the ceiling there (dBFS); `limiter_db`: a gain stage
/// stays and the limiter takes about this much there.
#[derive(Debug, Clone, PartialEq)]
pub struct LinePeak {
    pub peak_dbfs: f64,
    pub auto_db: f64,
    pub ceiling_dbfs: f64,
    pub lowered: Option<LineLowered>,
    pub rest: Option<f64>,
    pub limiter_db: Option<f64>,
}

impl LinePeak {
    /// The receipt's stored shape: `{peakDbfs, autoDb, ceilingDbfs, lowered?, rest?, limiterDb?}`.
    pub fn to_json(&self) -> Value {
        let mut out = json!({
            "peakDbfs": self.peak_dbfs,
            "autoDb": self.auto_db,
            "ceilingDbfs": self.ceiling_dbfs,
        });
        if let Some(lowered) = &self.lowered {
            out["lowered"] = json!({
                "db": lowered.db, "from": lowered.from, "to": lowered.to,
                "beforeDbfs": lowered.before_dbfs,
            });
        }
        if let Some(rest) = self.rest {
            out["rest"] = json!(rest);
        }
        if let Some(limiter) = self.limiter_db {
            out["limiterDb"] = json!(limiter);
        }
        out
    }
}

/// The voiceLevel change that brings a lifted line's `peak` (dBFS) at the line under `ceiling`
/// with the `rest` of the mix there as it is (dBFS, `None` when silent): `(ceiling - rest) /
/// (mix - rest)` on the measured peaks, in 0.1 dB steps down (`capLinePeak`), or `None` when the
/// rest alone fills the room.
pub fn line_peak_cut(peak: f64, rest: Option<f64>, ceiling: f64) -> Option<f64> {
    let linear = |db: f64| 10f64.powf(db / 20.0);
    let rest = rest.map_or(0.0, linear);
    let room = linear(ceiling) - rest;
    if room <= 0.0 {
        return None;
    }
    Some((200.0 * (room / (linear(peak) - rest)).log10()).floor() / 10.0)
}

/// The peak in a few words, for keep_line's ways line (`linePeakText`).
pub fn line_peak_text(peak: &LinePeak) -> String {
    let auto = if peak.auto_db != 0.0 {
        format!(" after the render's \"auto\" {} dB", signed(peak.auto_db))
    } else {
        String::new()
    };
    let lowered = peak.lowered.as_ref().map_or(String::new(), |l| {
        format!(
            "; the lift sent it to {} dBFS, so the line came down {} dB (voiceLevel {} -> {})",
            l.before_dbfs, l.db, l.from, l.to
        )
    });
    let rest = peak.rest.map_or(String::new(), |rest| {
        format!("; the rest of the mix alone peaks {rest} dBFS there")
    });
    let limited = peak
        .limiter_db
        .filter(|db| *db != 0.0)
        .map_or(String::new(), |db| {
            format!("; the gain stage stays, so the limiter takes about {db} dB there")
        });
    let played = if auto.is_empty() {
        String::new()
    } else {
        format!(
            " ({}{auto})",
            signed(js_round(peak.peak_dbfs + peak.auto_db, 1))
        )
    };
    format!(
        "peak at the line {} dBFS{played}, measured; limiter ceiling {} dBFS{lowered}{rest}{limited}",
        peak.peak_dbfs, peak.ceiling_dbfs
    )
}

fn opt_text(value: Option<f64>) -> String {
    value.map_or("null".to_string(), |v| v.to_string())
}

/// One effect's part of the place_sounds receipt's "peak:" clause (`roomLine`).
pub fn room_line(entry: &RoomEntry) -> String {
    let rest = entry
        .rest_dbfs
        .map_or("silent".to_string(), |r| r.to_string());
    let level = match entry.over_db {
        None => format!("{} dBFS alone", opt_text(entry.own_dbfs)),
        Some(over) => format!(
            "{} dBFS, {}{over} dB over the rest of the mix ({rest} dBFS)",
            opt_text(entry.own_dbfs),
            if over > 0.0 { "+" } else { "" }
        ),
    };
    let dip = entry.dip.as_ref().map_or(String::new(), |dip| {
        format!(
            "{} {} {} dB for {} s ({}-{} s), ",
            dip.layers.join(", "),
            if dip.layers.len() == 1 { "dips" } else { "dip" },
            dip.db,
            dip.seconds,
            dip.from,
            dip.to
        )
    });
    let down = if entry.factor < 1.0 {
        format!(
            "x{} -> volume {}{}",
            entry.factor,
            entry.volume,
            entry
                .why
                .as_ref()
                .map_or(String::new(), |why| format!(" ({why})"))
        )
    } else {
        format!("it keeps volume {}", entry.volume)
    };
    format!("{} {level} at {} s: {dip}{down}", entry.layer, entry.at)
}
