use super::*;
use crate::{AgentService, CallerContext, ServiceConfig, ToolVerb};

#[test]
fn angles_share_nothing_and_differ_for_each_project_and_sheet() {
    let four = angles("project-a", 0, 4);
    let parts: Vec<&str> = four.iter().flat_map(|a| a.split("; ")).collect();
    let distinct: BTreeSet<&str> = parts.iter().copied().collect();
    assert_eq!((parts.len(), distinct.len()), (16, 16), "{four:?}");
    assert_eq!(four, angles("project-a", 0, 4));
    assert_ne!(four, angles("project-b", 0, 4));
    assert_ne!(four, angles("project-a", 1, 4));

    // Rows that name what the obvious film names, or what another row names, are said; a word of
    // the brief is no sign of that.
    let asked = things("a notes app", &BTreeSet::new());
    let rows = [
        ("V1", "a typed note on cream paper"),
        ("V2", "a wool blanket, knitted"),
        ("V3", "blankets on a line outside"),
    ]
    .map(|(code, on)| (code.to_string(), on.to_string()));
    let obvious = "lamplit paper, the notes type themselves on";
    let said = shared(obvious, &rows, &asked);
    assert!(said.contains("V1 and the obvious film (paper)"), "{said}");
    assert!(said.contains("V2 and V3 (blanket)"), "{said}");
    assert_eq!(shared("a phone on a desk", &rows[..2], &asked), "");

    // Chance draws four, and passes over the obvious film's paper and a second jumper while
    // others are left. Every other row is drawn some of the time.
    let ons = [
        "cream paper",
        "red jumper",
        "blue jumper",
        "wet slab",
        "ceiling",
        "snow",
        "bread",
        "ice",
    ];
    let mut times = [0; 8];
    for seed in 0..60 {
        let four = drawn(obvious, &ons, &asked, &seed.to_string());
        assert_eq!(four.len(), 4);
        assert!(!(four.contains(&1) && four.contains(&2)), "{four:?}");
        four.iter().for_each(|i| times[*i] += 1);
    }
    assert_eq!(times[0], 0, "{times:?}");
    assert!(times[1..].iter().all(|n| (5..60).contains(n)), "{times:?}");
    // Nothing else left: the draw is still four.
    assert_eq!(drawn(obvious, &["paper"; 8], &asked, "s").len(), 4);
}

/// The agent path: after the brief `next:` asks for ideas, the sheet draws them on an empty
/// project and saves nothing, they are shown to the person as sketches, and one is built.
#[tokio::test]
async fn ideas_are_compared_before_the_plan_then_shown_and_built() {
    let _perf = crate::tests::perf_gate().read().await;
    if GpuCompositor::new().is_err() {
        eprintln!("skipped: no GPU adapter here");
        return;
    }
    let dir = std::env::temp_dir().join(format!("kino-ideas-{}", uuid::Uuid::new_v4()));
    let mut config = ServiceConfig::new(&dir);
    config.no_outside = true;
    let service = AgentService::open(config).expect("service");
    let call = async |verb: ToolVerb, input: Value| {
        service
            .call(verb, input, CallerContext::for_channel("test"))
            .await
            .expect("an answer")
    };
    let made = call(
        ToolVerb::Project,
        json!({ "action": "create", "name": "Bell" }),
    )
    .await;
    let id = made.data["project"].as_str().expect("id").to_string();
    let length = json!({ "project": id, "ops": [
        { "op": "update_scene", "properties": { "duration": 4.0, "background": "#141a22" } } ] });
    assert!(call(ToolVerb::Edit, length).await.ok);

    let words = |text: &str| {
        json!({ "op": "add_layer", "layerType": "text", "name": "word", "properties": {
        "text": text, "x": 160, "y": 330, "width": 1600, "height": 420, "fontSize": 380, "fill": "#f0e4d0" } })
    };
    let moved = |code: &str| json!({ "op": "add_animation", "layer": "word", "effect": "program", "code": code });
    let fall = "fn paint(uv: vec2f) -> vec4f { return layer(uv - vec2f(0.0, progress * 0.6)); }";
    let ring = "fn paint(uv: vec2f) -> vec4f { return layer(uv + vec2f(0.1 * sin(uv.y * 40.0 + time * 6.0), 0.0)); }";
    let sheet = json!({ "project": id, "mode": "variants", "inline": false, "ideas": [
        { "name": "it falls", "ops": [words("BELL"), moved(fall)] },
        { "name": "it rings", "ops": [words("BELL"), moved(ring)] },
        { "name": "it only stands", "ops": [words("BELL")] },
        { "name": "broken", "ops": [words("BELL"), moved("fn paint(uv: vec2f) -> vec4f { return nonsense; }")] },
        { "name": "empty", "ops": [{ "op": "update_scene", "properties": { "background": "#000000" } }] },
    ] });
    let sheet = call(ToolVerb::Look, sheet).await;
    assert!(sheet.ok, "{}", sheet.text);
    let listed = sheet.data["variants"].as_array().expect("a list");
    assert_eq!(listed.len(), 3, "{}", sheet.text);
    assert_eq!(listed[2]["label"], "it only stands", "a still one is last");
    assert!(sheet.text.contains("nearly still"), "{}", sheet.text);
    assert!(sheet.text.contains("Not said: obvious"), "{}", sheet.text);
    assert!(sheet.text.contains("empty: blank"), "{}", sheet.text);
    assert_eq!(listed[0]["times"].as_array().map(Vec::len), Some(5));
    let layers = async || {
        let entry = service.store().get_project_readonly(&id).await;
        entry.unwrap().unwrap().document.scenes[0].layers.len()
    };
    assert_eq!(layers().await, 0, "nothing saved");

    // A list in words is drawn from, and leaves the sheet as it was.
    let one = |i: usize| json!({ "name": format!("idea {i}"), "on": format!("thing{i}") });
    let list = |n: usize| json!({ "project": id, "mode": "variants", "obvious": "paper", "ideas": (0..n).map(one).collect::<Vec<_>>() });
    let draw = call(ToolVerb::Look, list(12)).await;
    assert_eq!(
        draw.data["drawn"].as_array().map(Vec::len),
        Some(4),
        "{}",
        draw.text
    );
    let next = draw.next.clone().unwrap_or_default();
    assert!(
        next.contains("\"ideas\"") && next.contains("\"ops\""),
        "{next}"
    );
    let few = service.call(ToolVerb::Look, list(3), CallerContext::for_channel("test"));
    assert!(!few.await.is_ok_and(|answer| answer.ok));

    let show = json!({ "project": id, "action": "tries", "kind": "sketch", "ideas": ["V1", "V2"] });
    let shown = call(ToolVerb::Notes, show).await;
    assert!(shown.ok, "{}", shown.text);
    let options = &shown.data["round"]["options"];
    assert_eq!(options[0]["name"], listed[0]["label"], "{}", shown.text);
    assert_eq!(options.as_array().map(Vec::len), Some(2));

    let pick = json!({ "project": id, "ops": [{ "op": "pick_variant", "variant": "V1" }] });
    let built = call(ToolVerb::Edit, pick).await;
    assert!(built.ok, "{}", built.text);
    assert_eq!(layers().await, 1);
    let _ = std::fs::remove_dir_all(&dir);
}
