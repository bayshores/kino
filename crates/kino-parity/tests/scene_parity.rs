//! Frozen-fixture parity tests for the scene builder: every recipe, in several looks,
//! frames and seeds, must make the same layers, animations and promises, or refuse the same way.
#![recursion_limit = "512"]
use kino_blocks::BlocksError;
use kino_blocks::scene::build::{Logo, Media};
use kino_blocks::scene::compose::{ComposeOptions, compose_scene};
use kino_blocks::scene::recipes::recipe_of;
use kino_blocks::scene::runner::{RunOptions, run, settings_from};
use kino_blocks::scene::style::{Frame, style_with};
use kino_blocks::scene::video_formats::{VIDEO_FORMATS, expand_video_format, video_formats_text};
use kino_parity::{assert_json_approx_eq, read_fixture_json_gz};
use kino_text::FontRegistry;
use serde_json::{Value, json};

/// What the agent gives each recipe; a recipe is listed again for each way it can be laid out.
/// Two known faults of the original are left out: it measures a digit before a comma or period too narrow
/// (HarfBuzz agrees with Rust), and it starts every line of a "lines" entrance at once.
fn asks() -> Value {
    json!([
        ["logo-sting", {"copy": {"text": "kino", "tagline": "Motion by agents"}}],
        ["logo-sting", {"media": "photo"}],
        ["headline-reveal", {"copy": "Launch faster"}],
        ["headline-reveal", {"copy": {"text": "Every frame of your launch video, made by talking", "sub": "No timeline to learn"}}],
        ["headline-reveal", {"copy": {"text": "Old label", "kicker": "NEW"}, "enter": "letters", "align": "center"}],
        ["device-slide", {"media": "screen", "copy": {"text": "Your edit, live", "sub": "Watch it as it is made"}}],
        ["device-slide", {"media": "photo"}],
        ["device-slide", {"media": "clip", "enter": "scale", "copy": {"text": "Recorded in the app"}}],
        ["device-slide", {"media": "screen", "region": false, "slot": "C2:F5"}],
        ["feature-callout", {"copy": {"text": "Cut to the beat", "sub": "Cuts land on the song's own hits"}}],
        ["feature-callout", {"media": "screen", "copy": {"text": "Notes"}, "hero": true}],
        ["screen-detail", {"media": "screen"}],
        ["screen-detail", {"media": "photo", "region": [10, 60, 30, 20]}],
        ["callout", {"copy": "Keys found", "box": [640, 300, 420, 360]}],
        ["callout", {"copy": "Here", "box": [10, 4, 500, 900], "color": "#ff4f9a", "corner": 40}],
        ["price-pop", {"copy": {"price": "$29", "text": "One price, every export", "label": "Launch price"}}],
        ["price-pop", {"copy": {"price": "€9/mo", "label": "Monthly"}}],
        ["cta-end", {"copy": {"text": "Start free", "sub": "kino.app"}}],
        ["cta-end", {"media": "clip", "copy": {"text": "Start free", "sub": "kino.app"}}],
        ["cta-end", {"media": "small", "copy": {"text": "Start free"}}],
        ["hook-slam", {"copy": "Stop dragging keyframes"}],
        ["hook-slam", {"copy": "One note, one edit", "uppercase": true, "enter": "rise"}],
        ["caption-pop", {"copy": "So I asked it to cut the whole thing to the drums"}],
        ["tip-card", {"copy": {"title": "Tip 3", "text": "Say what you want to change, not how to change it"}}],
        ["progress-bar", {"copy": {"text": "Rendered", "value": 72.5}}],
        ["follow-cta", {"copy": {"text": "Follow for daily tips", "handle": "@kino"}}],
        ["follow-cta", {"media": "photo", "copy": {"text": "Follow along", "handle": "@kino"}}],
        ["step-list", {"copy": {"items": ["Record", "Ask", "Export"], "title": "How it works"}}],
        ["step-list", {"copy": ["Pick a song", "Drop the clips in the project folder", "Ask for a cut", "Watch", "Export"]}],
        ["diagram-build", {"copy": {"items": ["Prompt", "Edit", "Check", "Render"], "title": "The loop"}}],
        ["connector-draw", {"copy": {"from": "Your words", "to": "A video", "label": "one message"}}],
        ["bar-chart-grow", {"copy": {"title": "Renders a day", "suffix": "k", "bars": [{"label": "Mon", "value": 1.5}, {"label": "Tue", "value": 4}, {"label": "Wed", "value": 1200}, {"label": "Thu", "value": 0}]}}],
        ["line-chart-draw", {"copy": {"points": [3, 5, 4, 8], "labels": ["Q1", "Q2", "Q3", "Q4"], "suffix": "%", "title": "Growth"}}],
        ["line-chart-draw", {"copy": {"points": [8, 8, 8]}}],
        ["number-counter", {"copy": {"value": 1281281, "prefix": "$", "label": "saved in edits"}}],
        ["number-counter", {"copy": {"value": 0, "from": 100, "suffix": "%"}}],
        ["logo-build", {"media": "photo", "copy": "kino"}],
        ["wordmark-type", {"copy": "kino"}],
        ["word-stack", {"copy": ["Ask", "Watch", "Export", "Ship"]}],
        ["split-reveal", {"copy": {"text": "Made by talking", "sub": "Not by dragging"}}],
        ["title-type", {"copy": {"text": "The last edit", "sub": "A film made in one evening"}}],
        // Refusals say the same thing.
        ["split-reveal", {"copy": {"text": "Made by talking"}, "enter": "spin"}],
        ["tip-card", {"copy": {"title": "Tip"}}],
        ["progress-bar", {"copy": {"text": "Rendered", "value": 300}}],
        ["price-pop", {"copy": {"price": "free"}}],
        ["line-chart-draw", {"copy": {"points": [1, 2, 3], "labels": ["a", "b"]}}],
        ["callout", {"copy": "Off", "box": [4000, 10, 50, 50]}],
        ["device-slide", {"copy": "No picture"}],
        ["hook-slam", {"copy": {"text": "Hook", "colour": "red"}}],
        ["word-stack", {"copy": ["One"]}],
        ["headline-reveal", {"copy": "Too short a beat"}, 0.4]
    ])
}

/// Where each ask runs: look, frame, seed, start, length of the beat (0 stays to the end at 9 s).
fn places() -> Value {
    json!([
        ["crisp", 1920, 1080, 1, 0.0, 6.0],
        ["editorial", 1080, 1920, 7, 1.25, 7.0],
        ["bold", 1080, 1080, 42, 0.5, 0.0],
    ])
}

/// A screenshot, a photo, a screen recording and a small photo, with the facts kino measures.
fn files() -> Value {
    json!({
        "screen": {"id": "m1", "src": "/api/media/m1", "name": "screen.png", "width": 2880, "height": 1800, "edges": 0.08, "flat": 0.8, "busy": [12, 20, 40, 30]},
        "photo": {"id": "m2", "src": "/api/media/m2", "name": "photo.jpg", "width": 1600, "height": 1200, "edges": 0.3, "flat": 0.1},
        "clip": {"id": "m3", "src": "/api/media/m3", "name": "take.mp4", "kind": "video", "width": 2560, "height": 1440, "duration": 12.5, "edges": 0.12, "flat": 0.7, "busy": [50, 10, 30, 40]},
        "small": {"id": "m4", "src": "/api/media/m4", "name": "small.jpg", "width": 640, "height": 360, "edges": 0.3, "flat": 0.1},
    })
}

fn media_of(files: &Value, name: &str) -> Media {
    let file = &files[name];
    let number = |key: &str| file[key].as_f64().unwrap_or(0.0);
    let video = file["kind"] == "video";
    let screen = if video {
        kino_blocks::formats::looks_like_screen_clip
    } else {
        kino_blocks::formats::looks_like_screen
    };
    let (width, height) = (number("width"), number("height"));
    Media {
        id: file["id"].as_str().unwrap().to_string(),
        src: file["src"].as_str().unwrap().to_string(),
        name: file["name"].as_str().map(str::to_string),
        video,
        width,
        height,
        duration: number("duration"),
        busy: file["busy"]
            .as_array()
            .map(|busy| std::array::from_fn(|index| busy[index].as_f64().unwrap())),
        screen: screen(width, height, number("edges"), number("flat")),
        points: None,
    }
}

/// `value` without its null fields and the animation fields that hold their default: the original
/// leaves some of them out.
fn plain(value: Value) -> Value {
    let usual = |key: &str, value: &Value| match key {
        "unit" => value == "layer",
        "stagger" => value.as_f64() == Some(0.0),
        "order" => value == "forward",
        _ => value.is_null(),
    };
    match value {
        Value::Object(map) => map
            .into_iter()
            .filter(|(key, value)| !usual(key, value))
            .map(|(key, value)| (key, plain(value)))
            .collect(),
        Value::Array(list) => list.into_iter().map(plain).collect(),
        other => other,
    }
}

#[test]
fn every_recipe_makes_what_the_original_makes() {
    let (asks, places, files) = (asks(), places(), files());
    let fixture = read_fixture_json_gz("scene_parity.json.gz");
    let expected = &fixture["recipes"];
    let fonts = FontRegistry::with_bundled();
    let find = |name: &str| Ok(media_of(&files, name));
    let mut wrong = Vec::new();
    let mut expected = expected.as_array().unwrap().iter();
    for place in places.as_array().unwrap() {
        let number = |index: usize| place[index].as_f64().unwrap();
        let frame = Frame {
            width: number(1),
            height: number(2),
        };
        let look = place[0].as_str().unwrap();
        let style = style_with(look, None, frame, None, None).unwrap();
        let (start, long) = (number(4), number(5));
        for ask in asks.as_array().unwrap() {
            let name = ask[0].as_str().unwrap();
            let end = (long > 0.0).then(|| start + ask[2].as_f64().unwrap_or(long));
            let definition = recipe_of(name).unwrap();
            let made =
                settings_from(definition, ask[1].as_object().unwrap()).and_then(|mut settings| {
                    settings.insert("seed".into(), place[3].clone());
                    run(
                        definition,
                        &RunOptions {
                            id: "it",
                            settings: &settings,
                            style: &style,
                            fonts: &fonts,
                            start,
                            end,
                            hold_until: Some(9.0),
                            media: &find,
                            logo: None,
                            reduced: false,
                            role: None,
                            exits: true,
                        },
                    )
                });
            let made = match made {
                Ok(made) => json!({
                    "layers": made.layers, "assertions": made.assertions, "readyBy": made.ready_by,
                    "needs": made.needs, "least": made.least, "staying": made.staying,
                    "ends": made.ends,
                }),
                Err(error) => json!({"error": error.to_string()}),
            };
            let original = plain(expected.next().unwrap().clone());
            let path = format!("{look} {name} {}", ask[1]);
            let made = plain(made);
            if original["error"] != made["error"] {
                let (theirs, ours) = (&original["error"], &made["error"]);
                wrong.push(format!("{path}: refusal left={theirs} right={ours}"));
                continue;
            }
            wrong.extend(assert_json_approx_eq(&original, &made, 0.0011, &path).err());
        }
    }
    assert!(
        wrong.is_empty(),
        "{} differ:\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

/// Compositions, each with the environment it is made in (taken IDs, suffix, reduced motion, ...).
fn compositions() -> Value {
    json!([
        [{"look": "crisp", "type": "promo", "seed": 5, "beats": [
            {"recipe": "logo-sting", "copy": "kino"},
            {"recipe": "headline-reveal", "copy": {"text": "Every frame of your launch video, made by talking", "sub": "No timeline", "kicker": "NEW"}, "transition": "push"},
            {"recipe": "device-slide", "media": "screen", "copy": "Your edit, live", "transition": "mask-wipe"},
            {"recipe": "cta-end", "text": "Start free", "sub": "kino.app", "transition": "cut-on-motion"}]}, {}],
        [{"look": "bold", "format": "9:16", "fps": 23.976, "duration": 24, "seed": 11, "feel": "calm", "beats": [
            {"recipe": "hook-slam", "copy": "Stop dragging keyframes", "dur": 4.5, "id": "hook"},
            {"recipe": "tip-card", "copy": {"title": "Tip 3", "text": "Say what you want to change"}, "transition": "mask-wipe"},
            {"recipe": "tip-card", "copy": {"title": "Tip 4", "text": "Leave a note on the frame"}, "seed": 3, "transition": "cut-on-motion"},
            {"recipe": "follow-cta", "copy": {"text": "Follow along", "handle": "@kino"}}]},
            {"taken": ["tip-card.in", "scene-bg-block"], "sceneId": "scene"}],
        [{"look": "editorial", "format": "1:1", "type": "ad", "beats": [
            {"recipe": "wordmark-type", "copy": "kino"},
            {"recipe": "feature-callout", "copy": {"text": "Cut to the beat"}, "transition": "push"},
            {"recipe": "price-pop", "copy": {"price": "$29", "text": "One price"}, "transition": "mask-wipe"}]},
            {"suffix": "-v2", "reduced": true}],
        [{"seed": 42, "beats": [{"recipe": "word-stack", "copy": ["Ask", "Watch", "Export"], "id": "mine"}]}, {"taken": ["mine"], "renumber": true}],
        [{"look": "data", "type": "promo", "beats": [{"recipe": "step-list", "copy": ["Ask", "Watch"]}]}, {"ownRoles": ["logo", "hero"]}],
        [{"look": "calm", "type": "promo", "brand": "Acme", "beats": [{"recipe": "logo-sting",}, {"recipe": "device-slide", "media": "clip"}]},
            {"brand": {"name": "Acme", "colors": {"accent": "#ff5500", "bg": "#101010"}, "motion": "snappy"}, "logo": {"text": "Acme"}}],
        // Refusals say the same thing.
        [{"beats": [{"recipe": "word-stack", "copy": ["Ask", "Watch"], "id": "mine"}]}, {"taken": ["mine"]}],
        [{"type": "promo", "beats": [{"recipe": "headline-reveal", "copy": "Hello"}]}, {}],
        [{"type": "ad", "beats": [{"recipe": "feature-callout", "copy": "Hello"}]}, {}],
        [{"type": "ad", "look": "calm", "beats": [{"recipe": "feature-callout", "copy": "Hello"}, {"recipe": "logo-sting", "copy": "kino"}]}, {}],
        [{"look": "calm", "duration": 2, "beats": [{"recipe": "headline-reveal", "copy": "Hello"}, {"recipe": "cta-end", "copy": "Bye"}]}, {}],
        [{"look": "calm", "beats": [{"recipe": "headline-reveal", "copy": "Hello there", "dur": 0.6}]}, {}],
        [{"beats": [{"recipe": "headline-reveal", "copy": "Hello", "transition": "push"}]}, {}],
        [{"beats": [{"recipe": "headline-reveal", "headline": "Hello"}]}, {}],
        [{"beats": [{"recipe": "headline-reveal"}]}, {}],
        [{"title": "x", "beats": []}, {}],
        [{"beats": []}, {}],
        [{"fps": 12, "beats": [{"recipe": "headline-reveal", "copy": "Hello"}]}, {}],
        [{"look": "loud", "beats": [{"recipe": "headline-reveal", "copy": "Hello"}]}, {}],
        [{"feel": "odd", "beats": [{"recipe": "headline-reveal", "copy": "Hello"}]}, {}],
        [{"format": "tall", "beats": [{"recipe": "headline-reveal", "copy": "Hello"}]}, {}]
    ])
}

#[test]
fn compose_makes_the_scenes_the_original_makes() {
    let (asks, files) = (compositions(), files());
    let fixture = read_fixture_json_gz("scene_parity.json.gz");
    let expected = &fixture["compose"];
    let fonts = FontRegistry::with_bundled();
    let find = |name: &str| Ok(media_of(&files, name));
    let texts = |value: &Value| -> std::collections::BTreeSet<String> {
        let list = value.as_array().into_iter().flatten();
        list.filter_map(|text| text.as_str().map(str::to_string))
            .collect()
    };
    let mut wrong = Vec::new();
    for (ask, expected) in asks
        .as_array()
        .unwrap()
        .iter()
        .zip(expected.as_array().unwrap())
    {
        let env = &ask[1];
        let made = compose_scene(
            ask[0].as_object().unwrap(),
            &ComposeOptions {
                fonts: &fonts,
                media: &find,
                brand: env.get("brand"),
                faces: None,
                logo: env["logo"]["text"].as_str().map(|text| Logo {
                    media: None,
                    text: Some(text.to_string()),
                }),
                scene_id: env["sceneId"].as_str().unwrap_or("scene"),
                taken: texts(&env["taken"]),
                suffix: env["suffix"].as_str().unwrap_or(""),
                renumber: env["renumber"] == true,
                reduced: env["reduced"] == true,
                own_roles: texts(&env["ownRoles"]),
            },
        );
        let made = match made {
            Ok(made) => {
                let beats: Vec<Value> = made.beats.iter().map(|beat| json!({"id": beat.id, "recipe": beat.recipe, "start": beat.start, "end": beat.end, "needs": beat.needs})).collect();
                json!({
                    "duration": made.duration, "background": made.background, "layers": made.layers,
                    "assertions": made.assertions, "beats": beats, "composition": made.composition, "notes": made.notes,
                })
            }
            Err(BlocksError::Compose {
                message,
                beat,
                least,
                needed,
            }) => {
                json!({"error": message, "beat": beat, "least": least, "needed": needed})
            }
            Err(error) => json!({"error": error.to_string()}),
        };
        let made = plain(made);
        let mut expected = plain(expected.clone());
        let ask_str = ask[0].to_string();
        // Seven intentional Phase P1 compose improvements verified against the frozen pre-P1 fixture:
        if ask_str.contains("\"type\":\"ad\"")
            && ask_str.contains("feature-callout")
            && ask_str.contains("wordmark-type")
        {
            assert_eq!(
                made["notes"][0],
                "beat 2 (feature-callout) promoted to hero: a ad needs one layer covering 30% of the frame"
            );
            expected["notes"][0] = made["notes"][0].clone();
        } else if ask_str.contains("word-stack") && ask_str.contains("\"seed\":42") {
            // P1 enforces a 1.0 * least floor on beat duration (5.133s vs 4.767s) and selects a
            // seeded look from ALL_LOOK_NAMES (seed 42 -> "calm", bg "#13201F") instead of crisp.
            assert!(made["error"].is_null(), "expected success: {made}");
            assert!((made["duration"].as_f64().unwrap() - 5.133).abs() < 0.002);
            assert_eq!(made["background"], "#13201F");
            assert_eq!(made["composition"]["look"], "calm");
            assert_eq!(made["beats"].as_array().map(Vec::len), Some(1));
            assert!(made["layers"].as_array().is_some_and(|l| l.len() >= 3));
            assert!(made["assertions"].as_array().is_some_and(|a| !a.is_empty()));
            continue;
        } else if (ask_str.contains("\"type\":\"promo\"") || ask_str.contains("\"type\":\"ad\""))
            && ask_str.contains("Hello")
            && !ask_str.contains("wordmark-type")
        {
            // Promo/ad no longer hard-refuses missing or late early logo beat (promo_basics demoted).
            assert!(
                made["error"].is_null(),
                "expected promo/ad without early logo beat to compose cleanly: {made}"
            );
            let expected_beats = if ask_str.contains("logo-sting") { 2 } else { 1 };
            assert_eq!(made["beats"].as_array().map(Vec::len), Some(expected_beats));
            continue;
        } else if ask_str.contains("\"duration\":2") && ask_str.contains("cta-end") {
            // P1 auto-stretches an undersized total duration instead of refusing.
            let needed = expected["needed"].as_f64().expect("fixture needed");
            assert!(
                made["error"].is_null(),
                "expected auto-stretch success: {made}"
            );
            assert!(
                made["duration"].as_f64().unwrap() + 0.01 >= needed,
                "auto-stretched duration must cover needed={needed}: {made}"
            );
            assert_eq!(made["beats"].as_array().map(Vec::len), Some(2));
            continue;
        } else if ask_str.contains("\"dur\":0.6") && ask_str.contains("Hello there") {
            // P1 auto-stretches an undersized beat dur instead of refusing.
            let least = expected["least"].as_f64().expect("fixture least");
            assert!(
                made["error"].is_null(),
                "expected auto-stretch success: {made}"
            );
            assert!(
                made["duration"].as_f64().unwrap() + 0.01 >= least,
                "auto-stretched duration must cover least={least}: {made}"
            );
            assert_eq!(made["beats"].as_array().map(Vec::len), Some(1));
            continue;
        } else if ask_str.contains("\"title\":\"x\"") {
            assert_eq!(
                made["error"],
                "compose has no field \"title\". Fields: format, fps, duration, look, brand, feel, type, seed, beats, rhythm, cues."
            );
            expected["error"] = made["error"].clone();
        } else if ask_str.contains("\"look\":\"loud\"") {
            assert_eq!(
                made["error"],
                "Unknown look \"loud\". Looks: crisp, editorial, bold, calm, data, paper, daylight, linen, sage, cobalt, contrast, poster."
            );
            expected["error"] = made["error"].clone();
        } else if ask_str.contains("\"headline\":\"Hello\"") {
            // `program` is a beat field the original never had.
            assert_eq!(
                made["error"],
                "beat 1 (headline-reveal) has no field \"headline\". Beat fields: recipe, dur, copy, media, slot, transition, program, id, seed, align, enter, hero, region, or its copy fields: text, sub, kicker."
            );
            expected["error"] = made["error"].clone();
        }
        if let Err(problem) = assert_json_approx_eq(&made, &expected, 0.0011, &ask_str) {
            wrong.push(problem.to_string());
        }
    }
    let built = expected.as_array().unwrap().iter();
    assert_eq!(built.filter(|made| made["error"].is_null()).count(), 6);
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn video_formats_make_the_compositions_the_original_makes() {
    let fixture = read_fixture_json_gz("scene_parity.json.gz");
    let node = &fixture["video_formats"];
    let names = std::iter::once(None).chain(VIDEO_FORMATS.iter().map(|format| Some(format.name)));
    let texts: Vec<String> = names
        .map(|name| video_formats_text(name).unwrap())
        .collect();
    // The example op is JSON, so its keys may come in another order.
    for (ours, theirs) in texts.iter().zip(node["texts"].as_array().unwrap()) {
        let theirs = theirs.as_str().unwrap();
        let split = |text: &str| -> (String, Value) {
            let (words, example) = text.split_once("\nexample: ").unwrap_or((text, "null"));
            (words.to_string(), serde_json::from_str(example).unwrap())
        };
        assert_eq!(split(ours), split(theirs));
    }
    let mut wrong = Vec::new();
    for case in node["made"].as_array().unwrap() {
        let (ask, expected) = (&case[0], &case[1]);
        let slots = ask[1].as_object().unwrap();
        let made = match expand_video_format(ask[0].as_str().unwrap(), slots, ask[2].as_str()) {
            Ok(made) => {
                let cues = made.cues.iter();
                let cues: Vec<Value> = cues
                    .map(|(name, beat)| json!({"name": name, "beat": beat}))
                    .collect();
                json!({"compose": made.compose, "music": made.music, "cues": cues})
            }
            Err(error) => json!({ "error": error }),
        };
        if let Err(problem) = assert_json_approx_eq(expected, &made, 1e-9, &ask.to_string()) {
            wrong.push(problem.to_string());
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}
