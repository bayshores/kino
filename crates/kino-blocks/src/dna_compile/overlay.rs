//! compose's `treatment`, `pace`, `accents` and `cards`, laid over a direction.

use std::rc::Rc;

use super::*;
use crate::footage_plan::cards::{card_lines, place_cards_with_hits};
use crate::footage_plan::json::J;
use crate::footage_plan::layout::Layout;
use crate::footage_plan::moments::{Moment, new_id};
use crate::footage_plan::pace::{accent_times, pace_named};
use crate::footage_plan::plan::{END_CARD, Shot, Transition};
use crate::footage_plan::treatments::treatment;

/// Seconds between made graphics when `cardGap` is left out; closer in a cut with accents.
const GAP: f64 = 5.0;
const GAP_WITH_ACCENTS: f64 = 2.5;
/// How much a shot swells on an accent.
const SWELL: f64 = 1.06;

/// Gives every act shots of about `beats` beats: `loud` acts (build, drop, climax) and the rest.
fn set_shot_lengths(dna: &mut DirectionDna, quiet: f64, loud: f64, bpm: f32) {
    let beat = if bpm.is_finite() && bpm > 40.0 {
        60.0 / f64::from(bpm)
    } else {
        0.6
    };
    if dna.arc.is_empty() {
        dna.arc = default_acts();
    }
    for act in &mut dna.arc {
        let beats = match act.role {
            ActRole::Drop | ActRole::Climax | ActRole::Build => loud,
            _ => quiet,
        };
        let middle = (beats * beat).max(MIN_SHOT_SECONDS) as f32;
        act.shot_len_p10 = middle * 0.7;
        act.shot_len_p50 = middle;
        act.shot_len_p90 = middle * 1.5;
    }
}

/// Lays the transitions, camera and shot lengths of one of compose's four treatments over `dna`.
pub fn lay_treatment(dna: &mut DirectionDna, name: &str, bpm: f32) {
    let Some(look) = treatment(name) else {
        return;
    };
    let density = look.density as f32;
    dna.transition_weights = BTreeMap::from([(TransitionKind::HardCut, 1.0 - density)]);
    for name in look.transitions {
        let kind = match *name {
            "whip-pan" | "push-transition" => TransitionKind::WhipPan,
            "zoom-through" => TransitionKind::ZoomThrough,
            "mask-wipe" => TransitionKind::MaskWipe,
            "flash" | "glitch-hit" => TransitionKind::Flash,
            "fade-black" => TransitionKind::DipBlack,
            _ => TransitionKind::Dissolve,
        };
        *dna.transition_weights.entry(kind).or_insert(0.0) +=
            density / look.transitions.len() as f32;
    }
    dna.camera_weights = BTreeMap::from([(CameraMoveKind::Static, 1.0)]);
    for name in look.camera {
        let kind = match *name {
            "slow-push" => CameraMoveKind::Push,
            "parallax" => CameraMoveKind::Pan,
            _ => CameraMoveKind::Handheld,
        };
        dna.camera_weights.insert(kind, 1.0);
    }
    let [loud, quiet] = look.beats;
    set_shot_lengths(dna, quiet, loud, bpm);
}

/// Shots of a fixed number of beats: `promo` two, `velocity` one.
pub fn lay_pace(dna: &mut DirectionDna, name: &str, bpm: f32) {
    if let Some(pace) = pace_named(name) {
        set_shot_lengths(dna, pace.beats, pace.beats, bpm);
    }
}

/// Where the opening title is on screen, and where the closing words start.
pub(super) struct TextWindows {
    pub(super) title_end_s: f64,
    pub(super) closing_s: f64,
}

/// Swells the shots on the song's downbeats, away from titles, speech, transitions and shots whose
/// camera already changes size. Gives each shot's accents.
pub(super) fn accent_shots(
    slots: &[CompiledShotSlot],
    anims: &mut [Vec<Value>],
    downbeats: &[f64],
    text: &TextWindows,
    captions: &[CaptionRun],
) -> Vec<Vec<f64>> {
    let mut quiet: Vec<(f64, f64)> = vec![(0.0, text.title_end_s)];
    quiet.extend((captions.iter()).flat_map(|run| run.words.iter().map(|w| (w.start_s, w.end_s))));
    quiet.extend(
        (slots.iter().skip(1))
            .filter(|s| s.transition_in != TransitionKind::HardCut)
            .map(|s| (s.start_s - 0.25, s.start_s + 0.25)),
    );
    let ending = text.closing_s - (text.closing_s - text.title_end_s) / 3.0;
    let mut accents = vec![Vec::new(); slots.len()];
    for at in accent_times(
        downbeats,
        text.title_end_s,
        text.closing_s - 0.2,
        ending,
        &quiet,
    ) {
        let Some(index) =
            (slots.iter()).position(|s| at >= s.start_s - 1e-6 && at < s.end_s - 0.15)
        else {
            continue;
        };
        if changes_size(&anims[index]) {
            continue;
        }
        accents[index].push(at);
    }
    for ((slot, anims), times) in slots.iter().zip(anims).zip(&accents) {
        for (n, at) in times.iter().enumerate() {
            let id = format!("{}.accent-{}", slot.layer_id, n + 1);
            let size = |scale: f64| json!({ "scaleX": scale, "scaleY": scale });
            let start = (at - 0.04).max(slot.start_s);
            push_tween_anim(
                anims,
                &id,
                "Accent",
                "custom",
                start,
                0.08,
                OPT_EASE_OUT,
                size(1.0),
                size(SWELL),
            );
            push_tween_anim(
                anims,
                &format!("{id}-settle"),
                "Accent settles",
                "custom",
                start + 0.08,
                0.3,
                OPT_EASE_OUT,
                size(SWELL),
                size(1.0),
            );
        }
    }
    accents
}

fn changes_size(anims: &[Value]) -> bool {
    (anims.iter()).any(|a| {
        ["from", "to"]
            .iter()
            .any(|side| !a[side]["scaleX"].is_null())
    })
}

/// The made graphics asked for in `cards`: the agent ops that add them, and what was placed.
pub(super) fn deal_cards(
    input: &DnaCompileInput,
    slots: &[CompiledShotSlot],
    anims: &[Vec<Value>],
    acts: &[ProjectedAct],
    text: &TextWindows,
) -> (Vec<Value>, Vec<String>) {
    if input.cards.is_empty() {
        return (Vec::new(), Vec::new());
    }
    let mut shots: Vec<Shot> = (slots.iter().zip(anims))
        .map(|(slot, anims)| card_shot(input, slot, changes_size(anims)))
        .collect();
    let drop = (acts.iter())
        .find(|a| matches!(a.role, ActRole::Drop | ActRole::Climax))
        .map(|a| a.start_s);
    let sections: Vec<f64> = acts.iter().skip(1).map(|a| a.start_s).collect();
    let gap = input
        .card_gap
        .unwrap_or(if input.accents { GAP_WITH_ACCENTS } else { GAP });
    let cards = place_cards_with_hits(
        &mut shots,
        Some((0.0, text.title_end_s)),
        text.closing_s,
        Some(&sections),
        &input.cards,
        drop,
        gap,
        &[],
    );
    let ops = cards
        .ops
        .iter()
        .map(|op| on_our_layers(op.to_value()))
        .collect();
    let lines = (card_lines(Some(&cards)).into_iter())
        .map(|line| line.replace("shot-", "dna-shot-"))
        .collect();
    (ops, lines)
}

/// The older plan names its layers `shot-N`; these are `dna-shot-N`.
fn on_our_layers(op: Value) -> Value {
    match op {
        Value::String(text) if text.starts_with("shot-") => Value::String(format!("dna-{text}")),
        Value::Array(list) => list.into_iter().map(on_our_layers).collect(),
        Value::Object(fields) => (fields
            .into_iter()
            .map(|(key, value)| (key, on_our_layers(value))))
        .collect(),
        other => other,
    }
}

/// One of our shots as the card deck reads it.
fn card_shot(input: &DnaCompileInput, slot: &CompiledShotSlot, changes_size: bool) -> Shot {
    let clip = input.clips.iter().find(|c| c.id == slot.clip_id);
    let face = clip.and_then(|c| c.faces.first());
    let kind = match slot.transition_in {
        TransitionKind::HardCut | TransitionKind::CutInMotion | TransitionKind::MatchCut => "cut",
        TransitionKind::DipBlack => "fade-black",
        TransitionKind::Flash => "flash",
        TransitionKind::Dissolve => "dissolve",
        TransitionKind::WhipPan => "whip-pan",
        TransitionKind::ZoomThrough => "zoom-through",
        TransitionKind::MaskWipe => "mask-wipe",
    };
    let moment = Moment {
        id: new_id(),
        clip: slot.clip_id.clone(),
        kind: "picture".into(),
        in_: slot.media_offset_s,
        out: slot.media_offset_s + slot.dur_s,
        text: None,
        words: None,
        until: None,
        hook: 0.0,
        flow: 0.0,
        value: 0.0,
        score: clip.map_or(0.0, |c| f64::from(c.motion) * 100.0),
        face: None,
        motion: None,
        text_lines: None,
        dark: None,
        why: String::new(),
    };
    Shot {
        n: slot.index + 1,
        clip: slot.clip_id.clone(),
        moment: Rc::new(moment),
        in_: slot.media_offset_s,
        start: slot.start_s,
        end: slot.end_s,
        speech: slot.line.is_some(),
        role: "body",
        freeze_at: None,
        impact: None,
        layout: Some(Layout {
            kind: "fill",
            loose: false,
            json: J::Null,
        }),
        focus: face.map(|[x, y, w, h]| [x + w / 2.0, y + h / 2.0]),
        transition: Some(Transition {
            kind: kind.into(),
            at: slot.start_s,
            length: None,
            mv: None,
            direction: None,
            peak: None,
        }),
        camera: None,
        ramp: None,
        // A shot that already changes size has no room for a punch-in, like one with an accent.
        accents: changes_size.then(|| vec![slot.start_s]),
        volume: None,
    }
}

/// Where the closing words start: the measured start, or the room they need at the end.
pub(super) fn closing_or_room(start_s: f64, duration_s: f64) -> f64 {
    if start_s < duration_s {
        start_s
    } else {
        (duration_s - END_CARD).max(duration_s / 2.0)
    }
}
