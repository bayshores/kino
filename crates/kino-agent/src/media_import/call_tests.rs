//! Tests of `media_import` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call, place_logo};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn a_file_from_disk_takes_its_credit_at_import_or_in_an_edit() {
    let ws = TempWorkspace::new("disk-credit");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Credit").await;
    let logo = place_logo(&ws, &svc, &pid).await;
    let song = ws.dir.join("song.wav");
    let quiet = vec![0.1; 4_800];
    let audio = kino_audio::StereoAudio::new(quiet.clone(), quiet, 48_000, 4_800, 2);
    kino_audio::write_wav_file(&song, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
    let who = json!({ "title": "Night Drive", "maker": "A. Person", "license": "CC BY 4.0",
        "link": "https://example.com/v" });
    let import = json!({ "project": pid, "action": "import", "file": song, "credit": who });
    let agent = CallerContext::for_channel("mcp");
    let made = svc
        .call(ToolVerb::Project, import, agent)
        .await
        .expect("import");
    assert!(
        made.text.contains("credit kept with the file: "),
        "{}",
        made.text
    );
    let place = json!({ "op": "add_layer", "layerType": "audio", "name": "Song",
        "properties": { "src": made.data["media"]["src"] } });
    assert!(
        edit_call(&svc, json!({ "project": pid, "ops": [place] }))
            .await
            .ok
    );

    let credits = || async {
        let saved = svc
            .store()
            .get_project(&pid)
            .await
            .expect("get")
            .expect("p");
        let media = svc.media().read_all_records().expect("media");
        let scene = saved.document.scenes[0].id.as_str();
        let facts = crate::publish::sources_of(&saved.document, &media, &[], &[scene], None);
        let unknown: Vec<String> = facts.unknown.iter().map(|(id, _)| id.clone()).collect();
        (
            saved.revision,
            unknown,
            crate::publish::credits_text(&facts),
        )
    };
    // The same file imported again keeps its credit, and takes what the new call adds.
    for (more, line) in [
        (json!(null), "\"Night Drive\" by A. Person, CC BY 4.0"),
        (
            json!({ "maker": "A. N. Person" }),
            "\"Night Drive\" by A. N. Person, CC BY 4.0",
        ),
    ] {
        let again = json!({ "project": pid, "action": "import", "file": song, "credit": more });
        let made = svc
            .call(ToolVerb::Project, again, CallerContext::for_channel("mcp"))
            .await
            .expect("import again");
        assert_eq!(
            made.data["media"]["credit"]["line"],
            format!("{line} (https://example.com/v)"),
            "{}",
            made.text
        );
    }
    let (rev, unknown, text) = credits().await;
    assert_eq!(unknown, [logo]);
    assert!(
        text.contains("\"Night Drive\" by A. Person, CC BY 4.0")
            && text.contains("https://example.com/v"),
        "{text}"
    );
    // An edit credits what a layer plays. The video did not change, so its revision stays.
    let add = json!({ "op": "credit", "layer": "Logo",
        "credit": { "title": "Mark", "maker": "B. Person", "license": "CC BY 4.0" } });
    let dry = json!({ "project": pid, "dry_run": true, "ops": [add] });
    assert!(edit_call(&svc, dry).await.ok);
    assert_eq!(credits().await.1.len(), 1);
    let added = edit_call(&svc, json!({ "project": pid, "ops": [add] })).await;
    assert!(added.ok, "{}", added.text);
    let (same_rev, unknown, text) = credits().await;
    assert_eq!((same_rev, unknown.len()), (rev, 0), "{}", added.text);
    assert!(text.contains("\"Mark\" by B. Person"), "{text}");
    // The same edit may delete the layer it credits: the file keeps the credit.
    let own = json!({ "op": "credit", "layer": "Logo", "credit": "own" });
    let gone = json!({ "op": "delete_layer", "layer": "Logo" });
    let both = edit_call(&svc, json!({ "project": pid, "ops": [own, gone] })).await;
    assert!(both.ok, "{}", both.text);
    let media = svc.media().read_all_records().expect("media");
    let kept = media.iter().find(|m| m.name.as_deref() == Some("logo.svg"));
    assert_eq!(
        kept.expect("logo").extra["credit"]["license"],
        crate::publish::OWN_WORK
    );
}
