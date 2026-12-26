//! Turning a mix's limiter peaks down: which sounds cause a peak, and the dips that clear it.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use kino_anim::{animates_volume, enabled_animations, media_playback_range, volume_at};
use kino_schema::{Animation, Layer, LayerType, Scene};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::common::{
    anim_duration, anim_touches_volume, churn_run, is_effect, is_music_layer, make_volume_anim,
    round3,
};

pub const PEAK_NAME_DOWN: &str = "Peak down";
pub const PEAK_NAME_HOLD: &str = "Peak hold";
pub const PEAK_NAME_UP: &str = "Peak up";
pub const PEAK_RAMP: f64 = 0.05;
const WHOLE_MARGIN: f64 = 0.3;
const PEAK_STEP: f64 = 0.01;
const FOLLOW_REACH: f64 = 10.0;
const FOLLOW_PIECES: usize = 40;
const MOST_SHARE: f64 = 0.5;
const MIN_CAUSE_FACTOR: f64 = 0.3;
/// The most a sound effect gives way before the music under it is turned down too.
const EFFECT_GIVES: f64 = 0.5;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakPlayingClip {
    pub layer_id: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub peak_dbfs: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakPlace {
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub factor: f64,
    #[serde(default)]
    pub over_db: f64,
    #[serde(default)]
    pub peak_dbtp: Option<f64>,
    #[serde(default)]
    pub rest_dbfs: Vec<Option<f64>>,
    #[serde(default)]
    pub playing: Vec<PeakPlayingClip>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakTrimLayerSummary {
    pub name: String,
    pub factor: f64,
    #[serde(default)]
    pub whole: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakTrimPlaceSummary {
    pub at: f64,
    pub from: f64,
    pub to: f64,
    pub peak_dbtp: Option<f64>,
    pub layers: Vec<PeakTrimLayerSummary>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PeakTrimsResult {
    pub ops: Vec<Value>,
    pub fixed: Vec<String>,
    pub dropped: Vec<String>,
    pub trimmed: Vec<PeakTrimPlaceSummary>,
}

fn linear_from_db(db: f64) -> f64 {
    10f64.powf(db / 20.0)
}

fn dip_gain(places: &[(f64, f64, f64)], time: f64) -> f64 {
    let down = places
        .iter()
        .map(|&(from, _, factor)| {
            if time >= from {
                factor
            } else if time <= from - PEAK_RAMP {
                1.0
            } else {
                1.0 - (1.0 - factor) * (time - from + PEAK_RAMP) / PEAK_RAMP
            }
        })
        .fold(f64::INFINITY, f64::min);
    let up = places
        .iter()
        .map(|&(_, to, factor)| {
            if time <= to {
                factor
            } else if time >= to + PEAK_RAMP {
                1.0
            } else {
                factor + (1.0 - factor) * (time - to) / PEAK_RAMP
            }
        })
        .fold(f64::INFINITY, f64::min);
    down.max(up)
}

fn piece_at(a: f64, b: f64, share: f64) -> f64 {
    if (a - b).abs() < 1e-12 {
        a
    } else if a == 0.0 {
        b * (share * PI / 2.0).sin()
    } else if b == 0.0 {
        a * (share * PI / 2.0).cos()
    } else {
        a + (b - a) * share
    }
}

/// Build piecewise linear Volume animations following `layer`'s moving volume curve times `dip_gain` (`followDip`).
pub fn follow_dip(
    layer: &Layer,
    places: &[(f64, f64, f64)],
    duration: f64,
) -> Option<Vec<Animation>> {
    if places.is_empty() {
        return None;
    }
    let first = places.iter().map(|p| p.0).fold(f64::INFINITY, f64::min);
    let last = places.iter().map(|p| p.1).fold(f64::NEG_INFINITY, f64::max);
    let start = round3((first - PEAK_RAMP).max(0.0));
    let ramp_end = duration.min(last + PEAK_RAMP);
    let moves: Vec<Animation> = enabled_animations(&layer.animations)
        .unwrap_or_default()
        .into_iter()
        .filter(anim_touches_volume)
        .collect();
    let busy = |time: f64| {
        moves
            .iter()
            .any(|a| a.start() < time - 1e-6 && a.start() + anim_duration(a) > time + 1e-6)
    };
    let mut end = ramp_end;
    while end < duration && busy(end) && end <= ramp_end + FOLLOW_REACH {
        end = round3(end + PEAK_STEP);
    }
    if busy(end) && end < duration {
        return None;
    }
    end = round3(end);

    let gain = |time: f64| {
        if time <= start || time >= ramp_end {
            1.0
        } else {
            dip_gain(places, time)
        }
    };
    let target = |time: f64| volume_at(layer, time) * gain(time);

    let mut knots: Vec<f64> = vec![start, round3(ramp_end), end];
    for &(pf, pt, _) in places {
        for t in [pf - PEAK_RAMP, pf, pt, pt + PEAK_RAMP] {
            if t > start && t < end {
                knots.push(round3(t));
            }
        }
    }
    let mut t = start;
    while t < end {
        knots.push(round3(t));
        t += PEAK_STEP;
    }
    let mut move_starts = Vec::new();
    for a in &moves {
        let ae = a.start() + anim_duration(a);
        if ae > start && ae < end {
            knots.push(round3(ae));
        }
        if a.start() > start && a.start() < end {
            move_starts.push(a.start());
            knots.push(a.start());
        }
    }
    knots.retain(|&k| k >= start && k <= end);
    knots.sort_by(|a, b| a.total_cmp(b));
    knots.dedup_by(|a, b| (*a - *b).abs() < 1e-9);
    if knots.len() < 2 {
        return None;
    }

    let is_move_start = |x: f64| move_starts.iter().any(|&ms| (ms - x).abs() < 1e-9);
    let mut kept = vec![knots[0]];
    for idx in 1..knots.len() - 1 {
        let from = *kept.last().unwrap();
        let next = knots[idx + 1];
        let a = round3(target(from));
        let b = round3(target(next));
        let from_idx = knots
            .iter()
            .position(|&k| (k - from).abs() < 1e-9)
            .unwrap_or(0);
        let fits = knots[from_idx + 1..=idx + 1].iter().all(|&tk| {
            let tg = target(tk);
            (piece_at(a, b, (tk - from) / (next - from)) - tg).abs() <= 0.001 + 0.02 * tg
        });
        if !fits || is_move_start(knots[idx]) {
            kept.push(knots[idx]);
        }
    }
    kept.push(*knots.last().unwrap());
    if kept.len() - 1 > FOLLOW_PIECES {
        return None;
    }

    let mut pieces = Vec::new();
    for pair in kept.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        let name = if to <= first + 1e-6 {
            PEAK_NAME_DOWN
        } else if from >= last - 1e-6 {
            PEAK_NAME_UP
        } else {
            PEAK_NAME_HOLD
        };
        pieces.push(make_volume_anim(
            name,
            from,
            (to - from).max(0.001),
            "linear",
            round3(target(from)),
            round3(target(to)),
        ));
    }

    let mut check_layer = layer.clone();
    check_layer.animations.extend(pieces.clone());
    let mut ct = start;
    let check_end = duration.min(end + 0.2);
    while ct <= check_end {
        let tg = target(ct);
        if (volume_at(&check_layer, ct) - tg).abs() > 0.003 + 0.03 * tg {
            return None;
        }
        ct += PEAK_STEP;
    }
    Some(pieces)
}

fn is_steady(layer: &Layer, start: f64, end: f64, level: f64) -> bool {
    let mut t = start;
    while t <= end + 1e-9 {
        if (volume_at(layer, t) - level).abs() > 0.001 + 0.005 * level {
            return false;
        }
        t += PEAK_STEP;
    }
    true
}

/// Build a `PEAK_RAMP` dip on `layer` over `[from, to]` by `factor`.
pub fn dip_at(
    layer: &Layer,
    from: f64,
    to: f64,
    factor: f64,
    duration: f64,
) -> Option<Vec<Animation>> {
    let start = round3((from - PEAK_RAMP).max(0.0));
    let end = round3(duration.min(to + PEAK_RAMP));
    let level = volume_at(layer, start);
    if (level.is_nan() || level <= 0.0)
        && volume_at(layer, from).partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
        && volume_at(layer, to).partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater)
    {
        return Some(Vec::new());
    }
    if level > 0.0 && is_steady(layer, start, end, level) {
        let low = round3(level * factor);
        let high = round3(level);
        let mut dip = vec![make_volume_anim(
            PEAK_NAME_DOWN,
            start,
            (from - start).max(0.001),
            "smooth",
            high,
            low,
        )];
        if to < duration - 0.001 {
            dip.push(make_volume_anim(
                PEAK_NAME_UP,
                to,
                (end - to).max(0.001),
                "smooth",
                low,
                high,
            ));
        }
        let mut dipped = layer.clone();
        dipped.animations.extend(dip.clone());
        if (volume_at(&dipped, (from + to) / 2.0) - low).abs() <= 0.002
            && (end >= duration - 0.001
                || (volume_at(&dipped, end + PEAK_STEP) - volume_at(layer, end + PEAK_STEP)).abs()
                    <= 0.002)
        {
            return Some(dip);
        }
    }
    follow_dip(layer, &[(from, to, factor)], duration)
}

/// Identify which playing layers cause a peak and each layer's required attenuation (`peakCauses`).
pub fn peak_causes(place: &PeakPlace) -> Option<BTreeMap<String, f64>> {
    let peak_dbtp = place.peak_dbtp.filter(|v| v.is_finite())?;
    let mut own: HashMap<&str, f64> = HashMap::new();
    for clip in &place.playing {
        if !clip.layer_id.is_empty() && !own.contains_key(clip.layer_id.as_str()) {
            let pk = clip.peak_dbfs.filter(|v| v.is_finite())?;
            own.insert(clip.layer_id.as_str(), pk);
        }
    }
    if own.len() < 2 {
        return None;
    }
    let mix = linear_from_db(peak_dbtp);
    let target = mix * place.factor;
    let mut sorted: Vec<(&str, f64)> = own.into_iter().collect();
    sorted.sort_by(|a, b| b.1.total_cmp(&a.1));

    for count in 1..sorted.len() {
        let measured = if count == sorted.len() - 1 {
            Some(Some(sorted.last().unwrap().1))
        } else {
            place.rest_dbfs.get(count - 1).copied()
        };
        let mut factor = match measured {
            Some(opt_db) => {
                let rest = opt_db.map(linear_from_db).unwrap_or(0.0);
                if (mix - rest).is_nan() || mix - rest <= 0.0 {
                    continue;
                }
                (target - rest) / (mix - rest)
            }
            None => {
                let cut: f64 = sorted[..count]
                    .iter()
                    .map(|&(_, pk)| linear_from_db(pk))
                    .sum();
                let rest: f64 = sorted[count..]
                    .iter()
                    .map(|&(_, pk)| linear_from_db(pk))
                    .sum();
                (target - rest) / cut
            }
        };
        factor = (100.0 * factor).floor() / 100.0;
        if factor >= MIN_CAUSE_FACTOR {
            return Some(
                sorted[..count]
                    .iter()
                    .map(|&(id, _)| (id.to_string(), factor.min(1.0)))
                    .collect(),
            );
        }
    }
    None
}

/// The turn-downs that keep the music: the sound effects over it give way first, and the music
/// takes only what is left. `None` when no effect plays over music there.
fn effects_give_way(scene: &Scene, place: &PeakPlace) -> Option<BTreeMap<String, f64>> {
    let layer_of = |id: &str| scene.layers.iter().find(|l| l.id == id);
    let mix = linear_from_db(place.peak_dbtp.filter(|v| v.is_finite())?);
    let (mut effects, mut music, mut others) = (BTreeMap::new(), BTreeMap::new(), BTreeMap::new());
    for clip in &place.playing {
        let layer = layer_of(&clip.layer_id)?;
        let peak = linear_from_db(clip.peak_dbfs.filter(|v| v.is_finite())?);
        if is_effect(layer) {
            effects.insert(clip.layer_id.clone(), peak);
        } else if is_music_layer(layer, scene, None, false) {
            music.insert(clip.layer_id.clone(), peak);
        } else {
            others.insert(clip.layer_id.clone(), peak);
        }
    }
    if effects.is_empty() || music.is_empty() {
        return None;
    }
    let bed: f64 = music.values().sum();
    let rest = bed + others.values().sum::<f64>();
    // What the effects add to this peak: their peaks rarely fall on the music's own.
    let added = mix - rest;
    if added <= 0.0 {
        return None;
    }
    let target = mix * place.factor;
    let down = |factor: f64| (100.0 * factor).floor() / 100.0;
    let all = |ids: &BTreeMap<String, f64>, factor: f64| -> BTreeMap<String, f64> {
        ids.keys().map(|id| (id.clone(), factor)).collect()
    };
    let alone = down((target - rest) / added);
    if alone >= EFFECT_GIVES {
        return Some(all(&effects, alone));
    }
    let left = down((target - EFFECT_GIVES * added - (rest - bed)) / bed);
    (left >= MIN_CAUSE_FACTOR).then(|| {
        let mut turned = all(&effects, EFFECT_GIVES);
        if left < 1.0 {
            turned.extend(all(&music, left));
        }
        turned
    })
}

/// The turn-downs at `place` when the `held` layers keep their level: all others take the same
/// factor. `None` when that is not enough or a peak was not measured.
fn others_give_way(place: &PeakPlace, held: &HashSet<String>) -> Option<BTreeMap<String, f64>> {
    let mix = linear_from_db(place.peak_dbtp.filter(|v| v.is_finite())?);
    let mut rest = 0.0;
    let mut turned = BTreeMap::new();
    for clip in &place.playing {
        if held.contains(&clip.layer_id) {
            rest += linear_from_db(clip.peak_dbfs.filter(|v| v.is_finite())?);
        } else {
            turned.insert(clip.layer_id.clone(), 1.0);
        }
    }
    let added = mix - rest;
    if turned.is_empty() || added <= 0.0 {
        return None;
    }
    let factor = (100.0 * (mix * place.factor - rest) / added).floor() / 100.0;
    (factor >= MIN_CAUSE_FACTOR).then(|| turned.into_keys().map(|id| (id, factor)).collect())
}

/// Plan peak-limiting edits for `places` on `scene`. A layer whose dips would make `check` say
/// `volume_churn` keeps its level, and the other sounds there give way instead.
pub fn peak_trims(scene: &Scene, places: &[PeakPlace]) -> PeakTrimsResult {
    let mut held = HashSet::new();
    loop {
        let (plan, churned) = peak_trims_holding(scene, places, &held);
        if churned.is_empty() {
            return plan;
        }
        held.extend(churned);
    }
}

/// [`peak_trims`] with the `held` layers left alone, and the layers its dips would churn.
fn peak_trims_holding(
    scene: &Scene,
    places: &[PeakPlace],
    held: &HashSet<String>,
) -> (PeakTrimsResult, Vec<String>) {
    let mut ops = Vec::new();
    let mut fixed = Vec::new();
    let mut dropped = Vec::new();
    let mut trimmed = Vec::new();
    let mut layers: HashMap<String, Layer> = HashMap::new();
    let mut whole: BTreeMap<String, f64> = BTreeMap::new();
    let mut added: BTreeMap<String, Vec<Animation>> = BTreeMap::new();

    for place in places {
        if !(place.factor > 0.0 && place.factor < 1.0) {
            continue;
        }
        let holds = place.playing.iter().any(|c| held.contains(&c.layer_id));
        let causes = if holds {
            let Some(causes) = others_give_way(place, held) else {
                let kept: Vec<&str> = (scene.layers.iter())
                    .filter(|l| {
                        held.contains(&l.id) && place.playing.iter().any(|c| c.layer_id == l.id)
                    })
                    .map(|l| l.name.as_str())
                    .collect();
                dropped.push(format!(
                    "mix {} s {}: one more dip there would cause volume_churn, and the other sounds cannot give enough: lower it whole",
                    place.at,
                    kept.join(", ")
                ));
                continue;
            };
            Some(causes)
        } else {
            effects_give_way(scene, place).or_else(|| peak_causes(place))
        };
        let ids: Vec<String> = match &causes {
            Some(map) => map.keys().cloned().collect(),
            None => {
                let mut seen = HashSet::new();
                place
                    .playing
                    .iter()
                    .filter(|c| !c.layer_id.is_empty() && seen.insert(c.layer_id.clone()))
                    .map(|c| c.layer_id.clone())
                    .collect()
            }
        };
        let mut changed_layers: Vec<PeakTrimLayerSummary> = Vec::new();
        let mut desc = Vec::new();
        for id in ids {
            let Some(original) = scene.layers.iter().find(|l| l.id == id) else {
                continue;
            };
            let factor = causes
                .as_ref()
                .and_then(|c| c.get(&id).copied())
                .unwrap_or(place.factor);
            if factor.is_nan() || factor >= 1.0 {
                continue;
            }
            let layer = layers.entry(id.clone()).or_insert_with(|| original.clone());
            let spans = if layer.layer_type == LayerType::Video {
                crate::common::audible_ranges(&scene.layers, layer, scene.duration)
            } else {
                media_playback_range(layer, scene.duration)
                    .into_iter()
                    .collect()
            };
            if !animates_volume(layer)
                && !spans.is_empty()
                && spans.iter().all(|s| {
                    s.start >= place.from - WHOLE_MARGIN && s.end <= place.to + WHOLE_MARGIN
                })
            {
                let from_vol = layer.volume;
                layer.volume = round3(from_vol * factor);
                whole.insert(id.clone(), layer.volume);
                desc.push(format!("{} {}", layer.name, layer.volume));
                changed_layers.push(PeakTrimLayerSummary {
                    name: layer.name.clone(),
                    factor,
                    whole: true,
                });
                continue;
            }
            match dip_at(layer, place.from, place.to, factor, scene.duration) {
                Some(dip) if !dip.is_empty() => {
                    layer.animations.extend(dip.clone());
                    added.entry(id.clone()).or_default().extend(dip);
                    desc.push(format!("{} x{factor}", layer.name));
                    changed_layers.push(PeakTrimLayerSummary {
                        name: layer.name.clone(),
                        factor,
                        whole: false,
                    });
                }
                Some(_) => {}
                None => {
                    let is_bed = is_music_layer(original, scene, None, false);
                    let spans_total: f64 = spans.iter().map(|s| (s.end - s.start).max(0.0)).sum();
                    let cover = ((place.to + PEAK_RAMP) - (place.from - PEAK_RAMP)).max(0.0);
                    let share = if spans_total > 0.0 {
                        (cover / spans_total).min(1.0)
                    } else {
                        0.0
                    };
                    if is_bed && share > MOST_SHARE {
                        let from_vol = original.volume;
                        layer.volume = round3(from_vol * factor);
                        whole.insert(id.clone(), layer.volume);
                        desc.push(format!("{} x{factor} whole", layer.name));
                        changed_layers.push(PeakTrimLayerSummary {
                            name: layer.name.clone(),
                            factor,
                            whole: true,
                        });
                    } else {
                        dropped.push(format!(
                            "mix {} s {}: its volume moves there (a fade or a dip): lower it by hand x{factor}",
                            place.at, layer.name
                        ));
                    }
                }
            }
        }
        if !changed_layers.is_empty() {
            fixed.push(format!(
                "mix {} s ({}-{} s, {} dB over): {}",
                place.at,
                place.from,
                place.to,
                place.over_db,
                desc.join(", ")
            ));
            trimmed.push(PeakTrimPlaceSummary {
                at: place.at,
                from: place.from,
                to: place.to,
                peak_dbtp: place.peak_dbtp,
                layers: changed_layers,
            });
        }
    }

    for (id, volume) in &whole {
        ops.push(json!({
            "op": "update_layer",
            "sceneId": scene.id,
            "layerId": id,
            "properties": { "volume": volume }
        }));
    }
    for (id, anims) in &added {
        for anim in anims {
            if let Ok(mut v) = serde_json::to_value(anim) {
                if let Some(obj) = v.as_object_mut() {
                    obj.remove("id");
                }
                ops.push(json!({
                    "op": "add_animation",
                    "sceneId": scene.id,
                    "layerId": id,
                    "animation": v
                }));
            }
        }
    }

    // Every sound is judged, as check does: a song cut in pieces may not look like music here.
    let turns = |layer: &Layer| churn_run(layer, scene).map_or(0, |run| run.len());
    let churned = added
        .keys()
        .filter(|id| {
            let before = scene.layers.iter().find(|l| &l.id == *id);
            before.is_some_and(|before| turns(&layers[*id]) > turns(before))
        })
        .cloned()
        .collect();

    let plan = PeakTrimsResult {
        ops,
        fixed,
        dropped,
        trimmed,
    };
    (plan, churned)
}
