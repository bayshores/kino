//! Footage time on the music: speed-ramp, velocity and beat-repeat. Each works on a video layer at
//! a time the agent picks (a song drop, a beat, a footage impact); compose never deals them.
//!
//! speed-ramp: the clip runs at `before` for `over` seconds into the cue, changes to `after` on
//! the cue (in 2 frames, so the new speed lands on it) and comes back to its own speed `over`
//! seconds later. Built on the layer's speed animation, so the picture, its sound and its beats
//! all follow. land:"moment" moves mediaOffset so the file moment it showed on the cue still
//! shows on it.
//!
//! velocity: a speed graph over a run of hits: keys of clip speed at beats or seconds after at,
//! eased from one to the next. Slow keys get in-between frames (or hold drawn footage's drawings)
//! and blur sets the footage's motion blur.
//!
//! beat-repeat: one moment of the file replayed on several times, each replay a muted copy that
//! plays the moment the way the clip shows it at `at`.
use super::fields::Input;
use super::freeze::video_of;
use super::kit::{ACCELERATE, Curve, hide, motion, show, span};
use super::runner::{Behavior, Ctx, Finish, Place, refuse};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, create_layer, round, round_to, whole};
use kino_anim::{
    MAX_MEDIA_SPEED, MEDIA_SAMPLE_TOLERANCE, MIN_MEDIA_SPEED, PLAY_END_TOLERANCE,
    effective_media_duration, is_reversed, media_frame_state, speed_animations, speed_at_clock,
};
use kino_schema::LayerType;
use kino_schema::animation::Animation;
use kino_schema::layer::Layer;
use serde_json::{Value, json};

const FRAME: f64 = 1.0 / 30.0;
/// The speed eases into `before` over at most this long, so the slow-down reads as a ramp.
const EASE_IN: f64 = 0.2;
const RAMP_CURVE: Curve = Curve::Bezier([0.45, 0.0, 0.55, 1.0]);
const VELOCITY_CURVE: Curve = Curve::Bezier([0.65, 0.0, 0.35, 1.0]);

/// Whether the clip plays at scene time `time`: inside its Play range, which ends where the file
/// ends, not only where a stored mediaDuration says. A key may sit on that end, though the clip is
/// off the screen by then.
fn plays(layer: &Layer, time: f64) -> bool {
    let playing = |at| media_frame_state(layer, at).playing;
    playing(time) || playing(time - MEDIA_SAMPLE_TOLERANCE - PLAY_END_TOLERANCE)
}

fn source_at(layer: &Layer, time: f64) -> f64 {
    media_frame_state(layer, time).source_time
}

/// `layer` with `made` added to its animations, as the engine reads it.
fn with_animations(layer: &Layer, made: &[Object]) -> Result<Layer, BlocksError> {
    let mut ramped = layer.clone();
    for (index, animation) in made.iter().enumerate() {
        let mut animation = animation.clone();
        animation.insert("id".into(), json!(format!("ramp-{index}")));
        let typed: Animation = serde_json::from_value(Value::Object(animation))
            .map_err(|problem| BlocksError::InvalidInput(format!("ramp: {problem}")))?;
        ramped.animations.push(typed);
    }
    Ok(ramped)
}

/// A speed change already on the clip that overlaps `from` to `until`: (start, end, name).
fn speed_clash(layer: &Layer, from: f64, until: f64) -> Option<(f64, f64, String)> {
    speed_animations(layer).into_iter().find_map(|animation| {
        let record = serde_json::to_value(&animation).ok()?;
        let start = record["start"].as_f64().unwrap_or(0.0);
        let end = start + record["duration"].as_f64().unwrap_or(0.0);
        let name = record["name"].as_str().or(record["id"].as_str());
        (start < until - 1e-6 && end > from + 1e-6)
            .then(|| (start, end, name.unwrap_or_default().to_string()))
    })
}

fn clash_refusal(word: &str, id: &str, clash: (f64, f64, String)) -> String {
    format!(
        "{word}: {id} already changes speed from {} s to {} s ({}); give an at outside it, or remove that ramp first.",
        round(clash.0),
        round(clash.1),
        clash.2
    )
}

/// The clip's speed at `time`: its animated speed, else its own.
fn own_speed(ctx: &Ctx, layer: &Object, time: f64) -> Result<f64, BlocksError> {
    let state = ctx.state_at(layer.string("id"), time)?;
    Ok(state
        .extra
        .get("speed")
        .and_then(Value::as_f64)
        .or_else(|| layer.get("mediaSpeed").and_then(Value::as_f64))
        .unwrap_or(1.0))
}

fn typed_of(ctx: &Ctx, id: &str) -> Result<Layer, BlocksError> {
    match ctx.typed(id) {
        Some(layer) => Ok(layer.clone()),
        None => refuse(format!("layer: no layer \"{id}\" in this scene.")),
    }
}

pub const SPEED_RAMP: Behavior = Behavior::new(speed_ramp);

fn speed_ramp(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = video_of(ctx, input.string("layer"), "layer")?;
    let id = layer.string("id");
    let typed = typed_of(ctx, id)?;
    let t = ctx.start;
    let over = input.amount("over").unwrap_or(0.6);
    let from = round(t - over);
    let ease_in = round(EASE_IN.min(over / 2.0));
    // Another speed change on this clip around the ramp would start this one from the wrong
    // speed and fight it.
    if let Some(clash) = speed_clash(&typed, from, t + over + ease_in) {
        return refuse(clash_refusal("speed-ramp", id, clash));
    }
    if !plays(&typed, from) || !plays(&typed, t) {
        return refuse(format!(
            "speed-ramp: {id} must play from {from} s to the cue at {t} s (its file ends or its Play range does); give a smaller over or another at."
        ));
    }
    let own = own_speed(ctx, layer, from)?;
    // Reduced motion: never faster than the clip's own speed; slow motion stays.
    let reduced = ctx.reduced;
    let calm = |speed: f64| if reduced { speed.min(own) } else { speed };
    let before = calm(input.amount("before").unwrap_or(0.35));
    let after = calm(input.amount("after").unwrap_or(own));
    if (before - own).abs() < 1e-6 && (after - own).abs() < 1e-6 {
        ctx.note(format!(
            "speed-ramp on {id}: none in reduced motion (it only sped the clip up)"
        ));
        return Ok(Finish {
            start: Some(t),
            end: Some(round(t + FRAME)),
            tags: Some(Vec::new()),
            ..Finish::default()
        });
    }
    let mut made = vec![
        (
            "into",
            motion(
                &format!("Ramp to {before}x"),
                span(from, ease_in),
                RAMP_CURVE,
                json!({ "speed": own }),
                json!({ "speed": before }),
            ),
        ),
        // The change on the cue takes 2 frames and ends on it: the new speed lands on the cue.
        (
            "hit",
            motion(
                &format!("{after}x on the cue"),
                span(round(t - 2.0 * FRAME), round(2.0 * FRAME)),
                ACCELERATE,
                json!({ "speed": before }),
                json!({ "speed": after }),
            ),
        ),
    ];
    let back = round(t + over);
    if (after - own).abs() > 1e-6 {
        made.push((
            "back",
            motion(
                &format!("Back to {own}x"),
                span(back, ease_in),
                RAMP_CURVE,
                json!({ "speed": after }),
                json!({ "speed": own }),
            ),
        ));
    }
    let animations: Vec<Object> = made
        .iter()
        .map(|(_, animation)| animation.clone())
        .collect();
    let mut ramped = with_animations(&typed, &animations)?;
    // How far the file moment on the cue moved: the slow stretch read less of the file.
    let late = round_to(source_at(&typed, t) - source_at(&ramped, t), 3);
    let moment = input.text("land") == Some("moment");
    let mut offset_now = layer.number("mediaOffset");
    if moment && late.abs() > 1e-3 {
        if is_reversed(&typed) {
            return refuse(format!(
                "speed-ramp land:\"moment\": {id} plays backwards; leave land out or give mediaOffset yourself."
            ));
        }
        let offset = round_to(layer.number("mediaOffset") + late, 3);
        if offset < 0.0 {
            return refuse(format!(
                "speed-ramp land:\"moment\": {id} would need to start {} s before its file starts; give a later at or a smaller over.",
                round_to(-offset, 3)
            ));
        }
        ctx.set(id, json!({ "mediaOffset": offset }));
        ramped.media_offset = offset;
        offset_now = offset;
        if !plays(&ramped, t) {
            return refuse(format!(
                "speed-ramp land:\"moment\": {id} would end before the cue at {t} s; leave land out or give a smaller over."
            ));
        }
    }
    let count = made.len();
    let returns = count == 3 && plays(&ramped, back);
    for (role, animation) in made {
        if role == "back" && !returns {
            continue;
        }
        ctx.animate_layer(layer, "layer", role, animation);
    }
    let shown = round_to(source_at(&ramped, t), 3);
    let landed = if moment {
        format!("file {shown} s on the cue as before (mediaOffset {offset_now})")
    } else {
        format!("file {shown} s on the cue, {late} s behind the unramped clip from then on")
    };
    let again = if returns {
        format!(", {own}x again from {back} s")
    } else {
        String::new()
    };
    ctx.note(format!(
        "speed-ramp on {id}: {own}x, {before}x from {from} s, {after}x on {t} s{again}; {landed}"
    ));
    Ok(Finish {
        start: Some(from),
        end: Some(round(if returns { back + ease_in } else { t + FRAME })),
        tags: Some(vec!["speed-ramp".into()]),
        ..Finish::default()
    })
}

#[derive(Clone, Copy)]
struct Key {
    time: f64,
    speed: f64,
}

/// The Speed animations of a velocity curve: keys in time order, each pair eased by `curve`; a
/// clip whose own speed differs from the first key reaches it in 2 frames ending on that key.
fn velocity_animations(keys: &[Key], own: f64, curve: Curve) -> Vec<Object> {
    let mut made = Vec::new();
    // A first key in the scene's first 2 frames needs no change: the first ease starts from it.
    let first = keys[0];
    if (first.speed - own).abs() > 1e-6 && first.time >= 2.0 * FRAME - 1e-9 {
        made.push(motion(
            &format!("{}x on the first key", first.speed),
            span(round(first.time - 2.0 * FRAME), round(2.0 * FRAME)),
            ACCELERATE,
            json!({ "speed": own }),
            json!({ "speed": first.speed }),
        ));
    }
    for pair in keys.windows(2) {
        let (from, to) = (pair[0], pair[1]);
        made.push(motion(
            &format!("{}x to {}x", from.speed, to.speed),
            span(round(from.time), round(to.time - from.time)),
            curve,
            json!({ "speed": from.speed }),
            json!({ "speed": to.speed }),
        ));
    }
    made
}

/// The latest time the last key can sit and still be inside the clip's Play range, or None when
/// that would be within 2 frames of the key before it. A shorter last ease changes the clip's end
/// a little, so it settles in a few passes.
fn latest_last_key(
    layer: &Layer,
    keys: &[Key],
    own: f64,
    curve: &Curve,
) -> Result<Option<f64>, BlocksError> {
    let count = keys.len();
    let mut time = keys[count - 1].time;
    let floor = if count > 1 {
        keys[count - 2].time + 2.0 * FRAME + 1e-6
    } else {
        0.0
    };
    for _ in 0..8 {
        let mut moved = keys.to_vec();
        moved[count - 1].time = time;
        let ramped = with_animations(layer, &velocity_animations(&moved, own, *curve))?;
        if plays(&ramped, time) {
            return Ok(Some(time));
        }
        let play_end = layer.media_start + effective_media_duration(&ramped);
        if !play_end.is_finite() {
            return Ok(None);
        }
        time = ((play_end * 1e4).floor() / 1e4).min(round_to(time - 5e-4, 4));
        if time < floor {
            return Ok(None);
        }
    }
    Ok(None)
}

fn numbers(input: &Object, key: &str) -> Option<Vec<f64>> {
    let list = input.get(key)?.as_array()?;
    Some(list.iter().filter_map(Value::as_f64).collect())
}

pub const VELOCITY: Behavior = Behavior::new(velocity);

fn velocity(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = video_of(ctx, input.string("layer"), "layer")?;
    let id = layer.string("id");
    let typed = typed_of(ctx, id)?;
    let t = ctx.start;
    let beats = numbers(input, "beats");
    let times = numbers(input, "times");
    if beats.is_some() && times.is_some() {
        return refuse("velocity: give beats or times, not both.".to_string());
    }
    let Some(spots) = beats.clone().or_else(|| times.clone()) else {
        return refuse("velocity: give beats (beats after at, with the song's tempo) or times (seconds after at) for the keys.".to_string());
    };
    let speeds = numbers(input, "speeds").unwrap_or_default();
    let spot_word = if beats.is_some() { "beats" } else { "times" };
    if spots.len() != speeds.len() {
        return refuse(format!(
            "velocity: {n} speeds need {n} {spot_word} (one each); {} given.",
            spots.len(),
            n = speeds.len()
        ));
    }
    let bpm = ctx.facts.bpm.filter(|bpm| *bpm != 0.0);
    let beat = bpm.map(|bpm| 60.0 / bpm);
    if beats.is_some() && beat.is_none() {
        return refuse("velocity beats: this project has no tempo (detect_beats or fit_music sets one); give times in seconds instead.".to_string());
    }
    let snap = input.text("snap");
    let grid = match (beats.is_some(), beat) {
        (true, beat) => beat,
        (false, Some(beat)) if snap != Some("none") => Some(if snap == Some("beat") {
            beat
        } else {
            beat / 2.0
        }),
        _ => None,
    };
    let offsets: Vec<f64> = match (beats.is_some(), beat, grid) {
        (true, Some(beat), _) => spots.iter().map(|count| count * beat).collect(),
        (false, _, Some(grid)) => spots
            .iter()
            .map(|seconds| whole(seconds / grid) * grid)
            .collect(),
        _ => spots.clone(),
    };
    let snapped_times = grid.is_some() && times.is_some();
    for (index, pair) in offsets.windows(2).enumerate() {
        if pair[1] <= pair[0] + 2.0 * FRAME - 1e-6 {
            return refuse(format!(
                "velocity: key {} ({} s after at{}) must come at least 2 frames after key {} ({} s).",
                index + 2,
                round(pair[1]),
                if snapped_times { ", snapped" } else { "" },
                index + 1,
                round(pair[0])
            ));
        }
    }
    let own = own_speed(ctx, layer, t)?;
    let reduced = ctx.reduced;
    let calm = |speed: f64| if reduced { speed.min(own) } else { speed };
    let mut keys: Vec<Key> = offsets
        .iter()
        .zip(&speeds)
        .map(|(offset, speed)| Key {
            time: round_to(t + offset, 4),
            speed: calm(*speed),
        })
        .collect();
    let from = round(keys[0].time - 2.0 * FRAME);
    let last = keys.len() - 1;
    let asked = keys[last].time;
    if let Some(clash) = speed_clash(&typed, from, asked) {
        return refuse(clash_refusal("velocity", id, clash));
    }
    let curve = ctx.ease(VELOCITY_CURVE);
    let ramp_of = |list: &[Key]| with_animations(&typed, &velocity_animations(list, own, curve));
    let unplayable = |first: f64, until: f64, fix: &str| {
        format!(
            "velocity: {id} must play from {first} s (the first key) to the last key at {until} s at these speeds (its file or Play range ends first){fix}; give lower speeds, fewer keys or an earlier mediaOffset."
        )
    };
    if plays(&typed, keys[0].time) && !plays(&ramp_of(&keys)?, asked) {
        // The clip's last frame comes before the last key: pull the key back to it. A key more
        // than a frame past it is refused.
        let latest = latest_last_key(&typed, &keys, own, &curve)?;
        let down = |value: f64| (value * 1e3 + 1e-6).floor() / 1e3;
        let spot = |time: f64| match beat {
            Some(beat) if beats.is_some() => format!("{} beats", down((time - t) / beat)),
            _ => format!("{} s", down(time - t)),
        };
        match latest {
            Some(latest) if asked - latest <= FRAME + 1e-9 => {
                keys[last].time = latest;
                ctx.note(format!(
                    "velocity: {id} ended {} s before its last key ({} after at), so the last key now sits at {} after at ({} s on the scene's clock), the clip's last frame",
                    round_to(asked - latest, 3),
                    spot(asked),
                    spot(latest),
                    round_to(latest, 3)
                ));
            }
            _ => {
                let fix = match latest {
                    Some(latest) => format!(
                        "; the latest the last key can sit is {} after at ({} s on the scene's clock)",
                        spot(latest),
                        round_to(latest, 3)
                    ),
                    None => String::new(),
                };
                return refuse(unplayable(keys[0].time, asked, &fix));
            }
        }
    }
    let end = keys[last].time;
    let made = velocity_animations(&keys, own, curve);
    let ramped = with_animations(&typed, &made)?;
    if !plays(&typed, keys[0].time) || !plays(&ramped, end) {
        return refuse(unplayable(keys[0].time, end, ""));
    }
    for (index, animation) in made.into_iter().enumerate() {
        ctx.animate_layer(layer, "layer", &format!("key{index}"), animation);
    }
    let slowest = keys
        .iter()
        .map(|key| key.speed)
        .fold(f64::INFINITY, f64::min);
    // Without inbetween, the clip's file decides: drawn footage (its record holds each drawing 2
    // frames or more) holds its drawings, since new frames between two drawings tear their lines;
    // other footage gets new frames.
    let holds = ctx
        .facts
        .holds
        .get(layer.string("src"))
        .filter(|holds| !holds.is_null());
    let frames = holds.and_then(|holds| holds["frames"].as_f64());
    let drawn = frames
        .filter(|frames| *frames >= 2.0)
        .map(|frames| match frames as i64 {
            2 => "twos".to_string(),
            3 => "threes".to_string(),
            4 => "fours".to_string(),
            _ => format!("{frames}s"),
        });
    let chosen = input.text("inbetween");
    let inbetween = chosen.or(if slowest < 1.0 {
        Some(if drawn.is_some() { "hold" } else { "flow" })
    } else {
        None
    });
    let why = match (&chosen, &drawn) {
        (Some(_), _) => String::new(),
        (None, Some(drawn)) => format!(
            " (drawn on {drawn}: holds each drawing whole; new frames between drawings tear their lines)"
        ),
        (None, None) if holds.is_some() => " (the file holds no drawings: new frames)".into(),
        _ => " (no held drawings measured: new frames)".into(),
    };
    let mut sets = serde_json::Map::new();
    if let Some(inbetween) = inbetween {
        let wanted = match inbetween {
            "hold" => "nearest",
            other => other,
        };
        let now = layer
            .get("mediaInterpolation")
            .and_then(Value::as_str)
            .unwrap_or("nearest");
        if now != wanted {
            sets.insert("mediaInterpolation".into(), json!(wanted));
        }
    }
    let blur = input.amount("blur");
    if let Some(blur) = blur
        && blur
            != layer
                .get("mediaMotionBlur")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
    {
        sets.insert("mediaMotionBlur".into(), json!(blur));
    }
    let mute = input.text("sound") == Some("mute");
    if mute && layer.get("volume").and_then(Value::as_f64) != Some(0.0) {
        sets.insert("volume".into(), json!(0));
    }
    if !sets.is_empty() {
        ctx.set(id, Value::Object(sets));
    }
    let read = [
        round_to(source_at(&ramped, keys[0].time), 2),
        round_to(source_at(&ramped, end), 2),
    ];
    let bpm_text = bpm.map(|bpm| bpm.to_string()).unwrap_or_default();
    let snapped = if snapped_times {
        let unit = if snap == Some("beat") {
            "beats"
        } else {
            "half beats"
        };
        format!(", keys snapped to {unit} of {bpm_text} bpm")
    } else if beats.is_some() {
        format!(" ({bpm_text} bpm)")
    } else {
        String::new()
    };
    let interpolation = match inbetween {
        Some(inbetween) => format!(
            "; in-betweens {inbetween}{why}{}",
            if inbetween == "flow" {
                ", made once when exported"
            } else {
                ""
            }
        ),
        None => String::new(),
    };
    let blur_note = match blur {
        Some(blur) if blur != 0.0 => format!(
            "; motion blur {blur}° from the footage's motion, stronger where faster (made once when exported; the live preview shows the clip without it)"
        ),
        _ => String::new(),
    };
    let sound = if mute {
        "is muted (volume 0)".to_string()
    } else {
        let pitch = layer
            .get("mediaPitch")
            .and_then(Value::as_str)
            .unwrap_or("keep");
        format!("follows the speed (pitch {pitch})")
    };
    let listed: Vec<String> = keys
        .iter()
        .map(|key| format!("{}x at {} s", key.speed, key.time))
        .collect();
    ctx.note(format!(
        "velocity on {id}: {}{snapped}; file {} s to {} s{interpolation}{blur_note}; its sound {sound}",
        listed.join(", "),
        read[0],
        read[1]
    ));
    Ok(Finish {
        start: Some(from.max(0.0)),
        end: Some(round(end + FRAME)),
        tags: Some(vec!["speed-ramp".into()]),
        ..Finish::default()
    })
}

pub const BEAT_REPEAT: Behavior = Behavior::new(beat_repeat);

fn beat_repeat(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = video_of(ctx, input.string("layer"), "layer")?;
    let id = layer.string("id");
    let typed = typed_of(ctx, id)?;
    let first = ctx.start;
    let given = numbers(input, "times");
    let count = input.amount("count");
    if given.is_some() && count.is_some() {
        return refuse("beat-repeat: give times or count, not both.".to_string());
    }
    let times: Vec<f64> = match count {
        Some(count) => {
            let every = input.amount("every").or_else(|| {
                ctx.facts
                    .bpm
                    .filter(|bpm| *bpm != 0.0)
                    .map(|bpm| 60.0 / bpm)
            });
            let Some(every) = every else {
                return refuse("beat-repeat count: give every (seconds between replays); this project has no tempo (detect_beats or fit_music sets one).".to_string());
            };
            (0..count as usize)
                .map(|index| round_to(first + index as f64 * every, 3))
                .collect()
        }
        None => std::iter::once(first)
            .chain(given.unwrap_or_default())
            .collect(),
    };
    if times.len() < 2 {
        return refuse(
            "beat-repeat: give times (more replays after at) or count; one replay is a plain cut."
                .to_string(),
        );
    }
    for pair in times.windows(2) {
        if pair[1] <= pair[0] + 0.05 {
            return refuse(format!(
                "beat-repeat times: {} s must come after {} s.",
                pair[1], pair[0]
            ));
        }
    }
    // Every replay shows for at least a frame before the scene ends.
    let scene_end = ctx.scene_duration;
    let last = times[times.len() - 1];
    if last > scene_end - FRAME + 1e-6 {
        return refuse(format!(
            "beat-repeat: the last replay at {last} s leaves no frame before the scene's end ({scene_end} s)."
        ));
    }
    // The moment as the clip shows it at `at`: its file second and its speed there; each replay
    // plays it the same way.
    let state = media_frame_state(&typed, first);
    let from = input.amount("from");
    if from.is_none() && !state.playing {
        return refuse(format!(
            "beat-repeat: {id} does not play at {first} s; give from (the file second of the moment)."
        ));
    }
    let file_second = from.unwrap_or_else(|| round_to(state.source_time, 3));
    let speed = round_to(
        speed_at_clock(&typed, first).clamp(MIN_MEDIA_SPEED, MAX_MEDIA_SPEED),
        4,
    );
    let backwards = is_reversed(&typed);
    let length = input.amount("length").unwrap_or(0.3);
    let read = length * speed;
    let file_length = layer.number("mediaSourceDuration");
    if !backwards && file_length > 0.0 && file_second + read > file_length + 1e-6 {
        return refuse(format!(
            "beat-repeat: the moment {file_second} s + {length} s runs past the file's end ({file_length} s); give an earlier from or a shorter length."
        ));
    }
    if backwards && file_second - read < -1e-6 {
        return refuse(format!(
            "beat-repeat: the moment {file_second} s back {length} s runs past the file's start (the clip plays backwards); give a later from or a shorter length."
        ));
    }
    let mut media = layer.clone();
    for key in ["id", "name", "animations", "subjectBoxes", "move", "recipe"] {
        media.remove(key);
    }
    let scale_x = layer.get("scaleX").and_then(Value::as_f64).unwrap_or(1.0);
    let scale_y = layer.get("scaleY").and_then(Value::as_f64).unwrap_or(1.0);
    let step = input.amount("scaleStep").unwrap_or(0.0);
    let alternate = input.text("flip") == Some("alternate");
    for (index, time) in times.iter().copied().enumerate() {
        let next = times.get(index + 1).copied().unwrap_or(f64::INFINITY);
        let shows = round_to(length.min(next - time).min(scene_end - time), 3);
        // Reduced motion: the replays are cuts only, no growth and no mirroring.
        let grow = if ctx.reduced {
            1.0
        } else {
            1.0 + index as f64 * step
        };
        let mirror = if !ctx.reduced && alternate && index % 2 == 1 {
            -1.0
        } else {
            1.0
        };
        // A backwards clip reads its stretch from the end, so the stretch ends on the moment.
        let offset = if backwards {
            round_to((file_second - shows * speed).max(0.0), 3)
        } else {
            file_second
        };
        let mut copy = media.clone();
        copy.put("mediaStart", time);
        copy.put("mediaOffset", offset);
        copy.put("mediaDuration", shows);
        copy.put("mediaSpeed", speed);
        copy.put("volume", 0);
        copy.put("scaleX", round_to(scale_x * grow * mirror, 4));
        copy.put("scaleY", round_to(scale_y * grow, 4));
        let part = ctx.add_at(
            &format!("r{}", index + 1),
            create_layer(LayerType::Video, Value::Object(copy)),
            Place::Above(id.to_string()),
            None,
        );
        if time > 0.0 {
            ctx.animate(part, "show", show(time));
        }
        ctx.animate(part, "hide", hide(round_to(time + shows, 3)));
    }
    let calm = if ctx.reduced && (step != 0.0 || alternate) {
        "; reduced motion: no growth or mirroring"
    } else {
        ""
    };
    let listed: Vec<String> = times.iter().map(f64::to_string).collect();
    ctx.note(format!(
        "beat-repeat on {id}: file {file_second} s for {length} s{} at {speed}x, at {} s (muted copies){calm}",
        if backwards { " backwards" } else { "" },
        listed.join(", ")
    ));
    Ok(Finish {
        start: Some(first),
        end: Some(round_to(last + length.min(scene_end - last), 3)),
        tags: Some(vec!["beat-cut".into()]),
        ..Finish::default()
    })
}
