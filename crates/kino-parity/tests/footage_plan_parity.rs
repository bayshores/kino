//! Parity: the native footage plan (`kino_blocks::footage_plan`) against `engine/footage/plan.js`
//! and `engine/footage/refPace.js`, on small made-up footage: with and without music, with a song
//! shape, a pace, a voice-over, a deck, short and long clips, and the reference pace.

use kino_blocks::footage_plan::{plan_edit, ref_pace::default_pace};
use kino_parity::{assert_json_approx_eq, eval_node_json_with_stdin};
use serde_json::{Value, json};

fn r3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// Measured samples twice a second; `k` shifts the wave so clips differ.
fn samples(duration: f64, k: f64, faces: bool, text: usize, flat: bool) -> Vec<Value> {
    let mut list = Vec::new();
    let mut t = 0.0;
    while t < duration {
        let mut sample = json!({
            "t": t,
            "luma": r3(0.42 + if flat { 0.02 } else { 0.2 } * (t * 0.7 + k).sin()),
            "motion": r3(0.05 + 0.4 * (t * 1.3 + k).sin().abs()),
            "change": r3(0.05 + 0.1 * (t + k).cos().abs()),
            "dx": r3(0.04 * (t * 0.5 + k).sin()),
        });
        if faces && (t as i64) % 3 != 0 {
            sample["faces"] = json!([[0.38, 0.22, 0.16, 0.24]]);
        }
        if text > 0 {
            sample["text"] = json!(vec!["line"; text]);
        }
        list.push(sample);
        t += 0.5;
    }
    list
}

fn impacts(duration: f64, every: f64, from: f64) -> Vec<Value> {
    let mut list = Vec::new();
    let mut t = from;
    while t < duration {
        list.push(json!({"kind": "impact", "t": r3(t), "confidence": 0.8}));
        list.push(json!({"kind": "motion", "t": r3(t - 0.4), "to": r3(t + 0.4), "dir": if (t as i64) % 2 == 0 { "left" } else { "right" }}));
        t += every;
    }
    list
}

fn camera(key: &str, duration: f64, k: f64, faces: bool) -> Value {
    json!({
        "key": key, "name": format!("{key}.mp4"), "kind": "video", "width": 1920, "height": 1080,
        "duration": duration, "rate": 24,
        "samples": samples(duration, k, faces, 0, k > 9.0),
        "shots": [{"start": 0, "end": r3(duration * 0.45)}, {"start": r3(duration * 0.45), "end": duration}],
        "events": impacts(duration, 1.7, 1.1),
    })
}

/// A clip of someone talking: four sentences with word timings.
fn talking(key: &str) -> Value {
    let said = [
        "We built the whole thing in one weekend.",
        "It cuts every shot on the beat by itself.",
        "Nobody touched the timeline at all.",
        "Watch what happens when the song drops.",
    ];
    let (mut words, mut at) = (Vec::new(), 0.6);
    for sentence in said {
        for word in sentence.split(' ') {
            words.push(json!({"text": word, "start": r3(at), "end": r3(at + 0.28)}));
            at += 0.34;
        }
        at += 0.7;
    }
    let duration = r3(at + 0.5);
    let mut clip = camera(key, duration, 0.9, true);
    clip["words"] = json!(words);
    clip["sound"] = json!({"loud": -21.5});
    clip
}

fn screen(key: &str, duration: f64) -> Value {
    json!({
        "key": key, "name": "Screen Recording 2026-12-01.mov", "kind": "video", "width": 1440, "height": 900,
        "duration": duration, "samples": samples(duration, 2.1, false, 6, false), "shots": [],
    })
}

/// A song: 120 BPM, a 12 dB drop at 16 s, strong onsets on every downbeat and a dense run 26-30 s.
fn music(shape: bool) -> Value {
    let beats: Vec<f64> = (0..140).map(|i| r3(0.2 + i as f64 * 0.5)).collect();
    let mut onsets = Vec::new();
    for (i, at) in beats.iter().enumerate() {
        let dense = (26.0..30.0).contains(at);
        let strong = i % 4 == 0 || dense || (40.0..42.0).contains(at);
        onsets.push(json!({"time": at, "strength": if strong { 0.8 } else { 0.3 }}));
        if dense {
            onsets.push(json!({"time": r3(at + 0.25), "strength": 0.7}));
        }
        if (40.0..42.0).contains(at) {
            onsets.push(json!({"time": r3(at + 0.17), "strength": 0.7}));
            onsets.push(json!({"time": r3(at + 0.34), "strength": 0.7}));
        }
    }
    let curve: Vec<f64> = (0..140)
        .map(|i| {
            if i < 32 {
                -30.0 + (i % 3) as f64
            } else {
                -17.0 - (i % 4) as f64 * 0.5
            }
        })
        .collect();
    let mut song = json!({
        "src": "song.mp3", "duration": 70, "loud": -12.5,
        "analysis": {"period": 0.5, "beats": beats, "onsets": onsets},
        "curve": curve,
    });
    if shape {
        song["shape"] = json!({
            "sections": [{"at": 0, "kind": "intro"}, {"at": 16, "kind": "drop"}, {"at": 32, "kind": "verse"}, {"at": 44, "kind": "chorus"}],
            "seams": [{"at": 16, "kind": "drop"}, {"at": 24.2, "kind": "hit"}, {"at": 32, "kind": "section"}, {"at": 36, "kind": "dropout"}, {"at": 37.5, "kind": "return"}],
        });
    }
    song
}

fn frame() -> Value {
    json!({"width": 1920, "height": 1080})
}

fn cases() -> Vec<Value> {
    let deck = json!({
        "seed": 7,
        "cards": [{"tag": "punch-in"}, {"tag": "speed-lines"}, {"tag": "overexpose"}, {"tag": "rim-light"},
                  {"tag": "type-swap"}, {"tag": "grain"}, {"tag": "no-such-card"}],
        "setPiece": {"name": "tile-ring"},
    });
    vec![
        // No music: speech and pictures, story treatment, title and end text.
        json!({"clips": [talking("talk"), camera("city", 14.0, 0.0, false), camera("crowd", 9.0, 1.4, true)],
               "frame": frame(), "treatment": "story", "seed": 3, "title": "One weekend", "end": "kino.dev"}),
        // Music with a song shape, a punchy edit, a deck: seams, rests, a burst, impacts, cards.
        json!({"clips": [camera("a", 20.0, 0.2, true), camera("b", 16.0, 1.1, false), camera("c", 12.0, 2.3, true),
                         camera("d", 9.0, 0.7, false), camera("e", 7.0, 3.1, false)],
               "music": music(true), "frame": frame(), "treatment": "punchy", "seed": 5, "deck": deck,
               "title": "Drop", "duration": 40, "lines": false}),
        // Promo pace on a song without a shape, accents on.
        json!({"clips": [camera("a", 11.0, 0.4, true), camera("b", 8.0, 1.9, false), talking("talk")],
               "music": music(false), "frame": frame(), "treatment": "loud", "seed": 2, "pace": "promo", "accents": true}),
        // Velocity pace with no music (a free beat grid), short clips.
        json!({"clips": [camera("s1", 2.5, 0.1, false), camera("s2", 3.0, 1.7, true), camera("s3", 1.8, 2.6, false)],
               "frame": frame(), "treatment": "punchy", "seed": 9, "pace": "velocity", "duration": 14}),
        // A voice-over over long clips and a screen recording, calm.
        json!({"clips": [camera("long", 90.0, 0.6, true), screen("screen", 60.0)],
               "voice": {"src": "vo.wav", "duration": 9.5, "loud": -19,
                         "words": [{"text": "This", "start": 0.2, "end": 0.4}, {"text": "is", "start": 0.45, "end": 0.6},
                                   {"text": "kino.", "start": 0.7, "end": 1.2}, {"text": "mumble", "start": 1.4, "end": 1.6, "unclear": true}]},
               "frame": frame(), "treatment": "calm", "seed": 4, "title": "kino", "cards": ["punch-in", "split-fields"], "cardGap": 3}),
        // A song with a dense passage and footage of even brightness: a burst, at velocity pace.
        json!({"clips": (0..9).map(|i| camera(&format!("even{i}"), 10.0 + i as f64, 10.0 + i as f64 * 0.7, i % 2 == 0)).collect::<Vec<_>>(),
               "music": music(true), "frame": frame(), "treatment": "story", "seed": 11, "pace": "velocity", "duration": 45, "lines": false}),
        // No usable moment: the original's error.
        json!({"clips": [], "frame": frame(), "treatment": "story"}),
    ]
}

fn paces() -> Vec<Value> {
    let refs = json!([
        {"id": "r1", "numbers": {"cuts": [0.9, 1.8, 2.4, 4.0, 4.7, 6.1], "seconds": 8, "longest": {"seconds": 2.1}}, "bpm": 128},
        {"id": "r2", "numbers": {"median": 1.4, "longest": {"seconds": 9.5}}},
        {"id": "r3", "numbers": {"median": 0}},
    ]);
    vec![
        json!([refs, 0.5]),
        json!([refs, null]),
        json!([[], 0.47]),
        json!([[], null]),
    ]
}

const SCRIPT: &str = r#"
import { planEdit } from "./engine/footage/plan.js";
import { defaultPace } from "./engine/footage/refPace.js";
let text = "";
for await (const chunk of process.stdin) text += chunk;
const input = JSON.parse(text);
const plans = input.plans.map((entry) => { try { return planEdit(entry); } catch (error) { return { error: error.message }; } });
const paces = input.paces.map(([refs, beatSeconds]) => defaultPace(refs, { beatSeconds }));
process.stdout.write(JSON.stringify({ plans, paces }));
"#;

#[test]
fn footage_plans_match_the_original() {
    let plans = cases();
    let paces = paces();
    let js = eval_node_json_with_stdin(SCRIPT, &json!({"plans": plans, "paces": paces}))
        .expect("node runs plan.js");
    for (index, input) in plans.iter().enumerate() {
        let native = plan_edit(input).unwrap_or_else(|error| json!({"error": error}));
        let expected = &js["plans"][index];
        let shots = expected["shots"].as_array().map_or(0, Vec::len);
        assert_eq!(
            shots == 0,
            index == plans.len() - 1,
            "every case but the last plans shots"
        );
        if let Err(error) =
            assert_json_approx_eq(&native, expected, 1e-9, &format!("plan[{index}]"))
        {
            panic!(
                "{error}\nnative words: {:#}\noriginal words: {:#}",
                native["words"], expected["words"]
            );
        }
    }
    let reached = js["plans"][5]["burst"].is_object()
        && js["plans"][1]["snaps"]
            .as_array()
            .is_some_and(|list| !list.is_empty());
    assert!(
        reached,
        "the cases reach a burst and cuts on footage impacts"
    );
    for (index, case) in paces.iter().enumerate() {
        let beat = case[1].as_f64();
        let native = default_pace(&case[0], beat).to_value();
        assert_json_approx_eq(
            &native,
            &js["paces"][index],
            1e-9,
            &format!("pace[{index}]"),
        )
        .unwrap();
    }
}
