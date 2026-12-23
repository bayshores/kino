//! Tests of `viewer` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{AgentError, CallerContext, ToolVerb};

#[tokio::test]
async fn viewer_and_critic_packets_record_their_answers() {
    let ws = TempWorkspace::new("look-viewer");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Viewer").await;
    let call = async |verb, mut input: serde_json::Value| {
        input["project"] = json!(pid);
        svc.call(verb, input, CallerContext::for_channel("test"))
            .await
    };
    let notes = async |input| call(ToolVerb::Notes, input).await;
    let beats = json!([{ "from": 0, "to": 5, "intent": "the viewer knows what the app does" }]);
    let saved = notes(json!({ "action": "intents", "beats": beats })).await;
    assert!(
        saved
            .expect("intents")
            .text
            .starts_with("intents saved for")
    );
    let packet = match call(ToolVerb::Look, json!({ "mode": "viewer" })).await {
        Err(AgentError::Render(_)) => return, // This machine has no graphics device.
        packet => packet.expect("viewer packet"),
    };
    // A frame every 0.5 s of the 5 s scene: 10 frames on 2 sheets, and heard.txt.
    assert_eq!(packet.data["sheets"].as_array().map(Vec::len), Some(2));
    let heard = packet.data["heard"].as_str().expect("heard.txt");
    assert!(
        std::fs::read_to_string(heard)
            .expect("read")
            .contains("No words are heard.")
    );
    assert!(
        packet
            .text
            .contains("You are seeing a video for the first time.")
    );
    let rev = packet.data["rev"].clone();
    let report = "Sheet 1: a red screen and nothing else.\nKEEP start=3 middle=3 end=2\nDRAG none\nCARED t=1";
    let matches = json!([{ "beat": 1, "got": "no", "note": "never saw the app" }]);
    let viewer =
        notes(json!({ "action": "viewer", "rev": rev, "report": report, "matches": matches }))
            .await;
    let viewer = viewer.expect("viewer report");
    assert_eq!(
        viewer.data["bugs"][0]["what"],
        "beat 1 missed: never saw the app"
    );

    let critique = call(ToolVerb::Look, json!({ "mode": "critique" })).await;
    let critique = critique.expect("critique packet");
    let text = std::fs::read_to_string(critique.data["packet"].as_str().expect("packet.txt"));
    let text = text.expect("read");
    assert!(text.starts_with("Video s1, 5 s"));
    // The motion trace from the quality model ends the critique packet.
    let trace = text
        .split_once("Motion trace (from the model, 0.5 s a line):\nmotion s1 0\u{2013}5s")
        .map(|(_, rest)| rest);
    assert!(trace.is_some_and(|t| t.contains(" quiet | ")), "{text}");
    assert!(critique.data["images"][0]["data"].is_string());
    let line = "P0 t=1 · title · nothing to read → add the app name at 1 s · the color";
    let round = notes(json!({ "action": "critique", "rev": rev, "lines": [line] })).await;
    let round = round.expect("critic round");
    assert!(round.text.contains("fix list"), "{}", round.text);
    assert_eq!(
        round.next.as_deref(),
        Some("edit {ops:[\"<the edit for: add the app name at 1 s>\"]}")
    );

    let verdict =
        json!({ "action": "verdict", "rev": rev, "words": "clear and quick", "best": true });
    let bar = notes(verdict).await.expect("verdict");
    assert!(
        bar.text.starts_with("bar saved: Viewer rev"),
        "{}",
        bar.text
    );
}
