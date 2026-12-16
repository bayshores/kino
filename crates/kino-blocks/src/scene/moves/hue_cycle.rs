//! hue-cycle: one shot recolored to a new hue on every beat (gold, cyan, magenta, purple on the
//! same shot). Each beat is one hue-saturation colorize that shows from its beat to the next and
//! snaps on the beat, so one move makes what took one effect per beat. The beats come from the
//! song's tempo, or `every` gives the seconds between changes.
use super::backdrop::{Hsl, hex_to_hsl, hsl_to_hex};
use super::fields::Input;
use super::kit::{LINEAR, effect, span, with};
use super::runner::{Behavior, Ctx, Finish, Timing, refuse};
use crate::BlocksError;
use crate::scene::values::{Fields, Object, round};
use serde_json::json;

const SATURATION: f64 = 0.75;
/// The beats and seconds between changes a cycle has when its fields do not say.
const BEATS: f64 = 8.0;
const SECONDS: f64 = 0.5;

pub const HUE_CYCLE: Behavior = Behavior::new(hue_cycle).timing(|input, _| Timing {
    length: Some(round(
        input.amount("beats").unwrap_or(BEATS) * input.amount("every").unwrap_or(SECONDS),
    )),
    shortest: None,
});

/// A color as #RRGGBB in either case: the only form `auto` reads.
fn is_hex(color: &str) -> bool {
    color.len() == 7
        && color.starts_with('#')
        && color[1..].chars().all(|digit| digit.is_ascii_hexdigit())
}

/// The hues "auto" picks from the look's two accents: each accent, then the hue opposite each,
/// then a quarter turn from each, leaving out any hue closer than 30 degrees to one already taken.
fn auto_hues(accents: [&str; 2]) -> Vec<String> {
    let mut anchors: Vec<f64> = accents
        .into_iter()
        .filter(|color| is_hex(color))
        .map(hex_to_hsl)
        .filter(|color| color.s > 0.1)
        .map(|color| color.h)
        .collect();
    if anchors.is_empty() {
        anchors.push(45.0);
    }
    let mut hues: Vec<f64> = Vec::new();
    for turn in [0.0, 180.0, 90.0] {
        for anchor in &anchors {
            let hue = (anchor + turn) % 360.0;
            let apart = |other: &f64| {
                let gap = (hue - other).abs();
                gap.min(360.0 - gap) >= 30.0
            };
            if hues.iter().all(apart) {
                hues.push(hue);
            }
        }
    }
    hues.into_iter()
        .map(|h| {
            hsl_to_hex(Hsl {
                h,
                s: SATURATION,
                l: 0.5,
            })
        })
        .collect()
}

/// Seconds between changes: the field, else one beat of the song's tempo.
fn seconds_between(ctx: &Ctx, input: &Object) -> Result<f64, BlocksError> {
    if let Some(seconds) = input.amount("every") {
        return Ok(seconds);
    }
    match ctx.facts.bpm {
        Some(bpm) if bpm != 0.0 => Ok(60.0 / bpm),
        _ => refuse("hue-cycle: this project has no tempo (detect_beats or fit_music sets one); give every (seconds between changes).".into()),
    }
}

fn hue_cycle(ctx: &mut Ctx, input: &Object) -> Result<Finish, BlocksError> {
    let layer = ctx.named("layer")?;
    let every = seconds_between(ctx, input)?;
    let given = input.texts("hues");
    let hues: Vec<String> = if given.is_empty() {
        auto_hues([ctx.style.paint("accent"), ctx.style.paint("accent2")])
    } else {
        given.into_iter().map(str::to_string).collect()
    };
    let beats = input.amount("beats").unwrap_or(BEATS);
    let step = if ctx.reduced { 2.0 } else { 1.0 };
    if ctx.reduced {
        ctx.note("hue-cycle: one change every 2 beats in reduced motion");
    }
    let first = ctx.start;
    let end = ctx.scene_duration.min(first + beats * every);
    let strength = round(input.amount("strength").unwrap_or(0.85));
    let mut shown = 0;
    let mut beat = 0.0;
    while beat < beats {
        let start = first + beat * every;
        if start >= end - 1e-6 {
            break;
        }
        let color = &hues[shown % hues.len()];
        let to = json!({ "colorize": true, "tint": color, "mix": strength });
        let change = effect(
            &format!("Hue {} {color}", shown + 1),
            "hue-saturation",
            span(start, end.min(start + step * every) - start),
            LINEAR,
            to.clone(),
            to,
        );
        let name = format!("hue-{}", shown + 1);
        ctx.animate_layer(
            layer,
            layer.string("id"),
            &name,
            with(change, "keepStill", "off"),
        );
        shown += 1;
        beat += step;
    }
    ctx.note(format!(
        "hue-cycle: {shown} hues, one every {} s ({})",
        round(every * step),
        hues.join(", ")
    ));
    Ok(Finish {
        tags: Some(vec!["hue-cycle".into()]),
        ..Finish::at(round(end))
    })
}
