//! Tests of `final_gates` through whole agent calls.

use kino_schema::create_document;
use serde_json::{Value, json};

use crate::test_support::TempWorkspace;
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn check_names_what_a_final_needs_its_waivers_techniques_returns_and_a_repeat() {
    let ws = TempWorkspace::new("check-lines");
    let svc = ws.service();
    let mut doc = create_document();
    doc.scenes[0].duration = 5.0;
    for (name, start) in [("Clip 1", 0.0), ("Clip 2", 3.0)] {
        let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        clip.name = name.to_string();
        clip.src = "/api/media/clip.mp4".to_string();
        clip.media_start = start;
        clip.media_duration = 2.0;
        doc.scenes[0].layers.push(clip);
    }
    // Six waivers of one rule that waive nothing: stale on a whole check, a note on a scene's.
    doc.check_waivers = Some(
        ["*", "x1", "x2", "x3", "x4", "x5"]
            .iter()
            .map(|target| kino_schema::CheckWaiver {
                code: "linear_motion".to_string(),
                target: target.to_string(),
                reason: "test".to_string(),
                detail: None,
                extra: Default::default(),
            })
            .collect(),
    );
    let created = svc.store().create_project(doc, None).await.expect("create");
    let (pid, scene) = (created.document.id, created.document.scenes[0].id.clone());
    svc.agent_state()
        .update(&pid, |state| {
            crate::stops::ask_stop(
                state,
                crate::stops::StopKind::Rough,
                "Is it right?",
                1,
                None,
            );
        })
        .await
        .expect("stop");
    let check = |input: Value| {
        let svc = &svc;
        async move {
            svc.call(ToolVerb::Check, input, CallerContext::for_channel("test"))
                .await
                .expect("check")
                .text
        }
    };
    let whole = json!({ "project": pid, "pixels": false });
    let text = check(whole.clone()).await;
    let lines: Vec<&str> = text.lines().collect();
    assert!(
        lines[0].contains(" · a final render also needs: the person's answer to C1 in kino (notes wait), 2 saved reference edits (library inspire) · "),
        "{text}"
    );
    assert!(text.contains("\nstale waivers (nothing left to waive): linear_motion *, linear_motion x1, linear_motion x2, linear_motion x3 +2. Drop each: edit unwaive_check {code:\"linear_motion\", target:\"*\"}.\n"), "{text}");
    assert!(!text.contains("is waived 6 times"), "{text}");
    assert!(text.contains("\ntechniques: "), "{text}");
    assert!(
        text.contains("\nreturns: shot Clip 1 (file 0s) at 0 3 ×2 · first 1 s and last frame share: shot Clip 1 (file 0s)\nmade: 0% of the time, 0% of the frame area (150 frames at 30 fps; footage and found clips never count; no lettering, drawn graphic, cut-out on a new plate, particle or matte)\n"),
        "{text}"
    );
    if lines.len() > 8 {
        assert!(
            lines[1..8].iter().any(|line| line.starts_with("next: ")),
            "{text}"
        );
    }
    // The same check again: one line instead of the findings.
    let again = check(whole).await;
    assert!(
        again
            .lines()
            .nth(1)
            .is_some_and(|line| line.starts_with("Unchanged since your same check ")),
        "{again}"
    );
    // A scene's check judges no waiver stale: the six count, and the note says so.
    let one = check(json!({ "project": pid, "scene": scene, "pixels": false })).await;
    assert!(
        one.contains(
            "\nnote: linear_motion is waived 6 times here: likely a kino false positive, not taste."
        ),
        "{one}"
    );
    assert!(!one.contains("a final render also needs"), "{one}");
    // A dealt deck the video leaves unused and a title in a default sans: the advice names
    // the cards and the faces to try, and one line gives the first card's call.
    let mut doc = create_document();
    doc.scenes[0].duration = 10.0;
    let mut title = kino_schema::create_layer(kino_schema::LayerType::Text);
    title.name = "Title".to_string();
    title.text = "Night drive".to_string();
    title.font_family = "Inter".to_string();
    title.font_size = 140.0;
    doc.scenes[0].layers.push(title);
    let created = svc.store().create_project(doc, None).await.expect("create");
    let pid = created.document.id;
    svc.agent_state()
        .update(&pid, |state| {
            // Locked, so the check keeps it instead of dealing again on the material.
            state.deck = Some(json!({
                "seed": 7, "lockedBy": "compose",
                "cards": [{ "tag": "match_cut" }, { "tag": "whip_pan" }],
            }));
        })
        .await
        .expect("deck");
    let text = check(json!({ "project": pid, "pixels": false })).await;
    assert!(
        text.contains("deck_unused (unused cards: match_cut, whip_pan)"),
        "{text}"
    );
    assert!(text.contains("unchosen_font (Inter on display text; try Apfel Grotezk (grotesk), Mazius Display (editorial-serif), Departure Mono (mono); library {topic:\"fonts\", search:\"grotesk\"} lists more)"), "{text}");
    assert!(
        text.contains("\ndeck unused: match_cut, whip_pan; first: "),
        "{text}"
    );
    // The made line counts the title as made type and names the same unused cards.
    assert!(
        text.contains("\nmade: 100% of the time, ")
            && text.contains(
                "by time: type 100%) · deck: 2 of 2 cards unused (match_cut, whip_pan)\n"
            ),
        "{text}"
    );
    // With pixels, the returns line says how alike the first and last picture are (a still
    // title: the same picture); without a graphics adapter the line is as it was.
    let drawn = check(json!({ "project": pid, "rules": ["empty_text"] })).await;
    let alike = " · first and last picture alike: 1 (1 is the same picture)\n";
    assert!(
        drawn.contains(alike) != drawn.contains("pixel checks skipped"),
        "{drawn}"
    );
    // A style bible whose display face differs from the title on screen: the counts line names
    // the gap with both ways to close it (bibleFontGap).
    let mut doc = create_document();
    doc.scenes[0].duration = 4.0;
    let mut title = kino_schema::create_layer(kino_schema::LayerType::Text);
    (title.name, title.text) = ("Title".to_string(), "Night drive".to_string());
    (title.font_family, title.font_size) = ("Inter".to_string(), 120.0);
    (title.x, title.y, title.width, title.height) = (360.0, 440.0, 1200.0, 200.0);
    doc.scenes[0].layers.push(title);
    let pid = svc
        .store()
        .create_project(doc, None)
        .await
        .expect("create")
        .document
        .id;
    svc.agent_state()
        .update(&pid, |state| {
            state.brief =
                Some(json!({ "style": { "fonts": { "display": { "family": "Anton" } } } }));
        })
        .await
        .expect("brief");
    let text = check(json!({ "project": pid, "pixels": false })).await;
    assert!(
        text.lines().next().is_some_and(|line| line.contains("style fonts differ on screen: display ")
            && line.contains(" in Inter (bible Anton) (update the bible: notes brief; or set the layers back: edit set_font)")),
        "{text}"
    );
    // Tried fixes left out group by rule and reason (groupFixLines).
    let dropped = [
        "pure_frame s1: it did not clear the finding",
        "pure_frame s2: it did not clear the finding",
        "text_contrast L1: refused (no layer)",
    ]
    .map(String::from);
    assert_eq!(
        crate::check::group_fix_lines(&dropped, 4),
        [
            "pure_frame s1, s2: it did not clear the finding",
            "text_contrast L1: refused (no layer)"
        ]
    );
}
