//! `match_cut`: makes one matching cut. The outgoing shot ends at `at` on the moment that carries
//! over, the incoming one starts there, corrected to line up, and eases back to its own framing.
//! The two shots are new layers (`clip`) or video layers already in the scene (`layer`).
//! What the clips hold is measured in `match_cuts.rs`; the math is `kino_blocks::match_cut`.

use kino_anim::{effective_media_duration, is_remapped, media_playback_range};
use kino_blocks::match_cut::{
    ClipMoments, Correction, Match, Moment, Pair, ROOM_AFTER, ROOM_BEFORE, View, best_between,
};
use kino_ops::delay_layers;
use kino_schema::{
    Animation, Document, Layer, LayerType, MediaFreeze, Scene, create_layer_with_id,
};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::match_cuts::{
    Footage, correction_words, filled_box, measured, numbers, reason_words, saved_pair, way_of,
};
use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver};

pub const HELP: &str = "match_cut {pair:\"C1\", at} or {from:{clip|layer, t?}, to:{clip|layer, t?}, at}: a cut where one shot carries into the next (look {mode:\"source\", pairs:true} finds pairs C1 to C6). from ends at the scene second or cue at, to starts there; t is seconds in the file, left out: the best moment. clip adds new layers, layer trims video layers already there (with pair too: from:{layer}). The incoming shot starts zoomed and shifted to line up (at most 1.35x, no edge shows) and eases back.";

/// The longest a new layer plays on its side of the cut, in seconds.
const SIDE_MOST: f64 = 4.0;
/// How long a new layer should be able to play, in seconds, when its clip has such a moment.
const SIDE_WANTED: f64 = 2.0;
/// The longest the correction takes to ease away.
const EASE_MOST: f64 = 1.2;
/// The name of the animation that eases the correction away.
const EASE_NAME: &str = "Match cut";
/// Marks a layer that a matching cut starts, whether or not it had to be corrected.
const STARTS_KEY: &str = "matchCut";

fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0 + 0.0
}

/// Resolves the layers named in `from` and `to`, and names the layers a clip will make, so later
/// ops of the same edit can use them.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &mut RefResolver) {
    let scene = obj.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let mut scene = scene.to_string();
    let pair = obj
        .get("pair")
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    // The scene of the layers named goes first: a clip on the other side is made there too.
    for side in ["from", "to"] {
        let layer = obj.get(side).and_then(|given| given["layer"].as_str());
        if let Some(Ok(id)) = layer.map(|raw| resolver.resolve(raw, RefKind::Layer))
            && let Some(own) = resolver.scene_of_layer(&id)
        {
            scene = own.to_string();
        }
    }
    for (side, ending) in [("from", "out"), ("to", "in")] {
        let mut given = obj.get(side).cloned().unwrap_or_else(|| json!({}));
        let Some(fields) = given.as_object_mut() else {
            continue;
        };
        if let Some(raw) = fields.get("layer").and_then(Value::as_str) {
            // A layer that is not found stays as written, so apply says which one is missing.
            if let Ok(id) = resolver.resolve(raw, RefKind::Layer) {
                fields.insert("layer".into(), json!(id));
            }
        } else {
            let clip = fields.get("clip").and_then(Value::as_str).unwrap_or("cut");
            let stem = clip.rsplit_once('.').map_or(clip, |(stem, _)| stem);
            let base = format!("{}-{ending}", pair.as_deref().unwrap_or(stem));
            let name = (1..)
                .map(|n| {
                    if n == 1 {
                        base.clone()
                    } else {
                        format!("{base}-{n}")
                    }
                })
                .find(|name| !resolver.layer_name_taken(name))
                .unwrap_or(base);
            let id = uuid::Uuid::new_v4().to_string();
            resolver.declare_layer(id.clone(), scene.clone(), name.clone());
            fields.insert("newId".into(), json!(id));
            fields.insert("newName".into(), json!(name));
        }
        obj.insert(side.into(), given);
    }
    if !scene.is_empty() {
        obj.insert("sceneId".into(), json!(scene));
    }
}

/// One side of the cut as asked: a layer of the scene, or a clip that becomes one.
struct Side {
    clip: Footage,
    layer: Option<Layer>,
    t: Option<f64>,
    id: String,
    name: String,
}

fn side(
    svc: &AgentService,
    records: &[kino_store::MediaRecord],
    (doc, scene): (&Document, &Scene),
    given: &Value,
    pair: &Value,
    which: &str,
) -> Result<Side, String> {
    let layer = match given["layer"].as_str() {
        None => None,
        Some(id) => {
            let layer = scene.layers.iter().find(|l| l.id == id).ok_or_else(|| {
                format!("match_cut {which}: no layer \"{id}\" in this scene (both shots of a cut are in one scene).")
            })?;
            Some(usable(layer)?.clone())
        }
    };
    let wanted = layer
        .as_ref()
        .map(|l| l.src.as_str())
        .or(given["clip"].as_str())
        .or(pair["src"].as_str())
        .ok_or_else(|| {
            format!("match_cut {which} needs {{clip}} or {{layer}}, or pair:\"C1\" after look {{mode:\"source\", pairs:true}}.")
        })?;
    if let (Some(layer), Some(src)) = (&layer, pair["src"].as_str())
        && layer.src != src
    {
        return Err(format!(
            "match_cut {which}: layer {} does not play {}, the clip of this pair. Leave pair out to find the best moment of these two layers.",
            layer.name,
            pair["name"].as_str().unwrap_or("that file")
        ));
    }
    let record = crate::look_frames::record_named_with_footage(records, &doc.id, wanted, None)
        .ok_or_else(|| format!("match_cut {which}: no clip \"{wanted}\" in this project."))?;
    let clip = Footage::of(svc, record).ok_or_else(|| {
        format!("match_cut {which}: {wanted} is not a video with a known size and length.")
    })?;
    // The pair's moment belongs to the pair's clip.
    if given["t"].is_null() && pair["src"].is_string() && pair["src"] != clip.src.as_str() {
        return Err(format!(
            "match_cut {which}: {} is not the clip of this pair ({}). Give {which}.t too, or leave pair out to find the best moment.",
            clip.name,
            pair["name"].as_str().unwrap_or("another file")
        ));
    }
    let t =
        match &given["t"] {
            Value::Null => pair["t"].as_f64(),
            value => Some(value.as_f64().ok_or_else(|| {
                format!("match_cut {which}.t is seconds in the file, such as 3.5.")
            })?),
        };
    if let Some(t) = t.filter(|t| !(0.0..=clip.duration).contains(t)) {
        return Err(format!(
            "match_cut {which}.t is {t} s, but {} runs 0 to {} s.",
            clip.name,
            round3(clip.duration)
        ));
    }
    let (id, name) = match &layer {
        Some(layer) => (layer.id.clone(), layer.name.clone()),
        None => (
            given["newId"]
                .as_str()
                .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_string),
            given["newName"]
                .as_str()
                .map_or_else(|| format!("{}-{which}", clip.short()), str::to_string),
        ),
    };
    Ok(Side {
        clip,
        layer,
        t,
        id,
        name,
    })
}

/// A video layer whose trims can be moved without changing how it plays.
fn usable(layer: &Layer) -> Result<&Layer, String> {
    let why = if layer.layer_type != LayerType::Video {
        "is not a video"
    } else if layer.locked {
        "is locked"
    } else if is_remapped(layer) {
        "plays at its own speed or backward"
    } else if layer.media_freeze != MediaFreeze::None {
        "holds a frame"
    } else {
        return Ok(layer);
    };
    Err(format!(
        "match_cut: layer {} {why}, so its trims are left alone. Use {{clip}} instead of {{layer}} to add a new shot.",
        layer.name
    ))
}

/// How a layer frames its clip at `at`, or why the picture cannot be lined up. A matching cut's
/// own ease ends in the layer's framing, so it does not count once it is over.
fn view_of(layer: &Layer, clip: &Footage, scene: &Scene, at: f64) -> Result<View, String> {
    let placed = |animation: &Animation| {
        let value = serde_json::to_value(animation).unwrap_or_default();
        let end = animation.start() + value["duration"].as_f64().unwrap_or(0.0);
        let ended = animation.name() == EASE_NAME && end <= at + 0.001;
        !ended
            && ["x", "y", "scaleX", "scaleY", "rotation"]
                .iter()
                .any(|key| !value["from"][key].is_null() || !value["to"][key].is_null())
    };
    let why = if layer.parent_id.is_some() {
        "it is in a group"
    } else if layer.rotation != 0.0 || layer.rotate_x.is_some() || layer.rotate_y.is_some() {
        "it is turned"
    } else if layer.skew_x != 0.0 || layer.skew_y.is_some_and(|skew| skew != 0.0) {
        "it is slanted"
    } else if layer.anchor.is_some_and(|anchor| anchor != [50.0, 50.0]) {
        // The correction zooms around the middle.
        "it zooms around a point that is not its middle"
    } else if layer.animations.iter().any(placed) {
        "it has its own move"
    } else {
        // The file is drawn whole inside the layer's box.
        let fit = (layer.width / clip.size.0).min(layer.height / clip.size.1);
        let frame = [scene.width, scene.height];
        let size = [
            clip.size.0 * fit * layer.scale_x.abs() / frame[0],
            clip.size.1 * fit * layer.scale_y.abs() / frame[1],
        ];
        let middle = [
            (layer.x + layer.width / 2.0) / frame[0],
            (layer.y + layer.height / 2.0) / frame[1],
        ];
        return Ok(View { size, middle });
    };
    Err(why.into())
}

/// The clip's moments: all of them, or only the one at `t`.
fn moments_at(clip: &Footage, found: Option<ClipMoments>, t: Option<f64>) -> ClipMoments {
    let mut own = found.unwrap_or(ClipMoments {
        aspect: clip.size.0 / clip.size.1,
        moments: Vec::new(),
    });
    let Some(t) = t else {
        return own;
    };
    let away = |m: &Moment| (m.t - t).abs();
    let near = own
        .moments
        .iter()
        .filter(|m| away(m) <= 0.26)
        .min_by(|a, b| away(a).total_cmp(&away(b)))
        .cloned();
    // A moment that was not measured (black, or late in a long file) still has its file around it.
    let mut one = near.unwrap_or(Moment {
        t,
        light: 0.5,
        room: [t, clip.duration - t],
        ..Moment::default()
    });
    let moved = t - one.t;
    one.room = [
        (one.room[0] + moved).max(0.0),
        (one.room[1] - moved).max(0.0),
    ];
    one.t = t;
    own.moments = vec![one];
    own
}

/// How long a layer plays on its side of the cut.
fn side_length(layer: &Layer, scene: &Scene, at: f64, before: bool) -> f64 {
    let end = layer.media_start + effective_media_duration(layer).min(scene.duration);
    match before {
        true => at - layer.media_start,
        false if end - at >= ROOM_AFTER => end - at,
        false => effective_media_duration(layer).min(scene.duration),
    }
}

/// Keeps the moments where a side can play for `length`: in one shot if there is one, else in the
/// file. Without either every moment stays.
fn keep_whole(clip: &mut ClipMoments, length: f64, before: bool) {
    let last = clip.moments.last().map_or(0.0, |m| m.t + m.room[1]);
    let shot = |m: &Moment| m.room[usize::from(!before)];
    let file = |m: &Moment| if before { m.t } else { last - m.t };
    for room in [&shot as &dyn Fn(&Moment) -> f64, &file] {
        if clip.moments.iter().any(|m| room(m) + 0.001 >= length) {
            clip.moments.retain(|m| room(m) + 0.001 >= length);
            break;
        }
    }
}

/// The scene second a cut lands on when none is given: after the last shot, with the outgoing
/// one's own time before it. Rounded down to a frame, so no frame before that shot is empty.
pub(crate) fn next_cut(doc: &Document, scene: &Scene, room: f64) -> f64 {
    let last = shots(scene).fold(0.0, |last: f64, (_, end)| last.max(end));
    let fps = frames_a_second(doc);
    round3(((last + room.min(2.0)) * fps + 0.05).floor() / fps)
}

fn frames_a_second(doc: &Document) -> f64 {
    doc.fps.map_or(30.0, |fps| fps.as_f64())
}

/// The scene seconds each video of the scene plays.
fn shots(scene: &Scene) -> impl Iterator<Item = (f64, f64)> + '_ {
    scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Video)
        .filter_map(|l| media_playback_range(l, scene.duration))
        .map(|range| (range.start, range.end))
}

/// Where a new shot that leaves at `at` can start: when the shot before it is over, or halfway
/// through that shot when it is still playing, so it does not hide it.
fn free_from(scene: &Scene, at: f64) -> f64 {
    let latest = at - ROOM_BEFORE;
    shots(scene)
        .filter(|(start, _)| *start < latest)
        .map(|(start, end)| {
            if end <= latest {
                end
            } else {
                (start + at) / 2.0
            }
        })
        .fold(0.0, f64::max)
}

pub async fn apply(
    svc: &AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let scene_id = op["sceneId"].as_str().ok_or("match_cut needs a scene.")?;
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or("The scene for match_cut no longer exists.")?;
    let pair = match &op["pair"] {
        Value::Null => Value::Null,
        code => {
            let state = svc.agent_state().read(&doc.id).await;
            let state = state.map_err(|e| e.to_string())?;
            saved_pair(&state, code.as_str().unwrap_or_default())?
        }
    };
    let records = svc.media().read_all_records().map_err(|e| e.to_string())?;
    let place = (doc, scene);
    let mut from = side(svc, &records, place, &op["from"], &pair["from"], "from")?;
    let to = side(svc, &records, place, &op["to"], &pair["to"], "to")?;
    if from.id == to.id {
        return Err("match_cut cuts between two layers; from and to are the same one.".into());
    }

    let asked = match &op["at"] {
        Value::Null => from
            .layer
            .as_ref()
            .and_then(|layer| media_playback_range(layer, scene.duration))
            .map(|range| range.end),
        value => {
            let times = std::slice::from_ref(value);
            Some(crate::reach_ops::copy_times(svc, doc, scene, times, fonts).await?[0])
        }
    };
    let fps = frames_a_second(doc);
    let on_frame = |at: f64| round3((at * fps).round() / fps);
    // A shot that a matching cut already starts keeps that start, so it leaves on the frame it
    // has reached by this cut.
    if let (None, Some(at), Some(own)) = (from.t, asked, &from.layer)
        && own.extra.get(STARTS_KEY) == Some(&json!(true))
    {
        let reached = own.media_offset + on_frame(at) - own.media_start;
        from.t = Some(reached.clamp(0.0, from.clip.duration));
    }

    // What the two clips hold, and the best cut between the moments asked for.
    let mut notes = Vec::new();
    let mut both = Vec::new();
    for one in [&from, &to] {
        let found = match measured(svc, &one.clip).await {
            Ok(found) => {
                let missing = found.missing.iter();
                notes.extend(missing.map(|what| format!("not measured: {what}")));
                Some(found.clip())
            }
            Err(why) => {
                notes.push(format!("{} could not be measured: {why}", one.clip.name));
                None
            }
        };
        let mut own = moments_at(&one.clip, found, one.t);
        let before = one.id == from.id;
        let length = match (asked, &one.layer) {
            (Some(at), Some(layer)) => side_length(layer, scene, on_frame(at), before),
            _ => SIDE_WANTED,
        };
        keep_whole(&mut own, length, before);
        both.push(own);
    }
    notes.dedup();
    let frame = scene.width / scene.height;
    let framed = |one: &Side| match &one.layer {
        // The outgoing shot is seen at the cut, after its own moves are over. The incoming one
        // loses the ease of an earlier matching cut, so that never counts.
        Some(layer) => {
            let seen = if one.id == from.id {
                asked.unwrap_or(0.0)
            } else {
                f64::INFINITY
            };
            view_of(layer, &one.clip, scene, seen)
        }
        None => Ok(View::cover(one.clip.size.0 / one.clip.size.1, frame)),
    };
    let (view_from, view_to) = (framed(&from), framed(&to));
    let cover = |one: &Side| View::cover(one.clip.size.0 / one.clip.size.1, frame);
    let best = best_between(
        (&both[0], view_from.clone().unwrap_or_else(|_| cover(&from))),
        (&both[1], view_to.clone().unwrap_or_else(|_| cover(&to))),
        frame,
    );
    let Pair {
        from: a,
        to: b,
        mut found,
    } =
        best.ok_or("match_cut: no moment of these clips could be measured; give from.t and to.t.")?;
    let (out, into) = (&both[0].moments[a.1], &both[1].moments[b.1]);
    for (one, view) in [(&from, &view_from), (&to, &view_to)] {
        let why = match view {
            Err(why) => why.as_str(),
            Ok(view) if one.id == to.id && !view.fills() => "it does not fill the frame",
            Ok(_) => continue,
        };
        found.correction = Correction::NONE;
        notes.push(format!("{} is not lined up: {why}", one.name));
    }

    let at = on_frame(asked.unwrap_or_else(|| next_cut(doc, scene, out.room[0])));
    if at < 0.1 {
        return Err(format!(
            "match_cut at {at} s leaves no time for the outgoing shot."
        ));
    }
    let cut = Cut {
        at,
        out,
        into,
        found: &found,
    };
    let (document, told) = cut.make(doc, scene, &from, &to)?;
    let mut lines = vec![format!(
        "match_cut at {at} s: {} {} s to {} {} s, {}, {}",
        from.clip.name,
        round3(out.t),
        to.clip.name,
        round3(into.t),
        reason_words(&found, way_of(out)),
        numbers(&found),
    )];
    if found.score < kino_blocks::match_cut::SCORE_LEAST {
        lines.push("a weak match: look {mode:\"source\", pairs:true} shows better moments".into());
    }
    lines.extend(told);
    lines.extend(notes);
    Ok(Reached {
        document,
        notes: lines,
    })
}

/// The cut once both moments are known.
struct Cut<'a> {
    at: f64,
    out: &'a Moment,
    into: &'a Moment,
    found: &'a Match,
}

impl Cut<'_> {
    fn make(
        &self,
        doc: &Document,
        scene: &Scene,
        from: &Side,
        to: &Side,
    ) -> Result<(Document, Vec<String>), String> {
        let at = self.at;
        let mut next = doc.clone();
        // A layer's own animations move with its start.
        if let Some(own) = &to.layer {
            let ids = [own.id.clone()].into();
            next = delay_layers(&next, &scene.id, &ids, at - own.media_start);
        }
        let index = next.scenes.iter().position(|s| s.id == scene.id);
        let scene_now = &mut next.scenes[index.ok_or("The scene no longer exists.")?];
        let mut told = Vec::new();

        let mut leaves = from.layer.clone().unwrap_or_else(|| new_layer(from, scene));
        // On top of the incoming shot, the outgoing one ends 1 ms early so the cut shows. A new
        // one goes above every shot already there.
        let order = |id: &str| scene.layers.iter().position(|l| l.id == id);
        let on_top = order(&to.id).is_some_and(|b| order(&from.id).is_none_or(|a| a > b));
        let early = if on_top { 0.001 } else { 0.0 };
        let lead = match &from.layer {
            Some(own) if own.media_start < at - 0.1 => (at - own.media_start).min(self.out.t),
            Some(_) => self.out.room[0].min(at).min(SIDE_MOST),
            None => {
                let free = at - free_from(scene, at);
                self.out.room[0].min(at).min(SIDE_MOST).min(free)
            }
        };
        if lead < 0.1 {
            return Err(format!(
                "match_cut: {} has only {lead:.2} s of its shot before {} s. Pick a later from.t.",
                from.clip.name,
                round3(self.out.t)
            ));
        }
        leaves.media_start = round3(at - lead);
        leaves.media_offset = round3((self.out.t - lead).max(0.0));
        leaves.media_duration = round3(lead - early);
        told.push(played(&leaves, from.layer.as_ref()));

        if let Some(own) = &from.layer
            && own.media_start < leaves.media_start - 0.001
            && own.media_start < at - 0.1
        {
            told.push(format!(
                "nothing plays from {} to {} s now: the file has no more before that moment",
                round3(own.media_start),
                leaves.media_start
            ));
        }

        // The incoming shot keeps the end its layer had, as far as its file lasts.
        let room = match to.layer {
            Some(_) => to.clip.duration - self.into.t,
            None => self.into.room[1],
        };
        let old_end = to
            .layer
            .as_ref()
            .map(|own| own.media_start + effective_media_duration(own).min(scene.duration));
        let mut length = match (old_end, &to.layer) {
            (Some(end), _) if end - at >= ROOM_AFTER => (end - at).min(room),
            (_, Some(own)) => effective_media_duration(own).min(room),
            _ => room.min(SIDE_MOST),
        };
        let left = scene.duration - at;
        if to.layer.is_none() && left >= ROOM_AFTER {
            length = length.min(left);
        }
        length = round3(length);
        if length < 0.1 {
            return Err(format!(
                "match_cut: {} has only {length} s of its shot after {} s. Pick an earlier to.t.",
                to.clip.name,
                round3(self.into.t)
            ));
        }
        if at + length > scene.duration + 0.001 {
            scene_now.duration = round3(at + length);
            told.push(format!(
                "the scene now lasts {} s (was {} s)",
                scene_now.duration, scene.duration
            ));
        }
        let moved = scene_now.layers.iter().find(|l| l.id == to.id).cloned();
        let mut enters = moved.unwrap_or_else(|| new_layer(to, scene));
        enters.media_start = at;
        enters.media_offset = round3(self.into.t);
        enters.media_duration = length;
        told.push(played(&enters, to.layer.as_ref()));
        // The same cut made again starts from its own correction, not the earlier one.
        enters.animations.retain(|a| a.name() != EASE_NAME);
        enters.extra.insert(STARTS_KEY.into(), json!(true));

        let fix = &self.found.correction;
        if fix.is_needed() {
            let ease = round3((length * 0.6).min(EASE_MOST));
            enters
                .animations
                .push(eased(&enters, fix, scene, at, ease)?);
            told.push(format!(
                "{} starts corrected ({}) and is back in its own framing at {} s",
                enters.name,
                correction_words(fix),
                round3(at + ease)
            ));
        }

        // New shots go above the last picture and under the text.
        let layers = &mut scene_now.layers;
        for layer in [leaves, enters] {
            if let Some(own) = layers.iter_mut().find(|l| l.id == layer.id) {
                *own = layer;
            } else {
                let place = above_pictures(layers);
                layers.insert(place, layer);
            }
        }
        Ok((next, told))
    }
}

/// A new full-frame video layer.
fn new_layer(side: &Side, scene: &Scene) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Video, side.id.clone());
    layer.name.clone_from(&side.name);
    layer.src.clone_from(&side.clip.src);
    layer.media_source_duration = side.clip.duration;
    let frame = (scene.width, scene.height);
    [layer.x, layer.y, layer.width, layer.height] =
        filled_box(side.clip.size, frame, &Correction::NONE).map(round3);
    layer
}

/// The place in the list above the last video or picture, else under the first text.
fn above_pictures(layers: &[Layer]) -> usize {
    let picture = |l: &Layer| matches!(l.layer_type, LayerType::Video | LayerType::Image);
    match layers.iter().rposition(picture) {
        Some(last) => {
            let inside = layers[last + 1..]
                .iter()
                .take_while(|l| l.parent_id.is_some());
            last + 1 + inside.count()
        }
        None => layers
            .iter()
            .position(|l| l.layer_type == LayerType::Text)
            .unwrap_or(layers.len()),
    }
}

/// "c1-out plays 0-2 s (file 1.25-3.25 s)", with what a layer's times were.
fn played(layer: &Layer, was: Option<&Layer>) -> String {
    let span = |l: &Layer| {
        let length = effective_media_duration(l);
        let end = |from: f64| {
            if length.is_finite() {
                round3(from + length)
            } else {
                f64::NAN
            }
        };
        format!(
            "{}-{} s (file {}-{} s)",
            round3(l.media_start),
            end(l.media_start),
            round3(l.media_offset),
            end(l.media_offset)
        )
    };
    let was = was
        .map(|own| format!(", was {}", span(own)))
        .unwrap_or_default();
    format!("{} plays {}{was}", layer.name, span(layer))
}

/// The correction as an animation from the lined-up framing to the layer's own.
fn eased(
    layer: &Layer,
    fix: &Correction,
    scene: &Scene,
    at: f64,
    duration: f64,
) -> Result<Animation, String> {
    let (half_w, half_h) = (layer.width / 2.0, layer.height / 2.0);
    let start = |own: f64, half: f64, frame: f64, shift: f64| {
        let middle = frame / 2.0 + (own + half - frame / 2.0) * fix.zoom + shift * frame;
        round3(middle - half)
    };
    serde_json::from_value(json!({
        "kind": "in",
        "id": uuid::Uuid::new_v4().to_string(),
        "name": EASE_NAME,
        "start": at,
        "duration": duration,
        "easing": [0.5, 0.0, 0.2, 1.0],
        "unit": "layer",
        "stagger": 0,
        "from": {
            "x": start(layer.x, half_w, scene.width, fix.shift[0]),
            "y": start(layer.y, half_h, scene.height, fix.shift[1]),
            "scaleX": round3(layer.scale_x * fix.zoom),
            "scaleY": round3(layer.scale_y * fix.zoom),
        },
        "to": { "x": layer.x, "y": layer.y, "scaleX": layer.scale_x, "scaleY": layer.scale_y },
    }))
    .map_err(|e| format!("match_cut could not write its correction: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_blocks::match_cut::Reason;

    /// Two layers already in the scene: the outgoing one lies on top, both keep their place in
    /// the list, and the correction starts on the cut without showing an edge.
    #[test]
    fn two_layers_in_the_scene_are_trimmed_to_the_cut() {
        let clip = |name: &str| Footage {
            src: format!("/api/media/{name}"),
            name: format!("{name}.mp4"),
            file: "none".into(),
            size: (1280.0, 720.0),
            duration: 12.0,
        };
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 8.0;
        let bare = |name: &str| Side {
            clip: clip(name),
            layer: None,
            t: None,
            id: name.into(),
            name: name.into(),
        };
        for (name, start, length) in [("moon", 3.0, 5.0), ("wheel", 0.0, 4.0)] {
            let mut layer = new_layer(&bare(name), &doc.scenes[0]);
            (layer.media_start, layer.media_duration) = (start, length);
            doc.scenes[0].layers.push(layer);
        }
        let there = |name: &str| Side {
            layer: doc.scenes[0].layers.iter().find(|l| l.id == name).cloned(),
            ..bare(name)
        };
        let moment = |t: f64| Moment {
            t,
            room: [t, 12.0 - t],
            ..Moment::default()
        };
        let found = Match {
            score: 0.8,
            reason: Reason::Outline,
            outline: 0.9,
            lines: 0.0,
            place: 0.9,
            movement: 0.0,
            correction: Correction {
                zoom: 1.2,
                shift: [0.1, -0.05],
            },
        };
        let cut = Cut {
            at: 3.5,
            out: &moment(6.0),
            into: &moment(2.0),
            found: &found,
        };
        let (next, told) = cut
            .make(&doc, &doc.scenes[0], &there("wheel"), &there("moon"))
            .expect("a cut");
        let scene = &next.scenes[0];
        let [moon, wheel] = scene.layers.as_slice() else {
            panic!("{} layers", scene.layers.len());
        };
        let times = |l: &Layer| (l.media_start, l.media_offset, l.media_duration);
        assert_eq!((moon.id.as_str(), times(moon)), ("moon", (3.5, 2.0, 4.5)));
        // On top, it stops just before the cut so the incoming shot shows.
        assert_eq!(
            (wheel.id.as_str(), times(wheel)),
            ("wheel", (0.0, 2.5, 3.499))
        );
        assert_eq!(scene.duration, 8.0, "{told:?}");

        let ease = serde_json::to_value(&moon.animations[0]).expect("json");
        assert_eq!(ease["start"], 3.5);
        let start = |key: &str| ease["from"][key].as_f64().expect("a number");
        assert_eq!(
            (start("scaleX"), ease["to"]["scaleX"].as_f64()),
            (1.2, Some(1.0))
        );
        // Scaled around its middle, the picture covers the frame, moved 10% right and 5% up.
        for (key, size, shift) in [("x", scene.width, 0.1), ("y", scene.height, -0.05)] {
            let edge = start(key) - size * 0.1;
            assert!((edge - (shift - 0.1) * size).abs() < 0.01, "{key} {edge}");
            assert!(edge <= 0.01 && edge + size * 1.2 >= size - 0.01);
        }

        // A zoom around another point than the middle is left as it is.
        let mut own = wheel.clone();
        own.animations.clear();
        for (anchor, lined_up) in [([50.0, 50.0], true), ([0.0, 0.0], false)] {
            own.anchor = Some(anchor);
            let seen = view_of(&own, &bare("wheel").clip, scene, 0.0);
            assert_eq!(seen.is_ok(), lined_up, "{anchor:?}");
        }

        // Cut again from a new shot, which goes on top and so stops just before the cut. The
        // earlier correction is gone.
        let found = Match {
            correction: Correction::NONE,
            ..found
        };
        let cut = Cut {
            at: 3.5,
            out: &moment(6.0),
            into: &moment(3.0),
            found: &found,
        };
        let again = Side {
            layer: Some(moon.clone()),
            ..bare("moon")
        };
        let (next, _) = cut.make(&next, scene, &bare("sun"), &again).expect("a cut");
        let named = |id: &str| next.scenes[0].layers.iter().find(|l| l.id == id);
        let (sun, moon) = (named("sun").expect("sun"), named("moon").expect("moon"));
        assert_eq!(times(moon), (3.5, 3.0, 4.5));
        assert!(moon.animations.is_empty());
        assert!(sun.media_start + sun.media_duration < 3.4995);
    }

    /// The second offered for a next cut is a whole frame with no empty frame before the shot.
    #[test]
    fn the_next_cut_lands_on_a_frame_its_shot_can_fill() {
        let doc = kino_schema::create_document();
        assert_eq!(next_cut(&doc, &doc.scenes[0], 0.75), 0.733);
        assert_eq!(next_cut(&doc, &doc.scenes[0], 5.0), 2.0);
    }
}
