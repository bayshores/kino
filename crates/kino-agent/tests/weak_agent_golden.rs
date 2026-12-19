//! Real non-mocked `AgentService` + `kino-audio` weak-agent golden integration tests.
//!
//! Uses isolated temporary directories under `std::env::temp_dir()` (cleaned up on Drop)
//! and never touches `~/Library/Application Support/kino` or plays audio.

use std::collections::BTreeMap;
use std::f32::consts::PI;
use std::path::{Path, PathBuf};

use kino_agent::{AgentService, CallerContext, ServiceConfig, ToolVerb};
use kino_audio::{
    AudioMixer, MixerConfig, MixerTrack, StereoAudio, apply_true_peak_guard, db_to_linear,
};
use kino_store::HouseMemoryRecord;
use serde_json::{Value, json};
use uuid::Uuid;

struct TempDataDir(PathBuf);

impl TempDataDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("kino-{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn blocking_count(check_data: &Value) -> usize {
    if let Some(n) = check_data["summary"]["errors"].as_u64() {
        return n as usize;
    }
    check_data["findings"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter(|f| f["severity"] == "error" && f["waived"] != true)
                .count()
        })
        .unwrap_or(0)
}

#[tokio::test]
async fn anti_repetition_recall_persists_house_memory_and_excludes_self() {
    let tmp = TempDataDir::new("golden-recall");
    let svc = AgentService::open(ServiceConfig::new(tmp.path().to_path_buf())).expect("service");
    let caller = CallerContext::for_channel("test");

    let alpha = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "Alpha Campaign" }),
            caller.clone(),
        )
        .await
        .expect("create alpha");
    let pid_a = alpha.data["project"].as_str().expect("pid_a").to_string();

    let beta = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "Beta Cut" }),
            caller.clone(),
        )
        .await
        .expect("create beta");
    let pid_b = beta.data["project"].as_str().expect("pid_b").to_string();

    svc.call(
        ToolVerb::Edit,
        json!({
            "project": pid_a,
            "ops": [
                { "op": "update_scene", "properties": { "duration": 4.0, "background": "#101218" } },
                {
                    "op": "add_layer",
                    "layer": {
                        "type": "text", "name": "HeroTitle", "text": "NIGHT RUN",
                        "x": 160, "y": 320, "width": 1200, "height": 180,
                        "fontFamily": "Big Shoulders", "fontSize": 120, "fontWeight": 900,
                        "fill": "#f4f4f0"
                    }
                }
            ]
        }),
        caller.clone(),
    )
    .await
    .expect("edit alpha");

    let mut extra = BTreeMap::new();
    extra.insert(
        "fonts".to_string(),
        json!(["big shoulders", "bricolage grotesque"]),
    );
    extra.insert(
        "deckCards".to_string(),
        json!(["mask-wipe", "slow-push", "type-words", "split-screen"]),
    );
    svc.house()
        .record(HouseMemoryRecord {
            project_id: pid_a.clone(),
            name: "Alpha Campaign".to_string(),
            family: "kinetic".to_string(),
            rev: 1,
            sig_version: 1,
            saved_at: "2026-12-18T12:00:00Z".to_string(),
            moments: vec![json!({ "at": 0.0, "kind": "title" })],
            struct_version: Some(1),
            structure: Some(json!({ "beats": 3 })),
            type_version: Some(1),
            type_sig: Some(json!({ "family": "display" })),
            extra,
        })
        .expect("record house memory");

    let house_file = svc.house().file_of(&pid_a);
    assert!(
        house_file.exists(),
        "expected <data>/house/ record at {house_file:?}"
    );
    let raw: Value =
        serde_json::from_str(&std::fs::read_to_string(&house_file).expect("read house"))
            .expect("parse house json");
    assert_eq!(raw["projectId"], json!(pid_a));
    assert_eq!(
        raw["fonts"],
        json!(["big shoulders", "bricolage grotesque"])
    );
    assert_eq!(
        raw["deckCards"],
        json!(["mask-wipe", "slow-push", "type-words", "split-screen"])
    );

    // Querying Project A excludes itself.
    assert!(
        svc.house()
            .others(&pid_a, Some("Alpha Campaign"))
            .is_empty(),
        "HouseMemory::others must exclude querying project"
    );

    // Querying Project B includes Project A's signature so Recall steers fonts/decks away.
    let others_b = svc.house().others(&pid_b, Some("Beta Cut"));
    assert_eq!(others_b.len(), 1);
    assert_eq!(others_b[0].project_id, pid_a);
    assert_eq!(
        others_b[0].extra.get("fonts"),
        Some(&json!(["big shoulders", "bricolage grotesque"]))
    );
    assert_eq!(
        others_b[0].extra.get("deckCards"),
        Some(&json!([
            "mask-wipe",
            "slow-push",
            "type-words",
            "split-screen"
        ]))
    );

    // Running a real `check` on Project B reads `<data>/house/` cleanly without failing.
    let check_b = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid_b, "pixels": false }),
            caller,
        )
        .await
        .expect("check beta");
    assert!(check_b.data.is_object(), "expected structured check report");
}

#[tokio::test]
async fn one_call_broken_scene_recovery_drops_over_twelve_blockers() {
    let tmp = TempDataDir::new("golden-broken");
    let svc = AgentService::open(ServiceConfig::new(tmp.path().to_path_buf())).expect("service");
    let caller = CallerContext::for_channel("test");

    let created = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "Broken Scene Recovery" }),
            caller.clone(),
        )
        .await
        .expect("create");
    let pid = created.data["project"].as_str().expect("pid").to_string();

    // Build a scene with >12 real defects across font_fallback, contrast, text_collision,
    // stacked_label, and reading_time.
    let mut ops = vec![
        json!({ "op": "update_scene", "properties": { "duration": 6.0, "background": "#ffffff" } }),
        json!({
            "op": "add_layer",
            "layerType": "text",
            "properties": {
                "name": "Eyebrow", "role": "label", "text": "NEW",
                "x": 360, "y": 140, "width": 300, "height": 40,
                "fontFamily": "Inter", "fontSize": 22, "fill": "#f2f2f2"
            }
        }),
        json!({
            "op": "add_layer",
            "layerType": "text",
            "properties": {
                "name": "Head", "role": "headline", "text": "Launch",
                "x": 360, "y": 195, "width": 600, "height": 90,
                "fontFamily": "NonExistentDisplayFace", "fontSize": 72, "fontWeight": 700,
                "fill": "#f0f0f0"
            }
        }),
        json!({
            "op": "add_layer",
            "layerType": "text",
            "properties": {
                "name": "ClashHead", "text": "Today",
                "x": 360, "y": 265, "width": 600, "height": 90,
                "fontFamily": "Inter", "fontSize": 72, "fontWeight": 700,
                "fill": "#ededed"
            }
        }),
    ];
    for i in 0..8 {
        ops.push(json!({
            "op": "add_layer",
            "layerType": "text",
            "properties": {
                "name": format!("Defect{i}"),
                "text": format!("Too faint and missing font item {i} with long copy"),
                "x": 120,
                "y": 420 + i * 70,
                "width": 900,
                "height": 60,
                "fontFamily": format!("MissingFont_{i}"),
                "fontSize": 28,
                "fill": "#f4f4f4"
            },
            "animations": [
                { "kind": "show", "start": 0.0 },
                { "kind": "hide", "start": 0.4 }
            ]
        }));
    }

    svc.call(
        ToolVerb::Edit,
        json!({ "project": pid, "ops": ops }),
        caller.clone(),
    )
    .await
    .expect("seed broken scene");

    let before = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "pixels": false }),
            caller.clone(),
        )
        .await
        .expect("check before");
    let before_errors = blocking_count(&before.data);
    assert!(
        before_errors > 12,
        "expected >12 initial blockers, got {before_errors}: {}",
        before.text
    );

    let after = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "fix": "auto", "pixels": false }),
            caller.clone(),
        )
        .await
        .expect("check fix auto");
    let after_errors = blocking_count(&after.data);
    assert!(
        after_errors < before_errors,
        "expected 1-call check {{fix:\"auto\"}} to drop blockers strictly: {before_errors} -> {after_errors} ({})",
        after.text
    );

    // Ensure no auto-added scrim/plate layer is left permanently un-animated on a timed layer.
    let entry = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .expect("read doc")
        .expect("doc exists");
    for layer in &entry.document.scenes[0].layers {
        let lower = layer.name.to_ascii_lowercase();
        if lower.contains("plate") || lower.contains("scrim") {
            assert!(
                !layer.animations.is_empty(),
                "auto-created plate {} must inherit timing animations",
                layer.name
            );
        }
    }
}

#[tokio::test]
async fn check_auto_fix_never_increases_blockers_on_mixed_fixable_and_trapped_scene() {
    let tmp = TempDataDir::new("golden-rollback");
    let svc = AgentService::open(ServiceConfig::new(tmp.path().to_path_buf())).expect("service");
    let caller = CallerContext::for_channel("test");

    let created = svc
        .call(
            ToolVerb::Project,
            json!({ "action": "create", "name": "Rollback Safety" }),
            caller.clone(),
        )
        .await
        .expect("create");
    let pid = created.data["project"].as_str().expect("pid").to_string();

    // Mix a clean fixable defect (low-contrast text + unknown font) with edge-trapped colliding text.
    svc.call(
        ToolVerb::Edit,
        json!({
            "project": pid,
            "ops": [
                { "op": "update_scene", "properties": { "duration": 2.0, "background": "#101218" } },
                {
                    "op": "add_layer",
                    "layerType": "text",
                    "properties": {
                        "name": "FixableText", "text": "Fix me",
                        "x": 200, "y": 400, "width": 600, "height": 90,
                        "fontFamily": "UnknownFamilyXYZ", "fontSize": 64, "fill": "#1a1c24"
                    }
                },
                {
                    "op": "add_layer",
                    "layerType": "text",
                    "properties": {
                        "name": "TrappedTop", "text": "Top Edge One",
                        "x": 40, "y": 10, "width": 600, "height": 80,
                        "fontFamily": "Inter", "fontSize": 64, "fill": "#ffffff"
                    }
                },
                {
                    "op": "add_layer",
                    "layerType": "text",
                    "properties": {
                        "name": "TrappedTwo", "text": "Top Edge Two",
                        "x": 40, "y": 24, "width": 600, "height": 80,
                        "fontFamily": "Inter", "fontSize": 64, "fill": "#ffffff"
                    }
                }
            ]
        }),
        caller.clone(),
    )
    .await
    .expect("edit rollback scene");

    let before = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "pixels": false }),
            caller.clone(),
        )
        .await
        .expect("check before");
    let before_errors = blocking_count(&before.data);
    assert!(before_errors > 0, "expected initial blockers");

    let after = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "fix": "auto", "pixels": false }),
            caller,
        )
        .await
        .expect("check auto");
    let after_errors = blocking_count(&after.data);
    assert!(
        after_errors <= before_errors,
        "auto-fix must never increase blocking findings: {before_errors} -> {after_errors}"
    );
    assert!(
        after_errors < before_errors,
        "valid fixable defects must still be reduced despite trapped edge layers: {before_errors} -> {after_errors}"
    );
}

#[test]
fn kino_audio_micro_fade_and_true_peak_guard_protect_real_waveforms() {
    let sr = 48_000_u32;

    // 1. Full-scale DC clip with explicit zero fades still gets automatic micro-fades (no click jump).
    let dc = StereoAudio::new(
        vec![0.8_f32; sr as usize],
        vec![0.8_f32; sr as usize],
        sr,
        sr,
        2,
    );
    let mut mixer = AudioMixer::new(MixerConfig {
        sample_rate: sr,
        ..MixerConfig::default()
    });
    mixer.add_track(MixerTrack::new("dc", std::sync::Arc::new(dc)).with_fades(0.0, 0.0));
    let out = mixer.render_all(1.0);
    assert!(out.left[0].abs() < 0.05, "start click: {}", out.left[0]);
    assert!(
        out.left[out.left.len() - 1].abs() < 0.05,
        "end click: {}",
        out.left[out.left.len() - 1]
    );
    assert!(out.left.iter().all(|s| s.is_finite()));

    // 2. Short clip (< 30 ms) caps overlapping micro-fades safely with finite output.
    let short_len = (sr as f32 * 0.02) as usize;
    let short = StereoAudio::new(
        vec![0.9_f32; short_len],
        vec![0.9_f32; short_len],
        sr,
        sr,
        2,
    );
    let mut short_mixer = AudioMixer::new(MixerConfig {
        sample_rate: sr,
        ..MixerConfig::default()
    });
    short_mixer
        .add_track(MixerTrack::new("short", std::sync::Arc::new(short)).with_fades(0.0, 0.0));
    let short_out = short_mixer.render_all(0.02);
    assert!(short_out.left.iter().all(|s| s.is_finite()));
    assert!(short_out.left[0].abs() < 0.1);

    // 3. True-peak guard clamps +3 dBFS overshoot plus NaN/Inf spikes to <= -1.0 dBTP.
    let len = sr as usize;
    let mut left: Vec<f32> = (0..len)
        .map(|i| 1.41 * (2.0 * PI * 440.0 * i as f32 / sr as f32).sin())
        .collect();
    let mut right = left.clone();
    left[100] = f32::NAN;
    right[200] = f32::INFINITY;
    let mut hot = StereoAudio::new(left, right, sr, sr, 2);
    let atten_db = apply_true_peak_guard(&mut hot, -1.0);
    let ceiling = db_to_linear(-1.0) as f32;
    assert!(
        atten_db < 0.0,
        "expected negative attenuation, got {atten_db}"
    );
    for (l, r) in hot.left.iter().zip(hot.right.iter()) {
        assert!(l.is_finite() && r.is_finite(), "non-finite sample leaked");
        assert!(
            l.abs() <= ceiling + 1e-4 && r.abs() <= ceiling + 1e-4,
            "sample exceeded -1.0 dBTP ceiling {ceiling}: ({l}, {r})"
        );
    }

    // 4. Quiet waveform already below -1.0 dBTP returns 0.0 attenuation untouched.
    let quiet_vals = vec![0.25_f32; 2048];
    let mut quiet = StereoAudio::new(quiet_vals.clone(), quiet_vals.clone(), sr, sr, 2);
    assert_eq!(apply_true_peak_guard(&mut quiet, -1.0), 0.0);
    assert_eq!(quiet.left, quiet_vals);
}
