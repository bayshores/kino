//! Tests of `needs` through whole agent calls.

use kino_schema::create_document;
use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{CallerContext, ToolVerb, needs};

#[tokio::test]
async fn the_person_answers_stopped_edits_and_material_needs() {
    let ws = TempWorkspace::new("stopped-needs");
    let svc = ws.service();
    let you = CallerContext::for_channel("desktop");
    let agent = CallerContext::for_channel("mcp");
    let pid = create_sample_project(&svc, "Needs").await;
    // An always note keeps the logo: the agent's edit that deletes it is stopped as S1.
    let call = |verb: ToolVerb, input: serde_json::Value, caller: CallerContext| {
        let svc = &svc;
        let mut input = input;
        input["project"] = json!(pid);
        async move { svc.call(verb, input, caller).await }
    };
    call(
        ToolVerb::Edit,
        json!({ "ops": [{ "op": "add_rect", "name": "Logo", "width": 200, "height": 100 }] }),
        agent.clone(),
    )
    .await
    .expect("add logo");
    call(
        ToolVerb::Notes,
        json!({ "action": "add", "text": "Keep the logo" }),
        you.clone(),
    )
    .await
    .expect("note");
    let early = call(
        ToolVerb::Notes,
        json!({ "action": "keep", "id": "N1", "layers": ["Logo"] }),
        agent.clone(),
    )
    .await
    .unwrap_err();
    assert!(
        early
            .to_string()
            .contains("does not hold for the whole video")
    );
    call(
        ToolVerb::Notes,
        json!({ "action": "always", "id": "N1", "on": true }),
        you.clone(),
    )
    .await
    .expect("always");
    let linked = call(
        ToolVerb::Notes,
        json!({ "action": "keep", "id": "N1", "layers": ["Logo"] }),
        agent.clone(),
    )
    .await
    .expect("keep");
    assert!(
        linked.text.lines().any(|l| l == "N1 keeps L1 Logo"),
        "{}",
        linked.text
    );
    let delete = json!({ "ops": [{ "op": "delete_layer", "layer": "Logo" }] });
    let mut dry = delete.clone();
    dry["dryRun"] = json!(true);
    let dry = call(ToolVerb::Edit, dry, agent.clone()).await.expect("dry");
    assert_eq!(dry.error_code.as_deref(), Some("kept"), "{}", dry.text);
    assert!(
        svc.agent_state()
            .read(&pid)
            .await
            .unwrap()
            .stopped
            .is_empty()
    );
    let stopped = call(ToolVerb::Edit, delete.clone(), agent.clone())
        .await
        .expect("stopped edit");
    assert!(
        stopped.text.starts_with(
            "Not saved: L1 Logo is kept by N1 \"Keep the logo\", which holds for the whole video. The person was asked (S1);"
        ),
        "{}",
        stopped.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(state.stopped[0]["summary"], "delete Logo");
    assert_eq!(state.next_stopped, 2);
    let kept = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "stopped", "id": "S1", "answer": "keep" }),
            you.clone(),
        )
        .await
        .expect("keep");
    assert_eq!(kept.text, "S1 kept");
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert!(state.stopped.is_empty());

    let asked = svc
        .call(ToolVerb::Notes, json!({ "project": pid, "action": "needs", "items": [{
            "what": "a close shot of the product", "why": "the hook needs a detail shot",
            "ask": "Do you have a close shot of the product?",
            "options": [{ "do": "crop the wide shot to the label", "cost": "softer picture", "recommended": true },
                        { "do": "draw the label as a vector card", "cost": "looks drawn" }] }] }), agent.clone())
        .await
        .expect("needs");
    // The agent's call also hears the person's answer to S1 from its inbox.
    assert!(
        asked.text.contains("[inbox] you asked to keep L1 Logo"),
        "{}",
        asked.text
    );
    assert!(asked.text.contains("M1 asked"), "{}", asked.text);
    let refused = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "needs", "id": "M1", "answer": "drop" }),
            agent.clone(),
        )
        .await;
    assert!(refused.is_err());
    let picked = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "needs", "id": "M1", "answer": "option 2" }),
            you.clone(),
        )
        .await
        .expect("answer");
    assert_eq!(picked.data["need"]["status"], "planned");
    assert_eq!(picked.data["need"]["answer"]["option"], 2);
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert!(state.inbox.iter().any(|i| i["needId"] == "M1"));
    // A final render waits while the picked option is not made (needs_open); the person's
    // own render goes ahead.
    let doc = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .expect("read")
        .expect("project")
        .document;
    let scene = doc.scenes[0].clone();
    let gate =
        needs::needs_gate(&state, &agent, &doc, &scene, false, None, || false).expect("refused");
    assert_eq!(gate.error_code.as_deref(), Some("needs_open"));
    assert_eq!(
        gate.text,
        "Not finished: M1 make option 2 (a close shot of the product)."
    );
    assert!(needs::needs_gate(&state, &you, &doc, &scene, false, None, || false).is_none());
    let unmade = call(
        ToolVerb::Notes,
        json!({ "action": "needs", "id": "M1", "status": "made" }),
        agent.clone(),
    )
    .await
    .unwrap_err();
    assert!(
        unmade
            .to_string()
            .contains("made needs layers: the layers that do option 2 (names or codes)."),
        "{unmade}"
    );
    let made = call(
        ToolVerb::Notes,
        json!({ "action": "needs", "id": "M1", "status": "made", "layers": ["Logo"] }),
        agent.clone(),
    )
    .await
    .expect("made");
    assert_eq!(
        made.text.lines().last(),
        Some("M1 made (L1) · all needs done"),
        "{}",
        made.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert!(needs::needs_gate(&state, &agent, &doc, &scene, false, None, || false).is_none());
    // A brief-led video of 15 s or more with footage, never checked: needs_unchecked.
    let fresh = kino_store::AgentState {
        brief: Some(json!({ "goal": "a launch video" })),
        ..Default::default()
    };
    let mut long = scene.clone();
    long.duration = 20.0;
    long.layers[0].layer_type = kino_schema::LayerType::Video;
    long.layers[0].src = "/api/media/clip.mp4".into();
    long.layers[0].visible = true;
    let unchecked =
        needs::needs_gate(&fresh, &agent, &doc, &long, false, None, || false).expect("unchecked");
    assert_eq!(unchecked.error_code.as_deref(), Some("needs_unchecked"));
}

#[tokio::test]
async fn speech_only_video_without_footage_triggers_viewer_and_needs_unchecked() {
    let ws = TempWorkspace::new("speech-only-gates");
    let svc = ws.service();
    let media_dir = ws.dir.join("media");
    std::fs::create_dir_all(&media_dir).expect("media dir");

    let voice_id = "22222222-0000-4000-8000-000000000001.wav";
    let voice_file = svc.media().media_path(voice_id);
    std::fs::write(&voice_file, b"dummy-voice").expect("voice dummy");
    let model = crate::transcripts::current_model_name();
    let words = json!({
        "version": 2,
        "model": model,
        "duration": 20.0,
        "tail": 5.0,
        "words": [
            { "text": "Welcome", "start": 0.5, "end": 1.0, "p": 0.95 },
            { "text": "to", "start": 1.1, "end": 1.3, "p": 0.95 },
            { "text": "kino.", "start": 1.4, "end": 1.9, "p": 0.95 }
        ]
    });
    crate::audio_measure::keep(&voice_file, &format!(".words-{model}"), &words);

    let music_id = "22222222-0000-4000-8000-000000000002.mp3";
    let music_file = svc.media().media_path(music_id);
    std::fs::write(&music_file, b"dummy-music").expect("music dummy");
    // Mark as a music file with saved beats (plus a transcript to prove music is still ignored).
    let beats = json!({
        "version": kino_audio_plan::beats::BEAT_ANALYSIS_VERSION,
        "bpm": 120.0,
        "confidence": 0.9,
        "duration": 20.0,
        "beats": [0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0]
    });
    crate::audio_measure::keep(&music_file, ".beats", &beats);
    crate::audio_measure::keep(&music_file, &format!(".words-{model}"), &words);

    // 1. Speech-only 20s video (NO video layers, only voice audio + title).
    let mut doc = create_document();
    doc.scenes[0].duration = 20.0;
    let mut voice = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "voice");
    voice.name = "Narrator".to_string();
    voice.src = format!("/api/media/{voice_id}");
    voice.media_duration = 20.0;
    let mut title = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "title");
    title.name = "Title".to_string();
    title.text = "Speech only".to_string();
    doc.scenes[0].layers = vec![voice, title];

    let pid = svc
        .store()
        .create_project(doc.clone(), None)
        .await
        .expect("create")
        .document
        .id;
    svc.agent_state()
        .update(&pid, |draft| {
            draft.brief = Some(json!({ "goal": "an audio explainer" }));
        })
        .await
        .expect("brief");

    let state = svc.agent_state().read(&pid).await.expect("state");
    let scene = &doc.scenes[0];
    let agent = CallerContext::for_channel("mcp");
    assert!(crate::needs::has_speech(
        &svc,
        &doc,
        state.brief.as_ref(),
        scene
    ));
    assert!(!crate::needs::has_footage(scene));

    // needs_gate refuses with needs_unchecked.
    let gate = crate::needs::needs_gate(&state, &agent, &doc, scene, false, None, || {
        crate::needs::has_speech(&svc, &doc, state.brief.as_ref(), scene)
    })
    .expect("speech-only video should hit needs_unchecked");
    assert_eq!(gate.error_code.as_deref(), Some("needs_unchecked"));
    // It is a step left in ask mode; in auto mode the order of work is advice.
    let mut settings = svc.dashboard_state().settings();
    let steps = |settings: &kino_schema::DashboardSettings| {
        let gates = crate::final_gates::final_gates(&svc, &pid, 1, &doc, &state, settings, None);
        let gates = gates.expect("gates").into_iter();
        gates.map(|gate| gate.code).collect::<Vec<_>>()
    };
    assert!(steps(&settings).contains(&"needs_unchecked"));
    settings.approval_mode = kino_schema::ApprovalMode::Auto;
    assert!(!steps(&settings).contains(&"needs_unchecked"));

    // material_step offers check material: notes needs.
    let step = crate::needs::material_step(&state, &doc, |s| {
        crate::needs::has_speech(&svc, &doc, state.brief.as_ref(), s)
    });
    assert_eq!(
        step.as_ref().map(|(s, _)| s.as_str()),
        Some("check material: notes needs")
    );

    // final_gates lists needs_unchecked for speech-only video.
    let settings = svc.dashboard_state().settings();
    let gates = crate::final_gates::final_gates(&svc, &pid, 1, &doc, &state, &settings, None)
        .expect("final gates");
    assert!(
        gates.iter().any(|g| g.code == "needs_unchecked"),
        "expected needs_unchecked in final_gates: {gates:?}"
    );

    // final_open_notes includes the viewer open note ("no viewer report yet").
    let open_notes =
        crate::render::final_open_notes(&svc, &agent, &pid, 1, &doc, scene, false, None)
            .await
            .expect("open notes");
    assert!(
        open_notes.contains("viewer:") && open_notes.contains("no viewer report yet"),
        "expected viewer open note for speech-only video: {open_notes}"
    );

    // With nothing open, the plain call records the check and clears needs_unchecked.
    let checked_needs = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "needs" }),
            agent.clone(),
        )
        .await
        .expect("notes needs");
    assert!(checked_needs.ok, "{}", checked_needs.text);
    let state_after = svc.agent_state().read(&pid).await.expect("state after");
    assert!(
        crate::needs::needs_gate(&state_after, &agent, &doc, scene, false, None, || {
            crate::needs::has_speech(&svc, &doc, state_after.brief.as_ref(), scene)
        })
        .is_none()
    );

    // 2. Music-only 20s video (no footage, only a music file with .beats): neither triggers.
    let mut music_doc = create_document();
    music_doc.scenes[0].duration = 20.0;
    let mut song = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "song");
    song.name = "Music".to_string();
    song.src = format!("/api/media/{music_id}");
    song.media_duration = 20.0;
    music_doc.scenes[0].layers = vec![song];
    let music_pid = svc
        .store()
        .create_project(music_doc.clone(), None)
        .await
        .expect("music project")
        .document
        .id;
    svc.agent_state()
        .update(&music_pid, |draft| {
            draft.brief = Some(json!({ "goal": "a title card with music" }));
        })
        .await
        .expect("music brief");
    let music_state = svc
        .agent_state()
        .read(&music_pid)
        .await
        .expect("music state");
    let music_scene = &music_doc.scenes[0];
    assert!(!crate::needs::has_speech(
        &svc,
        &music_doc,
        music_state.brief.as_ref(),
        music_scene
    ));
    assert!(
        crate::needs::needs_gate(
            &music_state,
            &agent,
            &music_doc,
            music_scene,
            false,
            None,
            || {
                crate::needs::has_speech(&svc, &music_doc, music_state.brief.as_ref(), music_scene)
            }
        )
        .is_none()
    );
    let music_open_notes = crate::render::final_open_notes(
        &svc,
        &agent,
        &music_pid,
        1,
        &music_doc,
        music_scene,
        false,
        None,
    )
    .await
    .expect("music open notes");
    assert!(
        !music_open_notes.contains("viewer:"),
        "music-only video must not ask a viewer report: {music_open_notes}"
    );
}
