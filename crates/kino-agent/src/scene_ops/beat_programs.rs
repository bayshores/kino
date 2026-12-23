//! The agent's own GPU programs on the beats of a composition: `transition:{type:"program", …}`
//! between two beats, and `program:{code, …}` on one beat's footage or title. They are saved with
//! the beat, so composing the scene again makes them again.

use std::collections::BTreeSet;

use kino_blocks::scene::compose::Composed;
use kino_blocks::scene::values::{Object, round};
use kino_schema::{Animation, KeepStill, Layer, LayerRole, LayerType, Scene, create_scene_with_id};
use kino_text::FontRegistry;
use serde_json::{Value, json};

use super::program_transition::{PROGRAM, join};
use super::{Made, layers_of, refuse};

/// The layer a beat is about: its largest clip or picture, else its headline or largest text, else
/// its largest shape.
fn main_layer<'a>(layers: &'a [Layer], beat: &str) -> Option<&'a Layer> {
    let rank = |layer: &Layer| match layer.layer_type {
        LayerType::Video | LayerType::Image => 3,
        LayerType::Text if layer.role == Some(LayerRole::Headline) => 2,
        LayerType::Text => 1,
        _ => 0,
    };
    layers
        .iter()
        .filter(|layer| {
            let made_by = layer.recipe.as_ref();
            made_by.is_some_and(|r| r.instance == beat)
                && layer.layer_type != LayerType::Audio
                && !layer.is_mask
        })
        .rev()
        .max_by(|a, b| {
            let area = |layer: &Layer| layer.width * layer.height;
            (rank(a).cmp(&rank(b))).then(area(a).total_cmp(&area(b)))
        })
}

/// Adds the programs the beats of `made` ask for. `others` are the scene's own layers, which a
/// program may read.
pub(super) fn add(
    made: &mut Composed,
    others: &[Object],
    taken: &BTreeSet<String>,
    fonts: &FontRegistry,
) -> Made<Vec<String>> {
    let beats = made.composition.get("beats").and_then(Value::as_array);
    let beats = beats.cloned().unwrap_or_default();
    if !beats
        .iter()
        .any(|beat| beat["transition"].is_object() || beat["program"].is_object())
    {
        return Ok(vec![]);
    }
    let read = |layer: &Object| serde_json::from_value::<Layer>(Value::Object(layer.clone()));
    let layers: Result<Vec<Layer>, _> = made.layers.iter().chain(others).map(read).collect();
    let mut scene: Scene = create_scene_with_id("composition");
    (scene.width, scene.height) = (made.style.frame.width, made.style.frame.height);
    scene.duration = made.duration;
    scene.layers = layers.map_err(|error| refuse(error.to_string()))?;
    let before = scene.layers.clone();
    let mut notes = Vec::new();
    for (index, beat) in beats.iter().enumerate().skip(1) {
        let Some(asked) = beat["transition"].as_object() else {
            continue;
        };
        let (from, to) = (&made.beats[index - 1], &made.beats[index]);
        let mut op = asked.clone();
        op.insert("name".into(), json!(PROGRAM));
        op.insert("id".into(), json!(free(&to.id, "change", taken)));
        op.insert("out".into(), json!(from.id));
        op.insert("in".into(), json!(to.id));
        let words = |error| refuse(format!("beat {} transition: {error}", index + 1));
        let layers = scene.layers.clone();
        let (layers, told) =
            join(&scene, layers, &op, fonts, (None, Some(to.start))).map_err(words)?;
        scene.layers = layers;
        notes.extend(told);
    }
    for (beat, timed) in beats.iter().zip(&made.beats) {
        let Some(asked) = beat["program"].as_object() else {
            continue;
        };
        let words = |error: String| refuse(format!("beat {} program: {error}", timed.id));
        let number = |key: &str| asked.get(key).and_then(Value::as_f64);
        let begins = number("start").unwrap_or(0.0);
        let left = timed.end - timed.start - begins;
        if left <= 0.0 {
            return Err(words(format!(
                "start {begins} is after the beat ends, {} s after it begins.",
                round(timed.end - timed.start)
            )));
        }
        let layer = main_layer(&scene.layers, &timed.id)
            .ok_or_else(|| words("this beat has no footage or title to put it on.".into()))?
            .clone();
        let id = free(&timed.id, PROGRAM, taken);
        let mut effect =
            kino_ops::create_program(&scene, &layer, asked, round(timed.start + begins), id)
                .map_err(|error| words(error.to_string()))?;
        effect.duration = round(number("duration").unwrap_or(left).min(left));
        if number("start").is_some() || number("duration").is_some() {
            effect.keep_still = Some(KeepStill::Off);
        } else {
            // For the whole beat, so through the change that ends it too.
            effect.extra.insert("hold".into(), json!(true));
        }
        notes.push(format!(
            "program {} on {}, {}-{} s",
            effect.id,
            layer.id,
            effect.start,
            round(effect.start + effect.duration)
        ));
        let holder = scene.layers.iter_mut().find(|l| l.id == layer.id);
        if let Some(holder) = holder {
            holder.animations.push(Animation::Effect(effect));
        }
    }
    let written = layers_of(&scene)?;
    for (at, layer) in made.layers.iter_mut().enumerate() {
        if scene.layers[at] != before[at] {
            *layer = written[at].clone();
        }
    }
    Ok(notes)
}

/// A steady id for what a beat adds, away from every id already used elsewhere.
fn free(beat: &str, what: &str, taken: &BTreeSet<String>) -> String {
    let base = format!("{beat}-{what}");
    let numbered = (2..).map(|number| format!("{base}-{number}"));
    let mut names = std::iter::once(base.clone()).chain(numbered);
    names.find(|name| !taken.contains(name)).unwrap_or(base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::AgentService;
    use crate::types::{CallerContext, ServiceConfig, ToolVerb};

    const CHANGE: &str = "fn paint(uv: vec2f) -> vec4f { return mix(from_shot(uv), to_shot(uv), step(uv.x, progress)); }";
    /// The guide's example.
    const WAVE: &str = "//! spill
//! param high 0..1 = 0.12
fn wave(uv: vec2f, t: f32) -> vec4f { return layer(uv + vec2f(0.0, sin(uv.x * 7.0 + t) * high)); }
fn paint(uv: vec2f) -> vec4f { return wave(uv, time * 4.0); }
fn still(uv: vec2f) -> vec4f { return wave(uv, 0.0); }";

    #[tokio::test]
    async fn beats_carry_their_own_programs_and_keep_them_when_composed_again() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-beats-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let svc = AgentService::open(ServiceConfig::new(dir.clone())).expect("svc");
        let call = |verb, args| svc.call(verb, args, CallerContext::default());
        let made = call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "beats" }),
        )
        .await
        .expect("a project");
        let project = made.data["project"].as_str().expect("its id").to_string();
        let edit = |op: Value| call(ToolVerb::Edit, json!({ "project": project, "ops": [op] }));
        let beats = |change: Value, program: Value| {
            json!({ "op": "compose", "duration": 7, "beats": [
                { "recipe": "hook-slam", "id": "hook", "text": "Stop guessing", "program": program },
                { "recipe": "cta-end", "id": "end", "text": "Try it free", "transition": change },
            ] })
        };
        let change = json!({ "type": "program", "code": CHANGE, "duration": 0.6 });
        let wave = json!({ "code": WAVE, "params": { "high": 0.3 }, "start": 0.5, "duration": 3 });
        let answer = edit(beats(change.clone(), wave.clone()))
            .await
            .expect("a scene");
        assert!(answer.ok, "{}", answer.text);

        let effects = async || {
            let entry = svc.store().get_project_readonly(&project).await;
            let doc = entry.expect("read").expect("kept").document;
            let layers = doc.scenes[0].layers.iter();
            let each = layers.flat_map(|l| l.animations.iter().map(|a| (l.id.clone(), a.clone())));
            let effects = each.filter_map(|(layer, animation)| match animation {
                Animation::Effect(effect) if effect.code.is_some() => Some((layer, effect)),
                _ => None,
            });
            effects.collect::<Vec<_>>()
        };
        let first = effects().await;
        let ids: Vec<&str> = first.iter().map(|(_, effect)| effect.id.as_str()).collect();
        assert_eq!(ids, ["hook-program", "end-change"]);
        let (wave_on, turn) = (&first[0].1, &first[1].1);
        assert_eq!((wave_on.start, wave_on.duration), (0.5, 3.0));
        assert_eq!(wave_on.to["high"], 0.3);
        assert_eq!(
            (turn.duration, turn.inputs["from_shot"].starts_with("hook")),
            (0.6, true)
        );

        // Composed again without naming the beats, longer: both programs are still there, once.
        let again = edit(json!({ "op": "compose", "duration": 9 }))
            .await
            .expect("again");
        assert!(again.ok, "{}", again.text);
        let second = effects().await;
        assert_eq!(second.len(), 2, "{}", again.text);
        assert!(
            second[1].1.start > turn.start,
            "the cut moved, the change with it"
        );
        assert_eq!(second[1].1.code, turn.code);

        let broken = |key: &str, value: Value| {
            let mut op = wave.clone();
            op[key] = value;
            op
        };
        for (change, wave, words) in [
            (json!({ "type": "wipe" }), wave.clone(), "{type:\"program\""),
            (json!({ "type": "program" }), wave.clone(), "needs code"),
            (
                json!({ "type": "program", "code": WAVE }),
                wave.clone(),
                "beat 2 transition",
            ),
            (
                change.clone(),
                broken(
                    "code",
                    json!("fn paint(uv: vec2f) -> vec4f {\n return wrong;\n}"),
                ),
                "line 2",
            ),
            (
                change.clone(),
                broken("start", json!(60)),
                "after the beat ends",
            ),
            (
                change.clone(),
                broken("speed", json!(2)),
                "no field \"speed\"",
            ),
        ] {
            let refused = edit(beats(change, wave)).await.expect("an answer");
            assert!(
                !refused.ok && refused.text.contains(words),
                "{words}: {}",
                refused.text
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
