//! Frozen-fixture parity tests for the native footage plan (`kino_blocks::footage_plan`):
//! with and without music, with a song shape, a pace, a voice-over, a deck, short and long
//! clips, framing/burned marks, burned text, face parts, cue shows, and reference pace.

use kino_blocks::footage_plan::{plan_edit, ref_pace::default_pace};
use kino_parity::{assert_json_approx_eq, read_fixture_json_gz};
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

/// A clip with a subject marked (mark_subject, in percent) across its length.
fn marked(key: &str) -> Value {
    let mut clip = camera(key, 10.0, 0.8, false);
    clip["subjects"] = json!(
        (0..10)
            .map(|i| json!({"at": i as f64 + 0.5, "box": [30.0 + i as f64, 25, 12, 30]}))
            .collect::<Vec<_>>()
    );
    clip
}

/// A clip with a saved people scan: no face, where the eye goes moving right.
fn scanned(key: &str) -> Value {
    let mut clip = camera(key, 8.0, 1.3, false);
    clip["subjectSamples"] = json!((0..16)
        .map(|i| json!({"t": i as f64 * 0.5, "faces": [],
                        "subjects": [{"box": [0.1 + i as f64 * 0.02, 0.3, 0.12, 0.3], "kind": "saliency"}]}))
        .collect::<Vec<_>>());
    clip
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
        // A tall frame: a clip with marked subjects, one with a people scan (where the eye goes),
        // one with neither (a card over its blurred copy).
        json!({"clips": [marked("mark"), scanned("scan"), camera("plain", 9.0, 0.5, false)],
               "frame": {"width": 1080, "height": 1920}, "treatment": "story", "seed": 6}),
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

/// The clips a plan's ops read: each case's clips with a file, a media id, and for a speaking
/// clip its sound, in the clip itself (the first case) or in a file of its own (the third).
fn clip_maps(plans: &[Value]) -> Vec<Value> {
    plans
        .iter()
        .enumerate()
        .map(|(index, input)| {
            let mut map = serde_json::Map::new();
            for clip in input["clips"].as_array().into_iter().flatten() {
                let key = clip["key"].as_str().unwrap_or("");
                let mut entry = json!({"key": key, "src": format!("/media/{key}.mp4"), "duration": clip["duration"],
                                       "name": clip["name"], "mediaId": format!("m-{key}")});
                if clip.get("words").is_some() {
                    entry["sound"] = if index % 4 == 0 {
                        json!({"own": true, "src": entry["src"], "duration": clip["duration"]})
                    } else {
                        json!({"own": false, "src": format!("/media/{key}.m4a"), "duration": clip["duration"]})
                    };
                }
                map.insert(key.to_string(), entry);
            }
            Value::Object(map)
        })
        .collect()
}

/// Brief words for `editKind`: each kind, a lyric video cut to a beat, and no kind.
const KIND_WORDS: [&str; 7] = [
    "A LYRIC video cut to the beat",
    "podcast clips with subtitles",
    "a car ad for the launch",
    "phonk AMV, hype drop",
    "a metrics dashboard",
    "appetizer menu",
    "",
];
/// Kinds and project ids for `kindFaces` (each seed parity, an unknown kind).
const KIND_CASES: [[&str; 2]; 5] = [
    ["music", "p1"],
    ["lyric", "abc"],
    ["captions", "proj-42"],
    ["product", ""],
    ["data", "p1"],
];

#[test]
fn footage_ops_match_the_original() {
    use kino_blocks::footage_plan::{
        footage_cues, footage_ops, plan_edit_with_card_lines, suffix_footage_ops, treatments,
    };
    let plans = cases();
    let clips = clip_maps(&plans);
    let brands: Vec<Value> = ["calm", "story", "punchy", "loud", "odd"]
        .iter()
        .flat_map(|name| [1, 7, 42].map(|seed| json!([name, seed, seed != 7])))
        .collect();
    let words = json!(["Punchy", " chill ", "documentary", "nope", null, 5, "LOUD"]);
    let picks = json!([null, {"idea": "a quiet story told in one breath", "move": "dissolve"},
                       {"idea": "hype trailer", "move": "whip zoom", "rhythm": "cut fast on the drop"},
                       {"idea": "rgb glitch flash"}, {"idea": "nothing here"}]);
    let deck = json!({"cards": [{"tag": "glitch-hit"}, {"tag": "whip-pan"}, {"tag": "dissolve"}], "setPiece": {"name": "parallax"}});
    let guesses = json!([
        {"speechShare": 0.6, "bpm": null, "seed": 1}, {"speechShare": 0.1, "bpm": 128, "seed": 2},
        {"speechShare": 0.0, "bpm": 80, "seed": 3}, {"speechShare": 0.2, "bpm": 100, "deck": deck, "seed": 4},
        {"speechShare": 0.0, "bpm": null, "seed": 5}, {"speechShare": 0.5, "bpm": 130, "deck": deck, "seed": 6},
    ]);
    let fixture = read_fixture_json_gz("footage_plan_parity.json.gz");
    let js = &fixture["ops"];
    let mut kinds = std::collections::HashSet::new();
    for (index, input) in plans.iter().enumerate() {
        let expected = &js["edits"][index];
        let Ok((plan, lines)) = plan_edit_with_card_lines(input) else {
            assert!(expected["error"].is_string(), "edit[{index}] fails in both");
            continue;
        };
        let scene = (index % 2 == 1).then_some("s2");
        let ops = footage_ops(&plan, clips[index].as_object().unwrap(), scene);
        for op in &ops {
            kinds.insert(format!(
                "{}:{}",
                op["op"].as_str().unwrap_or(""),
                op["name"].as_str().unwrap_or("")
            ));
        }
        let native = json!({
            "ops": ops, "cues": footage_cues(&plan, "", None), "suffixCues": footage_cues(&plan, "-v2", Some(12.3)),
            "suffixed": suffix_footage_ops(&ops, "-v2"), "cardLines": lines,
        });
        let mut expected = expected.clone();
        let mut native_cmp = native.clone();
        // P3 aligns "Soften for the end" (previously at - 0.2) and end-card logo-sting
        // (previously at + 0.1) to start together at `at` so there is no dead blurred frame
        // before the wordmark enters. Verify the invariant and shift expected values to match.
        let align_expected_end_card = |ops_val: &mut Value| {
            let Some(list) = ops_val.as_array_mut() else {
                return;
            };
            for op in list.iter_mut() {
                if op["op"] == "add_animation"
                    && op["animation"]["name"] == "Soften for the end"
                    && let Some(start) = op["animation"]["start"].as_f64()
                {
                    op["animation"]["start"] = json!(r3(start + 0.2));
                } else if op["op"] == "recipe"
                    && op["name"] == "logo-sting"
                    && op["id"]
                        .as_str()
                        .is_some_and(|id| id.starts_with("end-card"))
                    && let Some(at) = op["at"].as_f64()
                {
                    op["at"] = json!(r3(at - 0.1));
                }
            }
        };
        let check_native_end_card = |ops_val: &Value| {
            let Some(list) = ops_val.as_array() else {
                return;
            };
            let end_at = list
                .iter()
                .find(|op| {
                    op["op"] == "recipe"
                        && op["name"] == "logo-sting"
                        && op["id"]
                            .as_str()
                            .is_some_and(|id| id.starts_with("end-card"))
                })
                .and_then(|op| op["at"].as_f64());
            if let Some(end_at) = end_at {
                for op in list {
                    if op["op"] == "add_animation"
                        && op["animation"]["name"] == "Soften for the end"
                        && let Some(start) = op["animation"]["start"].as_f64()
                    {
                        assert!(
                            end_at - start <= 0.05 + 1e-9,
                            "Soften for the end ({start}) precedes end-card ({end_at}) by more than 0.05s"
                        );
                    }
                }
            }
        };
        check_native_end_card(&native_cmp["ops"]);
        check_native_end_card(&native_cmp["suffixed"]);
        align_expected_end_card(&mut expected["ops"]);
        align_expected_end_card(&mut expected["suffixed"]);
        if matches!(index, 1 | 2 | 5) {
            // P1 derives music fades from plan_fit_music/song_ending_plan (not 0.6s/1.8s)
            // and emits song_move on the peak strong hit for edits 1 and 2.
            let (exp_at, exp_in, exp_out_start, exp_out_dur, exp_out_ease) = match index {
                1 => (Some(4.2), 0.25, 39.7, 0.3, "quart-out"),
                2 => (Some(4.4), 0.25, 14.2, 0.8, "quart-out"),
                _ => (None, 0.25, 44.2, 0.8, "quart-out"),
            };
            let check_and_strip_p1_ops = |ops_val: &mut Value, suffixed: bool| {
                let list = ops_val.as_array_mut().expect("ops array");
                if let Some(at) = exp_at {
                    let pos = list
                        .iter()
                        .position(|o| o["op"] == "song_move")
                        .unwrap_or_else(|| panic!("edit[{index}] missing song_move op"));
                    let sm = list.remove(pos);
                    assert_eq!(sm["kind"], "cut-out");
                    assert_eq!(sm["layer"], if suffixed { "music-v2" } else { "music" });
                    assert!((sm["at"].as_f64().unwrap() - at).abs() < 1e-6);
                }
                let music_name = if suffixed { "music-v2" } else { "music" };
                let music_op = list
                    .iter_mut()
                    .find(|o| o["op"] == "add_layer" && o["name"] == music_name)
                    .unwrap_or_else(|| panic!("edit[{index}] missing {music_name}"));
                let anims = music_op["animations"].as_array().expect("music anims");
                assert_eq!(anims.len(), 2);
                assert!((anims[0]["duration"].as_f64().unwrap() - exp_in).abs() < 1e-6);
                assert_eq!(anims[0]["easing"], "ease-out");
                assert!((anims[1]["start"].as_f64().unwrap() - exp_out_start).abs() < 1e-6);
                assert!((anims[1]["duration"].as_f64().unwrap() - exp_out_dur).abs() < 1e-6);
                assert_eq!(anims[1]["easing"], exp_out_ease);
                // After asserting exact P1 music fades, drop animations from both sides to verify
                // all remaining fields of every op still match the frozen fixture verbatim.
                music_op["animations"] = Value::Null;
            };
            check_and_strip_p1_ops(&mut native_cmp["ops"], false);
            check_and_strip_p1_ops(&mut native_cmp["suffixed"], true);
            for (key, name) in [("ops", "music"), ("suffixed", "music-v2")] {
                if let Some(m) = expected[key].as_array_mut().and_then(|l| {
                    l.iter_mut()
                        .find(|o| o["op"] == "add_layer" && o["name"] == name)
                }) {
                    m["animations"] = Value::Null;
                }
            }
            assert_json_approx_eq(&native_cmp, &expected, 1e-9, &format!("edit[{index}]")).unwrap();
        } else if index == 6 {
            // P1 retires blur-fill default fallback, so shot-4 and shot-5 are single full-frame
            // fill add_layer ops (7 total ops) instead of blur + clip + group_layers (15 ops).
            let list = native["ops"].as_array().expect("edit[6] ops");
            assert_eq!(list.len(), 7);
            assert!(list.iter().all(|o| o["op"] != "group_layers"));
            assert!(
                list.iter()
                    .all(|o| !o["name"].as_str().unwrap_or("").ends_with("-blur"))
            );
            for shot_name in ["shot-4", "shot-5"] {
                let s = list
                    .iter()
                    .find(|o| o["op"] == "add_layer" && o["name"] == shot_name)
                    .unwrap_or_else(|| panic!("missing {shot_name}"));
                assert_eq!(s["properties"]["x"], -1167.0);
                assert_eq!(s["properties"]["width"], 3413.0);
                assert_eq!(s["properties"]["height"], 1920.0);
                assert!(s["properties"].get("radius").is_none());
            }
            assert_json_approx_eq(&native["cues"], &expected["cues"], 1e-9, "edit[6].cues")
                .unwrap();
            assert_json_approx_eq(
                &native["suffixCues"],
                &expected["suffixCues"],
                1e-9,
                "edit[6].suffixCues",
            )
            .unwrap();
            assert_json_approx_eq(
                &native["cardLines"],
                &expected["cardLines"],
                1e-9,
                "edit[6].cardLines",
            )
            .unwrap();
        } else {
            assert_json_approx_eq(&native, &expected, 1e-9, &format!("edit[{index}]")).unwrap();
        }
    }
    for name in [
        "move:caption-words",
        "move:rgb-split-hit",
        "move:push-through-type",
        "recipe:headline-reveal",
        "recipe:logo-sting",
        "song_move:",
        "add_layer:sound-",
        "duck_audio:",
    ] {
        assert!(
            kinds.iter().any(|kind| kind.starts_with(name)),
            "the cases reach {name}: {kinds:?}"
        );
    }
    let native_brands: Vec<Value> = brands
        .iter()
        .map(|b| {
            treatments::footage_brand(
                b[0].as_str().unwrap(),
                b[1].as_f64().unwrap(),
                b[2].as_bool().unwrap(),
            )
        })
        .collect();
    assert_json_approx_eq(&json!(native_brands), &js["brands"], 1e-9, "brands").unwrap();
    let native_named: Vec<Value> = words
        .as_array()
        .unwrap()
        .iter()
        .map(|w| json!(treatments::treatment_named(Some(w))))
        .collect();
    assert_json_approx_eq(&json!(native_named), &js["named"], 1e-9, "named").unwrap();
    let native_picks: Vec<Value> = picks
        .as_array()
        .unwrap()
        .iter()
        .map(|p| json!(treatments::treatment_from_pick(Some(p))))
        .collect();
    assert_json_approx_eq(&json!(native_picks), &js["picks"], 1e-9, "picks").unwrap();
    let native_guesses: Vec<Value> = guesses
        .as_array()
        .unwrap()
        .iter()
        .map(|g| {
            json!(treatments::guess_treatment(
                g["speechShare"].as_f64().unwrap_or(0.0),
                g["bpm"].as_f64(),
                g.get("deck"),
                g["seed"].as_f64().unwrap_or(1.0)
            ))
        })
        .collect();
    assert_json_approx_eq(&json!(native_guesses), &js["guesses"], 1e-9, "guesses").unwrap();
    assert_json_approx_eq(
        &json!(treatments::kino_pair_families()),
        &js["pairs"],
        1e-9,
        "pairs",
    )
    .unwrap();
    // Commit 57932f0e retired Bricolage Grotesque from KIND_FACES (replaced with Instrument Sans
    // and Familjen Grotesk), so compare the active own-family set and updated music caption pair.
    let mut own = treatments::kino_own_families();
    own.sort_unstable();
    let mut expected_own: Vec<&str> = js["own"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .filter(|family| *family != "Bricolage Grotesque")
        .collect();
    expected_own.sort_unstable();
    assert_eq!(own, expected_own, "own families");
    let native_kinds: Vec<Value> = KIND_WORDS
        .iter()
        .map(|w| json!(kino_blocks::edit_kind(w)))
        .collect();
    assert_json_approx_eq(&json!(native_kinds), &js["kinds"], 1e-9, "kinds").unwrap();
    let native_faces: Vec<Value> = KIND_CASES
        .iter()
        .map(|[kind, id]| match kino_blocks::kind_faces(kind, id) {
            Some((entry, pair)) => json!({"kind": entry.kind, "about": entry.about,
                "display": pair.display, "caption": pair.caption, "why": pair.why}),
            None => Value::Null,
        })
        .collect();
    let mut expected_faces = js["faces"].clone();
    if let Some(music) = expected_faces
        .as_array_mut()
        .and_then(|arr| arr.first_mut())
        .and_then(Value::as_object_mut)
    {
        music.insert(
            "caption".to_string(),
            json!({ "family": "Instrument Sans", "weight": 700 }),
        );
        music.insert(
            "why".to_string(),
            json!("tall compressed black caps for one word a beat, a crisp geometric grotesk for lines"),
        );
    }
    assert_json_approx_eq(&json!(native_faces), &expected_faces, 1e-9, "faces").unwrap();
    let names = json!({
        "cardNames": kino_blocks::footage_plan::cards::CARD_NAMES,
        "paceNames": kino_blocks::footage_plan::pace::PACE_NAMES,
    });
    for key in ["cardNames", "paceNames"] {
        assert_json_approx_eq(&names[key], &js[key], 1e-9, key).unwrap();
    }
}

/// A scene of `width` x `height`, 10 s, with these layers.
fn frame_scene(width: f64, height: f64, layers: Vec<Value>) -> Value {
    json!({"id": "s1", "width": width, "height": height, "duration": 10, "layers": layers})
}

fn video(id: &str, extra: Value) -> Value {
    let mut layer = json!({"id": id, "name": format!("{id} clip"), "type": "video", "src": format!("/media/{id}.mp4"),
                           "x": 100, "y": 80, "width": 640, "height": 360});
    for (key, value) in extra.as_object().cloned().unwrap_or_default() {
        layer[key] = value;
    }
    layer
}

fn face_samples(bx: [f64; 4]) -> Value {
    json!(
        (0..20)
            .map(|i| json!({"t": i as f64 * 0.5, "faces": [bx]}))
            .collect::<Vec<_>>()
    )
}

#[test]
fn frame_shot_and_burned_marks_match_the_original() {
    use kino_blocks::footage_plan::burned::{LayerBox, SIDES, crop_past, mark_span, mark_ways};
    use kino_blocks::footage_plan::layout::{
        Rect, crop_past_marks, frame_shot, mark_holds_salient, subjects_seen,
    };
    let corner = json!([{"where": "top-left", "box": [0.02, 0.03, 0.15, 0.06]}]);
    let middle = json!([{"where": "middle", "box": [0.48, 0.5, 0.1, 0.05]}]);
    let fade = json!([
        {"id": "a1", "type": "fade", "start": 0, "duration": 0.5, "from": {"opacity": 0, "x": 40}, "to": {"opacity": 1}},
        {"id": "a2", "type": "move", "start": 1, "duration": 1, "from": {"x": 0}, "to": {"x": 200, "scaleX": 1.2}},
    ]);
    let mark = |boxes: Value| json!({"src": "/media/v.mp4", "boxes": boxes});
    let saliency = json!((0..20).map(|i| json!({"t": i as f64 * 0.5, "faces": [], "subjects": [{"box": [0.3, 0.2, 0.3, 0.4], "kind": "saliency"}]})).collect::<Vec<_>>());
    let shots = json!([
        // Same shape, nothing measured: a plain fill.
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({}))]), "layer": "v", "size": {"width": 1920, "height": 1080}},
        // A portrait file in a landscape scene: a card over its blurred copy, fades kept, moves left out.
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({"animations": fade, "radius": 12, "volume": 0.8}))]), "layer": "v",
         "size": {"width": 1080, "height": 1920}, "taken": ["v-blur", "v-blur-2"]},
        // A marked subject that fits the crop: a fill on the mark in a portrait scene.
        {"scene": frame_scene(1080.0, 1920.0, vec![video("v", json!({"subjectBoxes": mark(json!([{"at": 2, "box": [40, 30, 10, 15]}]))}))]),
         "layer": "v", "size": {"width": 1920, "height": 1080}},
        // A mark inside a saliency box (a mouth in a face): widened to hold both.
        {"scene": frame_scene(1080.0, 1920.0, vec![video("v", json!({"subjectBoxes": mark(json!([{"at": 2, "box": [40, 30, 5, 5]}]))}))]),
         "layer": "v", "size": {"width": 1920, "height": 1080}, "samples": saliency},
        // ... unless the mark names a part (a deliberate part crop).
        {"scene": frame_scene(1080.0, 1920.0, vec![video("v", json!({"subjectBoxes": mark(json!([{"at": 2, "box": [40, 30, 5, 5], "part": "eyes"}]))}))]),
         "layer": "v", "size": {"width": 1920, "height": 1080}, "samples": saliency},
        // Saliency alone, no face, no mark.
        {"scene": frame_scene(1080.0, 1920.0, vec![video("v", json!({}))]), "layer": "v", "size": {"width": 1920, "height": 1080}, "samples": saliency},
        // A face, and a mark burned into the top-left corner: cropped past it.
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({}))]), "layer": "v", "size": {"width": 1920, "height": 1080},
         "samples": face_samples([0.45, 0.35, 0.1, 0.2]), "marks": corner},
        // A face near that corner: the crop would cut it, so it stays.
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({}))]), "layer": "v", "size": {"width": 1920, "height": 1080},
         "samples": face_samples([0.0, 0.0, 0.2, 0.3]), "marks": corner},
        // A mark mid-frame: no crop takes it out.
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({}))]), "layer": "v", "size": {"width": 1920, "height": 1080}, "marks": middle},
        // A lower zoom limit.
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({}))]), "layer": "v", "size": {"width": 1920, "height": 1080},
         "marks": corner, "zoomMost": 1.05},
        // A trimmed layer: only the marks in the stretch it plays count.
        {"scene": frame_scene(1080.0, 1920.0, vec![video("v", json!({"mediaStart": 2, "mediaDuration": 3, "mediaOffset": 4,
             "subjectBoxes": mark(json!([{"at": 1, "box": [5, 5, 10, 10]}, {"at": 5, "box": [60, 50, 10, 15]}]))}))]),
         "layer": "v", "size": {"width": 1920, "height": 1080}},
        // The original's refusals.
        {"scene": frame_scene(1920.0, 1080.0, vec![json!({"id": "t", "type": "text", "text": "Hi"})]), "layer": "t", "size": {"width": 10, "height": 10}},
        {"scene": frame_scene(1920.0, 1080.0, vec![json!({"id": "i", "name": "", "type": "image", "src": "/media/i.png"})]), "layer": "i", "size": {"width": 10, "height": 10}},
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({"parentId": "g"}))]), "layer": "v", "size": {"width": 1920, "height": 1080}},
        {"scene": frame_scene(1920.0, 1080.0, vec![video("v", json!({}))]), "layer": "v", "size": {"width": 0, "height": 1080}},
        {"scene": frame_scene(1920.0, 1080.0, vec![video("vb", json!({"src": "/media/v.mp4", "blur": 30, "width": 2150, "height": 1210})), video("v", json!({}))]),
         "layer": "v", "size": {"width": 1080, "height": 1920}},
    ]);
    let file = json!({"width": 1920, "height": 1080});
    let crops = json!([
        [corner, {"width": 1920, "height": 1080}, file, {}],
        [corner, {"width": 1080, "height": 1920}, file, {}],
        [corner, {"width": 1080, "height": 1920}, file, {"sides": ["left", "right"]}],
        [[{"box": [0.02, 0.03, 0.15, 0.06]}, {"box": [0.8, 0.9, 0.15, 0.06]}, {"box": [0.1]}], {"width": 1920, "height": 1080}, file, {"center": [0.4, 0.6], "scale": 1.2}],
        [middle, {"width": 1920, "height": 1080}, file, {}],
        [[], {"width": 1920, "height": 1080}, file, {}],
    ]);
    let past = json!([
        [{"x": 0, "y": 0, "width": 1920, "height": 1080}, corner, {"width": 1920, "height": 1080}, file, null, null],
        [{"x": -200, "y": -100, "width": 2400, "height": 1350}, corner, {"width": 1920, "height": 1080}, file, [0.4, 0.3, 0.2, 0.3], 1.3],
        [{"x": -800, "y": 0, "width": 1920, "height": 1080}, corner, {"width": 1080, "height": 1080}, file, null, null],
    ]);
    let holds = json!([
        [[0.4, 0.3, 0.05, 0.05], [0.3, 0.2, 0.3, 0.4]],
        [[0.25, 0.15, 0.4, 0.5], [0.3, 0.2, 0.3, 0.4]],
        [[0.7, 0.7, 0.1, 0.1], [0.3, 0.2, 0.3, 0.4]],
        [[0.2, 0.2, 0.2, 0.2], [0.3, 0.2, 0.3, 0.4]],
    ]);
    let seen = json!([
        [[{"t": 1, "faces": [[0.1, 0.1, 0.1, 0.2], [0.5, 0.2, 0.2, 0.3], [0.9, 0.9, 0.01, 0.01]]}], 0.8, 1.2],
        [saliency, 0, 1],
        [[{"t": 5, "faces": [[0.1, 0.1, 0.1, 0.2]]}], 0, 1],
    ]);
    let spans = json!([[0.02, 0.03, 0.15, 0.06], [-0.001, 0.5, 0.2, 0.1]]);
    let tall = json!({"width": 1080, "height": 1920});
    let wide = json!({"width": 1920, "height": 1080});
    let ways = json!([
        // Shifted across in a tall frame, and a cover over the mark on the layer's box.
        ["Clip \"A\"", corner, tall, file, {"x": -100, "y": 0, "width": 3413, "height": 1920}],
        // No box: only the shift.
        ["v", corner, tall, file, null],
        // A mark mid-frame in a wide frame: the cover only, clipped to the frame.
        ["v", middle, wide, file, {"x": 0, "y": 0, "width": 1920, "height": 1080}],
        // Nothing to offer.
        ["v", middle, wide, file, null],
        ["v", [{"where": "top-left"}], wide, file, {"x": 0, "y": 0, "width": 0, "height": 1080}],
    ]);
    let fixture = read_fixture_json_gz("footage_plan_parity.json.gz");
    let js = &fixture["frame"];
    let pair = |value: &Value| {
        (
            value["width"].as_f64().unwrap_or(0.0),
            value["height"].as_f64().unwrap_or(0.0),
        )
    };
    let mut kinds = Vec::new();
    for (index, entry) in shots.as_array().unwrap().iter().enumerate() {
        let scene = &js["scenes"][index];
        let layer = scene["layers"]
            .as_array()
            .unwrap()
            .iter()
            .find(|layer| layer["id"] == entry["layer"])
            .unwrap();
        let taken: std::collections::HashSet<String> = entry["taken"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|id| id.as_str().map(str::to_string))
            .collect();
        let marks = entry["marks"].as_array().cloned().unwrap_or_default();
        let native = frame_shot(
            scene,
            layer,
            Some(pair(&entry["size"])),
            entry.get("samples").unwrap_or(&json!([])),
            &taken,
            &marks,
            entry["zoomMost"].as_f64().unwrap_or(1.35),
        )
        .unwrap_or_else(|error| json!({"error": error}));
        kinds.push(format!("{}:{}", native["kind"], native["on"]));
        if matches!(index, 1 | 3 | 5) {
            // P1 retires blur-fill as the default fallback in frame_shot: mismatched aspect clips
            // now use full-frame focal cover ("fill", no backdrop card).
            assert_eq!(
                native["kind"], "fill",
                "shot[{index}] should default to fill"
            );
            assert!(
                native["backdrop"].is_null(),
                "shot[{index}] should have no blur backdrop"
            );
            assert_eq!(native["on"], js["shots"][index]["on"]);
            let patch = &native["patch"];
            assert!(patch["width"].as_f64().unwrap() >= entry["scene"]["width"].as_f64().unwrap());
            assert!(
                patch["height"].as_f64().unwrap() >= entry["scene"]["height"].as_f64().unwrap()
            );
        } else {
            assert_json_approx_eq(
                &native,
                &js["shots"][index],
                1e-9,
                &format!("shot[{index}]"),
            )
            .unwrap();
        }
    }
    for reached in [
        "\"mark-salient\"",
        "\"mark\"",
        "\"face\"",
        "\"salient\"",
        "\"fill\"",
    ] {
        assert!(
            kinds.iter().any(|kind| kind.contains(reached)),
            "the cases reach {reached}: {kinds:?}"
        );
    }
    let outs: Vec<&Value> = js["shots"]
        .as_array()
        .unwrap()
        .iter()
        .map(|s| &s["marks"])
        .collect();
    assert!(outs.iter().any(|m| m["out"] == true) && outs.iter().any(|m| m["kept"] == "face"));
    for (index, case) in crops.as_array().unwrap().iter().enumerate() {
        let options = &case[3];
        let center = options["center"].as_array().map_or([0.5, 0.5], |c| {
            [c[0].as_f64().unwrap(), c[1].as_f64().unwrap()]
        });
        let sides: Vec<&str> = options["sides"].as_array().map_or(SIDES.to_vec(), |s| {
            s.iter().filter_map(Value::as_str).collect()
        });
        let native = crop_past(
            case[0].as_array().unwrap(),
            pair(&case[1]),
            pair(&case[2]),
            center,
            options["scale"].as_f64().unwrap_or(0.0),
            &sides,
            1.0 / 24.0,
        )
        .map_or(Value::Null, |fit| fit.to_value());
        assert_json_approx_eq(
            &native,
            &js["crops"][index],
            1e-9,
            &format!("crop[{index}]"),
        )
        .unwrap();
    }
    for (index, case) in past.as_array().unwrap().iter().enumerate() {
        let bx = Rect {
            x: case[0]["x"].as_f64().unwrap(),
            y: case[0]["y"].as_f64().unwrap(),
            width: case[0]["width"].as_f64().unwrap(),
            height: case[0]["height"].as_f64().unwrap(),
        };
        let aim = case[4].as_array().map(|a| {
            let at = |i: usize| a[i].as_f64().unwrap();
            [at(0), at(1), at(2), at(3)]
        });
        let native = crop_past_marks(
            bx,
            case[1].as_array().unwrap(),
            pair(&case[2]),
            pair(&case[3]),
            aim,
            case[5].as_f64().unwrap_or(1.35),
        )
        .unwrap_or(Value::Null);
        assert_json_approx_eq(&native, &js["past"][index], 1e-9, &format!("past[{index}]"))
            .unwrap();
    }
    let four = |value: &Value| {
        let at = |i: usize| value[i].as_f64().unwrap();
        [at(0), at(1), at(2), at(3)]
    };
    for (index, case) in holds.as_array().unwrap().iter().enumerate() {
        assert_eq!(
            json!(mark_holds_salient(four(&case[0]), four(&case[1]))),
            js["holds"][index],
            "holds[{index}]"
        );
    }
    for (index, case) in seen.as_array().unwrap().iter().enumerate() {
        let got = subjects_seen(
            &case[0],
            case[1].as_f64().unwrap(),
            case[2].as_f64().unwrap(),
        );
        let mut native = json!({"face": got.face, "salient": got.salient.map(|s| json!({"box": s.bx, "center": s.center}))});
        if let Some(face_box) = got.face_box {
            native["faceBox"] = json!(face_box);
        }
        assert_json_approx_eq(&native, &js["seen"][index], 1e-9, &format!("seen[{index}]"))
            .unwrap();
    }
    for (index, case) in spans.as_array().unwrap().iter().enumerate() {
        assert_eq!(
            json!(mark_span(four(case))),
            js["spans"][index],
            "span[{index}]"
        );
    }
    for (index, case) in ways.as_array().unwrap().iter().enumerate() {
        let bx = case[4].is_object().then(|| LayerBox {
            x: case[4]["x"].as_f64().unwrap(),
            y: case[4]["y"].as_f64().unwrap(),
            width: case[4]["width"].as_f64().unwrap(),
            height: case[4]["height"].as_f64().unwrap(),
        });
        let native = mark_ways(
            case[0].as_str().unwrap(),
            case[1].as_array().unwrap(),
            pair(&case[2]),
            pair(&case[3]),
            bx,
        );
        assert_eq!(json!(native), js["ways"][index], "ways[{index}]");
    }
    let first = js["ways"][0].as_str().unwrap_or("");
    assert!(
        first.contains("shift the crop") && first.contains("a soft cover"),
        "{first}"
    );
}

#[test]
fn burned_text_and_face_parts_match_the_original() {
    use kino_blocks::footage_plan::burned::{CropFit, subject_lost};
    use kino_blocks::footage_plan::burned_text::{
        SHIFT_MOST, burned_text_facts, clean_shift, subtitle_ranges,
    };
    use kino_blocks::footage_plan::face_parts::{FACE_REACH, face_part_point, pick_face};
    // Six frames read half a second apart: a corner logo, a ticking counter, a sign mid-picture,
    // subtitles that change with the speech, stroke texture low in the middle, lines too small or
    // wordless, accents and a script without Latin vowels.
    let frames: Vec<Value> = (0..6)
        .map(|i| {
            let t = f64::from(i) * 0.5;
            let jitter = f64::from(i % 2) * 0.004;
            let mut lines = vec![
                json!({"box": [0.02 + jitter, 0.03, 0.12, 0.05], "s": "CNN.com"}),
                json!({"box": [0.7, 0.02, 0.2, 0.04], "s": format!("Rendering frame {} of 432", 8 + i)}),
                json!({"box": [0.45, 0.4, 0.1, 0.05], "s": "STOP"}),
                json!({"box": [0.4, 0.5, 0.2, 0.005], "s": "tiny words here"}),
                json!({"box": [0.1, 0.5, 0.1, 0.05], "s": "|||"}),
                json!({"box": [0.1, 0.6, 0.1], "s": "short box"}),
                json!({"box": [0.05, 0.92, 0.08, 0.04], "s": 2024}),
                json!({"box": [0.6, 0.6, 0.2, 0.05], "s": "Café Ünïcode ñ Tirnelini Iill"}),
                json!({"box": [0.6, 0.3, 0.2, 0.05], "s": "Привет мир"}),
            ];
            if i < 3 {
                lines.push(json!({"box": [0.3, 0.84, 0.4, 0.06], "s": "  Hello there, friend!  "}));
            } else if i < 5 {
                lines.push(json!({"box": [0.35, 0.85, 0.3, 0.05], "s": "I'll go now"}));
                lines.push(json!({"box": [0.4, 0.92, 0.2, 0.04], "s": "Iill 11111"}));
            }
            json!({"t": t, "lines": lines})
        })
        .chain([json!({"t": 3.0}), json!({"t": 3.5, "lines": []})])
        .collect();
    let low = |words: &str, from: Value, to: f64| json!({"from": from, "to": to, "box": [0.3, 0.8, 0.4, 0.1], "words": words});
    let burned = json!([
        {"step": 0.5, "subtitles": [
            low("Hello there", json!(1), 2.0), low("Next line", json!(2.2), 3.0),
            {"from": 3.1, "to": 3.4, "box": [0.25, 0.82, 0.5, 0.08], "words": "And more"},
            low("Iill 11111", json!(5), 6.0), low("Fine 10:42", json!(7), 8.0),
            low("Later 16", json!("9"), 9.5), {"from": 9, "to": 10, "words": "no box here"},
            low("Back", json!(0.05), 0.1),
        ]},
        {"step": "0.1", "subtitles": [low("Hi you", json!(1), 1.0), low("Hi you", json!(1.3), 1.4)]},
        {},
    ]);
    let shifts = json!([
        [1.5, 2.5, [0, 20], null],
        [0.1, 0.9, null, null],
        [3.5, 4.5, [3.4, 4.6], null],
        [10, 11, null, null],
        [2.1, 2.3, null, 0.2],
        [6.5, 7.2, [0, 9], null],
    ]);
    let fit = json!({"x": -420, "y": 0, "width": 3413, "height": 1920});
    let tall = json!({"width": 1080, "height": 1920});
    let lost = json!([
        [fit, tall, [0.45, 0.3, 0.1, 0.2]],
        [fit, tall, [0.0, 0.0, 0.2, 0.3]],
        [fit, tall, [0.1]],
        [fit, tall, [0.5, 0.5, 0, 0.1]],
        [null, tall, [0.4, 0.3, 0.1, 0.1]],
        [fit, tall, [0.9, 0.1, 0.1, 0.2]],
    ]);
    let marks = json!([
        {"at": 2, "box": [40, 20, 10, 12]},
        {"at": 2.2, "box": [42, 35, 6, 4], "part": " Mouth "},
        {"at": 2.4, "box": [41, 24, 8, 3], "part": "eyes"},
        {"at": 5, "box": [10, 10, 10, 40]},
        {"at": 5.1, "box": [12, 12, 10, 30], "part": "head"},
        {"at": 9, "box": [10, 10, 10, 40]},
        {"box": [1, 1, 1, 1]},
    ]);
    let samples = json!([
        {"t": 2, "faces": [[0.4, 0.2, 0.1, 0.12], [0.6, 0.2, 0.15, 0.2], [0.1, 0.1, 0.02, 0.02]]},
        {"t": 7, "subjects": [{"box": [0.2, 0.2, 0.3, 0.3], "kind": "saliency"}, {"box": [0.5, 0.2, 0.1, 0.1], "kind": "face"}]},
        {"t": 7.2, "faces": [[0.1, 0.1, 0.3, 0.3]]},
        {"t": 11, "faces": [[0.01, 0.01, 0.05, 0.05]]},
        {"t": 11.2, "faces": [[0.3, 0.3, 0.2, 0.2]]},
        {"t": "12", "faces": [[0.3, 0.3, 0.2, 0.2]]},
    ]);
    let size = json!({"width": 1920, "height": 1080});
    let pick = |time: f64, on: &str, with_size: bool| {
        let mut options = json!({"marks": marks, "samples": samples, "sourceTime": time, "on": on});
        if with_size {
            options["size"] = size.clone();
        }
        options
    };
    let faces = json!([
        pick(2.0, "mouth", true),
        pick(2.0, "between-eyes", true),
        pick(2.0, "face", true),
        pick(2.0, "above-head", true),
        pick(5.0, "eyes", true),
        pick(5.0, "eyes", false),
        pick(9.0, "eyes", true),
        pick(9.0, "eyes", false),
        pick(7.0, "mouth", true),
        pick(11.1, "face", true),
        pick(12.0, "face", true),
        pick(30.0, "face", true),
    ]);
    let found = |how: &str| json!({"box": [40, 20, 10, 12], "how": how, "at": 2});
    let points = json!([
        [found("part"), "mouth", null], [found("head"), "mouth", null], [found("detected"), "eyes", null],
        [found("head"), "above-head", {"offset": [10, -20]}], [found("detected"), "between-eyes", {"offset": [5, 5]}],
        [found("head"), "face", {"shares": {"face": [0.4, 0.7]}}], [found("head"), "chin", null],
        [found("head"), "mouth", {"shares": {"face": [0.4, 0.7]}}],
    ]);
    let fixture = read_fixture_json_gz("footage_plan_parity.json.gz");
    let js = &fixture["burned_text"];

    let facts = burned_text_facts(&json!(frames));
    assert_json_approx_eq(&facts, &js["facts"], 1e-9, "facts").unwrap();
    let marks_found = js["facts"]["marks"].as_array().map_or(0, Vec::len);
    let stretches = js["facts"]["subtitles"].as_array().map_or(0, Vec::len);
    assert!(
        marks_found >= 1 && stretches >= 2,
        "the frames reach a mark and two subtitles: {}",
        js["facts"]
    );
    let lines: Vec<&Value> = js["facts"]["words"]
        .as_array()
        .unwrap()
        .iter()
        .flat_map(|frame| frame["lines"].as_array().unwrap())
        .collect();
    assert!(
        lines.iter().any(|line| line[5] == 0)
            && lines.iter().any(|line| line[5] == 1)
            && lines.iter().any(|line| line.as_array().unwrap().len() == 7),
        "the lines reach texture, words and a tick key"
    );
    let mut cases: Vec<Value> = burned.as_array().unwrap().clone();
    cases.push(facts);
    let ranges: Vec<Vec<Value>> = cases.iter().map(subtitle_ranges).collect();
    for (index, native) in ranges.iter().enumerate() {
        assert_json_approx_eq(
            &json!(native),
            &js["ranges"][index],
            1e-9,
            &format!("ranges[{index}]"),
        )
        .unwrap();
    }
    for (index, case) in shifts.as_array().unwrap().iter().enumerate() {
        let bounds = case[2].as_array().map_or((0.0, f64::INFINITY), |b| {
            (b[0].as_f64().unwrap(), b[1].as_f64().unwrap())
        });
        let native = clean_shift(
            &ranges[0],
            case[0].as_f64().unwrap(),
            case[1].as_f64().unwrap(),
            bounds,
            case[3].as_f64().unwrap_or(SHIFT_MOST),
        );
        assert_json_approx_eq(
            &json!(native),
            &js["shifts"][index],
            1e-9,
            &format!("shift[{index}]"),
        )
        .unwrap();
    }
    for (index, case) in lost.as_array().unwrap().iter().enumerate() {
        let fit = case[0].is_object().then(|| CropFit {
            x: case[0]["x"].as_f64().unwrap(),
            y: case[0]["y"].as_f64().unwrap(),
            width: case[0]["width"].as_f64().unwrap(),
            height: case[0]["height"].as_f64().unwrap(),
            cut: [0.0; 4],
            zoom: 1.0,
        });
        let frame = (
            case[1]["width"].as_f64().unwrap(),
            case[1]["height"].as_f64().unwrap(),
        );
        let native = subject_lost(fit.as_ref(), frame, &case[2]);
        assert_json_approx_eq(
            &json!(native),
            &js["lost"][index],
            1e-9,
            &format!("lost[{index}]"),
        )
        .unwrap();
    }
    for (index, options) in faces.as_array().unwrap().iter().enumerate() {
        let size = options
            .get("size")
            .map(|s| (s["width"].as_f64().unwrap(), s["height"].as_f64().unwrap()));
        let native = pick_face(
            &options["marks"],
            &options["samples"],
            options["sourceTime"].as_f64().unwrap(),
            options["on"].as_str().unwrap(),
            size,
            FACE_REACH,
        );
        assert_json_approx_eq(
            &json!(native),
            &js["faces"][index],
            1e-9,
            &format!("face[{index}]"),
        )
        .unwrap();
    }
    let hows: Vec<&Value> = js["faces"]
        .as_array()
        .unwrap()
        .iter()
        .map(|f| &f["how"])
        .collect();
    for how in ["part", "head", "detected"] {
        assert!(hows.iter().any(|h| *h == how), "the cases reach {how}");
    }
    for (index, case) in points.as_array().unwrap().iter().enumerate() {
        let options = &case[2];
        let offset = options["offset"]
            .as_array()
            .map(|o| [o[0].as_f64().unwrap(), o[1].as_f64().unwrap()]);
        let native = face_part_point(
            &case[0],
            case[1].as_str().unwrap(),
            offset,
            options.get("shares"),
        );
        assert_json_approx_eq(
            &json!(native),
            &js["points"][index],
            1e-9,
            &format!("point[{index}]"),
        )
        .unwrap();
    }
}

#[test]
fn cue_shows_match_the_original() {
    use kino_blocks::footage_plan::cue_shows::{CueSpan, cue_shows};
    let span = |at: f64, end: f64, file: Option<&str>, start: f64, speed: f64| {
        json!({"at": at, "end": end, "label": format!("shot at {at}"), "name": file.map(|f| format!("{f}.mp4")),
            "file": file, "in": start, "speed": speed, "still": false, "tags": null})
    };
    let mut spans = vec![
        span(0.0, 2.0, Some("a"), 1.0, 1.0),
        span(2.0, 3.0, Some("b"), 0.0, 1.0),
        span(3.0, 5.0, Some("a"), 2.0, 1.0),
        span(5.0, 6.0, Some("a"), 3.5, 1.0),
        span(6.0, 8.0, Some("a"), 9.0, -1.0),
        span(8.0, 9.0, None, 0.0, 1.0),
        span(9.0, 12.0, Some("c"), 0.0, 1.0),
        span(14.0, 15.0, Some("a"), 9.5, 1.0),
        span(15.0, 16.0, Some("a"), 0.5, 2.0),
        span(16.0, 17.0, Some("a"), 0.2, 1.0),
    ];
    spans.push(json!({"at": 12.0, "end": 13.0, "label": "pic", "name": "p.png", "file": "p", "in": 0, "speed": 1, "still": true, "tags": {"light": 200, "size": 10, "face": false}}));
    spans.push(json!({"at": 13.0, "end": 14.0, "label": "pic again", "name": "p.png", "file": "p", "in": 0, "speed": 1, "still": true, "tags": null}));
    spans[0]["tags"] = json!({"light": 80, "size": 40, "face": true});
    spans[1]["tags"] = json!({"light": 120, "face": null});
    let cues = json!([
        [3.0, "section start"],
        [5.0, "drop"],
        [6.0, "section start"],
        [7.5, "section start"],
        [8.5, "section start"],
        [13.0, "verse"],
    ]);
    let story = json!([
        [5.05, "payoff beat"],
        [9.5, "longest shot (3 s)"],
        [13.0, "still"],
        [14.0, "late"],
        [15.0, "later still"],
        [16.0, "later"],
        [18.0, "past the end"]
    ]);
    let pool = json!([
        {"label": "scan 1", "tags": {"light": 30, "size": 90, "face": false}},
        {"label": "scan 2", "tags": {"light": 120}},
        {"label": "scan 3", "tags": {}},
        {"label": "scan 4"},
        {"label": "scan 5", "tags": {"face": true, "size": 5}},
        {"label": "scan 6", "tags": {"size": 60, "face": false}},
    ]);
    let pair = |list: &Value| -> Vec<(f64, String)> {
        list.as_array()
            .unwrap()
            .iter()
            .map(|cue| {
                (
                    cue[0].as_f64().unwrap(),
                    cue[1].as_str().unwrap().to_string(),
                )
            })
            .collect()
    };
    let cases = [
        (
            json!(spans),
            cues.clone(),
            story.clone(),
            17.0,
            pool.clone(),
        ),
        (json!(spans), cues.clone(), json!([]), 0.0, json!([])),
        (
            json!(spans[..3]),
            json!([[2.5, "drop"]]),
            json!([[1.0, "payoff"]]),
            3.0,
            pool,
        ),
        (json!([]), json!([[1.0, "drop"]]), json!([]), 4.0, json!([])),
    ];
    let fixture = read_fixture_json_gz("footage_plan_parity.json.gz");
    let js = &fixture["cue_shows"];
    for (index, (list, cues, story, seconds, pool)) in cases.iter().enumerate() {
        let native: Vec<CueSpan<'_>> = list
            .as_array()
            .unwrap()
            .iter()
            .map(|span| {
                let (at, start, speed) = (
                    span["at"].as_f64().unwrap(),
                    span["in"].as_f64().unwrap(),
                    span["speed"].as_f64().unwrap(),
                );
                let still = span["still"].as_bool().unwrap();
                CueSpan {
                    at,
                    end: span["end"].as_f64().unwrap(),
                    label: span["label"].as_str().unwrap().to_string(),
                    name: span["name"].as_str().map(str::to_string),
                    file: span["file"].as_str().map(str::to_string),
                    file_at: if still {
                        Box::new(|_| 0.0)
                    } else {
                        Box::new(move |time| start + (time - at) * speed)
                    },
                    still,
                    tags: Some(span["tags"].clone()).filter(|tags| !tags.is_null()),
                }
            })
            .collect();
        let facts = cue_shows(
            &native,
            &pair(cues),
            &pair(story),
            *seconds,
            pool.as_array().unwrap(),
        );
        assert_json_approx_eq(
            &facts.to_value(),
            &js[index],
            1e-9,
            &format!("cues[{index}]"),
        )
        .unwrap();
    }
    // The cases reach a repeat, a continuation, a still seen again, a cue on no shot, fresh scans
    // and a take.
    let rows = js[0]["cues"].as_array().unwrap();
    assert!(
        rows.iter().any(|row| row["shared"].as_f64() > Some(0.0)),
        "{}",
        js[0]
    );
    assert!(rows.iter().any(|row| row["near"].is_number()), "{}", js[0]);
    assert!(
        rows.iter()
            .any(|row| row["still"] == true && !row["seenAt"].as_array().unwrap().is_empty())
    );
    assert!(rows.iter().any(|row| row["shot"].is_null()));
    assert!(
        rows.iter()
            .any(|row| row["fresh"].as_array().unwrap().len() == 3)
    );
    assert!(!js[0]["takes"].as_array().unwrap().is_empty());
}

#[test]
fn footage_plans_match_the_original() {
    let plans = cases();
    let paces = paces();
    let fixture = read_fixture_json_gz("footage_plan_parity.json.gz");
    let js = &fixture["plans_and_paces"];
    for (index, input) in plans.iter().enumerate() {
        let native = plan_edit(input).unwrap_or_else(|error| json!({"error": error}));
        let expected = &js["plans"][index];
        let shots = expected["shots"].as_array().map_or(0, Vec::len);
        assert_eq!(
            shots == 0,
            index == plans.len() - 1,
            "every case but the last plans shots"
        );
        if index == 6 {
            // P1 retires blur-fill as the default fallback in plan_edit: plain clip shots 3 and 4
            // now use full-frame cover ("fill", radius 0, no backdrop/loose) and single-layer
            // "drift" camera instead of two-layer "parallax".
            let mut native_cmp = native.clone();
            let expected_cmp = expected.clone();
            for shot_idx in [3usize, 4] {
                let layout = &native_cmp["shots"][shot_idx]["layout"];
                assert_eq!(layout["kind"], "fill");
                assert_eq!(layout["radius"], 0.0);
                assert!(layout.get("backdrop").is_none());
                assert!(layout.get("loose").is_none());
                native_cmp["shots"][shot_idx]["layout"] =
                    expected_cmp["shots"][shot_idx]["layout"].clone();
            }
            assert_eq!(native_cmp["shots"][4]["camera"]["kind"], "drift");
            native_cmp["shots"][4]["camera"]["kind"] =
                expected_cmp["shots"][4]["camera"]["kind"].clone();
            for w_idx in [5usize, 6] {
                let w = native_cmp["words"][w_idx].as_str().unwrap();
                assert!(
                    w.contains("plain.mp4") && w.contains("(fill,"),
                    "unexpected words[{w_idx}]: {w}"
                );
            }
            native_cmp["words"] = expected_cmp["words"].clone();
            assert_json_approx_eq(&native_cmp, &expected_cmp, 1e-9, "plan[6]").unwrap();
        } else {
            assert_json_approx_eq(&native, expected, 1e-9, &format!("plan[{index}]")).unwrap();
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
    // In the tall frame, all clips (mark, scan, and plain) now use full-frame fill.
    let tall_native = plan_edit(&plans[6]).expect("plan[6]");
    let tall = &tall_native["shots"];
    let kind_of = |clip: &str| {
        let shots = tall.as_array().into_iter().flatten();
        let kinds: Vec<&Value> = shots
            .filter(|shot| shot["clip"] == clip)
            .map(|shot| &shot["layout"]["kind"])
            .collect();
        kinds
    };
    assert!(
        kind_of("mark")
            .iter()
            .chain(&kind_of("scan"))
            .chain(&kind_of("plain"))
            .all(|k| *k == "fill")
            && !kind_of("mark").is_empty()
            && !kind_of("scan").is_empty()
            && !kind_of("plain").is_empty(),
        "{tall:#}"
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
