//! Tests of `check` through whole agent calls.

use kino_schema::create_document;
use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{AgentService, CallerContext, ToolVerb};

async fn check_rules(svc: &AgentService, pid: &str) -> Vec<String> {
    let resp = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("check");
    assert!(resp.ok);
    resp.data["findings"]
        .as_array()
        .expect("findings")
        .iter()
        .filter_map(|f| f["rule"].as_str().map(str::to_string))
        .collect()
}

#[tokio::test]
async fn check_knows_the_media_size_from_its_record() {
    let ws = TempWorkspace::new("check-media");
    let svc = ws.service();
    let mut doc = create_document();
    doc.scenes[0].width = 1280.0;
    doc.scenes[0].height = 720.0;
    let mut image = kino_schema::create_layer(kino_schema::LayerType::Image);
    image.src = "/api/media/ab12cd34.png".to_string();
    image.width = 1280.0;
    image.height = 720.0;
    doc.scenes[0].layers.push(image);
    let pid = svc
        .store()
        .create_project(doc, None)
        .await
        .expect("create project")
        .document
        .id;

    // No record yet: the size is unknown, so the rule has nothing to measure.
    assert!(
        !check_rules(&svc, &pid)
            .await
            .contains(&"soft_upscale".into())
    );

    // The record (as the importer writes it) says the file is 400 x 300: same revision, new answer.
    let record = json!({ "id": "ab12cd34.png", "name": "small.png", "width": 400, "height": 300 });
    let file = ws.dir.join("media/ab12cd34.png.json");
    std::fs::write(file, record.to_string()).expect("record");
    let after = check_rules(&svc, &pid).await;
    assert!(after.contains(&"soft_upscale".into()), "{after:?}");
}

#[tokio::test]
async fn check_names_kino_own_fonts_once_a_measured_reference_is_saved() {
    let ws = TempWorkspace::new("check-own-fonts");
    let svc = ws.service();
    let mut doc = create_document();
    let mut title = kino_schema::create_layer(kino_schema::LayerType::Text);
    title.name = "Title".to_string();
    title.text = "Night drive".to_string();
    title.font_family = "Syne".to_string();
    (title.width, title.height, title.font_size) = (900.0, 140.0, 96.0);
    doc.scenes[0].layers.push(title);
    let pid = svc
        .store()
        .create_project(doc, None)
        .await
        .expect("create project")
        .document
        .id;
    let own_font = |findings: &Value| {
        findings["findings"]
            .as_array()
            .expect("findings")
            .iter()
            .filter(|f| f["rule"] == "default_font")
            .filter_map(|f| f["message"].as_str().map(str::to_string))
            .collect::<Vec<_>>()
    };
    let check = || async {
        let resp = svc
            .call(
                ToolVerb::Check,
                json!({ "project": pid }),
                CallerContext::for_channel("test"),
            )
            .await
            .expect("check");
        resp.data
    };
    // A saved link this app did not measure counts as no reference: Syne is not flagged.
    svc.agent_state()
        .update(&pid, |state| {
            state
                .extra
                .insert("references".into(), json!({ "saved": ["r1"] }));
        })
        .await
        .expect("saved references");
    let records = ws.dir.join("inspire/records");
    std::fs::create_dir_all(&records).expect("records dir");
    let record = |duration: f64| json!({ "id": "r1", "title": "Opener", "channel": "local file", "duration": duration });
    std::fs::write(records.join("r1.json"), record(0.0).to_string()).expect("record");
    assert!(own_font(&check().await).is_empty());
    // Once measured, kino's own family that no reference moment chose is named.
    std::fs::write(records.join("r1.json"), record(12.0).to_string()).expect("record");
    assert_eq!(
        own_font(&check().await),
        [
            "1 text layer (\"Title\") uses Syne from kino's own fonts; no reference or your words chose it."
        ]
    );

    // `seen` labels a moment a look showed; a type label's words fill the fix's font search.
    let id = "file:0123456789abcdef";
    let strips: Vec<Value> = [1.0, 3.0, 5.0, 7.0, 9.0, 11.0]
        .iter()
        .map(|at| json!({ "at": at, "kinds": [], "file": "" }))
        .collect();
    let measured = json!({ "id": id, "title": "Opener", "channel": "local file", "duration": 12.0, "strips": strips });
    let file = records.join("file-0123456789abcdef.json");
    std::fs::write(file, measured.to_string()).expect("record");
    svc.agent_state()
        .update(&pid, |state| {
            let refs = json!({ "saved": ["r1", id], "shown": { id: [3.0] } });
            state.extra.insert("references".into(), refs);
        })
        .await
        .expect("shown strips");
    let seen = |name: &str| {
        let input = json!({ "project": pid, "topic": "inspire", "name": name });
        svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
    };
    let unseen = seen("seen file:0123456789abcdef @1 type: big").await;
    let unseen = unseen.expect("refusal");
    assert!(!unseen.ok);
    assert!(
        unseen.text.contains("you have not looked at 1 s yet"),
        "{}",
        unseen.text
    );
    assert_eq!(unseen.data["nextCall"]["input"]["t"], 1.0);
    let wrong = seen("seen file:0123456789abcdef @3 typo: big").await;
    let wrong = wrong.unwrap_err().to_string();
    assert!(wrong.contains("kinds are type, overlay"), "{wrong}");
    let words = "Heavy condensed sans in white caps over the road";
    let labeled = seen(&format!("seen {id} @3s, type + made: {words}")).await;
    let labeled = labeled.expect("seen");
    assert_eq!(
        labeled.text,
        format!("seen {id}: 1 of 6 moments labeled (type 1, made 1).")
    );
    assert_eq!(labeled.data["nextCall"]["input"]["t"], 1.0);
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(
        state.extra["references"]["seen"][id],
        json!([{ "at": 3.0, "kinds": ["type", "made"], "words": words }])
    );
    assert_eq!(state.extra["references"]["labelsRev"], 1);
    // The check finding line carries the auto-fix with ready calls.
    let text = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("check")
        .text;
    let line = text
        .lines()
        .find(|line| line.starts_with("W default_font "));
    let fix = "library {topic:\"fonts\", search:\"Heavy condensed sans in white\"}, then set_font {layerIds, family, weight}; to keep Syne: notes {action:\"brief\", fields:{style:{lines:[{text:\"Syne titles\", ref:\"<saved reference id>\", at:<seconds>}]}}} (a line at a moment of a saved reference that shows it). library {topic:\"fonts\", like:\"file:0123456789abcdef\", t:3, region:[x,y,w,h]} ranks faces by the lettering there.";
    let own = "1 text layer (\"Title\") uses Syne from kino's own fonts; no reference or your words chose it.";
    let expected = format!("W default_font L1: {own} fix: {fix}");
    assert_eq!(line, Some(expected.as_str()), "{text}");
    // An auto fix prints as the ops it sends, ids by their codes.
    let auto = "E font_fallback L1 (one try, then it goes out): \"Title\" asks for Syne 400, which is not loaded, so it draws in Inter 400. fix(auto): {\"op\":\"update_layer\",\"layerId\":\"L1\",\"properties\":{\"fontFamily\":\"Inter\",\"fontWeight\":400,\"fontStyle\":\"normal\"}}";
    assert!(text.lines().any(|line| line == auto), "{text}");
    // Check reads the label as the type rules' seenRefs (the fonts search words, the like moment).
    let entry = svc.store().get_project_readonly(&pid).await;
    let entry = entry.expect("read").expect("project");
    let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
    let moment = kino_quality::SeenRefMoment {
        at: 3.0,
        kinds: vec!["type".into(), "made".into()],
        label: None,
        words: Some(words.into()),
    };
    let expected = kino_quality::ReferenceSpec {
        id: id.into(),
        seen: vec![moment],
        ..Default::default()
    };
    assert_eq!(facts.seen_refs, [expected]);

    // `copy <project>` saves another project's references here, in the original's words.
    let other = svc.store().create_project(create_document(), None).await;
    let other = other.expect("second project").document.id;
    let copy = |name: String| {
        let input = json!({ "project": other, "topic": "inspire", "name": name });
        svc.call(ToolVerb::Library, input, CallerContext::for_channel("test"))
    };
    let copied = copy(format!("copy {pid}")).await.expect("copy");
    let take = "library {topic:\"inspire\", name:\"save r1\", take:\"<structure, pacing, type, color, transitions or sound: what this edit takes>\"}";
    assert_eq!(
        copied.text,
        format!(
            "Copied 2 saved references from {pid} to {other} (2 saved): r1, {id}. Say what this edit takes from r1 (and 1 more): {take}."
        )
    );
    assert_eq!(copied.data["noTake"], json!(["r1", id]));
    let unknown = copy("copy nowhere".into()).await.expect("refusal");
    assert_eq!(unknown.error_code.as_deref(), Some("unknown_project"));
    assert!(unknown.text.contains("; there is no project \"nowhere\"."));

    // `forget <n>` takes a search off the project's numbered list, listed with no search.
    svc.agent_state()
        .update(&other, |draft| {
            draft.extra.insert(
                "refSearches".into(),
                json!([
                { "n": 1, "query": "night drive edit", "kind": "videos", "ids": ["yt:a"] },
                { "n": 2, "query": "city loop", "kind": "shorts", "ids": [] }]),
            );
        })
        .await
        .expect("searches");
    let listed = copy(String::new()).await.expect("list");
    assert!(
        listed.text.starts_with("inspire searches (name:\"forget <n>\" removes one): 1) \"night drive edit\" 1 found · 2) shorts \"city loop\" 0 found\n"),
        "{}",
        listed.text
    );
    let forgot = copy("forget 2".into()).await.expect("forget");
    assert_eq!(forgot.text, "Forgot search 2 (\"city loop\").");
    let missing = copy("forget 9".into()).await;
    assert!(
        format!("{missing:?}").contains("There is no search 9 in this project: they are 1."),
        "{missing:?}"
    );
    let state = svc.agent_state().read(&other).await.expect("state");
    assert_eq!(crate::inspire_sounds::next_search(&state), 3);
}

#[tokio::test]
async fn check_holds_the_video_to_the_brief_length() {
    let ws = TempWorkspace::new("check-length");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Length").await;
    assert!(!check_rules(&svc, &pid).await.contains(&"assertions".into()));

    // The brief promises 30 s; the scene is 5 s.
    svc.agent_state()
        .update(&pid, |state| {
            state.brief = Some(json!({ "length": { "seconds": 30.0 } }));
        })
        .await
        .expect("brief");
    assert!(check_rules(&svc, &pid).await.contains(&"assertions".into()));
}

#[tokio::test]
async fn check_variety_line_offers_unused_scanned_shots_of_one_found_video() {
    let ws = TempWorkspace::new("variety");
    let svc = ws.service();
    let mut doc = create_document();
    doc.scenes[0].duration = 12.0;
    for (index, offset) in [100.0, 200.0, 300.0, 400.0, 500.0, 600.0]
        .iter()
        .enumerate()
    {
        let id = format!("a{index}-0001.mp4");
        let record: kino_store::MediaRecord = serde_json::from_value(json!({
            "id": id, "src": format!("/api/media/{id}"), "name": format!("part {index}.mp4"),
            "mime": "video/mp4",
            "footage": { "candidate": "clip:v", "shot": index + 1, "start": offset },
            "credit": { "id": "clip:v", "title": "Found Video" },
        }))
        .expect("record");
        svc.media()
            .write_record(&id, &record)
            .await
            .expect("record");
        let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        clip.name = format!("Clip {index}");
        clip.src = format!("/api/media/{id}");
        clip.media_start = index as f64 * 2.0;
        clip.media_duration = 2.0;
        doc.scenes[0].layers.push(clip);
    }
    // A song whose saved shape has its drop at 7 s, inside Clip 3's shot (6 to 8 s).
    let mut song = kino_schema::create_layer(kino_schema::LayerType::Audio);
    song.name = "Song".to_string();
    song.src = "/api/media/50-0001.wav".to_string();
    song.media_duration = 12.0;
    doc.scenes[0].layers.push(song);
    let shape = json!({ "version": 7, "sections": [
        { "at": 0.0, "kind": "intro", "weight": 1.0 }, { "at": 7.0, "kind": "drop", "weight": 1.0 },
    ] });
    let song_file = svc.media().media_path("50-0001.wav");
    std::fs::write(format!("{}.song", song_file.display()), shape.to_string()).expect("song");
    let created = svc.store().create_project(doc, None).await.expect("create");
    let pid = created.document.id.clone();
    svc.agent_state()
        .update(&pid, |state| {
            state.extra.insert(
                "footage".to_string(),
                json!({ "candidates": [{ "id": "clip:v", "code": "gs", "scan": true }] }),
            );
        })
        .await
        .expect("state");
    let shot = |n: u64, flags: Value| json!({ "n": n, "flags": flags, "luma": 0.5, "face": 1, "subject": { "kind": "face", "share": 0.25 } });
    let shots: Vec<Value> = (1..=6)
        .map(|n| shot(n, json!([])))
        .chain([
            shot(7, json!([])),
            shot(8, json!(["blurry"])),
            shot(9, json!(["dark"])),
        ])
        .collect();
    crate::footage_scans::keep_scan(&ws.dir, "v", &json!({ "id": "v", "shots": shots }), &[])
        .expect("scan");
    // The pool is the clean scanned shots no layer plays; a played shot's tags are its scan's.
    let state = svc.agent_state().read(&pid).await.expect("state");
    let media = crate::footage_scans::cue_media_for(&svc, &created.document, &state);
    assert_eq!(media.labels(), ["gs shot 7", "gs shot 9"]);
    assert_eq!(
        media.tags_of("/api/media/a0-0001.mp4"),
        Some(json!({ "light": 128.0, "size": 25.0, "face": true }))
    );
    let text = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "pixels": false }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("check")
        .text;
    let made = text.find("\nmade: ").expect("made line");
    let variety = text.find("\nvariety: 6 shots from 1 source (6 files all cut from one video; 1 effective; longest run 6 from Found Video; ").unwrap_or_else(|| panic!("{text}"));
    assert!(made < variety, "{text}");
    assert!(text.contains("offer (advice, never a gate): every shot comes from one video (Found Video): notes {action:\"needs\"} asks for other footage, and library {topic:\"footage\", search} finds other sources; unused scanned shots: gs shot 7, gs shot 9"), "{text}");
    // After it, what plays on the song's drop (sceneCueLinesFor), from the kept song shape.
    let cue = text
        .find(
            "\non the drop at 7.00 s: layer Clip 3 (part 3.mp4) on screen since 6 s (no cut on it)",
        )
        .unwrap_or_else(|| panic!("{text}"));
    assert!(variety < cue, "{text}");
    // The shape is kept by the file's size and modified time: a new save is read again.
    let kept = crate::timeline_ops::saved_song_shape(&song_file).expect("kept shape");
    assert_eq!(kept["sections"][1]["at"], json!(7.0));
    let moved = json!({ "version": 7, "sections": [{ "at": 10.25, "kind": "drop", "bar": 3 }],
        "bars": { "lines": [0.5, 2.5, 4.5, 6.5] } });
    std::fs::write(format!("{}.song", song_file.display()), moved.to_string()).expect("song");
    let read = crate::timeline_ops::saved_song_shape(&song_file).expect("new shape");
    assert_eq!(read["sections"][0]["at"], json!(10.25));
    // Bars measured before the first beat was found by the chords are not used.
    assert!(read.get("bars").is_none() && read["sections"][0].get("bar").is_none());
    // An edit that moves a shot says the line when the scene is narrow (service-edit
    // onlyNarrow); one that moves no shot does not.
    let edit = |ops: Value| {
        let svc = &svc;
        let pid = pid.clone();
        async move {
            Box::pin(edit_call(svc, json!({ "project": pid, "ops": ops })))
                .await
                .text
        }
    };
    let moved = edit(
        json!([{ "op": "update_layer", "layer": "Clip 0", "properties": { "mediaStart": 0.5 } }]),
    )
    .await;
    assert!(
        moved.contains("variety: 6 shots from 1 source (6 files all cut from one video"),
        "{moved}"
    );
    let renamed = edit(
        json!([{ "op": "update_layer", "layer": "Clip 0", "properties": { "name": "Opening" } }]),
    )
    .await;
    assert!(!renamed.contains("variety: "), "{renamed}");
}

#[tokio::test]
async fn check_auto_fix_keeps_a_fix_that_removes_its_finding() {
    let ws = TempWorkspace::new("check-autofix");
    let svc = ws.service();
    // A new scene has a pure white background: `pure_frame`, with a safe fix.
    let pid = create_sample_project(&svc, "Fixes").await;
    let caller = CallerContext::for_channel("test");
    let before = check_rules(&svc, &pid).await;
    assert!(before.contains(&"pure_frame".into()), "{before:?}");
    let fixed = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "fix": "auto" }),
            caller,
        )
        .await
        .expect("check");
    assert!(fixed.ok);
    assert!(
        fixed.data["appliedFixes"].as_u64().unwrap() > 0,
        "{}",
        fixed.text
    );
    // The original's words: what was applied, then each fix on its own line.
    assert!(
        fixed
            .text
            .contains("\napplied 1 auto fix in one edit (now rev "),
        "{}",
        fixed.text
    );
    assert!(
        fixed.text.contains("\n  fixed pure_frame s1"),
        "{}",
        fixed.text
    );
    let after = check_rules(&svc, &pid).await;
    assert!(!after.contains(&"pure_frame".into()), "{after:?}");
}

#[tokio::test]
async fn check_runs_speech_song_bands_burned_text_and_clip_damage_from_saved_sidecars() {
    let ws = TempWorkspace::new("check-sidecars");
    let svc = ws.service();
    let media_dir = ws.dir.join("media");
    std::fs::create_dir_all(&media_dir).expect("media dir");

    // Non-audio dummy bytes prove check reads saved sidecars without decoding or transcribing.
    let voice_id = "11111111-0000-4000-8000-000000000001.wav";
    let voice_file = svc.media().media_path(voice_id);
    std::fs::write(&voice_file, b"not-a-real-wav").expect("voice dummy");
    let model = crate::transcripts::current_model_name();
    let transcript = json!({
        "version": 2,
        "model": model,
        "duration": 6.0,
        "tail": 4.0,
        "words": [
            { "text": "This", "start": 0.2, "end": 0.5, "p": 0.95 },
            { "text": "ships", "start": 0.6, "end": 1.0, "p": 0.95 },
            { "text": "today.", "start": 1.1, "end": 1.5, "p": 0.95 },
            { "text": "Every", "start": 2.0, "end": 2.4, "p": 0.95 },
            { "text": "check", "start": 2.5, "end": 2.9, "p": 0.95 },
            { "text": "works.", "start": 3.0, "end": 3.5, "p": 0.95 }
        ]
    });
    crate::audio_measure::keep(&voice_file, &format!(".words-{model}"), &transcript);

    let song_id = "11111111-0000-4000-8000-000000000002.mp3";
    let song_file = svc.media().media_path(song_id);
    std::fs::write(&song_file, b"not-a-real-mp3").expect("song dummy");
    let mut low_hits = vec![0.0_f64; 181];
    for hit_sec in 1..=5 {
        low_hits[hit_sec * 30] = 1.0;
    }
    let bands = json!({
        "version": kino_audio::AUDIO_LEVELS_VERSION,
        "rate": 30,
        "duration": 6.0,
        "all": vec![0.2; 181],
        "low": low_hits,
        "mid": vec![0.0; 181],
        "high": vec![0.0; 181],
        "hits": {
            "all": low_hits,
            "low": low_hits,
            "mid": vec![0.0; 181],
            "high": vec![0.0; 181]
        }
    });
    crate::audio_measure::keep(&song_file, ".bands", &bands);
    let bands_path = crate::audio_measure::sidecar(&song_file, ".bands");
    let bands_mtime = std::fs::metadata(&bands_path)
        .expect("bands meta")
        .modified()
        .expect("mtime");

    let clip_id = "11111111-0000-4000-8000-000000000003.mp4";
    let clip_file = svc.media().media_path(clip_id);
    std::fs::write(&clip_file, b"not-a-real-mp4").expect("clip dummy");
    let clip_record = json!({
        "id": clip_id,
        "name": "camera-shot.mp4",
        "width": 1920,
        "height": 1080,
        "duration": 10.0,
        "footage": { "marks": [{ "where": "top-left", "box": [0.02, 0.02, 0.14, 0.06] }] },
        "damage": {
            "errors": 2,
            "first": "Invalid NAL unit size",
            "spans": [{ "start": 3.0, "end": 4.5 }]
        }
    });
    std::fs::write(
        media_dir.join(format!("{clip_id}.json")),
        clip_record.to_string(),
    )
    .expect("clip record");
    // The burned-in text comes from the lines the clip's kept measure read, twice a second.
    let said = json!({ "box": [0.35, 0.85, 0.3, 0.06], "s": "Watch this part" });
    let banner = json!({ "box": [0.0, 0.475, 0.1, 0.05], "s": "every word here stands along the left edge of the frame for people who read fast" });
    let samples = json!([
        { "t": 0.5, "text": [] }, { "t": 0.75 },
        { "t": 1.0, "text": [said, banner] }, { "t": 1.5, "text": [said] },
        { "t": 2.0, "text": [said] }, { "t": 2.5, "text": [] },
    ]);
    let measure = json!({ "version": 2, "duration": 10.0, "vision": { "faces": true, "text": true, "flow": true }, "samples": samples });
    crate::audio_measure::keep(&clip_file, ".footage-v2", &measure);
    let record = svc
        .media()
        .read_record(clip_id)
        .expect("read")
        .expect("record");
    crate::footage_measure::clip_footage(&svc, &record, &clip_file, (1920.0, 1080.0, 10.0))
        .await
        .expect("the kept measure");

    // Build a 6s scene triggering speech_cut, music_follow, burned_in_mark, burned_subtitles,
    // burned_text, and damaged_clip.
    let mut doc = create_document();
    doc.scenes[0].width = 1920.0;
    doc.scenes[0].height = 1080.0;
    doc.scenes[0].duration = 6.0;

    let mut clip = kino_schema::create_layer_with_id(kino_schema::LayerType::Video, "clip");
    clip.name = "Clip".to_string();
    clip.src = format!("/api/media/{clip_id}");
    (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 1920.0, 1080.0);
    clip.media_offset = 0.0;
    clip.media_duration = 6.0;
    clip.media_source_duration = 10.0;

    let mut voice = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "voice");
    voice.name = "Voice".to_string();
    voice.src = format!("/api/media/{voice_id}");
    voice.media_offset = 0.8; // cuts mid-word inside "ships" (0.6..1.0)
    voice.media_duration = 4.0;
    voice.media_source_duration = 6.0;

    let mut song = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "song");
    song.name = "Music".to_string();
    song.src = format!("/api/media/{song_id}");
    song.media_duration = 6.0;

    let mut title = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "title");
    title.name = "Title".to_string();
    title.text = "Hello".to_string();
    (title.x, title.y, title.width, title.height) = (400.0, 200.0, 400.0, 80.0);
    title.font_size = 64.0;

    doc.scenes[0].layers = vec![clip, voice, song, title];
    let pid = svc
        .store()
        .create_project(doc, None)
        .await
        .expect("create")
        .document
        .id;

    let caller = CallerContext {
        client: Some("cli".to_string()),
        ..CallerContext::for_channel("test")
    };
    let check_rules = |rules: &[&str]| {
        let svc = svc.clone();
        let pid = pid.clone();
        let caller = caller.clone();
        let list: Vec<String> = rules.iter().map(|s| s.to_string()).collect();
        async move {
            let res = svc
                .call(
                    ToolVerb::Check,
                    json!({ "project": pid, "pixels": false, "rules": list }),
                    caller,
                )
                .await
                .expect("check");
            assert!(res.ok, "{}", res.text);
            res.data["findings"]
                .as_array()
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter_map(|f| f["rule"].as_str().map(str::to_string))
                .collect::<std::collections::HashSet<String>>()
        }
    };

    let rules = [
        "speech_cut",
        "speech_unplayed",
        "music_follow",
        "burned_in_mark",
        "burned_subtitles",
        "burned_text",
        "word_load",
        "damaged_clip",
    ];
    let hit = check_rules(&rules).await;
    assert!(hit.contains("speech_cut"), "{hit:?}");
    assert!(hit.contains("music_follow"), "{hit:?}");
    assert!(hit.contains("burned_in_mark"), "{hit:?}");
    assert!(hit.contains("burned_subtitles"), "{hit:?}");
    assert!(hit.contains("burned_text"), "{hit:?}");
    assert!(hit.contains("word_load"), "{hit:?}");
    assert!(hit.contains("damaged_clip"), "{hit:?}");
    assert!(
        !hit.contains("speech_unplayed"),
        "voice is unmuted: {hit:?}"
    );

    // Verify .bands sidecar was read without rewriting or decoding.
    assert_eq!(
        std::fs::metadata(&bands_path)
            .expect("bands meta")
            .modified()
            .expect("mtime"),
        bands_mtime
    );

    // Cropping Clip so the burned-in words at across=0.05 sit off-screen (x=-375 < 0)
    // clears word_load even while file second 1.0 still plays.
    let cropped = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layer", "layer": "Clip", "properties": { "x": -500.0, "width": 2500.0 } }
        ] }),
    ))
    .await;
    assert!(cropped.ok, "{}", cropped.text);
    let hit_cropped = check_rules(&["word_load"]).await;
    assert!(
        !hit_cropped.contains("word_load"),
        "cropped-off burnedText.words line must stay quiet: {hit_cropped:?}"
    );

    // Muting Voice over a 0.05 s boundary graze of line 1 (1.45..1.50) must NOT trigger
    // speech_unplayed, whereas a 0.40 s partial overlap (1.10..1.50) DOES trigger it.
    let graze = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layer", "layer": "Voice", "properties": { "volume": 0.0, "mediaOffset": 1.45, "mediaDuration": 0.5 } }
        ] }),
    ))
    .await;
    assert!(graze.ok, "{}", graze.text);
    let hit_graze = check_rules(&["speech_unplayed"]).await;
    assert!(
        !hit_graze.contains("speech_unplayed"),
        "0.05 s boundary graze must stay quiet: {hit_graze:?}"
    );

    let partial = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layer", "layer": "Voice", "properties": { "volume": 0.0, "mediaOffset": 1.1, "mediaDuration": 0.9 } }
        ] }),
    ))
    .await;
    assert!(partial.ok, "{}", partial.text);
    let hit_partial = check_rules(&["speech_cut", "speech_unplayed"]).await;
    assert!(
        hit_partial.contains("speech_unplayed"),
        "0.40 s partial overlap must trigger speech_unplayed: {hit_partial:?}"
    );
    assert!(!hit_partial.contains("speech_cut"), "{hit_partial:?}");

    // Clean everything: unmute Voice at clean offset 0.0, crop Clip past top-left mark and
    // trim to clean file seconds 5.0..10.0, and sync Title motion onto the strong low hits.
    let mut clean_ops = vec![
        json!({ "op": "update_layer", "layer": "Voice", "properties": { "volume": 1.0, "mediaOffset": 0.0, "mediaDuration": 4.0 } }),
        json!({ "op": "update_layer", "layer": "Clip", "properties": { "x": -500.0, "width": 2500.0, "mediaOffset": 5.0, "mediaDuration": 5.0 } }),
    ];
    for hit_sec in 1..=5 {
        let t = hit_sec as f64;
        clean_ops.push(json!({
            "op": "add_animation",
            "layer": "Title",
            "animation": {
                "id": format!("hit-{hit_sec}"),
                "name": "Hit",
                "kind": "custom",
                "start": t - 0.04,
                "duration": 0.05,
                "easing": "linear",
                "from": { "x": 400.0 },
                "to": { "x": 580.0 }
            }
        }));
        clean_ops.push(json!({
            "op": "add_animation",
            "layer": "Title",
            "animation": {
                "id": format!("back-{hit_sec}"),
                "name": "Back",
                "kind": "custom",
                "start": t + 0.02,
                "duration": 0.26,
                "easing": "linear",
                "from": { "x": 580.0 },
                "to": { "x": 400.0 }
            }
        }));
    }
    let cleaned = Box::pin(edit_call(&svc, json!({ "project": pid, "ops": clean_ops }))).await;
    assert!(cleaned.ok, "{}", cleaned.text);

    let clean_hit = check_rules(&rules).await;
    assert!(
        clean_hit.is_empty(),
        "all speech/band/burned/damage rules should stay quiet when clean: {clean_hit:?}"
    );
}
