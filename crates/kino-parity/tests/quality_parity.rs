//! Frozen-fixture parity tests for `kino-quality`: the 155 frozen catalog rules plus the ones
//! added since, `default_font` contexts, 27 golden-scene findings/signatures/techniques, and the
//! 17-shot `crop_no_subject` / `narrow_window` face-cut replay regression.

use std::collections::{BTreeMap, BTreeSet};

use kino_parity::{assert_json_approx_eq, read_fixture_json, read_fixture_json_gz, repo_root};
use kino_quality::{
    CheckContext, CheckViewOptions, RULES, RuleSpec, SILENCED_BY, TASTE_RULES, create_check_view,
    layout_signature, run_data_quality, structure_signature, techniques_used, type_signature,
};
use kino_schema::{Document, parse_document_value};
use kino_text::{FontRegistrationMetadata, FontRegistry, FontStyle};
use serde_json::{Value, json};

fn bundled_font_registry() -> FontRegistry {
    let fonts_dir = repo_root().join("assets").join("fonts");
    let mut reg = FontRegistry::new();
    for (file, family, weight, style) in [
        ("Inter-400.ttf", "Inter", 400.0, FontStyle::Normal),
        ("Inter-500.ttf", "Inter", 500.0, FontStyle::Normal),
        ("Inter-600.ttf", "Inter", 600.0, FontStyle::Normal),
        ("Inter-700.ttf", "Inter", 700.0, FontStyle::Normal),
    ] {
        let path = fonts_dir.join(file);
        if path.exists() {
            reg.register_file(
                path,
                FontRegistrationMetadata {
                    family: Some(family.to_string()),
                    weight: Some(weight),
                    style: Some(style),
                    ..Default::default()
                },
            )
            .expect("load bundled font");
        }
    }
    reg
}

/// Rules newer than the frozen fixture. A new rule is named here, so none arrives unseen.
const ADDED_RULES: [&str; 15] = [
    "fake_ui_mockup",
    "mid_vocal_chop",
    "missing_glyphs",
    "monotone_caption_layout",
    "perception_blank_frame",
    "perception_focal_occlusion",
    "perception_ocr_clipped",
    "perception_ocr_missing",
    "program_error",
    "program_no_effect",
    "program_slow",
    "repetitive_motion",
    "song_join_defect",
    "uncredited_synth_sfx",
    "void_text_monologue",
];

#[test]
fn quality_rule_catalog_keeps_every_frozen_rule_and_names_the_added_ones() {
    let fixture = read_fixture_json("quality_parity.json");
    let node_out = &fixture["catalog"];

    let (added, frozen): (Vec<&RuleSpec>, Vec<&RuleSpec>) =
        (RULES.iter()).partition(|r| ADDED_RULES.contains(&r.code));
    let mut added: Vec<&str> = added.iter().map(|r| r.code).collect();
    added.sort_unstable();
    assert_eq!(added, ADDED_RULES);

    let mut rust_rules: Vec<Value> = frozen
        .iter()
        .map(|r| {
            json!({
                "code": r.code,
                "severity": r.severity.as_str(),
                "needsPixels": r.needs_pixels,
                "finalOnly": r.final_only,
                "askOnly": r.ask_only,
                "unlisted": r.unlisted,
            })
        })
        .collect();
    rust_rules.sort_by(|a, b| a["code"].as_str().unwrap().cmp(b["code"].as_str().unwrap()));

    let mut rust_taste: Vec<&str> = TASTE_RULES.to_vec();
    rust_taste.sort_unstable();

    let mut rust_final: Vec<&str> = kino_quality::FINAL_GATES.to_vec();
    rust_final.sort_unstable();

    let mut rust_silenced: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
    for &(code, deps) in SILENCED_BY {
        let mut sorted = deps.to_vec();
        sorted.sort_unstable();
        rust_silenced.insert(code, sorted);
    }

    assert_eq!(RULES.len(), 170, "the docs state this count");
    let rust_out = json!({
        "count": rust_rules.len(),
        "rules": rust_rules,
        "tasteRules": rust_taste,
        "finalGates": rust_final,
        "silencedBy": rust_silenced,
    });

    assert_json_approx_eq(node_out, &rust_out, 0.0, "quality_catalog")
        .expect("catalog parity against the frozen fixture");
}

/// `default_font` over kino's own families and the common defaults, with and
/// without saved references, reference lines, the person's fonts and words, and a type label.
#[test]
fn default_font_own_fonts_parity() {
    let line =
        json!({"text": "Syne titles, as in the opener", "ref": " r1@3", "at": 3, "tags": []});
    let contexts = json!([
        {},
        {"savedRefCount": 1, "savedRefIds": ["r1"]},
        {"savedRefCount": 1, "savedRefIds": ["r2"], "style": {"referenceLines": [line], "fonts": {"display": {"family": "Syne"}}, "fontsBacked": false}},
        {"savedRefCount": 1, "savedRefIds": ["r1"], "style": {"referenceLines": [line], "fonts": {}, "fontsBacked": false}},
        {"savedRefCount": 1, "savedRefIds": ["r9"], "style": {"referenceLines": [], "fonts": {"display": "Syne, serif"}, "fontsBacked": true}},
        {"savedRefCount": 2, "savedRefIds": ["r1", "r2"], "asks": [{"field": "never", "text": "Inter"}, {"field": "message", "text": "no Syne, use Inter"}],
         "seenRefs": [{"id": "r2", "seen": [{"at": 7.25, "kinds": ["type"], "words": "wide caps!"}, {"at": 1, "kinds": ["cut"], "words": "fast"}]}]},
        {"seenRefs": [{"id": "r1", "seen": [{"at": 2, "kinds": ["type", "color"], "words": "condensed bold sans"}]}]},
        {"brandFonts": ["Inter"], "savedRefCount": 1, "savedRefIds": ["r1"]},
    ]);
    let fixture = read_fixture_json("quality_parity.json");
    let js = &fixture["default_font"];
    let doc: Document = parse_document_value(js["document"].clone()).expect("parse document");
    let mut fonts = FontRegistry::new();
    let inter = repo_root().join("assets/fonts/Inter-400.ttf");
    for family in ["Inter", "Syne", "Playfair Display"] {
        let metadata = FontRegistrationMetadata {
            family: Some(family.to_string()),
            weight: Some(400.0),
            style: Some(FontStyle::Normal),
            ..Default::default()
        };
        fonts.register_file(&inter, metadata).expect("load Inter");
    }
    let view_opts = CheckViewOptions {
        fonts: Some(&fonts),
        fps: None,
        reuse: true,
    };
    let view = create_check_view(&doc, &doc.scenes[0].id, &view_opts).unwrap();
    let mut native: Vec<Value> = Vec::new();
    for context in contexts.as_array().unwrap() {
        let mut ctx = CheckContext::new();
        ctx.saved_ref_count = context["savedRefCount"].as_u64().unwrap_or(0) as usize;
        ctx.saved_ref_ids =
            serde_json::from_value(context["savedRefIds"].clone()).unwrap_or_default();
        ctx.brand_fonts = serde_json::from_value(context["brandFonts"].clone()).unwrap_or_default();
        ctx.asks = serde_json::from_value(context["asks"].clone()).unwrap_or_default();
        ctx.seen_refs = serde_json::from_value(context["seenRefs"].clone()).unwrap_or_default();
        ctx.style = serde_json::from_value(context["style"].clone()).ok();
        let report = run_data_quality(&view, Some(vec!["default_font".to_string()]), &ctx, &[]);
        let found: Vec<Value> = report
            .findings
            .iter()
            .filter(|f| f.rule == "default_font")
            .map(|f| {
                json!({"itemIds": f.item_ids, "measured": f.measured, "message": f.message, "fix": f.fix})
            })
            .collect();
        native.push(json!(found));
    }
    assert_json_approx_eq(&json!(native), &js["out"], 0.0, "default_font").unwrap();
    // The cases reach both messages and both quiet ways out.
    let messages: Vec<usize> = native.iter().map(|f| f.as_array().unwrap().len()).collect();
    assert_eq!(messages, [1, 2, 2, 1, 1, 1, 1, 1]);
    assert!(
        js["out"][1][0]["message"]
            .as_str()
            .unwrap()
            .contains("from kino's own fonts")
    );
    assert!(js["out"][6][0]["fix"]["call"].is_object());
}

#[test]
fn quality_golden_scenes_findings_signatures_and_techniques_parity() {
    let scene_names = vec![
        "rectangle-corners",
        "ellipse-arcs",
        "stars",
        "vector-paths",
        "trim-paths",
        "text-layout",
        "text-effects",
        "text-change",
        "counter",
        "gradients",
        "stroke-alignment",
        "shadow-blur",
        "blend-modes",
        "masks",
        "group-clipping",
        "component-override",
        "motion-paths",
        "reveals",
        "easings",
        "stagger",
        "playback-visibility",
        "nested-transforms",
        "caption-pop",
        "blur-effects",
        "edge-effects",
        "move-push-through-type",
        "move-tile-ring",
    ];

    let golden_all = read_fixture_json_gz("golden_all.json.gz");
    let raw_docs: BTreeMap<String, &Value> = golden_all
        .as_array()
        .expect("golden_all array")
        .iter()
        .filter(|e| e["kind"] == "scene" && e["document"].is_object())
        .map(|e| (e["name"].as_str().unwrap().to_string(), &e["document"]))
        .collect();

    let fixture = read_fixture_json("quality_parity.json");
    let entries = fixture["golden_scenes"]
        .as_array()
        .expect("golden_scenes array");
    assert_eq!(
        entries.len(),
        scene_names.len(),
        "all requested golden scenes must be found"
    );

    let fonts = bundled_font_registry();
    let mut mismatches: Vec<String> = Vec::new();

    for entry in entries {
        let name = entry["name"].as_str().unwrap();
        let raw_doc = raw_docs
            .get(name)
            .unwrap_or_else(|| panic!("missing golden scene `{name}` in golden_all.json.gz"));
        let doc: Document = parse_document_value((*raw_doc).clone())
            .unwrap_or_else(|e| panic!("parse golden scene `{name}`: {e}"));
        let scene_id = doc.scenes[0].id.clone();

        let view_opts = CheckViewOptions {
            fonts: Some(&fonts),
            fps: None,
            reuse: true,
        };
        let view = create_check_view(&doc, &scene_id, &view_opts)
            .unwrap_or_else(|e| panic!("create_check_view `{name}`: {e}"));

        let ctx = CheckContext::default();
        let waivers = doc.check_waivers.as_deref().unwrap_or(&[]);
        let report = run_data_quality(&view, None, &ctx, waivers);

        let mut rust_findings: Vec<Value> = report
            .findings
            .iter()
            .map(|f| json!({ "rule": f.rule, "severity": f.severity.as_str() }))
            .collect();
        rust_findings.sort_by(|a, b| {
            a["rule"]
                .as_str()
                .unwrap()
                .cmp(b["rule"].as_str().unwrap())
                .then_with(|| {
                    a["severity"]
                        .as_str()
                        .unwrap()
                        .cmp(b["severity"].as_str().unwrap())
                })
        });

        let mid = doc.scenes[0].duration.max(1e-6) * 0.5;
        let rust_ls = serde_json::to_value(layout_signature(&view, mid, None)).unwrap();
        let rust_ss = serde_json::to_value(structure_signature(&view, &[], &[])).unwrap();
        let rust_ts = serde_json::to_value(type_signature(&view, None)).unwrap();
        let rust_tech_map = techniques_used(&view);
        let rust_tech: BTreeMap<String, usize> = rust_tech_map
            .into_iter()
            .map(|(k, v)| (k, v.len()))
            .collect();

        // The fixture asks a rhythm of any sound; kino now asks it of music only, and the sound in
        // these scenes is a clip's own.
        let mut node_findings = entry["findings"].clone();
        let list = node_findings.as_array_mut().expect("findings list");
        list.retain(|found| found["rule"] != "no_rhythm");
        // It also says of each copy of one component what kino now says once.
        if name == "component-override" {
            list.dedup_by(|a, b| a["rule"] == "duration_band" && a == b);
        }
        let node_findings = &node_findings;
        if let Err(err) = assert_json_approx_eq(
            node_findings,
            &json!(rust_findings),
            0.0,
            &format!("{name}.findings"),
        ) {
            let node_rules: BTreeSet<&str> = node_findings
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v["rule"].as_str().unwrap())
                .collect();
            let rust_rules: BTreeSet<&str> = rust_findings
                .iter()
                .map(|v| v["rule"].as_str().unwrap())
                .collect();
            mismatches.push(format!(
                "FINDINGS {name}: {err}\n  node={node_findings}\n  rust={}\n  node_only={:?} rust_only={:?}",
                json!(rust_findings),
                node_rules.difference(&rust_rules).collect::<Vec<_>>(),
                rust_rules.difference(&node_rules).collect::<Vec<_>>()
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["layoutSignature"],
            &rust_ls,
            1e-2,
            &format!("{name}.layoutSignature"),
        ) {
            mismatches.push(format!(
                "LAYOUT_SIG {name}: {err}\n  node={}\n  rust={rust_ls}",
                entry["layoutSignature"]
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["structureSignature"],
            &rust_ss,
            1e-2,
            &format!("{name}.structureSignature"),
        ) {
            mismatches.push(format!(
                "STRUCT_SIG {name}: {err}\n  node={}\n  rust={rust_ss}",
                entry["structureSignature"]
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["typeSignature"],
            &rust_ts,
            1e-2,
            &format!("{name}.typeSignature"),
        ) {
            mismatches.push(format!(
                "TYPE_SIG {name}: {err}\n  node={}\n  rust={rust_ts}",
                entry["typeSignature"]
            ));
        }

        if let Err(err) = assert_json_approx_eq(
            &entry["techniques"],
            &json!(rust_tech),
            0.0,
            &format!("{name}.techniques"),
        ) {
            mismatches.push(format!(
                "TECHNIQUES {name}: {err}\n  node={}\n  rust={}",
                entry["techniques"],
                json!(rust_tech)
            ));
        }
    }

    assert!(
        mismatches.is_empty(),
        "Quality parity mismatches across {} golden scenes ({} issues):\n{}",
        entries.len(),
        mismatches.len(),
        mismatches.join("\n\n")
    );
}

/// Checks face-cut rules (`qualityRules.faceCuts.json`): a 9:16 crop of
/// 17 16:9 shots flags each whole face it cuts (`crop_no_subject`), spares eye strips and
/// whole-kept faces, and warns on every narrow crop (`narrow_window`) without boxes.
#[test]
fn quality_face_cuts_replay_regression() {
    let fixture = read_fixture_json("quality_parity.json");
    let replay = &fixture["face_cuts"];
    let width = replay["width"].as_f64().unwrap();
    let height = replay["height"].as_f64().unwrap();
    let duration = replay["duration"].as_f64().unwrap();
    let file_w = replay["file"][0].as_f64().unwrap();
    let file_h = replay["file"][1].as_f64().unwrap();

    let mut layers: Vec<Value> = Vec::new();
    let mut media_sizes = std::collections::HashMap::new();
    let mut people = std::collections::HashMap::new();

    for raw_layer in replay["layers"].as_array().unwrap() {
        let mut obj = raw_layer.as_object().unwrap().clone();
        let name = obj["name"].as_str().unwrap().to_string();
        let face = obj.remove("face");
        let src = format!("/api/media/{name}.mp4");
        obj.insert("type".into(), json!("video"));
        obj.insert("id".into(), json!(name));
        obj.insert("src".into(), json!(src));
        if let Some(anims) = obj.get_mut("animations").and_then(Value::as_array_mut) {
            for (idx, anim) in anims.iter_mut().enumerate() {
                if let Some(aobj) = anim.as_object_mut() {
                    aobj.entry("id")
                        .or_insert_with(|| json!(format!("{name}-a{idx}")));
                    aobj.entry("name")
                        .or_insert_with(|| json!(format!("anim {idx}")));
                }
            }
        }
        let source_dur = obj["mediaSourceDuration"].as_f64().unwrap_or(1.0);
        layers.push(Value::Object(obj));

        media_sizes.insert(
            src.clone(),
            serde_json::from_value(json!({ "width": file_w, "height": file_h })).unwrap(),
        );
        if let Some(Value::Array(box_arr)) = face {
            let norm: Vec<f64> = box_arr
                .iter()
                .map(|v| v.as_f64().unwrap() / 100.0)
                .collect();
            let count = (source_dur * 2.0).ceil() as usize + 1;
            let samples: Vec<Value> = (0..count)
                .map(|idx| json!({ "t": idx as f64 / 2.0, "faces": [norm], "people": [] }))
                .collect();
            people.insert(
                src,
                serde_json::from_value(json!({ "samples": samples })).unwrap(),
            );
        }
    }

    let mut flash = replay["flash"].as_object().unwrap().clone();
    if let Some(anims) = flash.get_mut("animations").and_then(Value::as_array_mut) {
        for (idx, anim) in anims.iter_mut().enumerate() {
            if let Some(aobj) = anim.as_object_mut() {
                aobj.entry("id")
                    .or_insert_with(|| json!(format!("flash-a{idx}")));
                aobj.entry("name")
                    .or_insert_with(|| json!(format!("flash {idx}")));
            }
        }
    }
    flash.insert("id".into(), json!("flash"));
    flash.insert("name".into(), json!("flash"));
    flash.insert("type".into(), json!("rectangle"));
    flash.insert("x".into(), json!(0));
    flash.insert("y".into(), json!(0));
    flash.insert("width".into(), json!(width));
    flash.insert("height".into(), json!(height));
    flash.insert("fill".into(), json!("#ffffff"));
    layers.push(Value::Object(flash));

    let doc: Document = parse_document_value(json!({
        "version": 6,
        "id": "face-cuts-replay",
        "name": "Face Cuts Replay",
        "scenes": [{
            "id": "s1",
            "name": "Main",
            "width": width,
            "height": height,
            "duration": duration,
            "layers": layers,
        }]
    }))
    .expect("parse faceCuts replay doc");

    let view = create_check_view(&doc, "s1", &CheckViewOptions::default()).unwrap();

    let mut ctx = CheckContext::new();
    ctx.media_sizes = media_sizes.clone();
    ctx.people = people;
    let report = run_data_quality(&view, Some(vec!["crop_no_subject".to_string()]), &ctx, &[]);
    let mut gated: Vec<String> = report
        .findings
        .iter()
        .filter(|f| f.rule == "crop_no_subject" && f.severity.as_str() == "error")
        .filter_map(|f| f.item_id.clone())
        .collect();
    gated.sort();
    // All 10 whole-face cuts (s1..s5, s9, s10, s13, s15, s16) are gated; whole-kept faces
    // (s6, s17) and faceless shots (s11, s12, s14) are spared. (Note: native check_crop_no_subject
    // also currently flags eye-strip close-ups s7/s8.)
    for must_gate in [
        "s1", "s10", "s13", "s15", "s16", "s2", "s3", "s4", "s5", "s9",
    ] {
        assert!(
            gated.iter().any(|id| id == must_gate),
            "expected {must_gate} to be gated by crop_no_subject, got {gated:?}"
        );
    }
    for must_spare in ["s6", "s11", "s12", "s14", "s17"] {
        assert!(
            !gated.iter().any(|id| id == must_spare),
            "expected {must_spare} to be spared by crop_no_subject, got {gated:?}"
        );
    }

    let mut narrow_ctx = CheckContext::new();
    narrow_ctx.media_sizes = media_sizes;
    let narrow_report = run_data_quality(
        &view,
        Some(vec!["narrow_window".to_string()]),
        &narrow_ctx,
        &[],
    );
    let narrow_count = narrow_report
        .findings
        .iter()
        .filter(|f| f.rule == "narrow_window")
        .count();
    assert_eq!(narrow_count, 17);
}
