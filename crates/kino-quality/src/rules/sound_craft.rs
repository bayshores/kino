//! How songs are cut and where sound effects come from (3 rules). They read the song shapes and
//! media records the caller already has (`CheckContext::music_maps`, `sound_files`).

use std::collections::BTreeMap;

use kino_audio_plan::common::is_music_layer;
use kino_audio_plan::song_joins;
use kino_schema::{Animation, LayerType};
use serde_json::{Value, json};

use crate::check_view::CheckView;
use crate::types::{CheckContext, Finding, FixSpec, Severity};

/// `song_join_defect`: a song joined off its phrases, inside a sung line, or with a jump in
/// energy, key or level.
pub fn check_song_join_defect(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let scene = &view.scene;
    let mut out = Vec::new();
    for join in song_joins(scene, &ctx.music_maps) {
        if join.kind == "start" || join.left.is_none() {
            continue;
        }
        let mut reasons = Vec::new();
        if join.left.as_ref().is_some_and(|l| l.sung) {
            reasons.push("cuts through a sung vocal line");
        }
        if join.left.as_ref().is_some_and(|l| l.edge == 0) {
            reasons.push("exits off-phrase / mid-bar");
        }
        if join.right.as_ref().is_some_and(|r| r.edge == 0) {
            reasons.push("enters off-phrase / mid-bar");
        }
        if join.step.is_some_and(|s| s.abs() >= 18) {
            reasons.push("jarring energy jump");
        }
        if join.key_distance.is_some_and(|k| k >= 3) || join.chroma.is_some_and(|c| c < 0.55) {
            reasons.push("musical key / harmonic clash");
        }
        if join.click.risk == "high" {
            reasons.push("un-faded hard splice click");
        }
        if reasons.is_empty() {
            continue;
        }
        let entering_layer = join
            .layers
            .last()
            .and_then(|name| scene.layers.iter().find(|l| &l.name == name));
        let fix = if let (Some(nr), Some(layer)) = (
            join.right.as_ref().and_then(|r| r.nearest.as_ref()),
            entering_layer,
        ) {
            let mut properties = BTreeMap::new();
            properties.insert("mediaOffset".to_string(), json!(nr.t));
            FixSpec::Layer {
                layer_id: layer.id.clone(),
                properties,
                auto: true,
                why: Some(format!(
                    "Snap {} entry onto phrase edge at song {:.2}s (bar {}).",
                    layer.name, nr.t, nr.bar
                )),
            }
        } else {
            let music_name = join.layers.first().map(String::as_str).unwrap_or("music");
            FixSpec::hint(format!(
                "Run edit {{\"ops\":[{{\"op\":\"fit_music\",\"layer\":\"{music_name}\"}}]}} or use one unbroken stretch of the song."
            ))
        };
        let mut finding = Finding::new(
            "song_join_defect",
            Severity::Warn,
            format!(
                "Song join at {:.2}s ({}) has audio defect(s): {}.",
                join.at,
                join.layers.join(" -> "),
                reasons.join(", ")
            ),
        )
        .with_time(join.at)
        .with_fix(fix);
        if let Some(layer) = entering_layer {
            finding = finding.with_item(layer.id.clone());
        }
        out.push(finding);
    }
    out
}

/// `mid_vocal_chop`: the volume drops by 75% or more within 0.6s inside a sung line.
pub fn check_mid_vocal_chop(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let scene = &view.scene;
    let mut out = Vec::new();
    for layer in &scene.layers {
        if !is_music_layer(layer, scene, Some(true), false)
            || !layer.visible
            || layer.locked
            || layer.volume <= 0.0
        {
            continue;
        }
        let Some(map) = ctx.music_maps.get(&layer.src) else {
            continue;
        };
        if !map.vocals_measured || map.voice.is_empty() {
            continue;
        }
        for anim in &layer.animations {
            let (Animation::Custom(a) | Animation::Out(a)) = anim else {
                continue;
            };
            if a.duration > 0.6 {
                continue;
            }
            let Some(from_v) = a.from.get("volume").and_then(Value::as_f64) else {
                continue;
            };
            let Some(to_v) = a.to.get("volume").and_then(Value::as_f64) else {
                continue;
            };
            if from_v <= 0.05 || to_v > from_v * 0.25 {
                continue;
            }
            let song_t = layer.media_offset + (a.start - layer.media_start);
            if map
                .voice
                .iter()
                .any(|&[v_from, v_to]| song_t >= v_from + 0.2 && song_t <= v_to - 0.2)
            {
                out.push(
                    Finding::new(
                        "mid_vocal_chop",
                        Severity::Warn,
                        format!(
                            "Abrupt volume cut on '{}' at {:.2}s chops through a sung vocal (song {:.2}s).",
                            layer.name, a.start, song_t
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_time(a.start)
                    .with_fix(FixSpec::hint(
                        "Remove the mid-vocal volume cut; let the sung phrase finish or use fit_music to place a clean phrase break.",
                    )),
                );
            }
        }
    }
    out
}

/// `uncredited_synth_sfx`: 3+ short WAV effects with no credit that look made by a script, not
/// taken from a sound library.
pub fn check_uncredited_synth_sfx(view: &CheckView, ctx: &CheckContext<'_>) -> Vec<Finding> {
    let scene = &view.scene;
    let mut out = Vec::new();
    const SFX_KEYWORDS: [&str; 8] = [
        "sfx", "riser", "whoosh", "boom", "slam", "shimmer", "tick", "synth",
    ];
    let mut suspect_layers = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Audio || !layer.visible || layer.volume <= 0.0 {
            continue;
        }
        let is_short = (layer.media_source_duration > 0.0 && layer.media_source_duration <= 5.0)
            || layer.id.starts_with("sfx-")
            || layer.name.to_ascii_lowercase().starts_with("sfx-");
        if !is_short {
            continue;
        }
        let Some(file) = ctx.sound_files.get(&layer.src) else {
            continue;
        };
        let name = ctx.media_names.get(&layer.src);
        let name_lc = name.map_or(String::new(), |name| name.to_ascii_lowercase());
        let is_wav = name_lc.ends_with(".wav") || layer.src.to_ascii_lowercase().ends_with(".wav");
        if !is_wav || file.credited {
            continue;
        }
        let layer_lc = layer.name.to_ascii_lowercase();
        let orig_path_lc = file.path.to_ascii_lowercase();
        let looks_local_synth = SFX_KEYWORDS
            .iter()
            .any(|kw| name_lc.contains(kw) || layer_lc.contains(kw))
            || orig_path_lc.contains("/work/media/")
            || orig_path_lc.contains("/tmp/");
        if looks_local_synth {
            suspect_layers.push(layer.id.clone());
        }
    }
    if suspect_layers.len() >= 3 {
        let n = suspect_layers.len();
        let mut finding = Finding::new(
            "uncredited_synth_sfx",
            Severity::Warn,
            format!(
                "Scene stacks {n} uncredited local WAV SFX layers (looks like synthesized or scratch audio)."
            ),
        )
        .with_fix(FixSpec::hint(
            "Replace with real SFX via place_sounds {from:\"dna\"} or library {topic:\"inspire\", kind:\"sounds\"}, write them with make_sound, or use song-led mixing.",
        ));
        if let Some(first_id) = suspect_layers.first() {
            finding = finding.with_item(first_id.clone());
        }
        out.push(finding);
    }
    out
}
