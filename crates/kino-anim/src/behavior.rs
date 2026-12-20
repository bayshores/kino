//! Deterministic declarative motion behaviors: wiggle, oscillate, ramp, randomize,
//! overshoot, follow, audio, and loop.
//!
//! Quintic octave wiggle noise is ported from ArtCraft EffectCraft
//! (`effectcraft/crates/expr/src/noise.rs`: `wiggle`, `noise1`), <https://github.com/storytold>,
//! MIT OR Apache-2.0, Copyright (c) the ArtCraft authors (`assets/licenses/artcraft-LICENSE-MIT.txt`).

use std::collections::BTreeSet;
use std::f64::consts::PI;

use kino_geom::prng::{behavior_hash, key_number, noise1, quintic_fade};
use kino_schema::{
    AmountSpec, Animation, AudioBehavior, BehaviorSpec, FollowBehavior, LoopMode,
    OscillateBehavior, OvershootBehavior, RampBehavior, RandomizeBehavior, RandomizeMode,
    WaveShape, WiggleBehavior,
};

use crate::easing::easing_at_or_linear;

/// Supported loop modes (`cycle`, `pingpong`).
pub const LOOP_MODES: [&str; 2] = ["cycle", "pingpong"];
/// Default wiggle rate in drifts per second.
pub const WIGGLE_RATE: f64 = 2.0;
/// Number of fractal noise octaves summed by `wiggle_offset`.
pub const WIGGLE_OCTAVES: i32 = 3;
/// Maximum baked track or audio level sample count (10 minutes at 60 Hz).
pub const MAX_TRACK_VALUES: usize = 36_000;
/// Fastest overshoot velocity multiplier before amplitude expands.
pub const OVERSHOOT_FASTEST: f64 = 3.0;

const RANDOM_SALT: i32 = 104_729;
const SHAKE_SALT: i32 = 7_919;

/// Scale factor matching `Math.sqrt(1 + 0.25 + 0.0625)`.
fn octave_spread() -> f64 {
    (1.0_f64 + 0.25 + 0.0625).sqrt()
}

/// Returns `true` when the animation repeats after its start via a `loop` behavior.
pub fn loops(animation: &Animation) -> bool {
    match animation {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t
            .behavior
            .as_ref()
            .and_then(|b| b.loop_mode.as_ref())
            .is_some(),
        _ => false,
    }
}

/// Time inside one pass (`0..=duration`) for `elapsed` seconds after an animation's start.
/// Without a loop behavior, returns `elapsed` unchanged.
pub fn behavior_time(behavior: Option<&BehaviorSpec>, elapsed: f64, duration: f64) -> f64 {
    let Some(loop_spec) = behavior.and_then(|b| b.loop_mode.as_ref()) else {
        return elapsed;
    };
    if duration.is_nan() || duration <= 0.0 || elapsed <= 0.0 {
        return elapsed;
    }
    match loop_spec.mode {
        LoopMode::Pingpong => {
            let phase = elapsed % (2.0 * duration);
            if phase <= duration {
                phase
            } else {
                2.0 * duration - phase
            }
        }
        LoopMode::Cycle => elapsed % duration,
    }
}

fn amount_for(spec: Option<&AmountSpec>, key: &str) -> Option<f64> {
    match spec? {
        AmountSpec::Scalar(v) if v.is_finite() => Some(*v),
        AmountSpec::PerKey(map) => map.get(key).copied().filter(|v| v.is_finite()),
        _ => None,
    }
}

/// Identity up to `0.75`, then a smooth `tanh` shoulder that never exceeds `1.0`.
#[inline]
fn soft_limit(value: f64) -> f64 {
    let size = value.abs();
    if size <= 0.75 {
        value
    } else {
        let sign = if value > 0.0 {
            1.0
        } else if value < 0.0 {
            -1.0
        } else {
            0.0
        };
        sign * (0.75 + 0.25 * ((size - 0.75) / 0.25).tanh())
    }
}

/// Wiggle drift for `key` at `local` seconds into a pass of `duration` seconds.
///
/// Multi-octave quintic fractal noise with C2 end tapers and optional exponential decay.
pub fn wiggle_offset(wiggle: &WiggleBehavior, key: &str, local: f64, duration: f64) -> f64 {
    let Some(amount) = amount_for(Some(&wiggle.amount), key) else {
        return 0.0;
    };
    if amount == 0.0 || duration.is_nan() || duration <= 0.0 {
        return 0.0;
    }
    let rate = wiggle
        .rate
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(WIGGLE_RATE);
    let seed = wiggle.seed.unwrap_or(0) as i32;
    let time = local.clamp(0.0, duration);
    let key_num = key_number(key);

    let mut sum = 0.0;
    let mut weight = 1.0;
    let mut frequency = rate;
    for octave in 0..WIGGLE_OCTAVES {
        let phase = (behavior_hash(&[seed, key_num, octave, 1]) + 1.0) * 500.0;
        sum += weight * noise1(seed, key_num.wrapping_add(octave), frequency * time + phase);
        weight *= 0.5;
        frequency *= 2.0;
    }
    let drift = soft_limit(sum / octave_spread());
    let edge = (1.0 / rate).min(duration / 2.0);
    let taper =
        quintic_fade((time / edge).min(1.0)) * quintic_fade(((duration - time) / edge).min(1.0));
    let dying = match wiggle.decay {
        Some(d) if d.is_finite() && d > 0.0 => (-d * time).exp(),
        _ => 1.0,
    };
    amount * drift * taper * dying
}

#[inline]
fn fract(value: f64) -> f64 {
    value - value.floor()
}

/// Wave value in `[-1, 1]` at `cycles` (`0` is start of a cycle).
pub fn wave_at(wave: WaveShape, cycles: f64) -> f64 {
    let f = fract(cycles);
    match wave {
        WaveShape::Triangle => {
            if f < 0.25 {
                4.0 * f
            } else if f < 0.75 {
                2.0 - 4.0 * f
            } else {
                4.0 * f - 4.0
            }
        }
        WaveShape::Square => {
            if f < 0.5 {
                1.0
            } else {
                -1.0
            }
        }
        WaveShape::Saw => 2.0 * fract(cycles + 0.5) - 1.0,
        WaveShape::Sine => (2.0 * PI * cycles).sin(),
    }
}

/// Oscillate offset for `key` at `local` seconds into a pass of `duration` seconds.
pub fn oscillate_offset(
    oscillate: &OscillateBehavior,
    key: &str,
    local: f64,
    duration: f64,
) -> f64 {
    let Some(amount) = amount_for(Some(&oscillate.amount), key) else {
        return 0.0;
    };
    if amount == 0.0 {
        return 0.0;
    }
    let time = local.clamp(0.0, duration);
    let decay = match oscillate.decay {
        Some(d) if d.is_finite() && d != 0.0 => (-d * time).exp(),
        _ => 1.0,
    };
    let period = oscillate.period.unwrap_or(1.0);
    let phase = oscillate.phase.unwrap_or(0.0);
    let wave = oscillate.wave.unwrap_or(WaveShape::Sine);
    amount * wave_at(wave, time / period + phase) * decay
}

/// Ramp offset for `key`: `from` until `start`, eased to `to` over its duration, then held.
pub fn ramp_offset(ramp: &RampBehavior, key: &str, local: f64, duration: f64) -> f64 {
    let Some(to) = amount_for(Some(&ramp.to), key) else {
        return 0.0;
    };
    let from = amount_for(ramp.from.as_ref(), key).unwrap_or(0.0);
    let time = local.clamp(0.0, duration);
    let start = ramp.start.unwrap_or(0.0);
    let span = ramp.duration.unwrap_or((duration - start).max(0.0));
    let progress = if span > 0.0 {
        ((time - start) / span).clamp(0.0, 1.0)
    } else if time >= start {
        1.0
    } else {
        0.0
    };
    let eased = easing_at_or_linear(ramp.ease.as_ref(), progress, Some(50));
    from + (to - from) * eased
}

/// Randomize offset for `key`: seeded values in `[-amount, amount]`, `rate` times per second.
pub fn randomize_offset(
    randomize: &RandomizeBehavior,
    key: &str,
    local: f64,
    duration: f64,
) -> f64 {
    let Some(amount) = amount_for(Some(&randomize.amount), key) else {
        return 0.0;
    };
    if amount == 0.0 {
        return 0.0;
    }
    let rate = randomize.rate.unwrap_or(WIGGLE_RATE);
    let x = local.clamp(0.0, duration) * rate;
    let seed = randomize.seed.unwrap_or(0) as i32;
    let channel = key_number(key).wrapping_add(RANDOM_SALT);
    let sample = match randomize.mode.unwrap_or(RandomizeMode::Smooth) {
        RandomizeMode::Stepped => behavior_hash(&[seed, channel, x.floor() as i64 as i32]),
        RandomizeMode::Smooth => noise1(seed, channel, x),
    };
    amount * sample
}

/// Linear interpolation into an evenly sampled array at fractional `index`.
fn sampled(values: &[f64], index: f64) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let last = (values.len() - 1) as f64;
    let x = index.clamp(0.0, last);
    let i = x.floor() as usize;
    let a = values[i];
    let b = values[(i + 1).min(values.len() - 1)];
    a + (b - a) * (x - i as f64)
}

/// Follow offset: `scale` times the leader's baked sampled move (`track`) at `local`, plus `offset`.
pub fn follow_offset(follow: &FollowBehavior, key: &str, local: f64, duration: f64) -> f64 {
    if let Some(AmountSpec::PerKey(map)) = follow.offset.as_ref()
        && !map.contains_key(key)
    {
        return 0.0;
    }
    let Some(track) = follow.track.as_ref().and_then(|v| v.as_object()) else {
        return 0.0;
    };
    let Some(rate) = track.get("rate").and_then(|v| v.as_f64()) else {
        return 0.0;
    };
    let prop = follow.property.as_deref().unwrap_or(key);
    let Some(arr) = track
        .get("values")
        .and_then(|v| v.as_object())
        .and_then(|m| m.get(prop))
        .and_then(|v| v.as_array())
    else {
        return 0.0;
    };
    let values: Vec<f64> = arr.iter().filter_map(|v| v.as_f64()).collect();
    if values.is_empty() {
        return 0.0;
    }
    let time = local.clamp(0.0, duration);
    let scale = follow.scale.unwrap_or(1.0);
    let offset = amount_for(follow.offset.as_ref(), key).unwrap_or(0.0);
    scale * sampled(&values, time * rate) + offset
}

/// Audio level in `[0, 1]` at `local` seconds from baked `audio.levels` with envelope smoothing.
pub fn audio_level_at(audio: &AudioBehavior, local: f64) -> f64 {
    let Some(levels) = audio.levels.as_ref().and_then(|v| v.as_object()) else {
        return 0.0;
    };
    let Some(rate) = levels.get("rate").and_then(|v| v.as_f64()) else {
        return 0.0;
    };
    let Some(arr) = levels.get("values").and_then(|v| v.as_array()) else {
        return 0.0;
    };
    let values: Vec<f64> = arr.iter().filter_map(|v| v.as_f64()).collect();
    if values.is_empty() {
        return 0.0;
    }
    let x = (local * rate).clamp(0.0, (values.len() - 1) as f64);
    let raw = sampled(&values, x);
    let shaped = levels
        .get("shaped")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let smoothing = audio.smoothing.unwrap_or(0.0);
    if shaped || smoothing.is_nan() || smoothing <= 0.0 {
        return raw;
    }
    let keep = (-1.0 / (rate * smoothing)).exp();
    let mut level = 0.0_f64;
    let stop = x.floor() as usize;
    for &sample in values.iter().take(stop + 1) {
        level = sample.max(level * keep);
    }
    raw.max(level * keep.powf(x - x.floor()))
}

/// Audio offset: `amount * level` at `local` (held after `duration`), or swung both ways when `shake > 0`.
pub fn audio_offset(audio: &AudioBehavior, key: &str, local: f64, duration: f64) -> f64 {
    let Some(amount) = amount_for(Some(&audio.amount), key) else {
        return 0.0;
    };
    if amount == 0.0 {
        return 0.0;
    }
    let time = local.clamp(0.0, duration);
    let level = audio_level_at(audio, time);
    match audio.shake {
        Some(shake) if shake > 0.0 => {
            amount * level * noise1(0, key_number(key).wrapping_add(SHAKE_SALT), time * shake)
        }
        _ => amount * level,
    }
}

/// Sum of all active behavior offsets (`wiggle`, `oscillate`, `ramp`, `randomize`, `follow`, `audio`).
pub fn behavior_offset(
    behavior: Option<&BehaviorSpec>,
    key: &str,
    local: f64,
    duration: f64,
) -> f64 {
    let Some(b) = behavior else {
        return 0.0;
    };
    let mut sum = 0.0;
    if let Some(w) = &b.wiggle {
        sum += wiggle_offset(w, key, local, duration);
    }
    if let Some(o) = &b.oscillate {
        sum += oscillate_offset(o, key, local, duration);
    }
    if let Some(r) = &b.ramp {
        sum += ramp_offset(r, key, local, duration);
    }
    if let Some(r) = &b.randomize {
        sum += randomize_offset(r, key, local, duration);
    }
    if let Some(f) = &b.follow {
        sum += follow_offset(f, key, local, duration);
    }
    if let Some(a) = &b.audio {
        sum += audio_offset(a, key, local, duration);
    }
    sum
}

/// Damped spring overshoot `after` seconds past an animation's end, carrying its exit velocity.
pub fn overshoot_offset(overshoot: &OvershootBehavior, after: f64, change: f64, speed: f64) -> f64 {
    let bounce = overshoot.bounce.unwrap_or(0.0);
    let settle = overshoot.settle.unwrap_or(0.0);
    if after.is_nan()
        || after <= 0.0
        || after >= settle
        || bounce == 0.0
        || (change == 0.0 && speed == 0.0)
    {
        return 0.0;
    }
    let omega = (PI * (2.0 + 4.0 * bounce)) / settle;
    let lambda = 100.0_f64.ln() / settle;
    let shape = |t: f64| (omega * t).sin() * ((-lambda * t).exp() - 0.01) / 0.99;
    let crest = (omega / lambda).atan() / omega;
    let peak = shape(crest);
    let mut amplitude = change * bounce;
    let fastest = (speed.abs() * peak) / (omega * OVERSHOOT_FASTEST);
    if fastest > amplitude.abs() {
        let sign = if speed > 0.0 {
            1.0
        } else if speed < 0.0 {
            -1.0
        } else {
            0.0
        };
        amplitude = sign * fastest;
    }
    let ratio = ((speed * peak) / (amplitude * omega)).max(0.0);
    let span = (0.9 * settle).min(3.0 * crest);
    let u = after / span;
    let tau = if u < 1.0 {
        after + (ratio - 1.0) * after * (1.0 - u).powi(2)
    } else {
        after
    };
    (amplitude * shape(tau)) / peak
}

/// Stretches a behavior's ramp timing when its owning animation is retimed from `before` to `after`.
pub fn retime_behavior(behavior: &BehaviorSpec, before: f64, after: f64) -> BehaviorSpec {
    let Some(ramp) = &behavior.ramp else {
        return behavior.clone();
    };
    if before.is_nan()
        || before <= 0.0
        || after.is_nan()
        || after <= 0.0
        || before == after
        || (ramp.start.unwrap_or(0.0) == 0.0 && ramp.duration.is_none())
    {
        return behavior.clone();
    }
    let factor = after / before;
    let round6 = |v: f64| (v * 1e6).round() / 1e6;
    let mut next_ramp = ramp.clone();
    let new_start = round6(ramp.start.unwrap_or(0.0) * factor).min(after);
    next_ramp.start = Some(new_start);
    if let Some(d) = ramp.duration {
        let span = round6(d * factor).min(after - new_start);
        next_ramp.duration = if span > 0.0 { Some(span) } else { None };
    }
    let mut next = behavior.clone();
    next.ramp = Some(next_ramp);
    next
}

/// Returns `true` when the behavior adds offsets (anything other than a lone `loop`).
pub fn has_offsets(behavior: Option<&BehaviorSpec>) -> bool {
    let Some(b) = behavior else {
        return false;
    };
    b.wiggle.is_some()
        || b.oscillate.is_some()
        || b.ramp.is_some()
        || b.randomize.is_some()
        || b.follow.is_some()
        || b.audio.is_some()
}

/// Jump marker string at `local` seconds for discontinuous behaviors (stepped randomize,
/// square/saw oscillate, stepped ramp). Empty string when smooth.
pub fn behavior_jumps(behavior: Option<&BehaviorSpec>, local: f64, duration: f64) -> String {
    let Some(b) = behavior else {
        return String::new();
    };
    let time = local.clamp(0.0, duration);
    let mut marks = String::new();
    if let Some(rand) = &b.randomize
        && rand.mode == Some(RandomizeMode::Stepped)
    {
        let step = (time * rand.rate.unwrap_or(WIGGLE_RATE)).floor() as i64;
        marks.push_str(&format!("r{step}"));
    }
    if let Some(osc) = &b.oscillate
        && matches!(osc.wave, Some(WaveShape::Square) | Some(WaveShape::Saw))
    {
        let cycles = time / osc.period.unwrap_or(1.0) + osc.phase.unwrap_or(0.0);
        let step = match osc.wave {
            Some(WaveShape::Square) => (cycles * 2.0).floor() as i64,
            _ => (cycles + 0.5).floor() as i64,
        };
        marks.push_str(&format!("o{step}"));
    }
    if let Some(ramp) = &b.ramp
        && matches!(&ramp.ease, Some(kino_schema::EasingSpec::Named(s)) if s == "steps")
    {
        let probe = RampBehavior {
            to: AmountSpec::Scalar(1.0),
            from: Some(AmountSpec::Scalar(0.0)),
            start: ramp.start,
            duration: ramp.duration,
            ease: ramp.ease.clone(),
        };
        let v = ramp_offset(&probe, "", local, duration);
        marks.push_str(&format!("s{v}"));
    }
    marks
}

/// Collects all property keys explicitly named in per-key behavior amount maps.
pub fn behavior_keys(behavior: Option<&BehaviorSpec>) -> Vec<String> {
    let Some(b) = behavior else {
        return Vec::new();
    };
    let mut keys = BTreeSet::new();
    let specs: [Option<&AmountSpec>; 7] = [
        b.wiggle.as_ref().map(|w| &w.amount),
        b.oscillate.as_ref().map(|o| &o.amount),
        b.randomize.as_ref().map(|r| &r.amount),
        b.ramp.as_ref().map(|r| &r.to),
        b.ramp.as_ref().and_then(|r| r.from.as_ref()),
        b.follow.as_ref().and_then(|f| f.offset.as_ref()),
        b.audio.as_ref().map(|a| &a.amount),
    ];
    for spec in specs.into_iter().flatten() {
        if let AmountSpec::PerKey(map) = spec {
            for k in map.keys() {
                keys.insert(k.clone());
            }
        }
    }
    keys.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::LoopBehavior;

    #[test]
    fn wiggle_tapers_to_zero_at_boundaries() {
        let w = WiggleBehavior {
            amount: AmountSpec::Scalar(20.0),
            rate: Some(2.0),
            seed: Some(7),
            decay: None,
        };
        assert_eq!(wiggle_offset(&w, "x", 0.0, 2.0), 0.0);
        assert_eq!(wiggle_offset(&w, "x", 2.0, 2.0), 0.0);
        let mid = wiggle_offset(&w, "x", 1.0, 2.0);
        assert!(mid.abs() <= 20.0);
        assert_ne!(mid, 0.0);
    }

    #[test]
    fn oscillate_waves_match_js() {
        assert!((wave_at(WaveShape::Sine, 0.25) - 1.0).abs() < 1e-12);
        assert!((wave_at(WaveShape::Triangle, 0.25) - 1.0).abs() < 1e-12);
        assert!((wave_at(WaveShape::Triangle, 0.75) - (-1.0)).abs() < 1e-12);
        assert_eq!(wave_at(WaveShape::Square, 0.25), 1.0);
        assert_eq!(wave_at(WaveShape::Square, 0.75), -1.0);
        assert!((wave_at(WaveShape::Saw, 0.0) - 0.0).abs() < 1e-12);
    }

    #[test]
    fn loop_behavior_time_cycle_and_pingpong() {
        let cycle = BehaviorSpec {
            loop_mode: Some(LoopBehavior {
                mode: LoopMode::Cycle,
            }),
            ..Default::default()
        };
        assert!((behavior_time(Some(&cycle), 2.5, 2.0) - 0.5).abs() < 1e-12);

        let pp = BehaviorSpec {
            loop_mode: Some(LoopBehavior {
                mode: LoopMode::Pingpong,
            }),
            ..Default::default()
        };
        assert!((behavior_time(Some(&pp), 2.5, 2.0) - 1.5).abs() < 1e-12);
    }

    #[test]
    fn overshoot_settles_to_zero() {
        let ov = OvershootBehavior {
            bounce: Some(0.3),
            settle: Some(0.6),
        };
        assert_eq!(overshoot_offset(&ov, 0.0, 100.0, 100.0), 0.0);
        assert_eq!(overshoot_offset(&ov, 0.6, 100.0, 100.0), 0.0);
        let mid = overshoot_offset(&ov, 0.1, 100.0, 100.0);
        assert!(mid > 0.0);
    }

    #[test]
    fn audio_envelope_follower_and_follow_track() {
        let audio = AudioBehavior {
            layer: "bgm".to_string(),
            band: None,
            amount: AmountSpec::Scalar(10.0),
            smoothing: Some(0.2),
            hits: None,
            lead: None,
            attack: None,
            release: None,
            shake: None,
            levels: Some(serde_json::json!({
                "rate": 10.0,
                "values": [0.0, 1.0, 0.0, 0.0, 0.0],
                "shaped": false
            })),
        };
        let l1 = audio_level_at(&audio, 0.1);
        let l2 = audio_level_at(&audio, 0.2);
        assert!((l1 - 1.0).abs() < 1e-12);
        assert!(l2 > 0.5 && l2 < 1.0);
    }
}
