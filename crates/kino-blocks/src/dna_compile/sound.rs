//! The song under the cut (where it starts, how loud it is) and the hits on the cuts.

use super::*;
use crate::footage_plan::plan::{drop_time, gain_to, loudest_start};

/// The song's level when nobody speaks.
const SONG_ALONE: f64 = 0.78;
/// How far under the speech the song sits between lines, and its share of that during one.
const UNDER_SPEECH_DB: f64 = 3.0;
const DUCKED_SHARE: f64 = 0.28;

impl MusicPlan {
    /// The song as this cut plays it: the part whose biggest rise lands where the drop act starts,
    /// or else its loudest part, with every beat and section in scene time.
    pub(super) fn played(&self, arc: &[ActDna], duration_s: f64) -> MusicPlan {
        let acts = default_acts();
        let arc = if arc.is_empty() { &acts } else { arc };
        let mut played = self.clone();
        let latest = (self.duration_s - duration_s).max(0.0);
        if self.curve.is_empty() || latest <= 0.0 {
            return played;
        }
        let drop_act = (arc.iter())
            .find(|act| matches!(act.role, ActRole::Drop | ActRole::Climax))
            .map(|act| f64::from(act.start_frac).clamp(0.0, 1.0) * duration_s);
        let rise = drop_time(&self.curve, 4.0, f64::INFINITY).map(|(at, _)| {
            (self.sections.iter())
                .find(|s| s.role == ActRole::Drop && (s.start_s - at).abs() <= 1.5)
                .map_or(at, |s| s.start_s)
        });
        let wanted = match (drop_act, rise) {
            (Some(act), Some(rise)) if rise >= act => rise - act,
            _ => loudest_start(&self.curve, duration_s),
        };
        // Start on a bar, so the cut's first beat is the song's.
        let from = (self.downbeats.iter().copied())
            .filter(|bar| *bar <= latest)
            .min_by(|a, b| (a - wanted).abs().total_cmp(&(b - wanted).abs()))
            .unwrap_or(wanted)
            .clamp(0.0, latest);
        played.offset_s = round3(from);
        let shift = |times: &mut Vec<f64>| {
            times.iter_mut().for_each(|t| *t = round3(*t - from));
            times.retain(|t| *t >= -1e-6);
        };
        shift(&mut played.beats);
        shift(&mut played.downbeats);
        for section in &mut played.sections {
            section.start_s -= from;
            section.end_s -= from;
        }
        played.sections.retain(|s| s.end_s > 0.0);
        played
    }
}

/// How loud the speech is, when there is any.
fn speech_loud(input: &DnaCompileInput) -> Option<f64> {
    const USUAL: f64 = -20.0;
    if let Some(voice) = &input.voice {
        return Some(voice.loud.unwrap_or(USUAL));
    }
    (input.lines.iter())
        .map(|line| {
            input
                .clips
                .get(line.clip)
                .and_then(|c| c.loud)
                .unwrap_or(USUAL)
        })
        .min_by(f64::total_cmp)
}

/// The song's volume, and its volume while someone speaks.
fn song_volume(input: &DnaCompileInput) -> (f64, Option<f64>) {
    match speech_loud(input) {
        Some(speech) => {
            let volume = round2(gain_to(
                input.music.loud.unwrap_or(-14.0),
                speech - UNDER_SPEECH_DB,
            ));
            (volume, Some(round2(volume * DUCKED_SHARE)))
        }
        None => (SONG_ALONE, None),
    }
}

/// How loud a shot's own sound is: a kept line as loud as the quietest one, nothing under a voice
/// or where `span` of the clip would cut into words nobody asked for, else the clip as it is.
pub(super) fn shot_volume(
    input: &DnaCompileInput,
    clip: &DnaClipMeta,
    line: Option<&SpokenLine>,
    span: (f64, f64),
) -> f64 {
    if line.is_some() {
        return match (clip.loud, speech_loud(input)) {
            (Some(loud), Some(target)) => round2(gain_to(loud, target)),
            _ => 1.0,
        };
    }
    let words = (clip.speech_spans.iter()).any(|(from, to)| *from < span.1 && *to > span.0);
    if input.voice.is_some() || words || !clip.has_audio {
        0.0
    } else {
        0.85
    }
}

/// The song's layer, and the volume it takes under speech.
pub(super) fn song_layer(
    input: &DnaCompileInput,
    music: &MusicPlan,
    acts: &[ProjectedAct],
    duration_s: f64,
) -> Option<(Operation, Option<f64>)> {
    let src = music.src.as_deref().filter(|s| !s.trim().is_empty())?;
    let length = if music.duration_s > 0.5 {
        (music.duration_s - music.offset_s).min(duration_s)
    } else {
        duration_s
    };
    let (volume, under) = song_volume(input);
    let mut anims: Vec<Value> = Vec::new();
    // The breath before the drop belongs to a song that plays alone.
    let drop_act = (acts.iter())
        .find(|a| matches!(a.role, ActRole::Drop | ActRole::Climax) && a.start_s > 1.2)
        .filter(|_| under.is_none() && input.dna.sound.dropout_before_drop > 0.05);
    if let Some(drop_act) = drop_act {
        let dip_len = f64::from(input.dna.sound.dropout_before_drop).clamp(0.2, 0.75);
        let dip_start = (drop_act.start_s - dip_len).max(0.2);
        push_tween_anim(
            &mut anims,
            "dna-music.dropout",
            "DNA pre-drop dropout",
            "custom",
            dip_start,
            dip_len * 0.65,
            OPT_SMOOTH,
            json!({ "volume": volume }),
            json!({ "volume": 0.14 }),
        );
        push_tween_anim(
            &mut anims,
            "dna-music.swell",
            "DNA drop swell",
            "custom",
            dip_start + dip_len * 0.65,
            dip_len * 0.35 + 0.12,
            OPT_EASE_OUT,
            json!({ "volume": 0.14 }),
            json!({ "volume": 0.88 }),
        );
    }
    let fade_len = (duration_s * 0.15).clamp(0.5, 1.35);
    push_tween_anim(
        &mut anims,
        "dna-music.tail-fade",
        "Music tail fade",
        "out",
        (duration_s - fade_len).max(0.0),
        fade_len,
        OPT_SMOOTH,
        json!({ "volume": volume }),
        json!({ "volume": 0.0 }),
    );
    let layer = json!({
        "type": "add_layer",
        "sceneId": input.scene_id,
        "layerType": "audio",
        "properties": {
            "id": "dna-music",
            "name": music.name.clone().unwrap_or_else(|| "Music".to_string()),
            "src": src,
            "mediaStart": 0.0,
            "mediaDuration": round3(length),
            "mediaOffset": music.offset_s,
            "mediaSourceDuration": round3(music.duration_s.max(length)),
            "volume": volume,
            "animations": anims,
        }
    });
    Some((layer, under))
}

/// One layered hit on every cut, from the sounds matched to the direction.
pub(super) fn cut_hits(
    input: &DnaCompileInput,
    slots: &[CompiledShotSlot],
    duration_s: f64,
    fps: f64,
) -> Vec<Operation> {
    let mut operations = Vec::new();
    if input.sfx.is_empty() {
        return operations;
    }
    // The shot that opens the cut has no cut before it; one after a title card has.
    for (index, slot) in slots.iter().filter(|s| s.start_s > 0.0).enumerate() {
        let target = &input.sfx[index % input.sfx.len()];
        let land_at =
            (slot.start_s + f64::from(target.offset_from_cut_s)).clamp(0.05, duration_s - 0.15);
        let volume = (0.85 * 10_f64.powf(f64::from(target.rel_db.clamp(-18.0, 3.0)) / 20.0))
            .clamp(0.18, 0.95);
        let spec = SfxChoreographySpec {
            id_prefix: format!("sfx-dna-{}", slot.index),
            land_at,
            fps,
            transient_src: target.src.clone(),
            transient_peak_offset_s: target.peak_offset_s,
            transient_duration_s: target.duration_s.clamp(0.18, 1.6),
            riser_src: target.riser_src.clone(),
            riser_duration_s: 0.42,
            riser_reverse: false,
            sub_body_src: target.sub_src.clone(),
            sub_duration_s: 0.60,
            reverb_tail: None,
            room_tone_src: None,
            room_tone_span: None,
            room_tone_volume: 0.08,
            base_volume: round3(volume),
        };
        let Ok(built) = build_layered_sfx_hit(&spec, duration_s) else {
            continue;
        };
        for layer in built.layers {
            if let Ok(Value::Object(mut layer)) = serde_json::to_value(&layer) {
                layer.remove("type");
                operations.push(json!({
                    "type": "add_layer",
                    "sceneId": input.scene_id,
                    "layerType": "audio",
                    "properties": Value::Object(layer),
                }));
            }
        }
    }
    operations
}

pub(super) fn sound_beside_id(slot: &CompiledShotSlot) -> String {
    format!("dna-sound-{}", slot.index + 1)
}

/// The sound of a clip that was recorded in its own file, under the clip's shot.
pub(super) fn sound_beside(
    scene_id: &str,
    src: &str,
    slot: &CompiledShotSlot,
    volume: f64,
) -> Operation {
    json!({
        "type": "add_layer",
        "sceneId": scene_id,
        "layerType": "audio",
        "properties": {
            "id": sound_beside_id(slot),
            "name": format!("Sound {}", slot.index + 1),
            "src": src,
            "mediaStart": slot.start_s,
            "mediaDuration": slot.dur_s,
            "mediaOffset": round3(slot.media_offset_s),
            "volume": volume,
        }
    })
}
