//! What GPU programs, fire, smoke and explosions do in a scene made for reduced motion.
//!
//! A program draws its own `fn still`, or stops its clock where `//! still 0.5` says. One that has
//! neither is left out, so its layer shows unchanged, and a transition becomes a short dissolve.
//! Fire, smoke and an explosion show one still picture.

use kino_program::{DISSOLVE, FROM_SHOT, still_code};
use kino_schema::{Animation, EffectAnimation, Scene};
use serde_json::{Value, json};

/// Seconds into its own time where a program's clock stands still.
const HELD_AT: &str = "heldAt";

/// Effects that stand still, and the share of their time they are shown at.
const BURNING: [(&str, f64); 3] = [("explosion", 0.12), ("fire", 0.5), ("smoke", 0.5)];

fn burning(effect: &EffectAnimation) -> Option<f64> {
    let found = BURNING.iter().find(|(key, _)| *key == effect.effect);
    found.map(|(_, share)| share * effect.duration)
}

/// Whether the scene was made for people who asked for less motion.
pub fn is_reduced(scene: &Scene) -> bool {
    let composed = scene.composition.as_ref().and_then(|c| c.get("reduced"));
    [
        composed,
        scene.extra.get("reducedMotion"),
        scene.extra.get("reduced_motion"),
    ]
    .into_iter()
    .flatten()
    .any(|flag| flag.as_bool() == Some(true))
}

/// Changes the programs in `animations` to their reduced motion versions, for drawing only. Doing
/// it twice changes nothing more.
pub(crate) fn hold_programs(animations: &mut Vec<Animation>) {
    animations.retain_mut(|animation| match animation {
        Animation::Effect(effect) if effect.code.is_some() => hold(effect),
        Animation::Effect(effect) => {
            if let Some(at) = burning(effect) {
                effect.extra.insert(HELD_AT.to_string(), json!(at));
            }
            true
        }
        Animation::Composed(group) => {
            hold_programs(&mut group.animations);
            true
        }
        _ => true,
    });
}

/// Whether the effect is still drawn.
fn hold(effect: &mut EffectAnimation) -> bool {
    let Some(code) = &effect.code else {
        return true;
    };
    // A program that does not compile stays as it is, so its error is still told.
    let Ok(header) = kino_program::check(code) else {
        return true;
    };
    if header.only_still {
        return true;
    }
    let change = effect.inputs.contains_key(FROM_SHOT);
    if !header.draws_still && header.still.is_none() {
        if change {
            effect.code = Some(DISSOLVE.to_string());
        }
        return change;
    }
    effect.code = Some(still_code(code));
    if !change {
        let at = f64::from(header.still.unwrap_or(0.5)) * effect.duration;
        effect.extra.insert(HELD_AT.to_string(), json!(at));
        effect.behavior = None;
    }
    true
}

/// When the clock of `effect` stands still, on its layer's clock.
pub(crate) fn held_at(effect: &EffectAnimation) -> Option<f64> {
    if effect.code.is_none() && burning(effect).is_none() {
        return None;
    }
    let at = effect.extra.get(HELD_AT).and_then(Value::as_f64)?;
    Some(effect.start + at)
}
