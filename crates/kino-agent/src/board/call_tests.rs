//! Tests of `board` through whole agent calls.

use kino_schema::{
    Board, BoardCrop, BoardFollow, BoardInPoint, BoardPacing, BoardShot, BoardSound, BoardSubject,
    BoardText, Document,
};
use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{
    AgentService, CallerContext, ServiceConfig, ToolVerb, board, board_ask, brief, order,
    stop_answer, stops,
};

#[tokio::test]
async fn brief_and_board_diff_roundtrip() {
    let ws = TempWorkspace::new("brief-board");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Board Test").await;

    // Brief patch & checklist omitting empty sections.
    let mut state = svc.agent_state().read(&pid).await.expect("read state");
    brief::apply_brief_patch(
        &mut state,
        &json!({ "fields": {
            "ask": "Make a 15 second product launch clip",
            "message": { "text": "Fast local motion engine", "by": "you", "quote": "product launch clip" },
            "length": "15s"
        } }),
        None,
        None,
    )
    .expect("apply brief");
    let rendered = brief::read_brief(&state);
    assert!(rendered.get("treatments").is_none());
    assert_eq!(rendered["length"]["seconds"], 15.0);
    let check = brief::brief_checklist(&state);
    assert_eq!(check["hasBrief"], true);

    // Storyboard freeze & diff (small 2-frame nudge = revision, >6 frames = lapse).
    let make_shot = |cue: f64| BoardShot {
        id: "sh1".to_string(),
        cue,
        dur: 2.0,
        pacing: BoardPacing::BeatCut,
        media: "clip.mp4".to_string(),
        in_point: BoardInPoint::Seconds(0.0),
        crop: BoardCrop::Keyword("whole".to_string()),
        subject: BoardSubject::None("none".to_string()),
        follow: BoardFollow::Steady,
        text: BoardText::None("none".to_string()),
        sound: BoardSound::None("none".to_string()),
        move_spec: None,
        why: "opening hook".to_string(),
        alts: Vec::new(),
        speed: None,
        lift: None,
        drop: None,
        extra: Default::default(),
    };
    let b1 = Board {
        rev: 1,
        music: "none".to_string(),
        calls: Vec::new(),
        open: Vec::new(),
        shots: vec![make_shot(0.0)],
        extra: Default::default(),
    };
    let b_nudge = Board {
        shots: vec![make_shot(2.0 / 30.0)],
        ..b1.clone()
    };
    let d_nudge = board::diff_boards(&b1, &b_nudge, 1920.0, 1080.0, &[]);
    assert!(d_nudge.lapse.is_empty());
    assert!(!d_nudge.revisions.is_empty());

    let b_lapse = Board {
        shots: vec![make_shot(1.0)],
        ..b1.clone()
    };
    let d_lapse = board::diff_boards(&b1, &b_lapse, 1920.0, 1080.0, &[]);
    assert!(!d_lapse.lapse.is_empty());

    // A board approval freezes the board shown; a later change within the tolerances is a
    // revision, past them it lapses the approval, and an undo back does not restore it.
    let entry = svc.store().get_project_readonly(&pid).await.expect("read");
    let mut doc = (*entry.expect("project").document).clone();
    doc.scenes[0].duration = 20.0;
    let with_board = |board: &Board| {
        let mut doc = doc.clone();
        doc.board = Some(board.clone());
        doc
    };
    let (doc1, doc_nudge, doc_lapse) =
        (with_board(&b1), with_board(&b_nudge), with_board(&b_lapse));
    let mut state = kino_store::AgentState::default();
    state.stops.push(json!({ "id": "C1", "kind": "board", "status": "approved", "rev": 5, "readAs": "approve", "via": "chat", "answer": "looks good" }));
    board::record_board_answer(&mut state, &doc1, "C1", "approve", "chat");
    assert_eq!(state.boards.len(), 1);
    assert_eq!(state.boards[0]["stop"], "C1");
    assert_eq!(state.boards[0]["by"], "chat");
    assert_eq!(state.boards[0]["read_as"], "approve");
    assert_eq!(state.boards[0]["rev"], 5);
    assert_eq!(board::settle_board(&mut state, &doc1, &doc1, 6), None);
    let nudged = board::settle_board(&mut state, &doc1, &doc_nudge, 6).expect("revised");
    assert_eq!(nudged["approval"], "C1");
    assert!(nudged.get("next").is_none() && !nudged["revisions"].as_array().unwrap().is_empty());
    let lapsed = board::settle_board(&mut state, &doc_nudge, &doc_lapse, 7).expect("lapsed");
    assert_eq!(
        lapsed["next"],
        "C1 approved the board as it was; this change lapses that approval: ask again (notes checkpoint {id:\"board\"}); kino lists only the changed shots."
    );
    let back = board::settle_board(&mut state, &doc_lapse, &doc1, 8).expect("back");
    assert_eq!(
        back["lapsed"],
        json!(["changed, then changed back to what you approved"])
    );
    assert!(
        back["next"]
            .as_str()
            .unwrap()
            .contains("that approval has lapsed")
    );
    assert_eq!(state.boards[0]["lapsed"]["rev"], 7);
    let round = state.stops.iter().find(|round| round["id"] == "C1");
    assert!(!crate::order::round_passed(&state, round.expect("C1")));
    assert_eq!(
        crate::order::open_words("board", round),
        "board (C1 changed since approved)"
    );
    // The shots a reply names: places after "shot(s)", ranges, lists, ids and the ends; a
    // length or a count is not a shot.
    let ids: Vec<String> = ["S1", "S2", "S3", "S4", "S5"].map(String::from).to_vec();
    let named = |words: &str| board::named_shots(words, &ids);
    assert_eq!(
        named("shots 2-4 feel slow, trim shot 5 to 2 s"),
        ["S2", "S3", "S4", "S5"]
    );
    assert_eq!(named("the last shot and s1 at 30fps"), ["S1", "S5"]);
    assert!(named("make the shots 2 seconds longer").is_empty());
    assert_eq!(
        board::named_words(&named("shots 1 to 4"), &ids),
        "shots 1, 2, 3, and 1 more"
    );
    assert_eq!(board::named_words(&named("shot 3"), &ids), "shot 3");
    board::record_board_answer(&mut state, &doc_lapse, "C1", "redo", "chat");
    assert_eq!(state.extra["boardAnswered"]["stop"], "C1");

    // A waiting round settles: moved work lapses it, a video under the skip length has no
    // such stop, and the settings or the brief's controls allow it (a board then freezes).
    let mut settings = kino_schema::DashboardSettings::default();
    let waiting = |id: &str, kind: &str| json!({ "id": id, "kind": kind, "status": "waiting", "rev": 3, "workPrint": "w1" });
    state.stops.push(waiting("C2", "rough"));
    assert_eq!(
        stops::settle_waiting(&mut state, &settings, Some(&doc1), 4, Some("w1")),
        None
    );
    settings.approvals.insert(
        "checkpoint-rough".to_string(),
        kino_schema::ApprovalPolicy::Allow,
    );
    let allowed =
        stops::settle_waiting(&mut state, &settings, Some(&doc1), 4, Some("w1")).expect("allowed");
    assert_eq!(
        (&allowed["status"], &allowed["allowedBy"]),
        (&json!("allowed"), &json!("settings"))
    );
    state.stops.push(waiting("C3", "board"));
    let moved =
        stops::settle_waiting(&mut state, &settings, Some(&doc1), 4, Some("w2")).expect("moved");
    assert_eq!(
        (&moved["status"], &moved["lapsedRev"]),
        (&json!("lapsed"), &json!(4))
    );
    state.stops.push(waiting("C4", "board"));
    let mut short = doc1.clone();
    short.scenes[0].duration = 5.0;
    let skipped =
        stops::settle_waiting(&mut state, &settings, Some(&short), 3, Some("w1")).expect("skipped");
    assert_eq!(skipped["lapsedFor"], "under 8 s");
    state.brief =
        Some(json!({ "controls": { "stops": { "board": "go" }, "quote": "no need to ask" } }));
    state.stops.push(waiting("C5", "board"));
    let go =
        stops::settle_waiting(&mut state, &settings, Some(&doc1), 3, Some("w1")).expect("controls");
    assert_eq!(go["allowedBy"], "controls");
    assert_eq!(
        state.inbox.last().unwrap()["text"],
        "C5 board goes on: the brief's controls say go (\"no need to ask\")."
    );
    assert_eq!(state.boards.last().unwrap()["stop"], "C5");
    assert_eq!(state.boards.last().unwrap()["by"], "settings");

    // Auto mode lets a stop go on and says so. A stop the brief sets to ask still waits, and
    // so does one with a choice only the person can make.
    let auto = kino_schema::DashboardSettings {
        approval_mode: kino_schema::ApprovalMode::Auto,
        ..Default::default()
    };
    state.brief = Some(json!({ "controls": { "stops": { "rough": "ask" } } }));
    state.stops.push(waiting("C6", "rough"));
    let settle = |state: &mut kino_store::AgentState| {
        stops::settle_waiting(state, &auto, Some(&doc1), 3, Some("w1"))
    };
    assert_eq!(settle(&mut state), None);
    assert!(!stops::goes_on_alone(&state, &auto, "rough"));
    state.brief = Some(json!({ "treatments": { "list": [{ "idea": "a" }] } }));
    assert_eq!(settle(&mut state), None);
    assert!(!stops::goes_on_alone(&state, &auto, "rough"));
    state.brief = Some(json!({}));
    let by_auto = settle(&mut state).expect("auto");
    assert_eq!(by_auto["allowedBy"], "auto");
    assert!(stop_answer::how_passed(&by_auto).starts_with("allowed by Auto mode"));
    assert!(order::round_passed(&state, &by_auto));
    assert!(stops::goes_on_alone(&state, &auto, "rough"));
    state.stops.push(waiting("C7", "board"));
    settle(&mut state).expect("auto board");
    assert_eq!(state.boards.last().unwrap()["by"], "auto");
    // Changed after that, it asks again with every shot: the person approved none of them.
    let lapsed = board::settle_board(&mut state, &doc1, &doc_lapse, 9).expect("lapsed");
    assert_eq!(
        lapsed["next"],
        "C7 (allowed by Auto mode) no longer covers the board: ask again (notes checkpoint {id:\"board\"})."
    );
    assert!(state.boards.last().unwrap()["lapsed"].is_object());
    assert_eq!(board_ask::lapsed_changes(&state, &doc_lapse), None);
    // The person's own answer wins over Auto mode: their redo is recorded.
    let mut asked = waiting("C8", "rough");
    asked["question"] = json!("Approve the rough cut?");
    asked["askedAt"] = json!("2026-12-22T00:00:00Z");
    state.stops.push(asked);
    let on = stops::AnsweredOn {
        doc: Some(&doc1),
        rev: 3,
        work: Some("w1"),
    };
    let no = stops::StopDecision::Reject;
    stops::dashboard_answer(&mut state, &auto, &on, "C8", no, Some("warmer")).expect("redo");
    assert_eq!(state.stops.last().unwrap()["status"], "rejected");

    // The storyboard checkpoint (boardCheckpoint) asks the person with the board's shots; a
    // re-ask after a redo says which named shots changed, changed unasked or were missed.
    let settings = kino_schema::DashboardSettings::default();
    let shot = |id: &str, cue: f64, dur: f64| BoardShot {
        id: id.to_string(),
        cue,
        dur,
        ..make_shot(0.0)
    };
    let board_a = Board {
        shots: vec![
            shot("S1", 0.0, 5.0),
            shot("S2", 5.0, 7.0),
            shot("S3", 12.0, 8.0),
        ],
        ..b1.clone()
    };
    let doc_a = with_board(&board_a);
    let mut state = kino_store::AgentState {
        brief: Some(
            json!({ "fields": { "message": { "text": "Fast local motion engine" }, "never": { "text": "no glow", "by": "agent" } } }),
        ),
        ..Default::default()
    };
    let nothing = Value::Null;
    let given = board_ask::Given {
        all: false,
        fresh: None,
        words: &nothing,
        sound_files: false,
        client: None,
        waived: "3 waived (crop_no_subject 2, held_static all)",
        heard: "Lines: your clips say 1 line; none is heard (L2.3 \"hi\").",
        names: &Default::default(),
        // 2 of 3 footage files are portrait: the 16:9 frame is asked about.
        footage: &[(1080.0, 1920.0), (720.0, 1280.0), (1920.0, 1080.0)],
        style_frame: None,
    };
    let step = |state: &mut kino_store::AgentState, doc: &Document, rev: u64| {
        board_ask::checkpoint_step(state, &settings, doc, rev, "w", &given)
    };
    let refused = step(&mut state, &doc, 8).err().expect("no board");
    assert_eq!(refused.code, "board_first");
    // No designed move on the hook or the payoff: refused with the moves that fit them.
    let refused = step(&mut state, &doc_a, 9).err().expect("no key move");
    assert_eq!(
        (refused.code.as_str(), refused.message.as_str()),
        (
            "move_needed",
            "board refused: no designed move on the hook or payoff (shots 1, 3). Give one of shots 1, 3 a move of its own {kind:\"drawn\", own:\"<what happens, made of what>\"} (built as a GPU program), or a designed one {kind, name, ref} (library {topic:\"moves\"}), then ask again; every other shot can stay a plain cut (move {none:\"cut\"}). A film meant to be plain says why on one of them instead (move {none:\"<3 words or more>\"}). Fits: shot 1 (hook, footage): camera window-punch-in (phone-film@3.13) or camera frame reframe (agent-launch@11.25); shot 3 (payoff, last shot): type logo-settle as a quiet end (agent-launch@50.4) or transition whip (calendar-launch@19.95)."
        )
    );
    // A written reason to stay plain is a choice made, as a documentary makes it.
    let mut quiet = board_a.shots.clone();
    quiet[0].move_spec = Some(kino_schema::BoardMove::Plain {
        none: "quiet documentary, plain cuts".into(),
    });
    assert!(crate::move_picks::moves_needed(&quiet, &Default::default(), None).is_none());
    let mut board_a = board_a;
    board_a.shots[0].move_spec = Some(kino_schema::BoardMove::Designed {
        kind: kino_schema::BoardMoveKind::Camera,
        name: "frame".to_string(),
        reference: "agent-launch@11.25".to_string(),
        planned: None,
    });
    let doc_a = with_board(&board_a);
    let asked = step(&mut state, &doc_a, 9)
        .map_err(|refused| refused.message)
        .expect("asked");
    let ask = asked.data["ask"].as_str().unwrap().to_string();
    let width = doc_a.scenes[0].width;
    assert!(
        asked
            .text
            .starts_with("waiting_for_you C1 board \u{b7} rev 9\nask:\n")
    );
    assert!(ask.starts_with(&format!(
        "The storyboard is ready (C1): 3 shots, 20 s, {width}\u{d7}"
    )));
    assert!(ask.contains(
        "\nShape: 16:9 (1280x720) is my guess; your footage is 9:16 (2 of 3). Name a shape or a place to keep 16:9; any other reply makes it 9:16 like the footage.\n3 waived (crop_no_subject 2, held_static all)\nLines: your clips say 1 line; none is heard (L2.3 \"hi\").\nBrief: Fast local motion engine\n"
    ));
    assert_eq!(
        state.stops[0]["shape"],
        json!({ "scene": "16:9", "footage": "9:16", "size": [720, 1280] })
    );
    assert!(ask.contains("\nBans I guessed (which are yours?): never: no glow\n"));
    assert!(ask.contains("\nShot 2, 5\u{2013}12 s: no subject marked; no text.\n"));
    assert!(ask.ends_with(
        "No sound effects. Send me sound files, or say so and I add a few from kino's library."
    ));
    assert_eq!(state.stops[0]["question"], ask.as_str());
    assert_eq!(state.stops[0]["shown"], json!(["S1", "S2", "S3"]));
    // Asked again while it waits: the same ask, nothing new.
    let again = step(&mut state, &doc_a, 9)
        .map_err(|refused| refused.message)
        .expect("waits");
    assert_eq!(
        (again.data["ask"].as_str(), state.stops.len()),
        (Some(ask.as_str()), 1)
    );
    // Asked again with a style frame drawn: the round keeps it, and the answer says it goes
    // with the ask.
    let frame = json!({ "shot": "S1", "type": "all caps, heavy sans", "text": "FAST",
        "family": "Inter", "weight": 800, "size": null, "fill": "#ffffff", "y": 50 });
    let framed = board_ask::Given {
        style_frame: Some(&frame),
        ..given
    };
    let shown = board_ask::checkpoint_step(&mut state, &settings, &doc_a, 9, "w", &framed)
        .map_err(|refused| refused.message)
        .expect("waits");
    assert_eq!(state.stops[0]["styleFrame"], frame);
    assert_eq!(
        shown.data["styleFrame"],
        json!({ "shot": "S1", "type": "all caps, heavy sans" })
    );
    assert!(shown.text.contains(&format!(
        "{ask}\nstyle frame (all caps, heavy sans): attached; send it with the ask, no question about it.\nstep: "
    )));
    // A redo naming shots 2 and 3; then shot 2 changes as asked, shot 1 without being asked.
    state.stops[0]["status"] = json!("rejected");
    state.stops[0]["readAs"] = json!("redo");
    state.stops[0]["named"] = json!(["S2", "S3"]);
    board::record_board_answer(&mut state, &doc_a, "C1", "redo", "chat");
    let mut board_b = board_a.clone();
    board_b.shots[0].pacing = BoardPacing::Free;
    board_b.shots[1].in_point = BoardInPoint::Seconds(3.0);
    let doc_b = with_board(&board_b);
    let reasked = step(&mut state, &doc_b, 10)
        .map_err(|refused| refused.message)
        .expect("asked again");
    let ask = reasked.data["ask"].as_str().unwrap();
    assert!(ask.contains(
        "\nChanged as you asked in C1: shot 2.\nChanged without being asked: shot 1 (pacing).\nNamed but not changed: shot 3.\n"
    ));
    assert!(reasked.text.starts_with("waiting_for_you C2 board"));
    assert_eq!(state.stops[1]["redone"]["missed"], json!(["S3"]));
    // Approved: asking again says the board passed.
    state.stops[1]["status"] = json!("approved");
    state.stops[1]["readAs"] = json!("approve");
    board::record_board_answer(&mut state, &doc_b, "C2", "approve", "chat");
    let passed = step(&mut state, &doc_b, 10)
        .map_err(|refused| refused.message)
        .expect("passed");
    assert!(
        passed.text.starts_with("C2 board passed at rev 10 ("),
        "{}",
        passed.text
    );
    assert!(passed.text.ends_with("; nothing changed since. Go on."));

    // Saving the about line searches titles for it (findOrigin) and keeps what the subject is
    // known for as state.origin, in the call's bookkeeping write; the same quote is not
    // searched again.
    use std::os::unix::fs::PermissionsExt;
    let ws = TempWorkspace::new("brief-origin");
    let rows = (0..7)
        .map(|k| {
            let title = if k < 5 { "Keeper lantern" } else { "keeper storm" };
            format!(
                "{{\"id\":\"vidAAAAAAA{k}\",\"title\":\"{title} {k}\",\"duration\":60,\"view_count\":{}}}\n",
                900 - k * 100
            )
        })
        .collect::<String>();
    let results = ws.dir.join("results.jsonl");
    std::fs::write(&results, rows).expect("results");
    let log = ws.dir.join("yt-dlp.log");
    let stub = ws.dir.join("yt-dlp");
    let script = format!(
        "#!/bin/sh\necho \"$@\" >> '{}'\ncat '{}'\n",
        log.display(),
        results.display()
    );
    std::fs::write(&stub, script).expect("stub");
    std::fs::set_permissions(&stub, std::fs::Permissions::from_mode(0o755)).expect("chmod");
    let mut cfg = ServiceConfig::new(&ws.dir);
    cfg.ytdlp = Some(stub);
    let svc = AgentService::open(cfg).expect("open AgentService");
    let pid = create_sample_project(&svc, "Origin").await;
    let about = json!({ "project": pid, "action": "brief", "fields": {
        "ask": "Make an edit of the keeper for my phone",
        "about": { "text": "the keeper", "by": "you", "quote": "keeper" } } });
    let caller = CallerContext::for_channel("test");
    let saved = Box::pin(svc.call(ToolVerb::Notes, about.clone(), caller.clone()))
        .await
        .expect("brief");
    assert!(saved.ok, "{}", saved.text);
    assert!(saved.data.get(crate::origin::ORIGIN_KEY).is_none());
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(state.extra["origin"]["query"], "keeper");
    assert_eq!(
        state.extra["origin"]["words"],
        json!([{ "word": "lantern", "count": 5, "of": 7 }])
    );
    assert_eq!(state.extra["origin"]["top"][0]["views"], 900);
    let again = Box::pin(svc.call(ToolVerb::Notes, about, caller))
        .await
        .expect("brief again");
    assert!(again.ok, "{}", again.text);
    let asked = std::fs::read_to_string(&log).expect("log");
    assert_eq!(asked.matches("ytsearch20:keeper").count(), 1, "{asked}");
}
