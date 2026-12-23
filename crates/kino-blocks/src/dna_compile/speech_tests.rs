//! What a cut does with a voice, the clips' own lines, a song's drop, short footage, and compose's
//! treatment, pace, accents and cards.

use super::*;

fn clip(id: &str, dur_s: f64) -> DnaClipMeta {
    DnaClipMeta {
        id: id.into(),
        src: format!("/api/media/{id}"),
        name: id.into(),
        dur_s,
        has_audio: true,
        ..DnaClipMeta::default()
    }
}

fn input() -> DnaCompileInput {
    DnaCompileInput {
        clips: (["a", "b", "c", "d"].iter())
            .map(|id| clip(id, 12.0))
            .collect(),
        duration_s: 16.0,
        music: MusicPlan {
            src: Some("/api/media/song".into()),
            duration_s: 60.0,
            bpm: 120.0,
            loud: Some(-10.0),
            ..MusicPlan::default()
        },
        ..DnaCompileInput::default()
    }
}

fn words(list: &[(&str, f64, f64)]) -> Vec<SpokenWord> {
    (list.iter())
        .map(|(text, start_s, end_s)| SpokenWord {
            text: (*text).into(),
            start_s: *start_s,
            end_s: *end_s,
        })
        .collect()
}

fn layer<'a>(plan: &'a DnaCompiledPlan, id: &str) -> &'a Value {
    (plan.operations.iter())
        .find(|op| op["properties"]["id"] == id && op["type"] == "add_layer")
        .map(|op| &op["properties"])
        .unwrap_or_else(|| panic!("no layer {id}"))
}

#[test]
fn a_voice_silences_the_clips_and_puts_the_song_under_it() {
    let voice = VoiceTrack {
        src: "/api/media/say".into(),
        duration_s: 9.0,
        loud: Some(-18.0),
        words: words(&[("Hello", 0.1, 0.5), ("there", 0.6, 1.0)]),
        ..VoiceTrack::default()
    };
    assert_eq!(voice.cut_length(), 13.0);
    let plan = compile_direction_dna(&DnaCompileInput {
        voice: Some(voice),
        ..input()
    })
    .unwrap();
    assert_eq!(layer(&plan, "voice")["mediaStart"], 0.4);
    assert_eq!(layer(&plan, "dna-shot-1")["volume"], 0.0);
    // The song at -10 LUFS goes 3 dB under a voice at -18.
    assert_eq!(layer(&plan, "dna-music")["volume"], 0.28);
    assert_eq!(plan.after[0]["id"], "said-voice");
    assert_eq!(plan.after[0]["words"][1]["at"], 1.0);
    assert_eq!(plan.after[1]["op"], "duck_audio");
    assert_eq!(plan.after[1]["under"], json!(["voice"]));
}

#[test]
fn a_kept_line_gets_its_own_shot_and_captions_in_time() {
    let line = |clip, in_s: f64| SpokenLine {
        clip,
        in_s,
        out_s: in_s + 2.0,
        text: "we made this".into(),
        words: words(&[
            ("we", in_s + 0.1, in_s + 0.4),
            ("made", in_s + 0.5, in_s + 0.9),
        ]),
    };
    let mut input = DnaCompileInput {
        lines: vec![line(0, 3.0), line(1, 5.0)],
        ..input()
    };
    input.clips[2].speech_spans = vec![(0.0, 12.0)];
    let plan = compile_direction_dna(&input).unwrap();
    let spoken: Vec<_> = plan.slots.iter().filter(|s| s.line.is_some()).collect();
    assert_eq!(spoken.len(), 2);
    for (n, slot) in spoken.iter().enumerate() {
        assert_eq!(slot.media_offset_s, input.lines[n].in_s);
        assert!((slot.dur_s - 2.0).abs() < 0.05 && slot.start_s >= 2.5);
        assert_eq!(slot.transition_in, TransitionKind::HardCut);
        assert!(layer(&plan, &slot.layer_id)["volume"].as_f64().unwrap() > 0.9);
        let at = plan.after[n]["words"][0]["at"].as_f64().unwrap();
        assert!((at - slot.start_s - 0.1).abs() < 0.002);
    }
    // A clip whose sound is in its own file is heard from there, over a silent picture.
    input.clips[0].sound_src = Some("/api/media/boom".into());
    let apart = compile_direction_dna(&input).unwrap();
    let id = format!("dna-sound-{}", spoken[0].index + 1);
    assert_eq!(layer(&apart, &id)["src"], "/api/media/boom");
    assert_eq!(layer(&apart, &spoken[0].layer_id)["volume"], 0.0);
    assert_eq!(apart.after[2]["under"][0], json!(id));
    // The cut has no holes, and words nobody asked for stay silent.
    for pair in plan.slots.windows(2) {
        assert_eq!(pair[0].end_s, pair[1].start_s);
    }
    for slot in plan.slots.iter().filter(|s| s.clip_id == "c") {
        assert_eq!(layer(&plan, &slot.layer_id)["volume"], 0.0);
    }
}

#[test]
fn the_song_starts_so_its_drop_lands_on_the_drop_act() {
    let mut input = input();
    // Quiet for 40 s, then loud: two readings a second.
    input.music.curve = (0..120)
        .map(|i| if i < 80 { -30.0 } else { -9.0 })
        .collect();
    input.music.beats = (0..120).map(|i| f64::from(i) * 0.5).collect();
    input.music.downbeats = (0..30).map(|i| f64::from(i) * 2.0).collect();
    let plan = compile_direction_dna(&input).unwrap();
    let offset = layer(&plan, "dna-music")["mediaOffset"].as_f64().unwrap();
    let drop = (plan.cues.iter())
        .find(|c| c["name"].as_str().is_some_and(|n| n.contains("drop")))
        .and_then(|c| c["time"].as_f64())
        .unwrap();
    assert!((offset + drop - 40.0).abs() <= 1.5, "{offset} + {drop}");
}

#[test]
fn short_footage_is_shown_again_and_said_so() {
    let mut input = input();
    input.clips = vec![clip("a", 3.0), clip("b", 2.0)];
    input.clips[1].picture = true;
    input.duration_s = 40.0;
    let plan = compile_direction_dna(&input).unwrap();
    assert!((plan.slots.last().unwrap().end_s - 40.0).abs() < 0.01);
    assert!(
        plan.slots
            .iter()
            .all(|s| s.clip_id == "b" || s.dur_s <= 3.01)
    );
    assert!(plan.summary.iter().any(|line| line.contains("ran out")));
    let picture = (plan.operations.iter())
        .find(|op| op["properties"]["src"] == "/api/media/b")
        .unwrap();
    assert_eq!(picture["layerType"], "image");
    assert!(picture["properties"]["mediaStart"].is_null());
}

#[test]
fn treatment_pace_accents_and_cards_change_the_cut() {
    let count = |change: &dyn Fn(&mut DnaCompileInput)| {
        let mut input = input();
        change(&mut input);
        compile_direction_dna(&input).unwrap()
    };
    let calm = count(&|i| lay_treatment(&mut i.dna, "calm", 120.0));
    let fast = count(&|i| lay_pace(&mut i.dna, "velocity", 120.0));
    assert!(fast.slots.len() > calm.slots.len() * 2);
    let marked = count(&|i| {
        i.dna.camera_weights = BTreeMap::from([(CameraMoveKind::Pan, 1.0)]);
        i.accents = true;
        i.cards = vec!["speed-lines".into()];
    });
    let accents = (marked.operations.iter())
        .flat_map(|op| {
            op["properties"]["animations"]
                .as_array()
                .into_iter()
                .flatten()
        })
        .filter(|a| a["name"] == "Accent")
        .count();
    assert!(accents > 0);
    let card = marked.after.last().unwrap();
    assert_eq!(card["effect"], "speed-lines");
    assert!(card["layer"].as_str().unwrap().starts_with("dna-shot-"));
}

#[test]
fn a_cropped_clip_keeps_its_subject_in_the_frame() {
    let mut input = input();
    (input.width, input.height) = (1080.0, 1920.0);
    for clip in &mut input.clips {
        clip.looks = vec![(1.0, [0.7, 0.3, 0.2, 0.3])];
    }
    let plan = compile_direction_dna(&input).unwrap();
    let shot = layer(&plan, "dna-shot-1");
    let number = |key: &str| shot[key].as_f64().unwrap();
    let face = number("x") + 0.8 * number("width");
    assert!((face - 540.0).abs() < 2.0, "the face is at {face}");
}

#[test]
fn no_shot_plays_under_a_full_card() {
    let mut input = input();
    input.dna.seed_id = "swiss-kinetic-print".into();
    input.typography.title_text = Some("Open".into());
    input.typography.end_text = Some("Open".into());
    let plan = compile_direction_dna(&input).unwrap();
    let time_of = |id: &str| {
        let anims = &layer(&plan, id)["animations"];
        [&anims[0]["start"], &anims[1]["start"]].map(Value::as_f64)
    };
    let [_, Some(title_ends)] = time_of("dna-title-card") else {
        panic!("the title card never leaves");
    };
    let [Some(end_starts), _] = time_of("dna-end-card") else {
        panic!("no end card");
    };
    assert_eq!(plan.slots[0].start_s, title_ends);
    assert_eq!(plan.slots.last().unwrap().end_s, end_starts);
}

#[test]
fn a_look_nobody_asked_for_hardly_touches_the_footage() {
    let mut grade = GradeDna {
        shadows: OklabBand::new(0.3, 0.1, 0.1),
        midtones: OklabBand::new(0.5, 0.15, 0.1),
        highlights: OklabBand::new(0.8, 0.1, 0.1),
        chroma: 0.3,
        contrast_s: 1.0,
        ..GradeDna::default()
    };
    let strongest = |grade: &GradeDna| {
        let (wheels, saturation, contrast) = grade_dna_wheel_params(grade, None);
        (wheels.values().filter_map(Value::as_f64))
            .chain([saturation - 1.0, contrast - 1.0])
            .fold(0.0, |most: f64, v| most.max(v.abs()))
    };
    assert!(strongest(&grade) > 0.25);
    grade.own_colors = true;
    assert!(strongest(&grade) < 0.1);
}

#[test]
fn only_a_chosen_look_goes_through_the_film_curve() {
    let scene_of = |own_colors: bool| {
        let mut input = input();
        input.dna.grade.own_colors = own_colors;
        let plan = compile_direction_dna(&input).unwrap();
        (plan.operations.iter())
            .map(|op| &op["properties"])
            .find(|scene| scene["colorSpace"].is_string())
            .cloned()
            .expect("a scene with a color space")
    };
    assert_eq!(scene_of(false)["colorSpace"], "linear-hdr");
    let plain = scene_of(true);
    assert_eq!(plain["colorSpace"], "srgb");
    assert!(plain["finish"].is_null());
}

#[test]
fn a_shot_plays_the_best_part_of_its_clip_first() {
    let mut film = clip("a", 12.0);
    film.best = vec![(6.0, 9.0), (2.0, 5.0)];
    let mut spans = ClipSpanAllocator::new(std::slice::from_ref(&film));
    let mut next = || {
        let from = spans.find_best_part(0, &film, 2.0);
        if let Some(from) = from {
            spans.reserve(0, from, 2.0);
        }
        from
    };
    assert_eq!([next(), next(), next()], [Some(6.0), Some(2.0), None]);
}

#[test]
fn captions_leave_out_sound_tags_and_are_light_on_footage() {
    let voice = VoiceTrack {
        src: "/api/media/say".into(),
        duration_s: 9.0,
        words: words(&[
            ("[BLANK_AUDIO]", 0.0, 0.1),
            ("Hello", 0.1, 0.5),
            ("[giggles]", 0.6, 1.0),
        ]),
        ..VoiceTrack::default()
    };
    let plan = compile_direction_dna(&DnaCompileInput {
        voice: Some(voice),
        ..input()
    })
    .unwrap();
    let captions = &plan.after[0];
    assert_eq!(captions["words"].as_array().unwrap().len(), 1);
    assert_eq!(captions["words"][0]["text"], "Hello");
    let ink = captions["fill"].as_str().unwrap();
    assert!(contrast_ratio(ink, "#000000") > Some(10.0), "{ink}");
}

#[test]
fn a_dissolve_keeps_the_old_shot_whole_under_the_new_one() {
    let (mut old, mut new) = (Vec::new(), Vec::new());
    apply_optical_transition(
        TransitionKind::Dissolve,
        2.0,
        1920.0,
        "#FFFFFF",
        "old",
        &mut old,
        "new",
        &mut new,
        0.0,
        0.0,
    );
    assert!(old.is_empty(), "{old:?}");
    assert_eq!(new.len(), 1);
}

#[test]
fn no_shot_shows_a_black_stretch() {
    let samples: Vec<Value> = (0..48)
        .map(|i| f64::from(i) * 0.25)
        .map(|t| json!({ "t": t, "luma": if (3.0..5.0).contains(&t) { 0.002 } else { 0.4 } }))
        .collect();
    let measured = json!({ "key": "a", "duration": 12.0, "samples": samples });
    assert_eq!(black_parts(&measured), [(3.0, 5.0)]);
    let film = DnaClipMeta {
        black: black_parts(&measured),
        ..clip("a", 12.0)
    };
    let mut spans = ClipSpanAllocator::new(std::slice::from_ref(&film));
    assert_eq!(spans.find_free_span(0, &film, 4.0), Some(5.0));
    spans.start_over(&[]);
    assert_eq!(spans.find_free_span(0, &film, 4.0), Some(5.0));
    // A shot longer than any lit part still gets its place.
    assert_eq!(spans.find_free_span(0, &film, 9.0), None);
    spans.allow_black();
    assert_eq!(spans.find_free_span(0, &film, 9.0), Some(0.0));
}

#[test]
fn a_split_panel_slides_over_a_running_shot() {
    let kinds = |start_s: f64, holds: bool| -> Vec<Value> {
        let anims = titles::panel_slides("p", (start_s, 6.0), holds, (-800.0, 0.0));
        anims.iter().map(|anim| anim["kind"].clone()).collect()
    };
    assert_eq!(kinds(0.0, false), ["show", "out", "hide"]);
    assert_eq!(kinds(4.0, true), ["show", "in"]);
}
