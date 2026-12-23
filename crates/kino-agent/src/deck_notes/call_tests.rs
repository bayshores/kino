//! Tests of `deck_notes` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn notes_deck_deals_rerolls_and_swaps_and_publish_answers() {
    let ws = TempWorkspace::new("notes-deck");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Deck Test").await;
    let notes = |input: Value| svc.call(ToolVerb::Notes, input, caller.clone());
    let dealt = notes(json!({ "project": pid, "action": "deck" }))
        .await
        .expect("deck");
    assert!(dealt.text.starts_with("deck (seed "), "{}", dealt.text);
    let state = svc.agent_state().read(&pid).await.expect("state");
    let deck = state.deck.expect("a dealt deck");
    assert!(deck["dealtAt"].is_string() && deck["swaps"] == json!([]));
    // Asked again, the same hand; a reroll deals the next one.
    let again = notes(json!({ "project": pid, "action": "deck" }))
        .await
        .expect("deck");
    assert_eq!(again.text, dealt.text);
    let rerolled = notes(json!({ "project": pid, "action": "deck", "reroll": true }))
        .await
        .expect("reroll");
    assert!(
        rerolled.text.starts_with(&format!(
            "dealt again (deal {}).",
            deck["reroll"].as_u64().unwrap_or(0) + 2
        )),
        "{}",
        rerolled.text
    );
    let hand = rerolled.data["deck"].clone();
    let out = hand["cards"][0]["tag"]
        .as_str()
        .expect("a card")
        .to_string();
    // The hand is dealt at random: swap in the first technique the swap rules accept
    // (a move may only replace the hand's set piece).
    let incoming = ["dissolve", "fade-black", "zoom-through", "whip-pan"]
        .into_iter()
        .chain(kino_quality::techniques::TECHNIQUES.iter().map(|t| t.tag))
        .find(|tag| {
            crate::deck_notes::dealt_move(tag).is_none()
                && crate::deck_notes::swap_problem(
                    &hand,
                    &json!({ "out": out, "in": tag, "why": "too busy here" }),
                    &[],
                )
                .is_none()
        })
        .expect("a technique not in the hand");
    let swapped = notes(json!({ "project": pid, "action": "deck",
        "swap": { "out": out, "in": incoming, "why": "too busy here" } }))
    .await
    .expect("swap");
    assert!(
        swapped
            .text
            .starts_with(&format!("swapped {out} for {incoming}.")),
        "{}",
        swapped.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    let deck = state.deck.expect("deck");
    assert_eq!(deck["swaps"][0]["in"], json!(incoming));
    // status shows the saved deck in the line notes deck starts with.
    let status =
        |pid: String| svc.call(ToolVerb::Status, json!({ "project": pid }), caller.clone());
    let shown = status(pid.clone()).await.expect("status");
    let line = crate::deck_notes::deck_line(&deck);
    assert!(shown.text.lines().any(|one| one == line), "{}", shown.text);
    // Nobody is dealt a hand they did not ask for; once asked for, every status shows it.
    let fresh = create_sample_project(&svc, "Deck Status").await;
    let brief = json!({ "rev": 1, "confirmedRev": 1, "treatments": { "picked": { "index": 0 } } });
    svc.agent_state()
        .update(&fresh, |state| state.brief = Some(brief))
        .await
        .expect("brief");
    let none = status(fresh.clone()).await.expect("status");
    assert!(!none.text.contains("deck ("), "{}", none.text);
    notes(json!({ "project": fresh, "action": "deck" }))
        .await
        .expect("asked for a deck");
    let first = status(fresh.clone()).await.expect("status");
    assert!(first.data.get(crate::deck_notes::DEALT_KEY).is_none());
    let dealt_now = svc.agent_state().read(&fresh).await.expect("state");
    let dealt_now = dealt_now.deck.expect("the deck asked for");
    let line = crate::deck_notes::deck_line(&dealt_now);
    assert!(first.text.lines().any(|one| one == line), "{}", first.text);
    let second = status(fresh.clone()).await.expect("status");
    assert!(
        second.text.lines().any(|one| one == line),
        "{}",
        second.text
    );
    // A brief reads back with the deck its project asked for.
    let briefed = create_sample_project(&svc, "Deck Brief").await;
    let settled =
        json!({ "rev": 1, "confirmedRev": 1, "treatments": { "picked": { "index": 0 } } });
    svc.agent_state()
        .update(&briefed, |state| state.brief = Some(settled))
        .await
        .expect("brief");
    notes(json!({ "project": briefed, "action": "deck" }))
        .await
        .expect("asked for a deck");
    let read = notes(json!({ "project": briefed, "action": "brief" }))
        .await
        .expect("brief read");
    let kept = svc.agent_state().read(&briefed).await.expect("state");
    let kept = kept.deck.expect("the deck asked for");
    let line = crate::deck_notes::deck_line(&kept);
    assert!(read.text.lines().any(|one| one == line), "{}", read.text);
    assert_eq!(read.data["deck"]["line"], json!(line));
    // Labels saved after the deal deal again by themselves: the basis counts what each shows,
    // and every labeled reference counts in "seen in 1 of your 2 references".
    let label = |words: &str| json!([{ "at": 1.0, "kinds": ["overlay"], "words": words }]);
    let refs = json!({ "saved": ["yt:a", "yt:b", "yt:c"],
        "seen": { "yt:a": label("light leaks"), "yt:b": label("whip pan") } });
    svc.agent_state()
        .update(&fresh, |state| {
            state.extra.insert("references".into(), refs);
        })
        .await
        .expect("labels");
    status(fresh.clone()).await.expect("status");
    let relabeled = svc.agent_state().read(&fresh).await.expect("state");
    let relabeled = relabeled.deck.expect("deck");
    assert_eq!(relabeled["facts"]["labeledRefs"], 2, "{relabeled}");
    let basis = relabeled["basis"].as_str().unwrap_or("");
    // light leaks is not a card the deck deals; whip pan is.
    assert!(basis.contains(r#""seen":["whip-pan:1"]"#), "{basis}");
    let refused = notes(json!({ "project": pid, "action": "deck", "seed": 3 }))
        .await
        .expect_err("seed is not a deck field");
    assert_eq!(refused.code(), "bad_input");

    // publish reads, never writes: no found media here, the 3 common platforms.
    let published = notes(json!({ "project": pid, "action": "publish" }))
        .await
        .expect("publish");
    assert!(
        published
            .text
            .starts_with("Nothing in this video is found media"),
        "{}",
        published.text
    );
    assert_eq!(
        published.data["platforms"],
        json!(["youtube", "tiktok", "instagram"])
    );
    let named = notes(json!({ "project": pid, "action": "publish", "where": "tiktok" }))
        .await
        .expect("publish");
    assert!(
        named.text.contains("\nTikTok (vertical 9:16):\n"),
        "{}",
        named.text
    );
    let wrong = notes(json!({ "project": pid, "action": "publish", "where": "myspace" }))
        .await
        .expect_err("not a platform");
    assert_eq!(wrong.code(), "bad_input");
    // A found song with saved beats gets the library's nearest track as a ready swap.
    let song_id = "61-0001.wav";
    let song_record: kino_store::MediaRecord = serde_json::from_value(json!({
        "id": song_id, "src": format!("/api/media/{song_id}"), "name": "Song.wav",
        "mime": "audio/wav", "projectId": pid, "duration": 30.0,
        "credit": { "source": "youtube", "title": "Night Drive", "channel": "Some Band - Topic",
            "topic": true, "page": "https://example.com/v" },
    }))
    .expect("record");
    svc.media()
        .write_record(song_id, &song_record)
        .await
        .expect("record");
    let song_file = svc.media().media_path(song_id);
    std::fs::write(&song_file, b"RIFF").expect("song");
    let beats = json!({ "version": kino_audio_plan::beats::BEAT_ANALYSIS_VERSION,
        "beats": [0.5, 1.0], "bpm": 120.2 });
    std::fs::write(format!("{}.beats", song_file.display()), beats.to_string()).expect("beats");
    svc.call(
        ToolVerb::Edit,
        json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "audio",
            "name": "Song", "properties": { "src": format!("/api/media/{song_id}") } }] }),
        caller.clone(),
    )
    .await
    .expect("song layer");
    let swapped = notes(json!({ "project": pid, "action": "publish", "where": "youtube" }))
        .await
        .expect("publish");
    assert!(
        swapped.text.contains("- song \"Night Drive\" -> ")
            && swapped.text.contains("(the song is about 120 bpm), CC BY")
            && swapped
                .text
                .contains("\n  project {\"action\":\"import\",\"file\":\"music:"),
        "{}",
        swapped.text
    );
}
