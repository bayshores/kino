#![recursion_limit = "256"]

use kino_anim::{
    EvalContext, ExpandComponentsOptions, RenderTreeOptions, behavior_offset, behavior_time, bell,
    build_render_tree, easing_at, easing_breakpoints, effective_media_duration, evaluate_layer,
    evaluate_scene_background, expand_components, file_seconds_played, highpass_at, lowpass_at,
    media_frame_state, media_scene_time, media_sound_time, overshoot_offset, play_seconds_for,
    resolve_playback, speed_at, speed_at_clock, speed_at_file_time, volume_at,
};
use kino_parity::{assert_json_approx_eq, eval_node_json, eval_node_json_with_stdin};
use kino_schema::{BehaviorSpec, EasingSpec, parse_document};
use serde_json::{Value, json};

#[test]
fn anim_all_17_easings_and_cubic_bezier_parity() {
    let easing_names = [
        "custom",
        "smooth",
        "natural",
        "expo-out",
        "quart-out",
        "in-out",
        "ease-out",
        "ease-in",
        "elastic",
        "bounce",
        "overshoot",
        "impulse",
        "swing",
        "spring",
        "back-out",
        "steps",
        "linear",
    ];
    let ts = [0.0_f64, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0];
    let intensities = [0_u32, 50, 100];
    let beziers = [
        [0.25, 0.1, 0.25, 1.0],
        [0.42, 0.0, 0.58, 1.0],
        [0.68, -0.55, 0.265, 1.55],
        [0.0, 0.0, 1.0, 1.0],
        [0.4, 0.4, 0.7, 0.7],
    ];

    let script = r#"
import { easingAt, easingBreakpoints, bell } from "./engine/easing.js";

const names = [
  "custom", "smooth", "natural", "expo-out", "quart-out", "in-out",
  "ease-out", "ease-in", "elastic", "bounce", "overshoot", "impulse",
  "swing", "spring", "back-out", "steps", "linear"
];
const ts = [0.0, 0.1, 0.25, 0.5, 0.75, 0.9, 1.0];
const intensities = [0, 50, 100];
const beziers = [
  [0.25, 0.1, 0.25, 1.0],
  [0.42, 0.0, 0.58, 1.0],
  [0.68, -0.55, 0.265, 1.55],
  [0.0, 0.0, 1.0, 1.0],
  [0.4, 0.4, 0.7, 0.7],
];

const named = {};
for (const name of names) {
  named[name] = intensities.map((intensity) =>
    ts.map((t) => easingAt(name, t, intensity))
  );
}
const bezierOut = beziers.map((b) => ts.map((t) => easingAt(b, t, 50)));
const bounceBreaks = intensities.map((i) => easingBreakpoints("bounce", i));
const bells = ts.map((t) => bell(t));

console.log(JSON.stringify({ named, bezierOut, bounceBreaks, bells }));
"#;

    let node = eval_node_json(script).expect("Node easing script should succeed");

    let mut rust_named = serde_json::Map::new();
    for name in easing_names {
        let spec = EasingSpec::Named(name.to_string());
        let rows: Vec<Value> = intensities
            .iter()
            .map(|&intensity| {
                let vals: Vec<f64> = ts
                    .iter()
                    .map(|&t| easing_at(&spec, t, intensity).expect("easing_at"))
                    .collect();
                json!(vals)
            })
            .collect();
        rust_named.insert(name.to_string(), Value::Array(rows));
    }

    let rust_beziers: Vec<Value> = beziers
        .iter()
        .map(|&b| {
            let spec = EasingSpec::CubicBezier(b);
            let vals: Vec<f64> = ts
                .iter()
                .map(|&t| easing_at(&spec, t, 50).expect("bezier easing_at"))
                .collect();
            json!(vals)
        })
        .collect();

    let bounce_spec = EasingSpec::Named("bounce".into());
    let rust_bounce_breaks: Vec<Option<Vec<f64>>> = intensities
        .iter()
        .map(|&i| easing_breakpoints(&bounce_spec, i).expect("easing_breakpoints"))
        .collect();

    let rust_bells: Vec<f64> = ts.iter().map(|&t| bell(t)).collect();

    let rust = json!({
        "named": Value::Object(rust_named),
        "bezierOut": rust_beziers,
        "bounceBreaks": rust_bounce_breaks,
        "bells": rust_bells,
    });

    assert_json_approx_eq(&node, &rust, 1e-6, "easings").expect("Easings parity failed");
}

#[test]
fn anim_behaviors_parity() {
    let behavior_specs = json!([
        {
            "name": "wiggle",
            "behavior": { "wiggle": { "amount": { "x": 20, "y": 12 }, "rate": 3.5, "seed": 42, "decay": 0.4 } },
            "keys": ["x", "y"]
        },
        {
            "name": "oscillate_sine",
            "behavior": { "oscillate": { "amount": { "x": 40 }, "period": 0.8, "phase": 0.15, "wave": "sine", "decay": 0.2 } },
            "keys": ["x"]
        },
        {
            "name": "oscillate_triangle",
            "behavior": { "oscillate": { "amount": { "rotation": 15 }, "period": 0.5, "phase": 0.0, "wave": "triangle" } },
            "keys": ["rotation"]
        },
        {
            "name": "oscillate_square",
            "behavior": { "oscillate": { "amount": { "opacity": 0.3 }, "period": 0.4, "phase": 0.25, "wave": "square" } },
            "keys": ["opacity"]
        },
        {
            "name": "oscillate_saw",
            "behavior": { "oscillate": { "amount": { "y": 30 }, "period": 1.0, "phase": 0.1, "wave": "saw" } },
            "keys": ["y"]
        },
        {
            "name": "ramp",
            "behavior": { "ramp": { "from": { "x": -10 }, "to": { "x": 50 }, "start": 0.2, "duration": 1.2 } },
            "keys": ["x"]
        },
        {
            "name": "randomize_smooth",
            "behavior": { "randomize": { "amount": { "x": 25, "y": 15 }, "rate": 4.0, "seed": 9, "mode": "smooth" } },
            "keys": ["x", "y"]
        },
        {
            "name": "randomize_stepped",
            "behavior": { "randomize": { "amount": { "x": 25 }, "rate": 5.0, "seed": 17, "mode": "stepped" } },
            "keys": ["x"]
        }
    ]);

    let script = r#"
import fs from "node:fs";
import { behaviorOffset, behaviorTime, overshootOffset } from "./engine/behavior.js";

const specs = JSON.parse(fs.readFileSync(0, "utf8"));
const duration = 2.0;
const locals = [0.0, 0.15, 0.5, 1.0, 1.45, 1.85, 2.0];

const offsets = specs.map(({ name, behavior, keys }) => ({
  name,
  values: keys.map((key) => locals.map((local) => behaviorOffset(behavior, key, local, duration))),
}));

const loopBehaviors = [
  { loop: { mode: "cycle" } },
  { loop: { mode: "pingpong" } },
  { loop: { mode: "cycle", count: 3 } },
  { loop: { mode: "pingpong", count: 2 } },
];
const elapsedSamples = [-0.2, 0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.3, 5.5, 7.2];
const loopTimes = loopBehaviors.map((b) =>
  elapsedSamples.map((e) => behaviorTime({ behavior: b }, e, duration))
);

const overshootCfg = { bounce: 0.6, settle: 0.9 };
const afterSamples = [-0.1, 0.0, 0.05, 0.15, 0.3, 0.6, 0.85, 1.2];
const overshoots = afterSamples.map((after) => overshootOffset(overshootCfg, after, 120.0, 180.0));

console.log(JSON.stringify({ offsets, loopTimes, overshoots }));
"#;

    let node = eval_node_json_with_stdin(script, &behavior_specs)
        .expect("Node behavior script should succeed");

    let duration = 2.0_f64;
    let locals = [0.0, 0.15, 0.5, 1.0, 1.45, 1.85, 2.0];

    let rust_offsets: Vec<Value> = behavior_specs
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let name = entry["name"].as_str().unwrap();
            let behavior: BehaviorSpec =
                serde_json::from_value(entry["behavior"].clone()).expect("BehaviorSpec parse");
            let keys: Vec<&str> = entry["keys"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| k.as_str().unwrap())
                .collect();
            let values: Vec<Vec<f64>> = keys
                .iter()
                .map(|key| {
                    locals
                        .iter()
                        .map(|&local| behavior_offset(Some(&behavior), key, local, duration))
                        .collect()
                })
                .collect();
            json!({ "name": name, "values": values })
        })
        .collect();

    let loop_specs: Vec<BehaviorSpec> = [
        json!({ "loop": { "mode": "cycle" } }),
        json!({ "loop": { "mode": "pingpong" } }),
        json!({ "loop": { "mode": "cycle", "count": 3 } }),
        json!({ "loop": { "mode": "pingpong", "count": 2 } }),
    ]
    .into_iter()
    .map(|v| serde_json::from_value(v).unwrap())
    .collect();
    let elapsed_samples = [-0.2, 0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.3, 5.5, 7.2];
    let rust_loop_times: Vec<Vec<f64>> = loop_specs
        .iter()
        .map(|b| {
            elapsed_samples
                .iter()
                .map(|&e| behavior_time(Some(b), e, duration))
                .collect()
        })
        .collect();

    let overshoot_spec: kino_schema::OvershootBehavior =
        serde_json::from_value(json!({ "bounce": 0.6, "settle": 0.9 })).unwrap();
    let after_samples = [-0.1, 0.0, 0.05, 0.15, 0.3, 0.6, 0.85, 1.2];
    let rust_overshoots: Vec<f64> = after_samples
        .iter()
        .map(|&after| overshoot_offset(&overshoot_spec, after, 120.0, 180.0))
        .collect();

    let rust = json!({
        "offsets": rust_offsets,
        "loopTimes": rust_loop_times,
        "overshoots": rust_overshoots,
    });

    assert_json_approx_eq(&node, &rust, 1e-6, "behavior").expect("Behavior parity failed");
}

#[test]
fn anim_playback_media_time_and_audio_samplers_parity() {
    let fixture_doc = json!({
        "version": 6,
        "id": "doc_media_parity",
        "name": "Media Playback Parity",
        "scenes": [{
            "id": "sc_media",
            "name": "Media",
            "width": 1920,
            "height": 1080,
            "duration": 10,
            "background": "#000000",
            "backgroundEnabled": true,
            "backgroundAnimations": [],
            "layers": [
                {
                    "id": "vid_plain",
                    "type": "video",
                    "name": "Plain Freeze Both",
                    "x": 0, "y": 0, "width": 1920, "height": 1080,
                    "src": "a.mp4",
                    "mediaSourceDuration": 8,
                    "mediaStart": 1.0,
                    "mediaOffset": 0.5,
                    "mediaDuration": 4.0,
                    "mediaFreeze": "both"
                },
                {
                    "id": "vid_freeze_none",
                    "type": "video",
                    "name": "Freeze None",
                    "x": 0, "y": 0, "width": 1920, "height": 1080,
                    "src": "b.mp4",
                    "mediaSourceDuration": 8,
                    "mediaStart": 1.0,
                    "mediaOffset": 0.5,
                    "mediaDuration": 4.0,
                    "mediaFreeze": "none"
                },
                {
                    "id": "vid_reverse_fps",
                    "type": "video",
                    "name": "Reverse And FrameRate",
                    "x": 0, "y": 0, "width": 1920, "height": 1080,
                    "src": "c.mp4",
                    "mediaSourceDuration": 10,
                    "mediaStart": 0.5,
                    "mediaOffset": 1.0,
                    "mediaDuration": 3.0,
                    "mediaSpeed": 1.5,
                    "mediaReverse": true,
                    "mediaFrameRate": 12,
                    "mediaFreeze": "first"
                },
                {
                    "id": "vid_speed_ramp",
                    "type": "video",
                    "name": "Speed Ramp",
                    "x": 0, "y": 0, "width": 1920, "height": 1080,
                    "src": "d.mp4",
                    "mediaSourceDuration": 12,
                    "mediaStart": 0.5,
                    "mediaOffset": 0.25,
                    "mediaDuration": 4.0,
                    "mediaSpeed": 1.0,
                    "mediaFreeze": "last",
                    "animations": [
                        {
                            "id": "spd_1",
                            "kind": "custom",
                            "name": "Speed Up",
                            "start": 1.0,
                            "duration": 1.5,
                            "easing": "smooth",
                            "from": { "speed": 1.0 },
                            "to": { "speed": 2.5 }
                        },
                        {
                            "id": "spd_2",
                            "kind": "custom",
                            "name": "Slow Down",
                            "start": 2.5,
                            "duration": 1.0,
                            "easing": "linear",
                            "from": { "speed": 2.5 },
                            "to": { "speed": 0.5 }
                        }
                    ]
                },
                {
                    "id": "aud_filters",
                    "type": "audio",
                    "name": "Audio Filters",
                    "src": "track.mp3",
                    "mediaSourceDuration": 10,
                    "mediaStart": 0.0,
                    "mediaDuration": 6.0,
                    "volume": 1.0,
                    "lowpass": 20000,
                    "highpass": 20,
                    "animations": [
                        {
                            "id": "vol_fade_in",
                            "kind": "in",
                            "name": "Fade In",
                            "start": 0.0,
                            "duration": 1.0,
                            "easing": "linear",
                            "from": { "volume": 0.0 },
                            "to": { "volume": 1.0 }
                        },
                        {
                            "id": "vol_fade_out",
                            "kind": "out",
                            "name": "Fade Out",
                            "start": 4.0,
                            "duration": 1.0,
                            "easing": "linear",
                            "from": { "volume": 1.0 },
                            "to": { "volume": 0.0 }
                        },
                        {
                            "id": "lp_sweep",
                            "kind": "custom",
                            "name": "Lowpass",
                            "start": 1.0,
                            "duration": 2.0,
                            "easing": "linear",
                            "from": { "lowpass": 20000 },
                            "to": { "lowpass": 500 }
                        },
                        {
                            "id": "hp_sweep",
                            "kind": "custom",
                            "name": "Highpass",
                            "start": 2.0,
                            "duration": 2.0,
                            "easing": "smooth",
                            "from": { "highpass": 20 },
                            "to": { "highpass": 800 }
                        }
                    ]
                }
            ]
        }]
    });

    let script = r#"
import fs from "node:fs";
import { parseDocument } from "./engine/model.js";
import {
  mediaFrameState, mediaSoundTime, mediaSceneTime, effectiveMediaDuration, resolvePlayback
} from "./engine/playback.js";
import { fileSecondsPlayed, playSecondsFor, speedAtClock, speedAtFileTime } from "./engine/mediaTime.js";
import { volumeAt, lowpassSampler, highpassSampler, speedSampler } from "./engine/animation.js";

const raw = JSON.parse(fs.readFileSync(0, "utf8"));
const doc = parseDocument(raw);
const layers = doc.scenes[0].layers;
const times = [0.0, 0.4, 0.5, 0.9995, 1.0, 1.5, 2.25, 3.0, 4.499, 5.0, 6.0];

const videos = layers.filter((l) => l.type === "video").map((layer) => {
  const effDur = effectiveMediaDuration(layer);
  const frameStates = times.map((t) => mediaFrameState(layer, t));
  const soundTimes = times.map((t) => mediaSoundTime(layer, t));
  const resolved = times.map((t) => resolvePlayback(layer, t));
  const localTimes = [0.0, 0.5, 1.25, 2.0, 3.25, 4.0];
  const fileSecs = localTimes.map((lt) => fileSecondsPlayed(layer, lt));
  const playSecs = fileSecs.map((fsVal) => playSecondsFor(layer, fsVal));
  const speedClock = times.map((t) => speedAtClock(layer, t));
  const speedFile = [0.5, 1.0, 2.0, 3.0].map((ft) => speedAtFileTime(layer, ft));
  const sceneTimes = [0.5, 1.5, 2.5, 3.5].map((st) => mediaSceneTime(layer, st));
  return {
    id: layer.id,
    effDur,
    frameStates,
    soundTimes,
    resolved,
    fileSecs,
    playSecs,
    speedClock,
    speedFile,
    sceneTimes,
  };
});

const aud = layers.find((l) => l.type === "audio");
const lp = lowpassSampler(aud);
const hp = highpassSampler(aud);
const spdLayer = layers.find((l) => l.id === "vid_speed_ramp");
const spd = speedSampler(spdLayer);
const audTimes = [0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 4.5, 5.0];
const audioSamplers = {
  volume: audTimes.map((t) => volumeAt(aud, t)),
  lowpass: audTimes.map((t) => lp(t)),
  highpass: audTimes.map((t) => hp(t)),
  speed: audTimes.map((t) => spd(t)),
};

console.log(JSON.stringify({ videos, audioSamplers }));
"#;

    let node = eval_node_json_with_stdin(script, &fixture_doc)
        .expect("Node playback script should succeed");

    let rust_doc = parse_document(&serde_json::to_string(&fixture_doc).unwrap()).unwrap();
    let layers = &rust_doc.scenes[0].layers;
    let times = [0.0, 0.4, 0.5, 0.9995, 1.0, 1.5, 2.25, 3.0, 4.499, 5.0, 6.0];
    let local_times = [0.0, 0.5, 1.25, 2.0, 3.25, 4.0];

    let rust_videos: Vec<Value> = layers
        .iter()
        .filter(|l| l.layer_type == kino_schema::LayerType::Video)
        .map(|layer| {
            let eff_dur = effective_media_duration(layer);
            let frame_states: Vec<Value> = times
                .iter()
                .map(|&t| {
                    let s = media_frame_state(layer, t);
                    json!({ "visible": s.visible, "playing": s.playing, "sourceTime": s.source_time })
                })
                .collect();
            let sound_times: Vec<f64> = times
                .iter()
                .map(|&t| media_sound_time(layer, t))
                .collect();
            let resolved: Vec<Value> = times
                .iter()
                .map(|&t| {
                    let r = resolve_playback(layer, t);
                    json!({ "visible": r.visible, "time": r.time })
                })
                .collect();
            let file_secs: Vec<f64> = local_times
                .iter()
                .map(|&lt| file_seconds_played(layer, lt))
                .collect();
            let play_secs: Vec<f64> = file_secs
                .iter()
                .map(|&fs_val| play_seconds_for(layer, fs_val))
                .collect();
            let speed_clock: Vec<f64> = times.iter().map(|&t| speed_at_clock(layer, t)).collect();
            let speed_file: Vec<f64> = [0.5, 1.0, 2.0, 3.0]
                .iter()
                .map(|&ft| speed_at_file_time(layer, ft))
                .collect();
            let scene_times: Vec<Option<f64>> = [0.5, 1.5, 2.5, 3.5]
                .iter()
                .map(|&st| media_scene_time(layer, st))
                .collect();
            json!({
                "id": layer.id,
                "effDur": eff_dur,
                "frameStates": frame_states,
                "soundTimes": sound_times,
                "resolved": resolved,
                "fileSecs": file_secs,
                "playSecs": play_secs,
                "speedClock": speed_clock,
                "speedFile": speed_file,
                "sceneTimes": scene_times,
            })
        })
        .collect();

    let aud = layers
        .iter()
        .find(|l| l.layer_type == kino_schema::LayerType::Audio)
        .unwrap();
    let spd_layer = layers.iter().find(|l| l.id == "vid_speed_ramp").unwrap();
    let aud_times = [0.0, 0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 2.5, 3.0, 4.0, 4.5, 5.0];
    let rust_audio = json!({
        "volume": aud_times.iter().map(|&t| volume_at(aud, t)).collect::<Vec<_>>(),
        "lowpass": aud_times.iter().map(|&t| lowpass_at(aud, t)).collect::<Vec<_>>(),
        "highpass": aud_times.iter().map(|&t| highpass_at(aud, t)).collect::<Vec<_>>(),
        "speed": aud_times.iter().map(|&t| speed_at(spd_layer, t)).collect::<Vec<_>>(),
    });

    let rust = json!({
        "videos": rust_videos,
        "audioSamplers": rust_audio,
    });

    assert_json_approx_eq(&node, &rust, 1e-6, "playback")
        .expect("Playback / mediaTime / audio samplers parity failed");
}

#[test]
fn anim_golden_scenes_evaluate_and_expand_parity() {
    // Evaluate ALL 38 golden scenes (including component-override, easings, stagger,
    // playback-visibility, nested-transforms, motion-paths, reveals, tilted-plane,
    // scene-background, media-speed-ramp, media-reverse, move-tile-ring, etc.)
    // at 5 timestamps: [0.0, 0.25, 0.5, 1.0, scene.duration].
    let script = r#"
import { scenes } from "./tests/golden/scenes.mjs";
import { parseDocument } from "./engine/model.js";
import { expandComponents } from "./engine/linkedComponents.js";
import { evaluateLayer } from "./engine/animation.js";
import { backgroundPaintAt } from "./engine/sceneBackground.js";

const COMPARED_FIELDS = [
  "id", "type", "visible", "x", "y", "width", "height",
  "rotation", "scaleX", "scaleY", "skewX", "skewY",
  "opacity", "blur", "backgroundBlur",
  "fill", "fillEnabled", "stroke", "strokeWidth",
  "radius", "cornerRadii", "path",
  "spikes", "starThickness", "donut", "sweep", "startAngle",
  "trimStart", "trimEnd", "trimOffset",
  "rotateX", "rotateY", "perspective",
  "shadow", "blendMode", "mask", "maskMode", "clipContent",
  "letterSpacing", "lineHeight", "fontSize",
  "reveal", "wipe", "mediaSpeed", "volume",
  "roundCorners", "bloatAmount", "twistAngle", "zigzagSize", "offsetAmount", "roughenSize"
];

function pickFields(layer) {
  const out = {};
  for (const k of COMPARED_FIELDS) {
    if (layer[k] !== undefined) out[k] = layer[k];
  }
  return out;
}

const results = [];
for (const entry of scenes) {
  if (!entry.document || typeof entry.document !== "object") continue;
  const doc = parseDocument(JSON.stringify(entry.document));
  const sceneId = doc.scenes.find((s) => !s.isComponent)?.id ?? doc.scenes[0].id;
  const expanded = expandComponents(doc, sceneId);
  const dur = expanded.duration;
  const times = [0.0, 0.25, 0.5, Math.min(1.0, dur), dur];
  const samples = times.map((t) => ({
    time: t,
    background: backgroundPaintAt(expanded, t),
    layers: expanded.layers.map((layer) => pickFields(evaluateLayer(layer, t))),
  }));
  results.push({
    name: entry.name,
    sceneId,
    rawDoc: entry.document,
    expandedCount: expanded.layers.length,
    samples,
  });
}

console.log(JSON.stringify(results));
"#;

    let node_out = eval_node_json(script).expect("Node golden evaluateLayer script should succeed");
    let entries = node_out.as_array().expect("expected array");
    assert!(
        entries.len() >= 15,
        "expected at least 15 golden scenes, got {}",
        entries.len()
    );

    const COMPARED_FIELDS: &[&str] = &[
        "id",
        "type",
        "visible",
        "x",
        "y",
        "width",
        "height",
        "rotation",
        "scaleX",
        "scaleY",
        "skewX",
        "skewY",
        "opacity",
        "blur",
        "backgroundBlur",
        "fill",
        "fillEnabled",
        "stroke",
        "strokeWidth",
        "radius",
        "cornerRadii",
        "path",
        "spikes",
        "starThickness",
        "donut",
        "sweep",
        "startAngle",
        "trimStart",
        "trimEnd",
        "trimOffset",
        "rotateX",
        "rotateY",
        "perspective",
        "shadow",
        "blendMode",
        "mask",
        "maskMode",
        "clipContent",
        "letterSpacing",
        "lineHeight",
        "fontSize",
        "reveal",
        "wipe",
        "mediaSpeed",
        "volume",
        "roundCorners",
        "bloatAmount",
        "twistAngle",
        "zigzagSize",
        "offsetAmount",
        "roughenSize",
    ];

    let pick_fields = |val: &Value| -> Value {
        let obj = val.as_object().unwrap();
        let mut out = serde_json::Map::new();
        for &k in COMPARED_FIELDS {
            if let Some(v) = obj.get(k) {
                out.insert(k.to_string(), v.clone());
            }
        }
        Value::Object(out)
    };

    let mut failures = Vec::new();
    for entry in entries {
        let name = entry["name"].as_str().unwrap();
        let scene_id = entry["sceneId"].as_str().unwrap();
        let raw_str = serde_json::to_string(&entry["rawDoc"]).unwrap();
        let doc = parse_document(&raw_str)
            .unwrap_or_else(|e| panic!("parse_document({name}) failed: {e}"));

        let expanded = match expand_components(&doc, scene_id, &ExpandComponentsOptions::default())
        {
            Ok(sc) => sc,
            Err(err) => {
                failures.push(format!("golden[{name}]: expand_components failed: {err}"));
                continue;
            }
        };

        let expected_count = entry["expandedCount"].as_u64().unwrap() as usize;
        if expanded.layers.len() != expected_count {
            failures.push(format!(
                "golden[{name}]: expanded layer count mismatch node={expected_count} rust={}",
                expanded.layers.len()
            ));
            continue;
        }

        // Also smoke-check build_render_tree at t=0.5
        if let Err(err) = build_render_tree(&doc, scene_id, 0.5, &RenderTreeOptions::default()) {
            failures.push(format!(
                "golden[{name}]: build_render_tree(0.5) failed: {err}"
            ));
        }

        let samples = entry["samples"].as_array().unwrap();
        for sample in samples {
            let t = sample["time"].as_f64().unwrap();
            let node_bg = &sample["background"];
            let rust_bg = match evaluate_scene_background(&expanded, t) {
                Ok(Some(p)) => serde_json::to_value(p).unwrap(),
                Ok(None) => Value::Null,
                Err(err) => {
                    failures.push(format!(
                        "golden[{name}]@t={t}: evaluate_scene_background failed: {err}"
                    ));
                    continue;
                }
            };
            if let Err(err) = assert_json_approx_eq(
                node_bg,
                &rust_bg,
                1e-5,
                &format!("golden[{name}]@t={t}.background"),
            ) {
                failures.push(err);
            }

            let node_layers = sample["layers"].as_array().unwrap();
            let ctx = EvalContext::default();
            for (idx, layer) in expanded.layers.iter().enumerate() {
                match evaluate_layer(layer, t, &ctx) {
                    Ok(ev) => {
                        let ev_val = serde_json::to_value(&ev).unwrap();
                        let picked = pick_fields(&ev_val);
                        if let Err(err) = assert_json_approx_eq(
                            &node_layers[idx],
                            &picked,
                            1e-4,
                            &format!("golden[{name}]@t={t}.layers[{idx}]({})", layer.id),
                        ) {
                            failures.push(err);
                        }
                    }
                    Err(err) => {
                        failures.push(format!(
                            "golden[{name}]@t={t}.layers[{idx}]({}): evaluate_layer failed: {err}",
                            layer.id
                        ));
                    }
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "Golden scene animation parity failures ({} total, showing first 25):\n{}",
        failures.len(),
        failures
            .iter()
            .take(25)
            .cloned()
            .collect::<Vec<_>>()
            .join("\n")
    );
}
