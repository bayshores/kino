use std::collections::BTreeMap;

use serde_json::{Value, json};

use super::*;
use crate::types::{CallerContext, ServiceConfig, ToolVerb};

/// Programs with little in common: name, code.
const PROGRAMS: [(&str, &str); 12] = [
    (
        "negative",
        "fn paint(uv: vec2f) -> vec4f { let c = layer(uv); return vec4f(1.0 - c.rgb, c.a); }",
    ),
    (
        "dots",
        "//! param gap 10..80 = 34\nfn paint(uv: vec2f) -> vec4f { let p = uv * size; let g = (floor(p / gap) + 0.5) * gap; let c = layer(g / size); return vec4f(c.rgb, c.a * step(length(p - g), gap * 0.42)); }",
    ),
    (
        "waves",
        "//! param push 0..200 = 70\nfn paint(uv: vec2f) -> vec4f { return layer(uv + vec2f(sin(uv.y * 24.0 + time * 4.0) * push / size.x, 0.0)); }",
    ),
    (
        "paper smoke",
        "//! spill\nfn paint(uv: vec2f) -> vec4f { let n = fbm(uv * 5.0 + vec2f(0.0, time * 0.6)); return vec4f(vec3f(0.9, 0.85, 0.78) * n, smoothstep(0.35, 0.7, n)); }",
    ),
    (
        "outline",
        "//! spill\nfn paint(uv: vec2f) -> vec4f { let e = abs(edge(uv)); return vec4f(0.95, 0.35, 0.2, 1.0 - smoothstep(3.0, 9.0, e)); }",
    ),
    (
        "falling dots",
        "//! dots 9000 ink\nfn scatter(d0: Dot) -> Dot { var d = d0; let t = max(0.0, time - d.pick.x * 1.5); d.pos.y += t * t * 420.0; d.pos.x += (d.pick.y - 0.5) * t * 240.0; return d; }",
    ),
    (
        "rolled sheet",
        "fn bend(uv: vec2f) -> vec3f { var p = flat_at(uv); p.z = sin(uv.x * 9.0 + time * 2.0) * 160.0; p.y += cos(uv.x * 6.0 + time) * 60.0; return p; }",
    ),
    (
        "slices",
        "fn paint(uv: vec2f) -> vec4f { let band = floor(uv.y * 14.0); return layer_wrap(uv + vec2f((hash(vec2f(band, floor(time * 5.0))) - 0.5) * 0.5, 0.0)); }",
    ),
    (
        "heat trail",
        "//! spill\nfn step(uv: vec2f) -> vec4f { return max(was(uv + vec2f(0.0, cell.y * 2.0)) * 0.96, vec4f(layer(uv).a)); }\nfn paint(uv: vec2f) -> vec4f { let h = state(uv).x; return vec4f(h, h * h * 0.6, h * h * h * 0.2, h); }",
    ),
    (
        "coarse blocks",
        "fn paint(uv: vec2f) -> vec4f { let n = vec2f(22.0, 9.0); return layer((floor(uv * n) + 0.5) / n); }",
    ),
    (
        "cells",
        "fn paint(uv: vec2f) -> vec4f { let c = cells(uv * vec2f(16.0, 7.0) + time * 0.2); return vec4f(layer(uv).rgb * vec3f(c.x * 1.6), layer(uv).a); }",
    ),
    (
        "smear",
        "//! spill\nfn paint(uv: vec2f) -> vec4f { var sum = vec4f(0.0); for (var i = 0; i < 24; i++) { sum += layer(uv - vec2f(f32(i) * 0.012, 0.0)); } return vec4f(0.3, 0.75, 0.9, 1.0) * clamp(sum.a / 9.0, 0.0, 1.0); }",
    ),
];

fn code(name: &str) -> &'static str {
    PROGRAMS.iter().find(|p| p.0 == name).expect("known").1
}

struct Workspace(std::path::PathBuf, AgentService);

impl Workspace {
    fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("kino-explore-{}", uuid::Uuid::new_v4()));
        let mut config = ServiceConfig::new(&dir);
        config.no_outside = true;
        let service = AgentService::open(config).expect("service");
        Self(dir, service)
    }

    async fn call(&self, verb: ToolVerb, input: Value) -> ToolResponse {
        self.1
            .call(verb, input, CallerContext::for_channel("test"))
            .await
            .expect("an answer")
    }

    /// A 4 s project with one word on it.
    async fn project(&self, name: &str) -> String {
        let made = self
            .call(
                ToolVerb::Project,
                json!({ "action": "create", "name": name }),
            )
            .await;
        let id = made.data["project"].as_str().expect("id").to_string();
        let edit = json!({ "project": id, "ops": [
            { "op": "update_scene", "properties": { "duration": 4.0, "background": "#141a22" } },
            { "op": "add_layer", "layerType": "text", "name": "word", "properties": {
                "text": "Harbor", "x": 160, "y": 330, "width": 1600, "height": 420,
                "fontSize": 380, "fontWeight": 900, "fill": "#f0e4d0" } },
        ] });
        let edited = self.call(ToolVerb::Edit, edit).await;
        assert!(edited.ok, "{}", edited.text);
        id
    }

    async fn programs_on_word(&self, project: &str) -> Vec<EffectAnimation> {
        let entry = self
            .1
            .store()
            .get_project_readonly(project)
            .await
            .unwrap()
            .unwrap();
        crate::program_prints::used_in(&entry.document)
            .into_iter()
            .map(|used| used.effect.clone())
            .collect()
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn no_gpu() -> bool {
    let missing = GpuCompositor::new().is_err();
    if missing {
        eprintln!("skipped: no GPU adapter here");
    }
    missing
}

/// The agent path: a sheet of tries, the bad ones named, one picked, its settings sampled, and
/// a later video told when it uses that program again.
#[tokio::test]
async fn programs_are_tried_off_the_document_picked_and_remembered() {
    let _perf = crate::tests::perf_gate().read().await;
    if no_gpu() {
        return;
    }
    let ws = Workspace::new();
    let project = ws.project("Harbor one").await;
    let respaced = code("negative").replace("return", "// the same\n return");
    let look = json!({ "project": project, "mode": "variants", "layer": "word", "inline": false, "programs": [
        { "code": code("negative"), "name": "negative" },
        { "code": code("smear"), "name": "smear" },
        { "code": "fn paint(uv: vec2f) -> vec4f {\n  return nonsense(uv);\n}", "name": "broken" },
        { "code": "fn paint(uv: vec2f) -> vec4f { return layer(uv); }", "name": "idle" },
        { "code": "fn paint(uv: vec2f) -> vec4f { return vec4f(0.0); }", "name": "empty" },
        { "code": respaced, "name": "twin" },
    ] });
    let sheet = ws.call(ToolVerb::Look, look).await;
    assert!(sheet.ok, "{}", sheet.text);
    let list = |key: &str, field: &str| -> Vec<String> {
        let items = sheet.data[key].as_array().expect("a list");
        items
            .iter()
            .map(|v| v[field].as_str().unwrap_or_default().to_string())
            .collect()
    };
    let mut labels = list("variants", "label");
    let second = labels[1].clone();
    labels.sort();
    assert_eq!(labels, ["negative", "smear"], "{}", sheet.text);
    assert_eq!(
        list("dropped", "label"),
        ["broken", "idle", "empty", "twin"]
    );
    let why = list("dropped", "why");
    assert!(why[0].starts_with("line 2:"), "{why:?}");
    assert!(why[1].contains("does nothing"), "{why:?}");
    assert!(why[2].contains("blank"), "{why:?}");
    assert_eq!(why[3], "a near copy of negative");
    assert!(std::path::Path::new(sheet.data["path"].as_str().unwrap()).is_file());
    assert!(
        ws.programs_on_word(&project).await.is_empty(),
        "nothing saved"
    );

    let pick = json!({ "project": project, "ops": [{ "op": "pick_variant", "variant": "V2" }] });
    let picked = ws.call(ToolVerb::Edit, pick).await;
    assert!(picked.ok, "{}", picked.text);
    let on = ws.programs_on_word(&project).await;
    assert_eq!((on.len(), on[0].name.as_str()), (1, second.as_str()));
    assert_eq!(on[0].code.as_deref(), Some(code(&second)));
    let pick = json!({ "project": project, "ops": [{ "op": "pick_variant", "variant": "V9" }] });
    let missing = ws.call(ToolVerb::Edit, pick).await;
    assert!(
        !missing.ok && missing.text.contains("V1 to V2"),
        "{}",
        missing.text
    );

    // A range samples the program that is on the layer, and a pick changes that program.
    let waves = json!({ "project": project, "ops": [
        { "op": "delete_animation", "layer": "word", "animation": on[0].id },
        { "op": "add_animation", "layer": "word", "effect": "program", "code": code("waves"), "params": { "push": 10 } },
    ] });
    let edited = ws.call(ToolVerb::Edit, waves).await;
    assert!(edited.ok, "{}", edited.text);
    let look = json!({ "project": project, "mode": "variants", "layer": "word",
        "programs": [{ "params": { "push": [0, 200] }, "count": 3 }] });
    let sheet = ws.call(ToolVerb::Look, look).await;
    assert!(sheet.ok, "{}", sheet.text);
    assert_eq!(sheet.data["sheet"], 2);
    assert_eq!(
        sheet.data["dropped"][0]["label"], "push 0.0",
        "{}",
        sheet.text
    );
    assert_eq!(sheet.data["variants"][0]["label"], "push 200.0");
    let pick = json!({ "project": project, "ops": [{ "op": "pick_variant", "variant": "V1" }] });
    assert!(ws.call(ToolVerb::Edit, pick).await.ok);
    let on = ws.programs_on_word(&project).await;
    assert_eq!((on.len(), &on[0].to["push"]), (1, &json!(200.0)));

    // The video is finished, and another one runs the same program with another number.
    let entry = ws.1.store().get_project_readonly(&project).await;
    let entry = entry.unwrap().unwrap();
    let scene = entry.document.scenes[0].id.clone();
    crate::render::record_house_memory(&ws.1, &entry.document, &scene, entry.revision)
        .await
        .expect("kept");
    let next = ws.project("Tide tables").await;
    let again = json!({ "project": next, "ops": [
        { "op": "add_animation", "layer": "word", "effect": "program", "name": "swell",
          "code": code("waves").replace("24.0", "25.0") } ] });
    let edited = ws.call(ToolVerb::Edit, again).await;
    assert!(edited.ok, "{}", edited.text);
    let check =
        json!({ "project": next, "rules": ["seen_before"], "pixels": false, "listen": false });
    let checked = ws.call(ToolVerb::Check, check).await;
    assert!(
        checked
            .text
            .contains("\"swell\" is the same code with other numbers"),
        "{}",
        checked.text
    );
    let look = json!({ "project": next, "mode": "variants", "layer": "word", "programs": [
        { "code": code("waves"), "name": "waves" }, { "code": code("dots"), "name": "dots" },
        { "code": code("outline"), "name": "outline" } ] });
    let sheet = ws.call(ToolVerb::Look, look).await;
    let last = &sheet.data["variants"][2];
    assert_eq!(last["label"], "waves", "{}", sheet.text);
    assert_eq!(last["seen"]["video"], "Harbor one");
}

/// What `LOOK_NEAR` rests on: a program drawn with settings a little apart stays one look, and
/// programs that do different things do not.
#[test]
fn the_card_tells_programs_apart() {
    if no_gpu() {
        return;
    }
    let layer = kino_schema::create_layer_with_id(LayerType::Text, "word");
    let effect = |code: &str, params: Value| {
        let params: BTreeMap<String, Value> = serde_json::from_value(params).unwrap();
        kino_anim::create_program_animation(code, BTreeMap::new(), &layer, 9.0, "p", &params)
            .expect("made")
    };
    let mut effects: Vec<EffectAnimation> =
        PROGRAMS.iter().map(|p| effect(p.1, json!({}))).collect();
    // Other code, nearly the same picture.
    let near = code("waves").replace("uv.y * 24.0", "(uv.y + 0.004) * 23.8");
    effects.push(effect(&near, json!({ "push": 66 })));
    let mut compositor = GpuCompositor::new().expect("a GPU");
    let all: Vec<&EffectAnimation> = effects.iter().collect();
    let looks = program_prints::looks(&mut compositor, &all).expect("drawn");
    let looks: Vec<Vec<i8>> = looks.into_iter().map(|l| l.expect("a look")).collect();
    let mut closest = (f32::MAX, 0, 0);
    for a in 0..12 {
        for b in 0..a {
            let d = program_prints::look_distance(&looks[a], &looks[b]);
            closest = if d < closest.0 { (d, a, b) } else { closest };
        }
    }
    let same = program_prints::look_distance(&looks[2], &looks[12]);
    println!(
        "closest different programs {:.2} ({} and {}), near copy {same:.2}",
        closest.0, PROGRAMS[closest.1].0, PROGRAMS[closest.2].0
    );
    assert!(same < program_prints::LOOK_NEAR && closest.0 > program_prints::LOOK_NEAR);
}

/// Hand-run: the wall time of a 12-program sheet on a word and on 1080p footage, with a recent
/// video's programs to compare against, and the sheets themselves.
/// `KINO_SHEET_OUT=<folder> cargo test --release -p kino-agent twelve_programs -- --ignored --nocapture`
#[tokio::test]
#[ignore = "a timing to run by hand"]
async fn twelve_programs_on_one_sheet() {
    let ws = Workspace::new();
    let past = ws.project("Before").await;
    let used = json!({ "project": past, "ops": [
        { "op": "add_animation", "layer": "word", "effect": "program", "code": code("waves") } ] });
    assert!(ws.call(ToolVerb::Edit, used).await.ok);
    let entry = ws.1.store().get_project_readonly(&past).await;
    let entry = entry.unwrap().unwrap();
    let scene = entry.document.scenes[0].id.clone();
    crate::render::record_house_memory(&ws.1, &entry.document, &scene, entry.revision)
        .await
        .expect("kept");

    let title = ws.project("Title").await;
    let footage = ws.project("Footage").await;
    let clip = ws.0.join("clip.mp4");
    let made = std::process::Command::new(kino_schema::tools::media_tool("ffmpeg"))
        .args(["-v", "error", "-f", "lavfi", "-i"])
        .args([
            "mandelbrot=s=1920x1080:r=30",
            "-t",
            "4",
            "-pix_fmt",
            "yuv420p",
        ])
        .arg(&clip)
        .status();
    assert!(made.is_ok_and(|s| s.success()));
    let import = json!({ "action": "import", "file": clip, "project": footage });
    let media = ws.call(ToolVerb::Project, import).await;
    assert!(media.ok, "{}", media.text);
    let src = &media.data["media"]["src"];
    let shot = json!({ "project": footage, "ops": [
        { "op": "delete_layer", "layer": "word" },
        { "op": "add_layer", "layerType": "video", "name": "shot",
          "properties": { "src": src, "x": 0, "y": 0, "width": 1920, "height": 1080 } } ] });
    let shot = ws.call(ToolVerb::Edit, shot).await;
    assert!(shot.ok, "{}", shot.text);

    let programs: Vec<Value> = PROGRAMS
        .iter()
        .map(|(name, code)| json!({ "name": name, "code": code }))
        .collect();
    for (turn, (project, layer)) in [(&title, "word"), (&footage, "shot")]
        .repeat(3)
        .into_iter()
        .enumerate()
    {
        let started = std::time::Instant::now();
        let look =
            json!({ "project": project, "mode": "variants", "layer": layer, "programs": programs });
        let sheet = ws.call(ToolVerb::Look, look).await;
        println!(
            "{layer} {turn}: {} ms\n{}",
            started.elapsed().as_millis(),
            sheet.text
        );
        assert!(sheet.ok);
        if let Ok(out) = std::env::var("KINO_SHEET_OUT") {
            let to = std::path::Path::new(&out).join(format!("twelve-{layer}.jpg"));
            std::fs::copy(sheet.data["path"].as_str().unwrap(), to).expect("copied");
        }
    }
}

/// kino writes the programs itself: new ones on every call, then more from the ones picked out.
#[tokio::test]
async fn programs_grow_new_each_time_and_from_tries_that_were_kept() {
    let _perf = crate::tests::perf_gate().read().await;
    if no_gpu() {
        return;
    }
    let ws = Workspace::new();
    let project = ws.project("Harbor grown").await;
    let look = async |programs: Value| {
        let mut input =
            json!({ "project": project, "mode": "variants", "layer": "word", "times": [1.0, 2.5] });
        if !programs.is_null() {
            input["programs"] = programs;
        }
        let sheet = ws.call(ToolVerb::Look, input).await;
        assert!(sheet.ok, "{}", sheet.text);
        sheet
    };
    let codes = || {
        read_sheets(&sheets_file(&ws.0, &project))
            .pop()
            .expect("a sheet")
            .variants
            .iter()
            .map(|v| v.op.to_string())
            .collect::<Vec<_>>()
    };
    let first = look(Value::Null).await;
    let grown = first.data["variants"].as_array().unwrap().len();
    assert!(grown >= 8, "{}", first.text);
    let before = codes();
    look(json!([{ "grow": true, "count": 4 }])).await;
    assert!(codes().iter().all(|code| !before.contains(code)));

    look(json!([
        { "grow": { "from": "V1" }, "count": 3 },
        { "grow": { "from": ["V1", "V2"], "seed": 5 }, "count": 3 },
    ]))
    .await;
    let pick = json!({ "project": project, "ops": [{ "op": "pick_variant", "variant": "V1" }] });
    let picked = ws.call(ToolVerb::Edit, pick).await;
    assert!(picked.ok, "{}", picked.text);
    assert_eq!(ws.programs_on_word(&project).await.len(), 1);
    look(json!([{ "grow": { "from": "now" }, "count": 4 }])).await;

    let wrong = json!({ "project": project, "mode": "variants", "layer": "word",
        "programs": [{ "grow": { "from": "V40" } }] });
    let refused =
        ws.1.call(ToolVerb::Look, wrong, CallerContext::for_channel("test"));
    let refused = refused.await.expect_err("no such try").to_string();
    assert!(refused.contains("has no V40"), "{refused}");
}

/// The agent path of finding camera spots: a drawn place leads to the sheet, no spot is inside its
/// solids, the same look again finds others, and `shoot` cuts between spots of both sheets.
#[tokio::test]
async fn a_sheet_of_camera_spots_is_filmed_by_shoot() {
    let _perf = crate::tests::perf_gate().read().await;
    if no_gpu() {
        return;
    }
    let ws = Workspace::new();
    let project = ws.project("Pillars").await;
    // Its pillars come from a list: a look into the place has to read that too.
    let code = "//! data pillars\n\
        fn pillar(p: vec3f, x: f32) -> f32 { let q = abs(p - vec3f(x, 600.0, 900.0)) - vec3f(120.0, 300.0, 120.0); return length(max(q, vec3f(0.0))) + min(max(q.x, max(q.y, q.z)), 0.0); }\n\
        fn solid(p: vec3f) -> f32 { return min(900.0 - p.y, min(pillar(p, pillars(0).x), pillar(p, pillars(1).x))); }\n\
        fn look(s: Spot) -> vec4f { return vec4f(fract(s.pos / 300.0) * (0.4 + 0.6 * s.sun), 1.0); }\n\
        fn sky(dir: vec3f) -> vec4f { return vec4f(0.1, 0.1, 0.2, 1.0); }";
    let edit = json!({ "project": project, "ops": [
        { "op": "delete_layer", "layer": "word" },
        { "op": "set_data", "name": "pillars", "rows": [[500.0], [1400.0]] },
        { "op": "add_layer", "layerType": "camera", "name": "eye" },
        { "op": "add_layer", "layerType": "rectangle", "name": "hall", "properties": { "x": 0, "y": 0, "width": 1920, "height": 1080 } },
        { "op": "add_animation", "layer": "hall", "effect": "program", "start": 0, "duration": 4, "code": code },
    ] });
    let made = ws.call(ToolVerb::Edit, edit).await;
    let next = made.next.clone().unwrap_or_default();
    assert!(next.contains(r#""cameras":true"#), "{next}\n{}", made.text);

    let look =
        json!({ "project": project, "mode": "variants", "cameras": 4, "t": 1, "inline": false });
    let first = ws.call(ToolVerb::Look, look.clone()).await;
    let second = ws.call(ToolVerb::Look, look).await;
    assert!(first.ok && second.ok, "{}\n{}", first.text, second.text);
    let eyes = |sheet: &ToolResponse| -> Vec<Vec<f64>> {
        let spots = sheet.data["spots"].as_array().expect("spots");
        spots
            .iter()
            .map(|s| serde_json::from_value(s["eye"].clone()).expect("a point"))
            .collect()
    };
    let (one, two) = (eyes(&first), eyes(&second));
    assert_eq!((one.len(), two.len()), (4, 4), "{}", first.text);
    assert!(one.iter().all(|eye| !two.contains(eye)), "other spots");
    for eye in one.iter().chain(&two) {
        let inside = [500.0, 1400.0].iter().any(|x| {
            (eye[0] - x).abs() < 120.0 && eye[1] > 300.0 && (eye[2] - 900.0).abs() < 120.0
        });
        assert!(!inside && eye[1] < 900.0, "{eye:?} is in something solid");
    }

    let shoot = json!({ "project": project, "ops": [{ "op": "shoot", "shots": [
        { "at": 0, "spot": "S2", "to": { "push": 0.2 } }, { "at": 1, "spot": "1/S4" }] }] });
    let shot = ws.call(ToolVerb::Edit, shoot).await;
    assert!(shot.ok, "{}", shot.text);
    let entry = ws.1.store().get_project_readonly(&project).await;
    let doc = entry.expect("a store").expect("a project").document.clone();
    let scene = &doc.scenes[0];
    for (time, wanted) in [(0.0, &two[1]), (2.0, &one[3])] {
        let state = kino_anim::scene_camera(scene, time, None)
            .expect("a camera")
            .expect("on");
        let eye = kino_geom::room::eye_of(&state, scene.width, scene.height);
        assert!(
            (0..3).all(|i| (eye[i] - wanted[i]).abs() < 1.0),
            "{eye:?} {wanted:?}"
        );
    }
}

#[tokio::test]
async fn a_hit_shows_again_from_another_camera() {
    let ws = Workspace::new();
    let made = ws.call(
        ToolVerb::Project,
        json!({ "action": "create", "name": "Bend" }),
    );
    let made = made.await;
    let project = made.data["project"]
        .as_str()
        .expect("a project")
        .to_string();
    let edit = |ops: Value| ws.call(ToolVerb::Edit, json!({ "project": project, "ops": ops }));
    let ball = edit(json!([
        { "op": "add_layer", "layerType": "camera", "name": "eye" },
        { "op": "add_layer", "layerType": "rectangle", "name": "ball", "x": 0, "y": 400, "width": 200, "height": 200, "fill": "#ff0000" },
        { "op": "add_animation", "layer": "ball", "kind": "custom", "name": "roll", "start": 0, "duration": 4, "easing": "linear", "from": { "x": 0 }, "to": { "x": 1600 } },
        { "op": "add_layer", "layerType": "text", "name": "words", "text": "again", "x": 100, "y": 100 },
        { "op": "set_cue", "name": "hit", "time": 2 },
    ]))
    .await;
    assert!(ball.ok, "{}", ball.text);
    let bend = edit(json!([
        { "op": "bend_time", "moves": [{ "at": "cue:hit", "to": 1 }], "keep": "words" },
        { "op": "shoot", "shots": [
            { "at": 0, "eye": [960, 540, -1200], "look": [960, 540, 0] },
            { "at": "cue:hit", "eye": [300, 200, -900], "look": [500, 500, 0] }] },
    ]))
    .await;
    assert!(bend.ok, "{}", bend.text);
    assert!(bend.text.contains("from 1 s on"), "{}", bend.text);
    let entry = ws.1.store().get_project_readonly(&project).await;
    let doc = entry.expect("a store").expect("a project").document.clone();
    let scene = &doc.scenes[0];
    let options = kino_anim::RenderTreeOptions::default();
    let ready = kino_anim::ReadyScene::of(&doc, &scene.id, &options, false).expect("ready");
    let ball = |time: f64| {
        let tree = ready.tree(time, &options).expect("a tree");
        let node = tree.nodes.iter().find(|n| n.name == "ball");
        node.expect("the ball").bent.expect("bent").time
    };
    assert_eq!((ball(1.5), ball(2.5)), (1.5, 1.5));
}
