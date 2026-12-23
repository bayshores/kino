//! Tests of `transcripts` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn speech_ops_read_the_kept_transcript_levels_and_sync_curves() {
    let ws = TempWorkspace::new("speech-ops");
    let svc = ws.service();
    // Four seconds of clicks; the words are a transcript kept beside the file, as whisper
    // would have kept it.
    let rate = 16_000u32;
    let mut left = vec![0.0f32; rate as usize * 4];
    for beat in 0..7 {
        let at = (beat as f64 * 0.55 * f64::from(rate)) as usize;
        for (i, sample) in left.iter_mut().skip(at).take(300).enumerate() {
            *sample = 0.8 * (1.0 - i as f32 / 300.0) * if i % 2 == 0 { 1.0 } else { -1.0 };
        }
    }
    let audio = kino_audio::StereoAudio::new(left.clone(), left, rate, rate, 2);
    let id = "0123abcd-0000-4000-8000-00000000c12c.wav";
    let wav = svc.media().media_path(id);
    std::fs::create_dir_all(wav.parent().expect("media dir")).expect("media dir");
    kino_audio::write_wav_file(&wav, &audio, kino_audio::WavSampleFormat::Pcm16).expect("wav");
    let model = crate::transcripts::current_model_name();
    let words = json!({ "version": 2, "model": model, "duration": 4.0, "tail": 4.0, "words": [
        { "text": "Hello", "start": 0.2, "end": 0.6, "p": 0.95 },
        { "text": "um", "start": 0.8, "end": 1.0, "p": 0.9 },
        { "text": "world.", "start": 1.2, "end": 1.7, "p": 0.95 },
    ] });
    crate::audio_measure::keep(&wav, &format!(".words-{model}"), &words);
    let pid = create_sample_project(&svc, "Speech").await;
    let src = format!("/api/media/{id}");
    // The style bible names a caption font this app has: add_captions with no fontFamily
    // takes it (`briefPicks` subtitle) and says so in the receipt.
    let brief =
        json!({ "style": { "fonts": { "caption": { "family": "Montserrat", "weight": "800" } } } });
    svc.agent_state()
        .update(&pid, |state| state.brief = Some(brief))
        .await
        .expect("brief");
    // add_captions {speech} reads the kept words; keep_line {line} finds the line in them;
    // cut_speech cuts word 1 ("um").
    let edited = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "audio", "name": "Voice", "properties": { "src": src } },
            { "op": "add_layer", "layerType": "audio", "name": "Take", "properties": { "src": src } },
            { "op": "add_captions", "speech": "Voice" },
            { "op": "keep_line", "layer": "Voice", "line": "hello" },
            { "op": "cut_speech", "layer": "Voice", "words": [1] },
        ] }),
    ))
    .await;
    assert!(edited.ok, "{}", edited.text);
    let reports = edited.data["reports"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let kept_line = reports
        .iter()
        .find(|r| r["operationType"] == json!("keep_line"))
        .expect("keep_line receipt");
    assert_eq!(kept_line["report"]["line"], json!("Hello"), "{kept_line}");
    // The leveled line is measured in the scene's mix (capKeptLinePeak): its peak against the
    // limiter's -1 dBFS ceiling, in the ways line or a note.
    assert_eq!(
        kept_line["report"]["peak"]["ceilingDbfs"],
        json!(-1.0),
        "{kept_line}"
    );
    let said = format!(
        "{} {}",
        kept_line["report"]["ways"], kept_line["report"]["notes"]
    );
    assert!(
        said.contains(", measured; limiter ceiling -1 dBFS"),
        "{said}"
    );
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let texts: Vec<&str> = doc.scenes[0]
        .layers
        .iter()
        .map(|l| l.text.as_str())
        .collect();
    assert!(texts.iter().any(|t| t.contains("Hello")), "{texts:?}");
    assert!(
        edited.text.contains(
            "add_captions face from the style bible's caption font Montserrat; fontFamily changes it"
        ),
        "{}",
        edited.text
    );
    let caption = doc.scenes[0]
        .layers
        .iter()
        .find(|l| l.text.contains("Hello"))
        .expect("caption");
    assert_eq!(
        (caption.font_family.as_str(), caption.font_weight),
        ("Montserrat", 800.0)
    );
    // A look drawn in its own face (editorial: Noto Serif), a fontFamily sent, or a kind face
    // this app does not have leaves the op as sent.
    for (op, brief) in [
        (
            json!({ "type": "add_captions", "look": "editorial" }),
            json!({ "style": { "fonts": { "caption": { "family": "Montserrat" } } } }),
        ),
        (
            json!({ "type": "add_captions", "fontFamily": "Inter" }),
            json!({ "style": { "fonts": { "caption": { "family": "Montserrat" } } } }),
        ),
        (
            json!({ "type": "add_captions" }),
            json!({ "fields": { "ask": { "text": "a podcast interview" } } }),
        ),
    ] {
        let mut sent = op.as_object().cloned().unwrap();
        assert_eq!(
            crate::speech_measure::caption_face(&svc, &doc, &mut sent, Some(&brief)).await,
            None
        );
        assert_eq!(Value::Object(sent), op);
    }
    // inspect speech:"Voice" (the line kept: "Hello") and the [file] form (every word of the
    // file) read the same kept transcript.
    for (input, words) in [
        (json!({ "project": pid, "speech": "Voice" }), 1),
        (
            json!({ "project": pid, "targets": ["speech:Voice[file]"] }),
            3,
        ),
    ] {
        let read = svc
            .call(ToolVerb::Inspect, input, CallerContext::for_channel("test"))
            .await
            .expect("inspect speech");
        assert!(
            read.ok && read.text.contains("saved transcript"),
            "{}",
            read.text
        );
        assert_eq!(read.data["words"], words, "{}", read.text);
    }
    // inspect cuts lists each cut with the kept words around it and the loudness change from
    // the waveform peaks kept beside the file (<file>.peaks).
    let peaks = kino_audio::AudioPeaksEnvelope::from_sidecar(
        kino_audio::extract_waveform_peaks_default(&audio),
    );
    std::fs::write(
        format!("{}.peaks", wav.display()),
        serde_json::to_vec(&peaks).unwrap(),
    )
    .expect("peaks");
    let cuts = svc
        .call(
            ToolVerb::Inspect,
            json!({ "project": pid, "targets": "cuts" }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("inspect cuts");
    // The cut voice's two pieces meet where "um" was cut, while Take plays on under them.
    assert!(
        cuts.ok
            && cuts.text.starts_with("rev 2\ncuts in s1 (1.8 s): 1 · words from whisper")
            && cuts.text.contains("\n0.8s L1 > L3 (L2 plays on) · before \"…Hello\" + \"…Hello\" MID-SENTENCE · after \"world.…\" · +0 dB"),
        "{}",
        cuts.text
    );
    assert_eq!(cuts.data["cuts"], 1);
    // duck_audio dips Take under the voice's kept words, by each sound's measured loudness,
    // kept as <file>.lufs.
    let ducked = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "duck_audio", "layer": "Take", "under": "Voice" }] }),
    ))
    .await;
    assert!(ducked.ok, "{}", ducked.text);
    let lufs: Value =
        serde_json::from_slice(&std::fs::read(format!("{}.lufs", wav.display())).expect("lufs"))
            .unwrap();
    assert_eq!(
        (lufs["version"].clone(), lufs["step"].clone()),
        (json!(1), json!(0.1))
    );
    // sync_clips matches the two clips' sound curves, kept as <file>.sync. Even clicks look
    // alike at every beat, so the engine finds 0 s but is not sure enough to move the clip.
    let synced = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "sync_clips", "layer": "Take", "to": "Voice" }] }),
    ))
    .await;
    assert!(
        synced
            .text
            .contains("0 s of \\\"Take\\\" = 0 s of \\\"Voice\\\"")
            || synced.text.contains("0 s of \"Take\" = 0 s of \"Voice\""),
        "{}",
        synced.text
    );
    assert!(std::path::Path::new(&format!("{}.sync", wav.display())).is_file());

    // Check hands reference_range each measured reference's look and heard voice, and the
    // whole lines the clips say (the original's rangeRefs and sceneLines), read only.
    let records = ws.dir.join("inspire/records");
    std::fs::create_dir_all(&records).expect("records dir");
    let heard = json!({ "voice": [[0.5, 2.0]], "change": { "at": 4.0 }, "lufs": -14.0 });
    for (id, look) in [("r1", 0.4), ("r2", 0.5)] {
        let mut record = json!({ "id": id, "title": id, "channel": "local file",
            "duration": 12.0, "look": { "brightness": look, "contrast": 0.3 } });
        if id == "r1" {
            record["heard"] = heard.clone();
            // Vision OCR text recorded in the reference fingerprint.
            record["fingerprint"] = json!({ "version": 1, "seconds": 12.0,
                "vision": { "text": true }, "text": { "share": 0.4, "onPlain": 0.5,
                "counts": { "whole": 2, "words": 4 } } });
        } else {
            record["look"]["darkShare"] = json!(0.25);
            record["file"] = json!(wav.to_string_lossy());
        }
        std::fs::write(records.join(format!("{id}.json")), record.to_string()).expect("record");
    }
    svc.agent_state()
        .update(&pid, |state| {
            let take = "color, type, sound: the whole look";
            let refs = json!({ "saved": ["r1", "r2"], "takes": { "r1": take, "r2": take } });
            state.extra.insert("references".into(), refs);
        })
        .await
        .expect("saved references");
    let state = svc.agent_state().read(&pid).await.expect("state");
    let entry = svc.store().get_project_readonly(&pid).await;
    let entry = entry.expect("read").expect("project");
    let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
    let looks: Vec<_> = facts
        .range_refs
        .iter()
        .map(|r| {
            (
                r.id.as_str(),
                r.fingerprint.as_ref().and_then(|f| f.brightness),
            )
        })
        .collect();
    assert_eq!(looks, [("r1", Some(0.4)), ("r2", Some(0.5))]);
    // reference_range's text row: 6 entrances over 12 s are 5 per 10 s; r2 read no text.
    let texts: Vec<_> = facts
        .range_refs
        .iter()
        .filter_map(|r| r.fingerprint.as_ref())
        .map(|f| (f.text_entrances_per_10s, f.text_share, f.text_on_plain))
        .collect();
    assert_eq!(
        texts,
        [(Some(5.0), Some(0.4), Some(0.5)), (None, None, None)]
    );
    let voice = facts.range_refs[0].heard.as_ref().expect("heard");
    assert_eq!(
        (
            voice.voice.clone(),
            voice.change.as_ref().and_then(|c| c.at)
        ),
        (Some(vec![vec![0.5, 2.0]]), Some(4.0))
    );
    assert!(facts.range_refs[1].heard.is_none() && !facts.range_refs[1].heard_pending);
    let dark = facts.range_refs[1].fingerprint.as_ref();
    assert_eq!(dark.and_then(|f| f.dark_share), Some(0.25));
    // reference_drift reads the same references (the original's `references: refs`).
    let mut ctx = kino_quality::CheckContext::default();
    facts.apply(&mut ctx, &entry.document.scenes[0].id);
    let shares: Vec<_> = ctx
        .references
        .iter()
        .map(|r| {
            (
                r.id.as_str(),
                r.fingerprint.as_ref().and_then(|f| f.text_share),
            )
        })
        .collect();
    assert_eq!(shares, [("r1", Some(0.4)), ("r2", None)]);
    // A full check that listens queues r2's sound measure once (measureHeardLater): pending
    // until its heard facts are kept on the record, then read from it.
    let later = crate::ref_heard::Later {
        listen: true,
        ytdlp: None,
        repo_root: None,
    };
    crate::ref_heard::measure_later(&ws.dir, &state, &later);
    let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
    assert!(facts.range_refs[1].heard_pending && !facts.range_refs[0].heard_pending);
    let mut kept = None;
    for _ in 0..600 {
        kept = crate::references::read_record(&ws.dir, "r2").and_then(|r| r.heard);
        if kept.is_some() && !crate::ref_heard::is_pending("r2") {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    }
    let kept = kept.expect("r2 heard");
    assert!(kept["by"] == "whisper" || (kept["by"] == "none" && kept["voice"].is_null()));
    assert!(
        kept["lufs"].is_number() && kept.get("change").is_some(),
        "{kept}"
    );
    let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
    assert!(facts.range_refs[1].heard.is_some() && !facts.range_refs[1].heard_pending);
    // A whole line only Take plays (the cut Voice pieces play part of it), in scene seconds.
    let said = json!({ "version": 2, "model": model, "duration": 4.0, "tail": 4.0, "words": [
        { "text": "We", "start": 0.25, "end": 0.5, "p": 0.95 },
        { "text": "ship", "start": 0.5, "end": 0.75, "p": 0.95 },
        { "text": "it", "start": 0.75, "end": 1.0, "p": 0.95 },
        { "text": "today.", "start": 1.0, "end": 1.5, "p": 0.95 },
    ] });
    crate::audio_measure::keep(&wav, &format!(".words-{model}"), &said);
    let facts = crate::check_facts::gather(&svc, &pid, &entry.document, &state, None);
    let line = kino_quality::ClipLineSpec {
        layer: "L2".into(),
        text: "We ship it today.".into(),
        from: 0.25,
        to: 1.5,
        slowed: false,
    };
    assert_eq!(facts.clip_lines, [line]);
    // Only the video scene's context gets them.
    let mut ctx = kino_quality::CheckContext::default();
    facts.apply(&mut ctx, &entry.document.scenes[0].id);
    assert_eq!((ctx.clip_lines.len(), ctx.range_refs.len()), (1, 2));
    // keep_line {sound} reads the clip's classified sounds kept beside the file (`.sounds-v1`,
    // as the kino-measure helper's --sounds answer would have kept them) as events.
    let laugh_id = "0123abcd-0000-4000-8000-00000000c12d.wav";
    let laugh_wav = svc.media().media_path(laugh_id);
    std::fs::copy(&wav, &laugh_wav).expect("second clip");
    crate::audio_measure::keep(
        &laugh_wav,
        ".sounds-v1",
        &json!({ "version": 1, "windows": [
            { "t": 0.0, "d": 0.4, "top": [["laughter", 0.9]], "db": -20.0 },
            { "t": 0.2, "d": 0.4, "top": [["laughter", 0.85]], "db": -21.0 },
        ] }),
    );
    let laugh = Box::pin(edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "audio", "name": "Laugh", "properties": { "src": format!("/api/media/{laugh_id}") } },
            { "op": "keep_line", "layer": "Laugh", "sound": "laughter" },
        ] }),
    ))
    .await;
    assert!(laugh.ok, "{}", laugh.text);
    let laughed = laugh.data["reports"]
        .as_array()
        .and_then(|r| r.iter().find(|r| r["operationType"] == json!("keep_line")))
        .cloned()
        .unwrap_or_default();
    assert_eq!(
        laughed["report"]["sound"]["label"],
        json!("laughter"),
        "{laughed}"
    );
}
