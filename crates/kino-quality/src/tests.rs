//! Comprehensive unit tests and 60-layer performance benchmark for `kino-quality`.

use std::collections::{BTreeMap, HashSet};
use std::time::Instant;

use kino_schema::{
    Animation, CheckWaiver, ClipLink, Cue, CueKind, Document, FrameRate, Layer, LayerRole,
    LayerType, Paint, Scene, TextCase, VideoType, VisibilityAnimation, create_document,
    create_layer, create_scene,
};
use serde_json::{Value, json};

use crate::auto_fix::{fix_ops_for, keep_layouts};
use crate::catalog::{
    FINAL_GATES, RULES, SILENCED_BY, TASTE_RULES, TASTE_WARNINGS, blocks_final, check_scene,
    rule_of, run_quality, taste_notes,
};
use crate::check_view::{CheckViewOptions, create_check_view};
use crate::pixels::{FrameProvider, RgbaFrame};
use crate::signatures::{
    layout_distance, layout_moments, layout_signature, same_type, shape_of, structure_signature,
    type_signature,
};
use crate::techniques::{TECHNIQUES, technique_counts, techniques_line, techniques_used};
use crate::types::{
    AskItem, AudioLevelsData, CheckContext, CheckOptions, ClipLineSpec, DeckCard, DeckSpec,
    Finding, FixSpec, HouseMemoryEntry, HouseMoment, MediaSize, QualityError, ReferenceFingerprint,
    ReferenceSpec, ScriptIssue, SeenRefMoment, Severity, SpeechEntry, StyleContext, StyleLine,
    StyleSpineBeat, TextEntrances,
};
use crate::waivers::{stale_waivers, waiver_for};
use crate::{ClipFlicker, Unread};

// ---------------------------------------------------------------- Test helpers

fn solid_frame(width: u32, height: u32, r: u8, g: u8, b: u8, a: u8) -> RgbaFrame {
    RgbaFrame::solid(width, height, [r, g, b, a])
}

fn checkerboard_frame(width: u32, height: u32) -> RgbaFrame {
    let mut data = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            let v = if (x + y) % 2 == 0 { 255 } else { 0 };
            data.extend_from_slice(&[v, v, v, 255]);
        }
    }
    RgbaFrame {
        width,
        height,
        pixels: data,
        cover: None,
        script_issues: Vec::new(),
    }
}

struct FnFrameProvider<F>
where
    F: Fn(&str, f64, u32, u32) -> Result<RgbaFrame, QualityError> + Send + Sync,
{
    func: F,
}

impl<F> FrameProvider for FnFrameProvider<F>
where
    F: Fn(&str, f64, u32, u32) -> Result<RgbaFrame, QualityError> + Send + Sync,
{
    fn render_rgba(
        &self,
        scene_id: &str,
        time: f64,
        width: u32,
        height: u32,
    ) -> Result<RgbaFrame, QualityError> {
        (self.func)(scene_id, time, width, height)
    }
}

fn make_doc_and_scene(duration: f64) -> (Document, Scene) {
    let mut doc = create_document();
    doc.name = "Test Project".to_string();
    doc.fps = Some(FrameRate { num: 30, den: 1 });
    let mut scene = create_scene();
    scene.name = "Main".to_string();
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = duration;
    scene.background = Paint::solid("#141821");
    doc.scenes = vec![scene.clone()];
    (doc, scene)
}

fn make_show_hide(id: &str, start: f64, end: f64, duration: f64) -> Vec<Animation> {
    let mut anims = Vec::new();
    if start > 0.01 {
        anims.push(Animation::Hide(VisibilityAnimation {
            id: format!("{id}_hide0"),
            name: String::new(),
            start: 0.0,
            enabled: Some(true),
            extra: BTreeMap::new(),
        }));
        anims.push(Animation::Show(VisibilityAnimation {
            id: format!("{id}_show"),
            name: String::new(),
            start,
            enabled: Some(true),
            extra: BTreeMap::new(),
        }));
    }
    if end < duration - 0.01 {
        anims.push(Animation::Hide(VisibilityAnimation {
            id: format!("{id}_hide1"),
            name: String::new(),
            start: end,
            enabled: Some(true),
            extra: BTreeMap::new(),
        }));
    }
    anims
}

#[allow(clippy::too_many_arguments)]
fn make_text_layer(
    id: &str,
    text: &str,
    x: f64,
    y: f64,
    font_size: f64,
    start: f64,
    end: f64,
    scene_dur: f64,
) -> Layer {
    let mut l = create_layer(LayerType::Text);
    l.id = id.to_string();
    l.name = id.to_string();
    l.text = text.to_string();
    l.x = x;
    l.y = y;
    l.width = (text.len() as f64 * font_size * 0.6).max(200.0);
    l.height = font_size * 1.4;
    l.font_size = font_size;
    l.font_family = "Space Grotesk".to_string();
    l.fill = Paint::solid("#f2f4f8");
    l.animations
        .extend(make_show_hide(id, start, end, scene_dur));
    l
}

fn make_timed_anim(
    id: &str,
    prop: &str,
    from: impl Into<Value>,
    to: impl Into<Value>,
    start: f64,
    end: f64,
    easing: &str,
) -> Animation {
    serde_json::from_value(json!({
        "id": id,
        "name": "",
        "kind": "custom",
        "start": start,
        "duration": (end - start).max(0.01),
        "easing": easing,
        "from": { prop: from.into() },
        "to": { prop: to.into() },
        "enabled": true
    }))
    .expect("valid timed animation")
}

// ---------------------------------------------------------------- 1. Catalog parity & counts

/// The check measures styled words at the size they are drawn.
#[test]
fn a_styled_range_counts_in_the_ink_box() {
    let fonts = kino_text::FontRegistry::with_bundled();
    let mut layer = create_layer(LayerType::Text);
    layer.text = "BIG word".into();
    layer.font_family = "Inter".into();
    layer.font_size = 40.0;
    layer.text_resize = kino_schema::TextResize::WidthHeight;
    let plain = crate::check_view::ink_box(&layer, Some(&fonts)).unwrap();
    layer.text_style_ranges = Some(vec![
        serde_json::from_value(json!({ "start": 0, "end": 3, "style": { "fontSize": 160 } }))
            .unwrap(),
    ]);
    let styled = crate::check_view::ink_box(&layer, Some(&fonts)).unwrap();
    assert!(
        styled.height() > plain.height() * 3.0,
        "{} against {}",
        styled.height(),
        plain.height()
    );
}

#[test]
fn catalog_matches_exact_170_rule_counts_and_flags() {
    assert_eq!(RULES.len(), 170, "must register all 170 quality rules");

    let mut seen = HashSet::new();
    let mut errors = 0usize;
    let mut warns = 0usize;
    let mut infos = 0usize;
    let mut pixels = 0usize;
    let mut finals = 0usize;
    let mut ask_only = 0usize;
    let mut unlisted = 0usize;
    let mut taste = 0usize;

    for r in RULES {
        assert!(seen.insert(r.code), "duplicate rule code: {}", r.code);
        match r.severity {
            Severity::Error => errors += 1,
            Severity::Warn => warns += 1,
            Severity::Info => infos += 1,
        }
        if r.needs_pixels {
            pixels += 1;
        }
        if r.final_only {
            finals += 1;
        }
        if r.ask_only {
            ask_only += 1;
        }
        if r.unlisted {
            unlisted += 1;
        }
        if r.taste {
            taste += 1;
            assert!(
                TASTE_RULES.contains(&r.code),
                "rule {} marked taste=true but missing from TASTE_RULES",
                r.code
            );
        }
    }

    assert_eq!(errors, 31, "exact error gate count");
    assert_eq!(warns, 93, "exact warn rule count");
    assert_eq!(infos, 46, "exact info rule count");
    assert_eq!(pixels, 20, "exact pixel and deep rule count");
    assert_eq!(finals, 1, "exact final_only gate count");
    assert_eq!(ask_only, 1, "exact ask_only count");
    assert_eq!(unlisted, 1, "exact unlisted count");
    assert_eq!(taste, 17, "exact taste rule count");
    assert_eq!(TASTE_RULES.len(), 17);
    assert_eq!(TASTE_WARNINGS.len(), 8);
    assert_eq!(FINAL_GATES, &["effect_fit"]);
    assert_eq!(SILENCED_BY.len(), 5);

    let expected_pixels = [
        "contrast",
        "flashing",
        "luma_jump",
        "frozen_picture",
        "script_layer_error",
        "program_error",
        "source_jump",
        "dark_under_title",
        "text_on_busy",
        "small_on_empty",
        "script_layer_empty",
        "program_no_effect",
        "program_slow",
        "render_artifact",
        "reference_drift",
        "reference_range",
    ];
    for code in expected_pixels {
        let spec = rule_of(code).expect("pixel rule exists");
        assert!(spec.needs_pixels, "{code} must require pixels");
    }
}

// ---------------------------------------------------------------- 2. Waivers & final gating

#[test]
fn waivers_clear_matching_findings_and_report_stale_ones() {
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut title = make_text_layer("t1", "Hello world", 200.0, 200.0, 64.0, 0.0, 4.0, 4.0);
    title
        .animations
        .push(make_timed_anim("a1", "x", 200.0, 600.0, 0.2, 1.2, "linear"));
    scene.layers.push(title);
    doc.scenes = vec![scene.clone()];

    let ctx = CheckContext::new();
    let opts = CheckOptions {
        codes: Some(vec!["linear_motion".to_string()]),
        pixels: false,
        sample_fps: Some(30.0),
        reuse_still: true,
    };

    let rep1 = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    assert_eq!(rep1.counts.error, 1);
    // Style never blocks; what is broken does, until it is waived.
    assert!(!rep1.final_render_blocked);
    let mut broken = Finding::new("contrast", Severity::Error, "msg");
    assert!(blocks_final(&broken, true));
    broken.waived = true;
    assert!(!blocks_final(&broken, true));

    doc.check_waivers = Some(vec![
        CheckWaiver {
            code: "linear_motion".to_string(),
            target: "t1".to_string(),
            reason: "Intentional mechanical crawl".to_string(),
            detail: None,
            extra: BTreeMap::new(),
        },
        CheckWaiver {
            code: "safe_zone".to_string(),
            target: "nonexistent".to_string(),
            reason: "Old waiver".to_string(),
            detail: None,
            extra: BTreeMap::new(),
        },
    ]);

    let rep2 = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    assert_eq!(rep2.counts.error, 0);
    assert_eq!(rep2.counts.waived, 1);
    assert!(!rep2.final_render_blocked);
    assert_eq!(rep2.stale_waivers.len(), 1);
    assert_eq!(rep2.stale_waivers[0].code, "safe_zone");

    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
    let jc = Finding::new("jump_cut", Severity::Warn, "jump cut")
        .with_item("shot_b")
        .with_items(vec!["shot_a".to_string(), "shot_b".to_string()])
        .with_other("shot_a");
    let w = vec![CheckWaiver {
        code: "jump_cut".to_string(),
        target: "shot_a".to_string(),
        reason: "stylistic jump".to_string(),
        detail: None,
        extra: BTreeMap::new(),
    }];
    assert!(waiver_for(&jc, &view, &w).is_none());
    let matched = crate::waivers::waivers_for(&jc, &view, &w);
    assert!(matched.waiver.is_some());
    let mut used = HashSet::new();
    used.insert(0usize);
    assert!(stale_waivers(&w, &used, false).is_empty());
}

#[test]
fn taste_notes_and_blocks_final_behave_like_js() {
    let f_taste = Finding::new("restraint", Severity::Warn, "msg");
    // Subjective/prose-only Warn and demoted Info rules stay visible without blocking final renders.
    let f_advisory = Finding::new("hold", Severity::Warn, "msg");
    let f_prose = Finding::new("centered_run", Severity::Info, "msg");
    let f_demoted_sig = Finding::new("signature_missing", Severity::Info, "msg");
    // Technical Warn gates still block on real edits, while Error and FINAL_GATES always block.
    let f_error = Finding::new("contrast", Severity::Error, "msg");
    let f_final = Finding::new("effect_fit", Severity::Warn, "msg");
    let mut f_waived_err = Finding::new("contrast", Severity::Error, "msg");
    f_waived_err.waived = true;

    assert!(!blocks_final(&f_taste, true));
    assert!(!blocks_final(&f_advisory, true));
    assert!(!blocks_final(&f_prose, true));
    assert!(!blocks_final(&f_demoted_sig, true));
    for gate in crate::TECHNICAL_WARN_GATES {
        let f_tech = Finding::new(*gate, Severity::Warn, "msg");
        assert!(
            blocks_final(&f_tech, true),
            "{gate} should block final render on real edits"
        );
        assert!(
            !blocks_final(&f_tech, false),
            "{gate} should not block non-real edits"
        );
    }
    assert!(blocks_final(&f_error, false));
    assert!(blocks_final(&f_error, true));
    assert!(blocks_final(&f_final, false));
    assert!(!blocks_final(&f_waived_err, true));
    assert_eq!(
        taste_notes(&[f_taste.clone(), f_taste, f_advisory]),
        "restraint x2"
    );

    // Objective-gate catalog invariants: demoted template-forcing & static aesthetic bans are
    // non-blocking Info, while all objective physical/legibility/sync/audio defects still block.
    let demoted_info_rules = [
        "promo_basics",
        "spine_drift",
        "same_motion",
        "signature_missing",
        "plain_beats",
        "few_techniques",
        "easing_repeat",
        "duration_band",
        "first_entrance",
        "stagger_order",
        "exit_ratio",
        "reference_kinds",
        "pure_frame",
        "busy_edit",
        "technique_repeat",
        "sfx_restraint",
        "text_glow",
        "gradient_text",
        "neon_on_dark",
        "accent_stripe",
        "glow_blob_pill",
        "card_grid",
        "centered_run",
        "blurred_backdrop",
        "word_by_word",
        "soft_cuts",
        "drift_on_every_shot",
        "fade_only_entrances",
        "text_slides",
        "template_end",
        "text_only_open",
        "bouncy_layers",
    ];
    for code in demoted_info_rules {
        let spec = rule_of(code).unwrap_or_else(|| panic!("missing rule {code}"));
        assert_eq!(
            spec.severity,
            Severity::Info,
            "{code} must be demoted to non-blocking Info"
        );
        assert!(!spec.final_only, "{code} must not be marked final_only");
        assert!(
            !blocks_final(&Finding::new(code, spec.severity, "msg"), true),
            "{code} must not block final renders"
        );
    }

    let blocking_error_rules = [
        "contrast",
        "flashing",
        "luma_jump",
        "frozen_picture",
        "script_layer_error",
        "program_error",
        "font_fallback",
        "text_collision",
        "text_ghost",
        "reading_time",
        "type_min",
        "overlap",
        "safe_zone",
        "soft_upscale",
        "frozen_footage",
        "edge_linger",
        "out_of_sync",
        "speech_cut",
    ];
    for code in blocking_error_rules {
        let spec = rule_of(code).unwrap_or_else(|| panic!("missing rule {code}"));
        assert_eq!(
            spec.severity,
            Severity::Error,
            "{code} must remain a blocking Error gate"
        );
        assert!(blocks_final(
            &Finding::new(code, spec.severity, "msg"),
            true
        ));
    }

    for code in [
        "damaged_clip",
        "script_layer_empty",
        "program_no_effect",
        "render_artifact",
        "head_cut_off",
        "mute_word",
        "music_hard_stop",
        "voice_under_bed",
        "speech_unplayed",
        "perception_ocr_clipped",
        "perception_ocr_missing",
        "perception_focal_occlusion",
    ] {
        assert!(
            blocks_final(&Finding::new(code, Severity::Warn, "msg"), true),
            "{code} must block final renders on real edits"
        );
    }
    assert!(blocks_final(
        &Finding::new("perception_blank_frame", Severity::Error, "msg"),
        true
    ));
    // Style never stops a final, what is worth a look stops it once, what is broken stays.
    let level = |code: &str| crate::level_of(&Finding::new(code, Severity::Error, "msg"), true);
    for code in crate::STYLE_ERRORS {
        assert_eq!(level(code), crate::Level::Taste, "{code}");
    }
    assert_eq!(level("type_min"), crate::Level::Look);
    assert_eq!(level("contrast"), crate::Level::Broken);
}

/// The sources of this crate without their tests and comments, by path from `src`.
fn rule_sources(krate: &str) -> Vec<String> {
    fn read(dir: &std::path::Path, out: &mut Vec<String>) {
        for entry in std::fs::read_dir(dir).unwrap().flatten() {
            let path = entry.path();
            if path.is_dir() {
                read(&path, out);
            } else if path.extension().is_some_and(|ext| ext == "rs") && !path.ends_with("tests.rs")
            {
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("\n#[cfg(test)]\nmod ").next().unwrap();
                let lines = code.lines().filter(|l| !l.trim_start().starts_with("//"));
                out.push(lines.collect::<Vec<_>>().join("\n"));
            }
        }
    }
    let mut out = Vec::new();
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    read(&root.with_file_name(krate).join("src"), &mut out);
    out
}

/// A rule kino reports without a catalog row has no filter, no waiver check, no listing.
#[test]
fn every_rule_a_finding_can_name_has_a_catalog_row() {
    let mut sources = rule_sources("kino-quality");
    sources.extend(rule_sources("kino-agent"));
    let made = regex::Regex::new(r#"\bFinding::new\(\s*(?:"(\w+)"|([\w:]+))"#).unwrap();
    let consts = regex::Regex::new(r#"\bconst (\w+): &str = "(\w+)""#).unwrap();
    let named: std::collections::HashMap<&str, &str> = (sources.iter())
        .flat_map(|text| consts.captures_iter(text))
        .map(|c| (c.get(1).unwrap().as_str(), c.get(2).unwrap().as_str()))
        .collect();
    let mut codes = HashSet::new();
    for found in sources.iter().flat_map(|text| made.captures_iter(text)) {
        codes.insert(match (found.get(1), found.get(2)) {
            (Some(code), _) => code.as_str(),
            (_, Some(name)) => {
                let name = name.as_str().rsplit(':').next().unwrap();
                (named.get(name)).unwrap_or_else(|| panic!("Finding::new({name}): write the code"))
            }
            _ => unreachable!(),
        });
    }
    assert!(codes.len() > 150, "read only {} codes", codes.len());
    let unknown: Vec<_> = (codes.iter())
        .filter(|code| rule_of(code).is_none())
        .collect();
    assert!(
        unknown.is_empty(),
        "no row in catalog.rs RULES: {unknown:?}"
    );
}

/// A rule that reads what programs draw (through any helper) says so on its row, so a check of
/// it alone draws them.
#[test]
fn a_rule_that_reads_programs_says_so_on_its_row() {
    let sources = rule_sources("kino-quality");
    // Every function's body by name, and the functions whose bodies read the drawn programs.
    let head = regex::Regex::new(r"(?m)^( *)(?:pub(?:\([^)]*\))? )?fn (\w+)").unwrap();
    let call = regex::Regex::new(r"\b(\w+)\(").unwrap();
    let mut bodies: Vec<(&str, &str)> = Vec::new();
    for text in &sources {
        for found in head.captures_iter(text) {
            let from = found.get(0).unwrap().start();
            let end = format!("\n{}}}", &found[1]);
            let to = text[from..].find(&end).map_or(text.len(), |at| from + at);
            bodies.push((found.get(2).unwrap().as_str(), &text[from..to]));
        }
    }
    let mut readers: HashSet<&str> = (bodies.iter())
        .filter(|(_, body)| body.contains(".programs"))
        .map(|(name, _)| *name)
        .collect();
    // `name` and `new` are too common to follow by name; no rule reads programs through them.
    let common = ["name", "new"];
    loop {
        let more: Vec<&str> = (bodies.iter())
            .filter(|(name, _)| !readers.contains(name) && !common.contains(name))
            .filter(|(_, body)| {
                call.captures_iter(body).any(|c| {
                    let called = c.get(1).unwrap().as_str();
                    readers.contains(called) && !common.contains(&called)
                })
            })
            .map(|(name, _)| *name)
            .collect();
        if more.is_empty() {
            break;
        }
        readers.extend(more);
    }
    assert!(readers.contains("cuts") && readers.contains("techniques_used"));
    let row = regex::Regex::new(r#"_rule\(\s*"(\w+)",\s*Severity::\w+,\s*([\w:]+)"#).unwrap();
    let rows = (sources.iter().flat_map(|text| row.captures_iter(text))).map(|c| {
        let evaluator = c.get(2).unwrap().as_str();
        (
            c.get(1).unwrap().as_str(),
            evaluator.rsplit(':').next().unwrap(),
        )
    });
    let (mut seen, mut missing) = (0, Vec::new());
    for (code, evaluator) in rows {
        seen += 1;
        if readers.contains(evaluator) && !rule_of(code).unwrap().reads_programs {
            missing.push(code);
        }
    }
    assert!(seen > 150, "read only {seen} rows");
    assert!(
        missing.is_empty(),
        "add .reads_programs() to the rows: {missing:?}"
    );
}

// ---------------------------------------------------------------- 3. Synthetic pixel rules

#[test]
fn pixel_contrast_catches_dark_text_on_dark_frame_and_passes_white() {
    let (mut doc, mut scene) = make_doc_and_scene(2.0);
    let mut bad = make_text_layer(
        "dark-text",
        "Unreadable Copy",
        300.0,
        400.0,
        48.0,
        0.0,
        2.0,
        2.0,
    );
    bad.fill = Paint::solid("#1e2028");
    scene.layers.push(bad);
    doc.scenes = vec![scene.clone()];

    let dark_provider = FnFrameProvider {
        func: |_sid, _t, w, h| Ok(solid_frame(w, h, 20, 22, 28, 255)),
    };
    let ctx = CheckContext::new().with_frame_provider(&dark_provider);
    let opts = CheckOptions {
        codes: Some(vec!["contrast".to_string()]),
        pixels: true,
        sample_fps: Some(15.0),
        reuse_still: true,
    };
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    assert!(
        rep.findings.iter().any(|f| f.rule == "contrast"),
        "expected contrast finding on dark-on-dark"
    );
    // The scene's end is one frame past its last one: nobody sees what is behind the text there.
    let ends_dark = FnFrameProvider {
        func: |_sid, t, w, h| {
            let v = if t > 2.0 - 0.5 / 30.0 { 22 } else { 240 };
            Ok(solid_frame(w, h, v, v, v, 255))
        },
    };
    let ctx_end = CheckContext::new().with_frame_provider(&ends_dark);
    let rep = check_scene(&doc, &scene, &opts, &ctx_end).unwrap();
    assert!(rep.findings.is_empty(), "{:?}", rep.findings);

    scene.layers[0].fill = Paint::solid("#ffffff");
    doc.scenes = vec![scene.clone()];
    let rep_ok = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    assert!(
        rep_ok.findings.is_empty(),
        "white on dark should pass contrast"
    );
}

#[test]
fn pixel_flashing_detects_strobe_over_3hz() {
    let (mut doc, mut scene) = make_doc_and_scene(1.2);
    // Add a full-frame layer whose opacity alternates 10 times/sec (>3 Hz)
    let mut strobe_layer = create_layer(LayerType::Rectangle);
    strobe_layer.id = "strobe".to_string();
    strobe_layer.name = "strobe".to_string();
    strobe_layer.width = 1920.0;
    strobe_layer.height = 1080.0;
    strobe_layer.fill = Paint::solid("#ffffff");
    for k in 0..10 {
        let t0 = k as f64 * 0.1;
        let from_op = if k % 2 == 0 { 0.0 } else { 1.0 };
        let to_op = if k % 2 == 0 { 1.0 } else { 0.0 };
        strobe_layer.animations.push(make_timed_anim(
            &format!("fl_{k}"),
            "opacity",
            from_op,
            to_op,
            t0,
            t0 + 0.08,
            "linear",
        ));
    }
    // The same with a color that changes in place of a strength.
    let mut painted = strobe_layer.clone();
    for (k, turn) in painted.animations.iter_mut().enumerate() {
        let shades = ["#050505", "#fafafa"];
        let (from, to) = (shades[k % 2], shades[1 - k % 2]);
        let start = k as f64 * 0.1;
        let name = format!("fl_{k}");
        *turn = make_timed_anim(&name, "fill", from, to, start, start + 0.08, "linear");
    }

    let strobe = FnFrameProvider {
        func: |_sid, t, w, h| {
            let phase = (t * 10.0).floor() as i64;
            if phase % 2 == 0 {
                Ok(solid_frame(w, h, 250, 250, 250, 255))
            } else {
                Ok(solid_frame(w, h, 5, 5, 5, 255))
            }
        },
    };
    let ctx = CheckContext::new().with_frame_provider(&strobe);
    let opts = CheckOptions {
        codes: Some(vec!["flashing".to_string()]),
        pixels: true,
        sample_fps: Some(30.0),
        reuse_still: true,
    };
    // And with an effect that comes and goes.
    let mut graded = strobe_layer.clone();
    for (k, turn) in graded.animations.iter_mut().enumerate() {
        *turn = serde_json::from_value(
            json!({ "id": format!("fl_{k}"), "name": "", "kind": "effect",
            "effect": "color-grade", "start": k as f64 * 0.2, "duration": 0.1, "enabled": true,
            "easing": "linear", "from": {}, "to": {}, "parameters": { "brightness": 0.1 } }),
        )
        .expect("a grade");
    }
    for layer in [strobe_layer, painted, graded] {
        scene.layers = vec![layer];
        doc.scenes = vec![scene.clone()];
        let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
        assert!(
            rep.findings
                .iter()
                .any(|f| f.rule == "flashing" && f.severity == Severity::Error),
            "expected flashing error"
        );
    }
}

/// At 60 pictures a second, what is there on every second picture flashes though a look at 30 a
/// second always meets it dark or always lit.
#[test]
fn a_60_fps_film_is_checked_for_flashing_on_every_picture() {
    let found = |fps: u32, blink: u32| {
        let (mut doc, mut scene) = make_doc_and_scene(1.2);
        doc.fps = Some(FrameRate { num: fps, den: 1 });
        let mut card = create_layer(LayerType::Rectangle);
        card.id = "card".to_string();
        (card.width, card.height) = (1920.0, 1080.0);
        card.fill = Paint::solid("#ffffff");
        // On for one picture of 1/60 s, `blink` pictures apart.
        let on = |picture: u32| picture % blink == 1;
        card.animations = (0..72)
            .filter(|&picture| on(picture) != on(picture + 1))
            .map(|picture| {
                let at = f64::from(picture + 1) / 60.0;
                let (from, to) = if on(picture) { (1.0, 0.0) } else { (0.0, 1.0) };
                let name = format!("turn_{picture}");
                make_timed_anim(&name, "opacity", from, to, at - 0.002, at - 0.001, "linear")
            })
            .collect();
        scene.layers = vec![card];
        doc.scenes = vec![scene.clone()];
        let pictures = FnFrameProvider {
            func: move |_sid, t: f64, w, h| {
                let lit = on((t * 60.0 + 0.01).floor() as u32);
                let level = if lit { 250 } else { 5 };
                Ok(solid_frame(w, h, level, level, level, 255))
            },
        };
        let mut ctx = CheckContext::new().with_frame_provider(&pictures);
        ctx.output_fps = f64::from(fps);
        let options = CheckOptions {
            codes: Some(vec!["flashing".to_string()]),
            ..CheckOptions::full()
        };
        let report = check_scene(&doc, &scene, &options, &ctx).unwrap();
        let errors = (report.findings.iter()).filter(|f| f.severity == Severity::Error);
        errors.map(|f| f.message.clone()).collect::<Vec<_>>()
    };
    for blink in [2, 12] {
        let told = found(60, blink);
        assert!(
            matches!(told.as_slice(), [one] if one.contains("The picture flashes")),
            "every {blink} pictures: {told:?}"
        );
    }
    // 2 a second is allowed.
    assert_eq!(found(60, 30), Vec::<String>::new());
}

#[test]
fn a_count_is_read_by_its_last_number_and_words_stay_in_their_shot() {
    let (mut doc, scene) = make_doc_and_scene(6.0);
    let mut check = |layers: Vec<Layer>, code: &str| {
        let mut scene = scene.clone();
        scene.layers = layers;
        doc.scenes = vec![scene.clone()];
        let options = CheckOptions {
            codes: Some(vec![code.to_string()]),
            sample_fps: Some(30.0),
            ..CheckOptions::data_only()
        };
        let report = check_scene(&doc, &scene, &options, &CheckContext::new()).unwrap();
        report.findings
    };
    let count = |words: [&str; 5], last_end: f64| -> Vec<Layer> {
        let step = |(k, text): (usize, &&str)| {
            let from = 1.0 + k as f64 * 0.3;
            let to = if k == 4 { last_end } else { from + 0.3 };
            make_text_layer(&format!("h{k}"), text, 800.0, 500.0, 90.0, from, to, 6.0)
        };
        words.iter().enumerate().map(step).collect()
    };
    let hours = ["11 pm", "12 am", "1 am", "2 am", "3 am"];
    let words = ["go", "now", "on", "up", "in"];
    for code in ["reading_time", "monotone_caption_layout"] {
        assert!(check(count(hours, 4.0), code).is_empty(), "{code}");
        assert!(!check(count(words, 4.0), code).is_empty(), "{code}");
    }
    let last = check(count(hours, 2.5), "reading_time");
    assert_eq!(last.len(), 1, "{last:?}");
    assert_eq!(last[0].item_id.as_deref(), Some("h4"));

    // Four words short of time: the picture behind them decides which way they may grow.
    let mut fix = |shot: (f64, f64)| {
        let title = make_text_layer(
            "title",
            "The night is long tonight",
            300.0,
            500.0,
            90.0,
            2.0,
            3.0,
            6.0,
        );
        let mut photo = create_layer(LayerType::Image);
        (photo.id, photo.width, photo.height) = ("photo".to_string(), 1920.0, 1080.0);
        photo.animations = make_show_hide("photo", shot.0, shot.1, 6.0);
        let found = check(vec![photo, title], "reading_time");
        assert_eq!(found.len(), 1, "{found:?}");
        match found[0].fix.clone() {
            Some(FixSpec::Tween {
                tween_id,
                properties,
                auto: true,
                ..
            }) => Some((tween_id, properties["start"].as_f64().unwrap())),
            _ => None,
        }
    };
    let (later, at) = fix((0.0, 6.0)).unwrap();
    assert!(later.contains("title_hide1") && at > 3.1, "{later} {at}");
    let (earlier, at) = fix((0.0, 3.0)).unwrap();
    assert!(earlier.contains("title_show") && at < 1.9, "{earlier} {at}");
    assert_eq!(fix((2.0, 3.0)), None);
}

/// Draws a gray of `level(time, hidden layers)`.
struct HideStage<F: Fn(f64, &[String]) -> u8 + Send + Sync>(F);

impl<F: Fn(f64, &[String]) -> u8 + Send + Sync> FrameProvider for HideStage<F> {
    fn render_rgba(&self, _: &str, _: f64, _: u32, _: u32) -> Result<RgbaFrame, QualityError> {
        unreachable!("the rules pass options")
    }

    fn render_rgba_with_options(
        &self,
        _: &str,
        time: f64,
        req: &crate::pixels::RenderFrameRequest,
    ) -> Result<RgbaFrame, QualityError> {
        let v = (self.0)(time, &req.hide);
        Ok(solid_frame(req.width, req.height, v, v, v, 255))
    }
}

#[test]
fn flashing_lists_every_place_and_the_layer_that_makes_it() {
    let (mut doc, mut scene) = make_doc_and_scene(12.0);
    let full = |id: &str, kind: LayerType, from: f64, to: f64| {
        let mut layer = create_layer(kind);
        (layer.id, layer.name) = (id.to_string(), id.to_string());
        (layer.width, layer.height) = (1920.0, 1080.0);
        layer.animations = make_show_hide(id, from, to, 12.0);
        layer
    };
    // Dim lights that blink with the strobe and change the picture by nothing to speak of.
    let blinks = |id: &str, from: f64| {
        let mut layer = full(id, LayerType::Rectangle, 0.0, 12.0);
        for k in 0..12 {
            let (at, on) = (from + f64::from(k) * 0.1, f64::from(k % 2));
            let name = format!("{id}{k}");
            let blink = make_timed_anim(&name, "opacity", on, 1.0 - on, at, at + 0.03, "linear");
            layer.animations.push(blink);
        }
        layer
    };
    scene.layers = vec![blinks("ember", 0.95), blinks("strobe", 1.0)];
    let shots: Vec<String> = (0..12).map(|k| format!("shot{k}")).collect();
    for (k, id) in shots.iter().enumerate() {
        let at = 8.0 + k as f64 * 0.1;
        scene.layers.push(full(id, LayerType::Image, at, at + 0.1));
    }
    doc.scenes = vec![scene.clone()];
    let provider = HideStage(|time: f64, hidden: &[String]| {
        let gone = |id: &str| hidden.iter().any(|name| name == id);
        let turn = |from: f64| ((time - from) * 10.0 + 1e-6).floor() as i64;
        if (1.0..2.2).contains(&time) && turn(1.0) % 2 == 0 && !gone("strobe") {
            250
        } else if (8.0..9.2).contains(&time) && !gone(&format!("shot{}", turn(8.0))) {
            if turn(8.0) % 2 == 0 { 250 } else { 5 }
        } else if gone("ember") {
            5
        } else {
            8
        }
    });
    let options = CheckOptions {
        codes: Some(vec!["flashing".to_string()]),
        sample_fps: Some(30.0),
        ..CheckOptions::full()
    };
    let ctx = CheckContext::new().with_frame_provider(&provider);
    let report = check_scene(&doc, &scene, &options, &ctx).unwrap();
    let [found] = report.findings.as_slice() else {
        panic!("{:?}", report.findings);
    };
    let told = &found.message;
    assert!(told.contains("in 2 spans"), "{told}");
    assert!(told.contains("s \"strobe\" 5 times"), "{told}");
    assert!(told.contains("quick cuts between \"shot"), "{told}");
    assert!(!found.item_ids.contains(&"ember".to_string()), "{found:?}");
}

#[test]
fn a_clip_is_looked_at_where_its_own_light_turns_at_the_speed_it_plays() {
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut clip = create_layer(LayerType::Video);
    (clip.id, clip.src) = ("clip".to_string(), "/api/media/party.mp4".to_string());
    (clip.width, clip.height, clip.media_source_duration) = (1920.0, 1080.0, 8.0);
    // The file goes dark and light every quarter of a second: two flashes a second.
    let mut found = |speed: f64| {
        clip.media_speed = Some(speed);
        scene.layers = vec![clip.clone()];
        doc.scenes = vec![scene.clone()];
        let draw = FnFrameProvider {
            func: move |_sid, time, w, h| {
                let turn = (time * speed * 4.0 + 1e-6).floor() as i64;
                let v = if turn % 2 == 0 { 250 } else { 5 };
                Ok(solid_frame(w, h, v, v, v, 255))
            },
        };
        let mut ctx = CheckContext::new().with_frame_provider(&draw);
        // Often enough only at double speed and more.
        let mut places = std::array::from_fn(|_| vec![[0.0, 8.0]]);
        places[0].clear();
        ctx.clip_flicker.insert(clip.src.clone(), flicker(places));
        let options = CheckOptions {
            codes: Some(vec!["flashing".to_string()]),
            sample_fps: Some(30.0),
            ..CheckOptions::full()
        };
        let report = check_scene(&doc, &scene, &options, &ctx).unwrap();
        (report.findings.iter())
            .filter_map(|finding| finding.item_id.clone())
            .collect::<Vec<_>>()
    };
    assert!(found(1.0).is_empty());
    assert_eq!(found(2.0), ["clip"]);
}

fn flicker(places: [Vec<[f64; 2]>; 5]) -> ClipFlicker {
    ClipFlicker { version: 1, places }
}

/// A small film with one clip over all of it, whose file turns often all along, and what the check
/// says of flashing when the picture is light or dark as `lit(second)` says.
fn restless(
    long: f64,
    extra: Option<Layer>,
    lit: impl Fn(f64) -> bool + Send + Sync,
) -> Vec<Finding> {
    let (mut doc, mut scene) = make_doc_and_scene(long);
    (scene.width, scene.height) = (64.0, 36.0);
    let mut clip = create_layer(LayerType::Video);
    (clip.id, clip.src) = ("clip".to_string(), "/api/media/party.mp4".to_string());
    (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 64.0, 36.0);
    clip.media_source_duration = long;
    scene.layers = vec![clip];
    scene.layers.extend(extra);
    doc.scenes = vec![scene.clone()];
    let draw = FnFrameProvider {
        func: move |_sid, time, w, h| {
            let v = if lit(time) { 250 } else { 5 };
            Ok(solid_frame(w, h, v, v, v, 255))
        },
    };
    let mut ctx = CheckContext::new().with_frame_provider(&draw);
    let all = std::array::from_fn(|_| vec![[0.0, long]]);
    ctx.clip_flicker
        .insert("/api/media/party.mp4".to_string(), flicker(all));
    let options = CheckOptions {
        codes: Some(vec!["flashing".to_string()]),
        sample_fps: Some(30.0),
        ..CheckOptions::full()
    };
    let report = check_scene(&doc, &scene, &options, &ctx).unwrap();
    report.findings
}

/// A layer over the small film that blinks ten times a second from `from` to `to`.
fn blinker(from: f64, to: f64) -> Layer {
    let mut lamp = create_layer(LayerType::Rectangle);
    lamp.id = "lamp".to_string();
    (lamp.x, lamp.y, lamp.width, lamp.height) = (0.0, 0.0, 64.0, 36.0);
    for k in 0..((to - from) * 10.0) as u32 {
        let (at, on) = (from + f64::from(k) * 0.1, f64::from(k % 2));
        let name = format!("l{k}");
        let blink = make_timed_anim(&name, "opacity", on, 1.0 - on, at, at + 0.02, "linear");
        lamp.animations.push(blink);
    }
    lamp
}

#[test]
fn a_file_nobody_read_is_named_once() {
    let (mut doc, mut scene) = make_doc_and_scene(70.0);
    (scene.width, scene.height) = (64.0, 36.0);
    scene.layers = (0..3)
        .map(|shot| {
            let mut clip = create_layer(LayerType::Video);
            clip.id = format!("shot{shot}");
            (clip.name, clip.src) = (clip.id.clone(), "/api/media/party.mp4".to_string());
            (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 64.0, 36.0);
            (clip.media_source_duration, clip.opacity) = (70.0, 0.0);
            let starts = 62.0 + f64::from(shot);
            let cut = make_timed_anim("in", "opacity", 0.0, 1.0, starts, starts + 0.01, "linear");
            clip.animations.push(cut);
            clip
        })
        .collect();
    doc.scenes = vec![scene.clone()];
    let draw = FnFrameProvider {
        func: |_sid, _time, w, h| Ok(solid_frame(w, h, 9, 9, 9, 255)),
    };
    let mut ctx = CheckContext::new().with_frame_provider(&draw);
    ctx.unread_clips
        .insert("/api/media/party.mp4".to_string(), Unread::TooLong);
    let options = CheckOptions {
        codes: Some(vec!["flashing".to_string()]),
        sample_fps: Some(30.0),
        ..CheckOptions::full()
    };
    let found = check_scene(&doc, &scene, &options, &ctx).unwrap().findings;
    let told = "clip \"shot0\", because it's too long. You use it in 3 shots, first at 1:02. Watch";
    assert!(
        found.len() == 1 && found[0].message.contains(told),
        "{found:?}"
    );
}

#[test]
fn a_restless_clip_is_read_once_and_whole() {
    let strobe = |time: f64| (time * 8.0 + 1e-6).floor() as i64 % 2 == 0;
    // A lamp that blinks and changes nothing does not use up the pictures of the clip.
    let late = move |time: f64| (30.0..34.0).contains(&time) && strobe(time);
    let found = restless(39.0, Some(blinker(0.0, 20.0)), late);
    assert_eq!(found.len(), 1, "{found:?}");
    assert!(found[0].at.is_some_and(|at| (29.8..30.5).contains(&at)));
    // A lamp over a part of a clip that flashes all along does not hide the rest of it.
    let found = restless(4.0, Some(blinker(1.0, 2.2)), strobe);
    let told = &found[0].message;
    assert!(told.contains("from 0") && found.len() == 1, "{told}");
    // Longer than one check reads: it says what nobody looked at, once for a file in two layers.
    let mut again = create_layer(LayerType::Video);
    (again.name, again.src) = ("again".to_string(), "/api/media/party.mp4".to_string());
    (again.x, again.y, again.width, again.height) = (0.0, 0.0, 64.0, 36.0);
    again.media_source_duration = 60.0;
    let found = restless(60.0, Some(again), |_| true);
    let told = &found[0];
    assert!(
        found.len() == 1 && told.severity == Severity::Info,
        "{told:?}"
    );
    assert!(told.message.contains("from 40 to 60 s"), "{told:?}");
}

#[test]
fn a_check_finds_a_blank_picture_and_leaves_a_blink() {
    let (mut doc, mut scene) = make_doc_and_scene(10.0);
    let mut card = create_layer(LayerType::Rectangle);
    (card.id, card.width, card.height) = ("card".to_string(), 400.0, 300.0);
    scene.layers = vec![card];
    doc.scenes = vec![scene.clone()];
    // A lit card, gone from 3.8 s until `back`; one of the moments looked at is 4 s.
    let found = |back: f64, codes: Option<Vec<String>>, pixels: bool| {
        let draw = FnFrameProvider {
            func: move |_sid, time, w, h| {
                let mut frame = solid_frame(w, h, 0, 0, 0, 255);
                if time < 3.8 || time >= back {
                    let half = frame.pixels.len() / 2;
                    frame.pixels[..half].fill(255);
                }
                Ok(frame)
            },
        };
        let options = CheckOptions {
            codes,
            pixels,
            ..CheckOptions::full()
        };
        let ctx = CheckContext::new().with_frame_provider(&draw);
        let report = check_scene(&doc, &scene, &options, &ctx).unwrap();
        let blank = (report.findings.iter()).find(|f| f.rule == "perception_blank_frame");
        blank.and_then(|finding| finding.at)
    };
    let only = |code: &str| Some(vec![code.to_string()]);
    assert_eq!(found(4.2, None, true), None, "a blink");
    assert_eq!(found(8.0, None, true), Some(6.5));
    assert_eq!(found(8.0, only("perception_blank_frame"), true), Some(6.5));
    assert_eq!(found(8.0, only("contrast"), true), None);
    // Without pixels it is not looked at, and the check says so.
    assert_eq!(found(8.0, None, false), None);
    let unseen = crate::unseen_without_pixels(None).unwrap();
    assert!(unseen.contains("flashing") && unseen.contains("perception_blank_frame"));
    assert!(unseen.contains("overlap"), "{unseen}");
    assert_eq!(
        crate::unseen_without_pixels(only("safe_zone").as_deref()),
        None
    );
}

/// An app at rest between two clicks, and a zoom that follows them, are no faults of a filmed
/// screen: the fixes would push it, smear its words or cut it anew.
#[test]
fn a_filmed_screen_may_rest_and_follow_its_clicks() {
    let rules = ["frozen_picture", "judder", "crop_no_subject"];
    let (mut doc, mut scene) = make_doc_and_scene(3.0);
    let mut clip = create_layer(LayerType::Video);
    clip.id = "clip".to_string();
    clip.src = "/api/media/clip.mp4".to_string();
    clip.x = -900.0;
    clip.y = -300.0;
    clip.width = 3840.0;
    clip.height = 2160.0;
    clip.media_duration = 3.0;
    clip.animations = vec![make_timed_anim(
        "pan", "x", -900.0, -100.0, 0.2, 1.0, "linear",
    )];
    scene.layers = vec![clip];
    doc.scenes = vec![scene];
    let flat = FnFrameProvider {
        func: |_sid, _t, w, h| Ok(solid_frame(w, h, 240, 240, 240, 255)),
    };
    let mut ctx = CheckContext::new().with_frame_provider(&flat);
    ctx.media_sizes.insert(
        "/api/media/clip.mp4".to_string(),
        MediaSize {
            width: 1920.0,
            height: 1080.0,
            is_screenshot: false,
        },
    );
    let options = CheckOptions {
        codes: Some(rules.map(String::from).to_vec()),
        pixels: true,
        sample_fps: Some(15.0),
        reuse_still: true,
    };
    let found = |doc: &_, scene: &_| -> Vec<String> {
        let report = check_scene(doc, scene, &options, &ctx).unwrap();
        report.findings.iter().map(|f| f.rule.to_string()).collect()
    };
    let plain = found(&doc, &doc.scenes[0]);
    for rule in rules {
        assert!(plain.iter().any(|r| r == rule), "{rule}: {plain:?}");
    }
    doc.scenes[0].layers[0].recording = serde_json::from_value(json!({
        "version": 1, "frame": [1920.0, 1080.0], "scale": 1.0, "duration": 3.0,
        "moves": [], "shapes": [], "clicks": [], "drags": [], "keys": [], "marks": [],
        "carets": [], "scrolls": []
    }))
    .unwrap();
    assert_eq!(found(&doc, &doc.scenes[0]), Vec::<String>::new());
}

#[test]
fn pixel_luma_jump_and_frozen_picture_and_dark_under_title_and_busy() {
    let (mut doc, mut scene) = make_doc_and_scene(2.5);
    let mut vid = create_layer(LayerType::Video);
    vid.id = "clip1".to_string();
    vid.name = "clip1".to_string();
    vid.src = "/api/media/clip1.mp4".to_string();
    vid.x = 0.0;
    vid.y = 0.0;
    vid.width = 1920.0;
    vid.height = 1080.0;
    vid.media_start = 0.0;
    vid.media_duration = 2.5;

    let mut title = make_text_layer(
        "hero-title",
        "BIG LAUNCH",
        300.0,
        400.0,
        140.0,
        0.2,
        2.2,
        2.5,
    );
    title.role = Some(LayerRole::Headline);

    scene.layers.push(vid);
    scene.layers.push(title);
    doc.scenes = vec![scene.clone()];

    let flat_black = FnFrameProvider {
        func: |_sid, _t, w, h| Ok(solid_frame(w, h, 8, 8, 8, 255)),
    };
    let ctx = CheckContext::new().with_frame_provider(&flat_black);
    let opts = CheckOptions {
        codes: Some(vec![
            "frozen_picture".to_string(),
            "dark_under_title".to_string(),
        ]),
        pixels: true,
        sample_fps: Some(15.0),
        reuse_still: true,
    };
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    assert!(rep.findings.iter().any(|f| f.rule == "frozen_picture"));
    // The same clip without its subject may stand still.
    let mut clean = doc.clone();
    let clip = clean.scenes[0].layers.iter_mut().find(|l| l.id == "clip1");
    clip.expect("clip1")
        .extra
        .insert("backgroundOf".to_string(), serde_json::json!("clip"));
    let clean = check_scene(&clean, &clean.scenes[0], &opts, &ctx).unwrap();
    let still = clean.findings.iter().find(|f| f.rule == "frozen_picture");
    assert!(still.is_none(), "{still:?}");
    assert!(rep.findings.iter().any(|f| f.rule == "dark_under_title"));
    let dut_finding = rep
        .findings
        .iter()
        .find(|f| f.rule == "dark_under_title")
        .expect("dark_under_title finding");
    // Light title on dark footage must NOT slap an opaque dark rounded card onto footage.
    assert!(
        !matches!(dut_finding.fix, Some(FixSpec::Plate { .. })),
        "dark_under_title should not emit an opaque dark plate on dark footage: {:?}",
        dut_finding.fix
    );
    let dut_fix = rep
        .auto_fixes
        .iter()
        .find(|s| s.rule == "dark_under_title")
        .expect("dark_under_title fix");
    assert!(
        !dut_fix.auto,
        "light title on dark footage emits craft hint"
    );
    assert!(dut_fix.hint.is_some());

    // Dark title on dark footage lifts text fill to crisp light instead of adding a box.
    let (mut doc_dt, mut scene_dt) = make_doc_and_scene(2.5);
    let mut vid_dt = scene.layers[0].clone();
    vid_dt.media_duration = 2.5;
    let mut dark_title = scene.layers[1].clone();
    dark_title.fill = Paint::solid("#222226");
    scene_dt.layers = vec![vid_dt, dark_title];
    doc_dt.scenes = vec![scene_dt.clone()];
    let rep_dt = check_scene(&doc_dt, &scene_dt, &opts, &ctx).unwrap();
    let dt_fix = rep_dt
        .auto_fixes
        .iter()
        .find(|s| s.rule == "dark_under_title")
        .expect("dark_under_title dark-text fix");
    assert!(dt_fix.auto);
    assert_eq!(dt_fix.ops[0]["op"].as_str(), Some("update_layer"));
    assert_eq!(
        dt_fix.ops[0]["properties"]["fill"].as_str(),
        Some("#f5f5f7")
    );

    // Add a large non-text panel that pops on at t=1.0s off a cut -> triggers luma_jump
    let mut pop_panel = create_layer(LayerType::Rectangle);
    pop_panel.id = "pop_panel".to_string();
    pop_panel.name = "pop_panel".to_string();
    pop_panel.x = 100.0;
    pop_panel.y = 100.0;
    pop_panel.width = 1200.0;
    pop_panel.height = 700.0;
    pop_panel.fill = Paint::solid("#e0e0e0");
    pop_panel
        .animations
        .extend(make_show_hide("pop_panel", 1.0, 2.5, 2.5));
    let mut scene_j = scene.clone();
    scene_j.layers.push(pop_panel);
    let mut doc_j = doc.clone();
    doc_j.scenes = vec![scene_j.clone()];

    let jumper = FnFrameProvider {
        func: |_sid, t, w, h| {
            if t < 1.0 {
                Ok(solid_frame(w, h, 20, 20, 20, 255))
            } else {
                Ok(solid_frame(w, h, 220, 220, 220, 255))
            }
        },
    };
    let ctx_j = CheckContext::new().with_frame_provider(&jumper);
    let rep_j = check_scene(
        &doc_j,
        &scene_j,
        &CheckOptions {
            codes: Some(vec!["luma_jump".to_string()]),
            pixels: true,
            sample_fps: Some(15.0),
            reuse_still: true,
        },
        &ctx_j,
    )
    .unwrap();
    assert!(rep_j.findings.iter().any(|f| f.rule == "luma_jump"));
    // A finding names frames the video has: its last one is a frame before its end.
    let last = scene_j.duration - 1.0 / ctx_j.output_fps;
    for finding in &rep_j.findings {
        assert!(
            finding.until.or(finding.at) <= Some(last + 1e-6),
            "{finding:?}"
        );
    }

    // The picture opens at 0.6 s and shows the white scene behind it until the panel starts.
    scene_j.background = Paint::solid("#ffffff");
    doc_j.scenes = vec![scene_j.clone()];
    let opening = FnFrameProvider {
        func: |_sid, t, w, h| {
            let mut frame = solid_frame(w, h, 90, 90, 90, 255);
            if (0.59..0.99).contains(&t) {
                let open = frame.pixels.len() / 4;
                frame.pixels[..open].fill(255);
            }
            Ok(frame)
        },
    };
    let options = CheckOptions {
        codes: Some(vec!["luma_jump".to_string()]),
        pixels: true,
        sample_fps: Some(15.0),
        reuse_still: true,
    };
    let ctx_o = CheckContext::new().with_frame_provider(&opening);
    let rep_o = check_scene(&doc_j, &scene_j, &options, &ctx_o).unwrap();
    let hole = (rep_o.findings.iter())
        .find(|f| f.message.contains("empty background"))
        .unwrap_or_else(|| panic!("{:?}", rep_o.findings));
    assert_eq!((hole.at, hole.until), (Some(0.6), Some(1.0)), "{hole:?}");
    assert!(hole.message.contains("starts only at 1 s"), "{hole:?}");

    let busy = FnFrameProvider {
        func: |_sid, _t, w, h| Ok(checkerboard_frame(w, h)),
    };
    let ctx_b = CheckContext::new().with_frame_provider(&busy);
    let rep_b = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec!["text_on_busy".to_string()]),
            pixels: true,
            sample_fps: Some(15.0),
            reuse_still: true,
        },
        &ctx_b,
    )
    .unwrap();
    assert!(rep_b.findings.iter().any(|f| f.rule == "text_on_busy"));
    let busy_fix = rep_b
        .auto_fixes
        .iter()
        .find(|s| s.rule == "text_on_busy")
        .expect("text_on_busy auto_fix");
    assert!(busy_fix.auto, "text_on_busy should emit auto:true fix");
    // Checkerboard covers the whole frame, so text_on_busy falls back to a timed scrim plate.
    let busy_add = busy_fix
        .ops
        .iter()
        .find(|op| op["op"] == "add_layer")
        .expect("text_on_busy scrim add_layer");
    assert_eq!(busy_add["properties"]["opacity"].as_f64(), Some(0.72));
    assert_eq!(busy_add["properties"]["role"].as_str(), Some("decor"));
    assert!(
        busy_fix.ops.iter().any(|op| op["op"] == "move_layers"),
        "scrim must be ordered below text"
    );
}

#[test]
fn pixel_script_layer_and_reference_range() {
    let (mut doc, mut scene) = make_doc_and_scene(2.0);
    let mut sc = create_layer(LayerType::Script);
    sc.id = "fx-script".to_string();
    sc.name = "fx-script".to_string();
    sc.width = 400.0;
    sc.height = 400.0;
    scene.layers.push(sc);
    doc.scenes = vec![scene.clone()];

    let err_provider = FnFrameProvider {
        func: |_sid, _t, w, h| {
            let mut f = solid_frame(w, h, 10, 10, 10, 255);
            f.script_issues.push(ScriptIssue {
                layer_id: "fx-script".to_string(),
                kind: "error".to_string(),
                message: "ReferenceError: ctx is undefined".to_string(),
            });
            Ok(f)
        },
    };
    let mut ctx = CheckContext::new().with_frame_provider(&err_provider);
    ctx.range_refs = vec![
        ReferenceSpec {
            id: "ref1".to_string(),
            fingerprint: Some(ReferenceFingerprint {
                brightness: Some(150.0),
                contrast: Some(60.0),
                ..Default::default()
            }),
            ..Default::default()
        },
        ReferenceSpec {
            id: "ref2".to_string(),
            fingerprint: Some(ReferenceFingerprint {
                brightness: Some(180.0),
                contrast: Some(70.0),
                ..Default::default()
            }),
            ..Default::default()
        },
    ];
    let rep = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec![
                "script_layer_error".to_string(),
                "reference_range".to_string(),
            ]),
            pixels: true,
            sample_fps: Some(15.0),
            reuse_still: true,
        },
        &ctx,
    )
    .unwrap();
    assert!(rep.findings.iter().any(|f| f.rule == "script_layer_error"));
    assert!(rep.findings.iter().any(|f| f.rule == "reference_range"));

    // Craft rows for reference_drift: a scene without text
    // against a reference full of big type; the word-by-word row waits for 3 entrances a side.
    ctx.references = vec![ReferenceSpec {
        id: "ref1".to_string(),
        fingerprint: Some(ReferenceFingerprint {
            text_share: Some(0.6),
            big_share: Some(0.5),
            entrances: Some(TextEntrances { total: 4, words: 3 }),
            ..Default::default()
        }),
        ..Default::default()
    }];
    let drift_opts = CheckOptions {
        codes: Some(vec!["reference_drift".to_string()]),
        pixels: true,
        sample_fps: Some(15.0),
        reuse_still: true,
    };
    let rep = check_scene(&doc, &scene, &drift_opts, &ctx).unwrap();
    let drift = rep
        .findings
        .iter()
        .find(|f| f.rule == "reference_drift")
        .expect("drift");
    assert_eq!(
        drift.message,
        "Main is far from its references (ref1): OFF text on screen 0% (reference 60%); OFF big type on screen 0% (reference 50%)."
    );
    assert_eq!(
        drift.measured.as_deref(),
        Some("text on screen 0% (reference 60%); big type on screen 0% (reference 50%)")
    );
    // A title a program draws from a hidden text layer is text on screen where the picture shows
    // it, whatever its layer says: here for 1.2 of 2 s, then never.
    struct Prints(f64);
    impl FrameProvider for Prints {
        fn render_rgba(&self, _: &str, _: f64, _: u32, _: u32) -> Result<RgbaFrame, QualityError> {
            unreachable!("the rules pass options")
        }
        fn render_rgba_with_options(
            &self,
            _: &str,
            time: f64,
            req: &crate::pixels::RenderFrameRequest,
        ) -> Result<RgbaFrame, QualityError> {
            let mut frame = solid_frame(req.width, req.height, 10, 10, 10, 255);
            if time < self.0 && req.blank_text.is_empty() {
                let (from, to) = (req.height * 2 / 5, req.height / 2);
                let line = (from * req.width * 4) as usize..(to * req.width * 4) as usize;
                frame.pixels[line].fill(200);
            }
            Ok(frame)
        }
    }
    let mut title = make_text_layer("name", "NIGHT MOTH", 0.0, 0.0, 140.0, 0.0, 2.0, 2.0);
    title.visible = false;
    let mut plate = create_layer(LayerType::Rectangle);
    plate.id = "plate".to_string();
    let program = json!({"id": "p1", "name": "draws it", "kind": "effect", "effect": "program",
        "easing": "linear", "start": 0, "duration": 1.2, "inputs": {"ink": "name"},
        "code": "//! input ink\nfn paint(uv: vec2f) -> vec4f { return ink(uv); }"});
    plate.animations = make_show_hide("plate", 0.0, 1.2, 2.0);
    (plate.animations).push(serde_json::from_value(program).unwrap());
    let (mut drawn_doc, mut drawn) = make_doc_and_scene(2.0);
    drawn.layers = vec![plate, title];
    drawn_doc.scenes = vec![drawn.clone()];
    let drift_of = |until: f64| {
        let provider = Prints(until);
        let ctx = CheckContext {
            references: ctx.references.clone(),
            ..CheckContext::new().with_frame_provider(&provider)
        };
        let rep = check_scene(&drawn_doc, &drawn, &drift_opts, &ctx).unwrap();
        (rep.findings.into_iter()).find(|f| f.rule == "reference_drift")
    };
    let shown = drift_of(1.2);
    assert!(shown.is_none(), "{shown:?}");
    let never = drift_of(0.0).expect("no words in the picture");
    assert!(never.message.contains("text on screen 0%"), "{never:?}");
    // Its motion rows (textOnly, still, camera, hold), from flow on pairs of frames 1/12 s apart
    // every half second: a reader that sees no motion makes the 2 s scene's 4 pairs all still.
    struct NoFlow;
    struct NoFlowRun(usize);
    impl crate::flow::FlowReader for NoFlow {
        fn session(&self, _: u32, _: u32) -> Option<Box<dyn crate::flow::FlowSession>> {
            Some(Box::new(NoFlowRun(0)))
        }
    }
    impl crate::flow::FlowSession for NoFlowRun {
        fn pair(&mut self, _: &[u8], _: &[u8]) -> bool {
            self.0 += 1;
            true
        }
        fn finish(self: Box<Self>) -> Option<Vec<Option<crate::flow::FlowGrid>>> {
            let grid = crate::flow::FlowGrid {
                cols: 16,
                rows: 9,
                u: vec![0.0; 144],
                v: vec![0.0; 144],
            };
            Some(vec![Some(grid); self.0])
        }
    }
    static NO_FLOW: NoFlow = NoFlow;
    ctx.flow_reader = Some(&NO_FLOW);
    if let Some(fp) = ctx.references[0].fingerprint.as_mut() {
        fp.only_share = Some(0.2);
        fp.still_share = Some(0.3);
        fp.camera_moving = Some(0.6);
        fp.longest_still = Some(0.5);
    }
    let rep = check_scene(&doc, &scene, &drift_opts, &ctx).unwrap();
    let drift = rep.findings.iter().find(|f| f.rule == "reference_drift");
    assert_eq!(
        drift.expect("drift").message,
        "Main is far from its references (ref1): OFF text on screen 0% (reference 60%); OFF big type on screen 0% (reference 50%); text alone on a plain frame 0% (reference 20%; twice is off); OFF camera still 100% (reference 30%) (advice); OFF camera moving 0% (reference 60%) (advice); OFF longest still hold 1.6 s (reference 0.5 s) (advice)."
    );
    ctx.flow_reader = None;
    ctx.references.clear();

    // The voice row, as the original: both references have a voice before their loudest change,
    // and the clip's own words start after the song's (song-intro is not the change).
    let mut talk = create_layer(LayerType::Audio);
    talk.id = "talk".to_string();
    talk.name = "talk".to_string();
    talk.src = "/api/media/talk.wav".to_string();
    scene.layers.push(talk);
    doc.scenes = vec![scene.clone()];
    let marker = |name: &str, time: f64, weight: f64| -> Cue {
        serde_json::from_value(
            json!({"name": name, "time": time, "kind": "marker", "weight": weight}),
        )
        .unwrap()
    };
    doc.cues = Some(vec![
        marker("song-intro-0", 0.1, 2.0),
        marker("song-drop-1", 1.2, 0.9),
    ]);
    let heard = |voice: serde_json::Value, at: f64| {
        serde_json::from_value(json!({"voice": voice, "change": {"at": at}})).ok()
    };
    ctx.range_refs[0].heard = heard(json!([[3.2, 5.0], [0.44, 1.0]]), 4.0);
    ctx.range_refs[1].heard = heard(json!([[2.0, 3.0]]), 2.5);
    ctx.speech = vec![SpeechEntry {
        layer_id: "talk".to_string(),
        src: "/api/media/talk.wav".to_string(),
        music: false,
        transcript: serde_json::from_value(
            json!({"words": [{"text": "Second", "start": 1.95, "end": 2.0}]}),
        )
        .ok(),
        missing: None,
        loudness: None,
        levels: None,
        change: None,
    }];
    let line = |text: &str, from: f64, to: f64, slowed: bool| ClipLineSpec {
        layer: "talk".to_string(),
        text: text.to_string(),
        from,
        to,
        slowed,
    };
    ctx.clip_lines = vec![
        line("We \"go\" now", 1.5, 1.9, true),
        line("Second line", 1.95, 2.0, false),
    ];
    let opts = CheckOptions {
        codes: Some(vec!["reference_range".to_string()]),
        pixels: true,
        sample_fps: Some(15.0),
        reuse_still: true,
    };
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    let voice = rep
        .findings
        .iter()
        .find(|f| f.severity == Severity::Info)
        .expect("the voice row");
    assert_eq!(
        voice.message,
        "Main: no clip's own speech plays before the loudest change at 1.2 s; 2 of 2 saved references have a voice there (whisper hears singing and speech alike)."
    );
    assert_eq!(
        (voice.at, voice.required.as_deref()),
        (
            Some(1.2),
            Some("2 of 2 references have a voice there (sung or spoken; ref1 at 0.4 s)")
        )
    );
    assert_eq!(
        voice.fix,
        Some(FixSpec::hint(
            "Your clips say talk \"We 'go' now\" 1.5-1.9 s (slowed) \u{b7} talk \"Second line\" 1.95-2 s: keep one before 1.2 s, edit {ops:[{op:\"keep_line\", layer:\"talk\", line:\"Second line\"}]}, or keep the song alone: waive_check {code:\"reference_range\", target:\"Main\", reason}."
        ))
    );

    // A reference still measuring its voice: a note instead of the row.
    ctx.range_refs[1].heard_pending = true;
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    assert!(!rep.findings.iter().any(|f| f.severity == Severity::Info));
    assert!(rep.notes.contains(&"reference_range: 1 saved reference is not measured yet for a voice before the loudest change (measuring in the background); the next check includes it.".to_string()));

    // No frame renders: the picture rows are skipped, the text and voice rows still speak.
    ctx.range_refs[1].heard_pending = false;
    for (reference, rate) in ctx.range_refs.iter_mut().zip([20.0, 25.0]) {
        reference
            .fingerprint
            .as_mut()
            .unwrap()
            .text_entrances_per_10s = Some(rate);
    }
    let blank = FnFrameProvider {
        func: |_sid, _t, _w, _h| Err(QualityError::Render("no adapter".to_string())),
    };
    ctx.frame_provider = Some(&blank);
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    let messages: Vec<&str> = rep.findings.iter().map(|f| f.message.as_str()).collect();
    assert_eq!(
        messages,
        [
            "Main brings in 0 texts per 10 s; its saved references (ref1, ref2) bring in 20 to 25.",
            voice.message.as_str()
        ]
    );
    assert_eq!(
        rep.findings[0].fix,
        Some(FixSpec::hint(
            "Add the words the story needs, or keep the count: waive_check {code:\"reference_range\", target:\"Main\", reason}."
        ))
    );
}

/// `voice_under_bed` as the original: a whole line under the song,
/// and two words of a clear line buried. The expected text is the original's on the same scene.
#[test]
fn voice_under_bed_hears_lines_and_buried_words_as_the_original() {
    let (mut doc, mut scene) = make_doc_and_scene(8.0);
    let audio = |id: &str, name: &str| {
        let mut layer = create_layer(LayerType::Audio);
        layer.id = id.to_string();
        layer.name = name.to_string();
        layer.src = format!("/api/media/{id}.wav");
        layer.volume = 1.0;
        layer
    };
    scene.layers = vec![audio("voice", "Voice"), audio("song", "Song")];
    doc.scenes = vec![scene.clone()];
    let curve = |at: fn(f64) -> f64| AudioLevelsData {
        duration: 8.0,
        step: 0.1,
        lufs: (0..80).map(|i| at(i as f64 * 0.1)).collect(),
        integrated: None,
    };
    let words = [
        ("The", 0.5, 0.8),
        ("night", 0.8, 1.2),
        ("is", 1.2, 1.4),
        ("loud.", 1.4, 1.9),
        ("We", 3.0, 3.3),
        ("keep", 3.3, 3.7),
        ("going", 3.7, 4.2),
        ("anyway.", 4.2, 4.8),
    ];
    let transcript: kino_audio_plan::speech::Transcript = serde_json::from_value(json!({
        "words": words.iter().map(|(text, start, end)| json!({"text": text, "start": start, "end": end})).collect::<Vec<_>>()
    }))
    .unwrap();
    let entry = |id: &str, music: bool, levels: AudioLevelsData| SpeechEntry {
        layer_id: id.to_string(),
        src: format!("/api/media/{id}.wav"),
        music,
        transcript: None,
        missing: None,
        loudness: None,
        levels: Some(levels),
        change: None,
    };
    let mut ctx = CheckContext::new();
    ctx.speech = vec![
        SpeechEntry {
            transcript: Some(transcript),
            ..entry(
                "voice",
                false,
                curve(|t| {
                    if (3.7..4.8).contains(&t) {
                        -32.0
                    } else {
                        -20.0
                    }
                }),
            )
        },
        entry("song", true, curve(|t| if t < 2.5 { -14.0 } else { -25.0 })),
    ];
    let opts = CheckOptions {
        codes: Some(vec!["voice_under_bed".to_string()]),
        ..CheckOptions::data_only()
    };
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    let found: Vec<&Finding> = rep
        .findings
        .iter()
        .filter(|f| f.rule == "voice_under_bed")
        .collect();
    assert_eq!(found.len(), 2, "{found:#?}");
    let (line, pair) = (found[0], found[1]);
    assert_eq!(
        line.message,
        "\"The night is loud.\" (Voice) is only -0.5 LU over Song under it: the words are hard to follow."
    );
    assert_eq!(
        line.measured.as_deref(),
        Some("voice -14.5 LUFS, beds -14 LUFS as heard (Voice leveled, volumes and ducks applied)")
    );
    assert_eq!(
        line.required.as_deref(),
        Some(
            "the voice 6 LU or more over the beds: duck_audio them under the voice without to (it dips 9 LU under the measured voice)"
        )
    );
    assert_eq!(
        (line.layer_id.as_deref(), line.at, line.until),
        (Some("voice"), Some(0.5), Some(1.9))
    );
    assert!(line.fix.is_none());
    assert_eq!(
        pair.message,
        "\"going anyway.\" in \"We keep going anyway.\" (Voice) is buried: only -1.5 LU over Song under it."
    );
    assert_eq!(
        pair.measured.as_deref(),
        Some("those words -26.5 LUFS, beds -25 LUFS as heard; the whole line 7.8 LU over them")
    );
    assert_eq!(
        pair.required.as_deref(),
        Some("every 2 words in a row 3 LU or more over the beds")
    );
    assert_eq!((pair.at, pair.until), (Some(3.7), Some(4.8)));
    // Buried words now emit a deterministic auto:true volume dip on the loudest bed layer.
    match pair.fix.as_ref() {
        Some(FixSpec::Layer {
            layer_id,
            properties,
            auto,
            ..
        }) => {
            assert_eq!(layer_id, "song");
            assert!(*auto, "voice_under_bed buried-word fix must be auto:true");
            let vol = properties
                .get("volume")
                .and_then(|v| v.as_f64())
                .expect("volume property");
            assert!(
                (0.05..1.0).contains(&vol),
                "unexpected dipped volume: {vol}"
            );
        }
        other => panic!("expected FixSpec::Layer volume dip, got {other:?}"),
    }
}

// ---------------------------------------------------------------- 4. Core data rules & auto-fix

#[test]
fn data_rules_and_auto_fix_op_generation() {
    let (mut doc, mut scene) = make_doc_and_scene(6.0);
    scene.background = Paint::solid("#000000");
    doc.video_type = Some(VideoType::Promo);

    let mut t1 = make_text_layer(
        "t1",
        "Lorem ipsum headline",
        10.0,
        10.0,
        16.0,
        0.0,
        3.0,
        6.0,
    );
    t1.role = Some(LayerRole::Headline);
    t1.animations.push(make_timed_anim(
        "a_lin", "x", 10.0, 200.0, 0.5, 1.5, "linear",
    ));

    let t2 = make_text_layer(
        "t2",
        "Unlock the power of widgets",
        300.0,
        500.0,
        56.0,
        0.0,
        3.0,
        6.0,
    );

    let mut img = create_layer(LayerType::Image);
    img.id = "lowres".to_string();
    img.name = "lowres".to_string();
    img.src = "/api/media/small.png".to_string();
    img.x = 0.0;
    img.y = 0.0;
    img.width = 1920.0;
    img.height = 1080.0;

    scene.layers = vec![img, t1, t2];
    doc.scenes = vec![scene.clone()];

    let mut ctx = CheckContext::new();
    ctx.media_sizes.insert(
        "/api/media/small.png".to_string(),
        MediaSize {
            width: 400.0,
            height: 300.0,
            is_screenshot: false,
        },
    );
    ctx.style = Some(StyleContext {
        rejected: vec!["widgets".to_string()],
        ..Default::default()
    });

    let opts = CheckOptions::data_only();
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();

    let rules_hit: HashSet<&str> = rep.findings.iter().map(|f| f.rule.as_str()).collect();
    assert!(rules_hit.contains("linear_motion"), "linear_motion missing");
    assert!(rules_hit.contains("type_min"), "type_min missing");
    assert!(rules_hit.contains("safe_zone"), "safe_zone missing");
    assert!(
        rules_hit.contains("placeholder_text"),
        "placeholder_text missing"
    );
    assert!(rules_hit.contains("rejected_text"), "rejected_text missing");
    assert!(rules_hit.contains("stock_copy"), "stock_copy missing");
    assert!(rules_hit.contains("pure_frame"), "pure_frame missing");
    assert!(rules_hit.contains("soft_upscale"), "soft_upscale missing");
    // One film is one fact, judged where its pictures show: neither off the frame, nor in a cut-out
    // that lies on its own clip.
    let mut scene_up = scene.clone();
    let layer = |id: &str, src: &str, width: f64, x: f64| {
        let mut layer = scene.layers[0].clone();
        (layer.id, layer.name) = (id.to_string(), id.to_string());
        layer.src = format!("/api/media/{src}.png");
        (layer.x, layer.width, layer.height) = (x, width, width * 0.75);
        layer
    };
    let mut cut = layer("cut", "cut", 1000.0, 0.0);
    cut.extra.insert("cutoutOf".to_string(), json!("lowres"));
    scene_up.layers = vec![
        layer("lowres", "small", 1000.0, 0.0),
        cut,
        layer("figure", "cut", 700.0, 1100.0),
        layer("away", "small", 1600.0, 3000.0),
    ];
    let mut ctx_up = CheckContext::new();
    for file in ["small", "cut"] {
        let size = MediaSize {
            width: 400.0,
            height: 300.0,
            is_screenshot: false,
        };
        let src = format!("/api/media/{file}.png");
        ctx_up.media_sizes.insert(src, size);
    }
    let cut_from = ["/api/media/cut.png", "/api/media/small.png"].map(String::from);
    ctx_up.cutouts = [cut_from.into()].into_iter().collect();
    doc.scenes = vec![scene_up.clone()];
    let rep_up = check_scene(&doc, &scene_up, &CheckOptions::data_only(), &ctx_up).unwrap();
    let soft: Vec<&str> = (rep_up.findings.iter())
        .filter(|f| f.rule == "soft_upscale")
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(soft.len(), 1, "{soft:?}");
    assert!(
        soft[0].contains("2.50x") && soft[0].contains("1 more layer"),
        "{soft:?}"
    );
    assert!(soft[0].contains("figure"), "every layer: {soft:?}");
    let safe = rep.findings.iter().find(|f| f.rule == "safe_zone").unwrap();
    let edges = &safe.message;
    assert!(
        edges.contains("px past the left edge and") && edges.contains("px past the top edge"),
        "{edges}"
    );
    // The same soft picture for a flash cut is over before anyone sees it.
    scene_up.layers.truncate(1);
    let mut soft_for = |seconds: f64| {
        scene_up.layers[0].animations = make_show_hide("lowres", 2.0, 2.0 + seconds, 6.0);
        let options = CheckOptions {
            codes: Some(vec!["soft_upscale".to_string()]),
            sample_fps: Some(30.0),
            ..CheckOptions::data_only()
        };
        let mut film = doc.clone();
        film.scenes = vec![scene_up.clone()];
        let report = check_scene(&film, &scene_up, &options, &ctx_up).unwrap();
        report.findings.len()
    };
    assert_eq!((soft_for(0.086), soft_for(1.0)), (0, 1));
    // A vector picture is drawn at its layer's size: soft only when scaled up from there.
    let mut vector = |scale: f64| {
        let mut logo = layer("logo", "logo", 1000.0, 0.0);
        logo.src = "/api/media/logo.svg".to_string();
        (logo.scale_x, logo.scale_y) = (scale, scale);
        scene_up.layers = vec![logo];
        let size = ctx_up.media_sizes["/api/media/small.png"];
        ctx_up
            .media_sizes
            .insert("/api/media/logo.svg".into(), size);
        let options = CheckOptions {
            codes: Some(vec!["soft_upscale".to_string()]),
            ..CheckOptions::data_only()
        };
        let mut film = doc.clone();
        film.scenes = vec![scene_up.clone()];
        let report = check_scene(&film, &scene_up, &options, &ctx_up).unwrap();
        report.findings.len()
    };
    assert_eq!((vector(1.0), vector(3.0)), (0, 1));
    doc.scenes = vec![scene.clone()];

    assert!(
        rep.auto_fixes
            .iter()
            .any(|af| af.rule == "linear_motion" && !af.ops.is_empty()),
        "linear_motion should produce auto-fix ops"
    );
    assert!(
        rep.auto_fixes
            .iter()
            .any(|af| af.rule == "pure_frame" && !af.ops.is_empty()),
        "pure_frame should produce auto-fix ops"
    );
    assert!(
        rep.auto_fixes
            .iter()
            .any(|af| af.rule == "type_min" && !af.ops.is_empty()),
        "type_min should produce auto-fix ops"
    );

    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
    let fix = FixSpec::Move {
        item_id: "t1".to_string(),
        dx: 20.0,
        dy: 20.0,
        auto: true,
        why: None,
    };
    let mut fake_finding = vec![
        Finding::new("safe_zone", Severity::Error, "out")
            .with_item("t1")
            .with_fix(fix.clone()),
    ];
    let sug = fix_ops_for(&fix, &fake_finding[0], &view, &doc);
    assert!(!sug.ops.is_empty());
    keep_layouts(&view, &mut fake_finding);
    assert!(fake_finding[0].fix.as_ref().unwrap().is_auto());
}

/// `default_font` on one text in `family`: returns the findings' messages and hints.
fn default_font_on(family: &str, ctx: &CheckContext<'_>) -> Vec<(String, String)> {
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut title = make_text_layer("title", "Night drive", 200.0, 300.0, 96.0, 0.0, 4.0, 4.0);
    title.font_family = family.to_string();
    scene.layers = vec![title];
    doc.scenes = vec![scene.clone()];
    let opts = CheckOptions {
        codes: Some(vec!["default_font".to_string()]),
        ..CheckOptions::data_only()
    };
    let rep = check_scene(&doc, &scene, &opts, ctx).unwrap();
    rep.findings
        .iter()
        .filter(|f| f.rule == "default_font")
        .map(|f| match &f.fix {
            Some(FixSpec::Hint { text, .. }) => (f.message.clone(), text.clone()),
            _ => (f.message.clone(), String::new()),
        })
        .collect()
}

#[test]
fn default_font_names_kino_own_fonts_once_references_are_saved() {
    // No saved reference: one of kino's own families says nothing; a common default still does.
    let mut ctx = CheckContext::new();
    assert!(default_font_on("Syne", &ctx).is_empty());
    let inter = default_font_on("Inter", &ctx);
    assert_eq!(
        inter[0].0,
        "1 text layer (\"title\") uses Inter, a common default font that no reference, style spec or brand chose."
    );
    assert_eq!(
        inter[0].1,
        "Take the typeface from your references (notes brief: style fonts), or set Inter there if a reference or the brand chose it."
    );
    // A saved reference: kino's own family is named, with the fonts search and the like call.
    ctx.saved_ref_ids = vec!["r1".to_string()];
    ctx.saved_ref_count = 1;
    let own = default_font_on("Syne", &ctx);
    assert_eq!(
        own[0].0,
        "1 text layer (\"title\") uses Syne from kino's own fonts; no reference or your words chose it."
    );
    assert_eq!(
        own[0].1,
        "library {topic:\"fonts\", search:\"<the type your reference strip shows, e.g. condensed bold sans>\"}, then set_font {layerIds, family, weight}; to keep Syne: notes {action:\"brief\", fields:{style:{lines:[{text:\"Syne titles\", ref:\"<saved reference id>\", at:<seconds>}]}}} (a line at a moment of a saved reference that shows it). library {topic:\"fonts\", like:\"<saved reference id>\", t:<seconds>, region:[x,y,w,h]} ranks faces by the lettering at that moment."
    );
    // A face outside kino's own and the common defaults is never flagged.
    assert!(default_font_on("Playfair Display", &ctx).is_empty());
}

#[test]
fn default_font_counts_only_a_saved_reference_line_or_the_persons_fonts_for_kino_own() {
    let line = |reference: &str| StyleLine {
        text: "Syne titles, as in the opener".to_string(),
        r#ref: Some(reference.to_string()),
        at: Some(2.0),
        tags: Vec::new(),
    };
    let mut ctx = CheckContext::new();
    ctx.saved_ref_ids = vec!["r1".to_string()];
    ctx.saved_ref_count = 1;
    // A line at a reference that is not saved chooses nothing; one at a saved reference does.
    ctx.style = Some(StyleContext {
        reference_lines: vec![line("r2")],
        ..Default::default()
    });
    assert_eq!(default_font_on("Syne", &ctx).len(), 1);
    ctx.style = Some(StyleContext {
        reference_lines: vec![line(" r1@12s")],
        ..Default::default()
    });
    assert!(default_font_on("Syne", &ctx).is_empty());
    // The spec's fonts choose only when they are the person's own (fontsBacked).
    let fonts: BTreeMap<String, serde_json::Value> =
        [("display".to_string(), json!({"family": "Syne"}))].into();
    ctx.style = Some(StyleContext {
        fonts: fonts.clone(),
        ..Default::default()
    });
    assert_eq!(default_font_on("Syne", &ctx).len(), 1);
    ctx.style = Some(StyleContext {
        fonts,
        fonts_backed: true,
        ..Default::default()
    });
    assert!(default_font_on("Syne", &ctx).is_empty());
    // The person's words name it unless they refuse it.
    ctx.style = None;
    ctx.asks = vec![AskItem {
        field: "look_sound".to_string(),
        text: "big type, not Syne".to_string(),
        by: None,
    }];
    assert_eq!(default_font_on("Syne", &ctx).len(), 1);
    ctx.asks[0].text = "Syne titles, not Inter".to_string();
    assert!(default_font_on("Syne", &ctx).is_empty());
    // namesFamily's own match steps: a match takes the comma after it, so the next "anton" is not seen.
    use crate::rules::typography::names_family;
    assert!(names_family("use Anton, not Mono", "Anton"));
    assert!(!names_family(
        "heavy condensed, not Space Mono",
        "Space Mono"
    ));
    assert!(!names_family("no anton,anton", "Anton"));
}

#[test]
fn role_font_drift_holds_display_text_to_the_style_bibles_face() {
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut one = make_text_layer("one", "Night drive", 200.0, 200.0, 96.0, 0.0, 2.0, 4.0);
    let mut two = make_text_layer("two", "Day break", 200.0, 600.0, 96.0, 2.0, 4.0, 4.0);
    one.font_family = "Space Grotesk".to_string();
    two.font_family = "Space Grotesk".to_string();
    scene.layers = vec![one, two];
    doc.scenes = vec![scene.clone()];
    let opts = CheckOptions {
        codes: Some(vec!["role_font_drift".to_string()]),
        ..CheckOptions::data_only()
    };
    let drift = |ctx: &CheckContext<'_>| {
        check_scene(&doc, &scene, &opts, ctx)
            .unwrap()
            .findings
            .into_iter()
            .filter(|f| f.rule == "role_font_drift")
            .collect::<Vec<_>>()
    };
    // One family and no bible: nothing to hold.
    let mut ctx = CheckContext::new();
    assert!(drift(&ctx).is_empty());
    // The bible's display face differs from the one on screen: both texts go back to it.
    ctx.style = Some(StyleContext {
        fonts: [("display".to_string(), json!({ "family": "Anton" }))].into(),
        ..Default::default()
    });
    let found = drift(&ctx);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].message,
        "display text uses 1 families: \"one\", \"two\" differ from Anton. One family per role keeps the video one voice."
    );
    assert_eq!(
        found[0].measured.as_deref(),
        Some("display in Space Grotesk ×2")
    );
    assert_eq!(
        found[0].required.as_deref(),
        Some("the style bible's Anton for display text")
    );
    match &found[0].fix {
        Some(FixSpec::Font {
            item_ids,
            family,
            nearest,
            auto,
            ..
        }) => {
            assert_eq!(item_ids, &vec!["one".to_string(), "two".to_string()]);
            assert_eq!(family, "Anton");
            assert!(*nearest && *auto);
        }
        other => panic!("{other:?}"),
    }
    // A bible size the person did not give is a guess: display off it is information only.
    let sized = |backed: bool| StyleContext {
        fonts: [(
            "display".to_string(),
            json!({ "family": "Space Grotesk", "size": 120 }),
        )]
        .into(),
        fonts_backed: backed,
        quote: Some("titles at 120 px".to_string()),
        ..Default::default()
    };
    ctx.style = Some(sized(false));
    let found = drift(&ctx);
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].severity, Severity::Info);
    assert_eq!(
        found[0].message,
        "\"one\", \"two\" are display text at another size than the style says (display 120 px). Information only: 120 px is the agent's guess (the person did not give it), so the size on screen stands unless it reads wrong."
    );
    assert_eq!(
        found[0].required.as_deref(),
        Some("the style bible's 120 px (a guess) for display text (within 15%)")
    );
    // The person's words name 120: it warns and says how to set it.
    ctx.style = Some(sized(true));
    let found = drift(&ctx);
    assert_eq!(found[0].severity, Severity::Warn);
    assert_eq!(found[0].measured.as_deref(), Some("display at 96 px"));
    match &found[0].fix {
        Some(FixSpec::Hint { text, .. }) => assert_eq!(
            text,
            "Set fontSize 120 on \"one\", \"two\" (update_layer), or change style.fonts.display.size (notes brief), or give a title the role headline."
        ),
        other => panic!("{other:?}"),
    }
    // Captions keep one size: the most used, the first seen on a tie.
    let mut first = make_text_layer(
        "c1",
        "We drove all night long",
        200.0,
        800.0,
        40.0,
        0.0,
        2.0,
        4.0,
    );
    let mut second = make_text_layer(
        "c2",
        "and saw the sun come up",
        200.0,
        800.0,
        56.0,
        2.0,
        4.0,
        4.0,
    );
    first.role = Some(LayerRole::Caption);
    second.role = Some(LayerRole::Caption);
    scene.layers = vec![first, second];
    doc.scenes = vec![scene.clone()];
    let found = check_scene(&doc, &scene, &opts, &CheckContext::new())
        .unwrap()
        .findings;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(
        found[0].message,
        "\"c2\" is caption text at another size than the others (40 px)."
    );
}

#[test]
fn default_font_fix_points_at_the_first_moment_labeled_type() {
    let mut ctx = CheckContext::new();
    ctx.saved_ref_ids = vec!["r1".to_string()];
    ctx.saved_ref_count = 1;
    let moment = |at: f64, words: &str| SeenRefMoment {
        at,
        kinds: vec!["type".to_string()],
        label: None,
        words: Some(words.to_string()),
    };
    ctx.seen_refs = vec![ReferenceSpec {
        id: "r1".to_string(),
        seen: vec![
            moment(9.0, "thin serif"),
            moment(2.5, "condensed, bold sans!"),
        ],
        ..Default::default()
    }];
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut title = make_text_layer("title", "Night drive", 200.0, 300.0, 96.0, 0.0, 4.0, 4.0);
    title.font_family = "Inter".to_string();
    scene.layers = vec![title];
    doc.scenes = vec![scene.clone()];
    let opts = CheckOptions {
        codes: Some(vec!["default_font".to_string()]),
        ..CheckOptions::data_only()
    };
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    let Some(FixSpec::Hint { text, call }) = &rep.findings[0].fix else {
        panic!("default_font gives a hint");
    };
    assert_eq!(
        text,
        "library {topic:\"fonts\", search:\"condensed bold sans\"}, then set_font {layerIds, family, weight}; to keep Inter: notes {action:\"brief\", fields:{style:{lines:[{text:\"Inter titles\", ref:\"<saved reference id>\", at:<seconds>}]}}} (a line at a moment of a saved reference that shows it). library {topic:\"fonts\", like:\"r1\", t:2.5, region:[x,y,w,h]} ranks faces by the lettering there."
    );
    assert_eq!(
        call,
        &Some(
            json!({"tool": "library", "input": {"topic": "fonts", "search": "condensed bold sans"}})
        )
    );
    // A moment of type to measure: unchosen_font stays quiet.
    let opts = CheckOptions {
        codes: Some(vec!["unchosen_font".to_string()]),
        ..CheckOptions::data_only()
    };
    assert!(
        check_scene(&doc, &scene, &opts, &ctx)
            .unwrap()
            .findings
            .is_empty()
    );
}

#[test]
fn unchosen_font_offers_faces_for_the_briefs_words_and_deck_unused_names_its_cards() {
    use crate::rules::typography::{tone_classes, type_offers};
    // Tone classification: "bold hype trailer" points to condensed, heavy, extended; no word -> neutral.
    assert_eq!(
        tone_classes(&["a bold hype trailer"]),
        ["condensed", "heavy", "extended"]
    );
    assert_eq!(tone_classes(&[]), ["grotesk", "editorial-serif", "mono"]);
    let kinds = tone_classes(&["calm and minimal"]);
    assert_eq!(
        type_offers(&kinds, &["Apfel Grotezk".to_string()]),
        [
            ("Ronzino".to_string(), "grotesk".to_string()),
            ("Ribes".to_string(), "geometric".to_string()),
            ("Mazius Display".to_string(), "editorial-serif".to_string())
        ]
    );
    let (mut doc, mut scene) = make_doc_and_scene(10.0);
    let mut title = make_text_layer("title", "Night drive", 200.0, 300.0, 96.0, 0.0, 10.0, 10.0);
    title.font_family = "Inter".to_string();
    scene.layers = vec![title];
    doc.scenes = vec![scene.clone()];
    let mut ctx = CheckContext::new();
    ctx.deck = Some(DeckSpec {
        seed: Some(json!(42)),
        cards: ["match_cut", "whip_pan"]
            .iter()
            .map(|tag| DeckCard {
                tag: tag.to_string(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    });
    let opts = CheckOptions {
        codes: Some(vec!["unchosen_font".to_string(), "deck_unused".to_string()]),
        ..CheckOptions::data_only()
    };
    let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    let font = rep
        .findings
        .iter()
        .find(|f| f.rule == "unchosen_font")
        .unwrap();
    assert!(
        font.message.ends_with(
            "faces to try: Apfel Grotezk (grotesk), Mazius Display (editorial-serif), Departure Mono (mono)."
        ),
        "{}",
        font.message
    );
    assert_eq!(font.kinds, ["grotesk", "editorial-serif", "mono"]);
    let deck = rep
        .findings
        .iter()
        .find(|f| f.rule == "deck_unused")
        .unwrap();
    assert_eq!(deck.unused, ["match_cut", "whip_pan"]);
    assert!(
        deck.message
            .ends_with("leaves match_cut, whip_pan of the deck (seed 42) unused, so it drifts back to the default edit."),
        "{}",
        deck.message
    );
}

/// Tests `made_share` and `made_time`: made time and area,
/// footage and a caption never made, a cut-out over its own clip not made, and the line's parts.
#[test]
fn made_line_counts_designed_time_and_area_but_not_footage_or_captions() {
    use crate::made_share::{DeckUse, made_line, made_time, reference_made};
    let footage = |id: &str| {
        let mut clip = create_layer(LayerType::Video);
        (clip.id, clip.name) = (id.to_string(), id.to_string());
        clip.src = format!("/api/media/{id}.mp4");
        (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 1920.0, 1080.0);
        (clip.media_source_duration, clip.media_duration) = (20.0, 4.0);
        clip
    };
    let made_of = |layers: Vec<Layer>| {
        let (mut doc, mut scene) = make_doc_and_scene(4.0);
        scene.layers = layers;
        doc.scenes = vec![scene.clone()];
        made_time(&create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap())
    };
    // A 600x400 box for the first 2 s, then a 200x168 title: all the time, about 7% of the area.
    let mut box_layer = create_layer(LayerType::Rectangle);
    (box_layer.id, box_layer.name) = ("box".to_string(), "box".to_string());
    (box_layer.x, box_layer.y, box_layer.width, box_layer.height) = (100.0, 100.0, 600.0, 400.0);
    box_layer.fill = Paint::solid("#3a5a40");
    box_layer.animations = make_show_hide("box", 0.0, 2.0, 4.0);
    let title = make_text_layer("title", "Go", 200.0, 200.0, 120.0, 2.0, 4.0, 4.0);
    let mut designed = made_of(vec![footage("a"), box_layer, title]);
    let refs = vec![
        ReferenceSpec {
            id: "r1".to_string(),
            seen: ["made", "type"]
                .iter()
                .enumerate()
                .map(|(at, kind)| SeenRefMoment {
                    at: at as f64 + 1.0,
                    kinds: vec![kind.to_string()],
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        },
        ReferenceSpec {
            id: "r2".to_string(),
            ..Default::default()
        },
    ];
    designed.refs = reference_made(&refs, false);
    assert_eq!(
        designed.refs.len(),
        1,
        "only a reference with labels counts"
    );
    let deck = DeckSpec {
        cards: ["punch-in", "speed-lines", "grain"]
            .iter()
            .map(|tag| DeckCard {
                tag: tag.to_string(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let (used, unused) = crate::rules::style::deck_use(&deck, None, |tag| tag == "punch-in");
    designed.deck = Some(DeckUse { used, unused });
    assert_eq!(
        made_line(&designed),
        "made: 100% of the time, 7% of the frame area (120 frames at 30 fps; footage and found clips never count; by time: type 50%, graphic 50%) · deck: 2 of 3 cards unused (speed-lines, grain) · your 1 reference's made labels by eye: 1 of 2 moments (50%) (a time share, no area)"
    );
    // A 120 px caption over the footage: no made time, its own share beside (5% here, where the
    // original reads 3%: this view has no font registry, so the text box is the fallback estimate).
    let mut caption = make_text_layer("sub", "she walks in", 200.0, 200.0, 120.0, 0.0, 4.0, 4.0);
    caption.font_family = "Noto Serif".to_string();
    caption.text_resize = kino_schema::TextResize::WidthHeight;
    caption.role = Some(LayerRole::Caption);
    assert_eq!(
        made_line(&made_of(vec![footage("a"), caption])),
        "made: 0% of the time, 0% of the frame area (120 frames at 30 fps; footage and found clips never count; no lettering, drawn graphic, cut-out on a new plate, particle or matte) · captions (not made): 100% of the time, 5% of the area"
    );
    // A cut-out over its own clip restores the same pixels: not made.
    let mut cut = footage("cut");
    cut.extra.insert("cutoutOf".to_string(), json!("a"));
    assert_eq!(made_of(vec![footage("a"), cut]).time, 0.0);
    // check measures it only for the scene asked (CheckContext.measure_made).
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    scene.layers = vec![make_text_layer(
        "t", "Go", 200.0, 200.0, 120.0, 0.0, 4.0, 4.0,
    )];
    doc.scenes = vec![scene.clone()];
    let mut ctx = CheckContext::new();
    let opts = CheckOptions::data_only();
    assert!(
        check_scene(&doc, &scene, &opts, &ctx)
            .unwrap()
            .made
            .is_none()
    );
    ctx.measure_made = true;
    ctx.deck = Some(deck);
    let made = check_scene(&doc, &scene, &opts, &ctx)
        .unwrap()
        .made
        .unwrap();
    assert_eq!((made.frames, made.kinds[0]), (120, 1.0));
    assert_eq!(made.deck.unwrap().unused.len(), 3);
}

/// Verifies `damaged_clip` rule reporting on decoder error and truncation fixtures.
#[test]
fn damaged_clip_names_the_damaged_part_on_screen() {
    let run = |offset: f64| {
        let (mut doc, mut scene) = make_doc_and_scene(2.0);
        let mut clip = create_layer(LayerType::Video);
        clip.id = "keeper".to_string();
        clip.name = "keeper".to_string();
        clip.src = "/api/media/keeper.mp4".to_string();
        (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 1920.0, 1080.0);
        clip.media_source_duration = 10.0;
        clip.media_offset = offset;
        clip.media_duration = 2.0;
        scene.layers.push(clip);
        doc.scenes = vec![scene.clone()];
        // Decoder errors around 4-5.5 s of the file, and the picture stops at 8 s of 10.
        let mut ctx = CheckContext::new();
        ctx.media_damage.insert(
            "/api/media/keeper.mp4".to_string(),
            crate::types::ClipDamage {
                errors: 3,
                first: Some("Invalid NAL unit size".to_string()),
                spans: vec![crate::types::DamageSpan {
                    start: 4.0,
                    end: 5.5,
                }],
                ends_at: Some(8.0),
                stated: Some(10.0),
            },
        );
        let opts = CheckOptions {
            codes: Some(vec!["damaged_clip".to_string()]),
            ..CheckOptions::default()
        };
        check_scene(&doc, &scene, &opts, &ctx).unwrap().findings
    };
    // File 3-5 s from scene 0: the damage is on screen from 1 s.
    let glitch = run(3.0);
    assert_eq!(glitch.len(), 1);
    assert_eq!(
        (glitch[0].at, glitch[0].until, glitch[0].measured.as_deref()),
        (Some(1.0), Some(2.0), Some("file 4-5 s on screen"))
    );
    assert!(
        glitch[0].message.contains(
            "3 decode errors around 4-5.5 s of the file (first: Invalid NAL unit size); the picture stops at 8 s of the 10 s the file states"
        ),
        "{}",
        glitch[0].message
    );
    // File 7-9 s: the picture stops at 8 s. File 1-3 s: clean.
    assert_eq!(run(7.0)[0].at, Some(1.0));
    assert!(run(1.0).is_empty());
}

/// Verifies `lopsided` alignment tolerance checks across layout fixtures.
#[test]
fn lopsided_names_what_is_almost_symmetric() {
    let tile = |id: &str, x: f64, y: f64| {
        let mut layer = create_layer(LayerType::Image);
        layer.id = id.to_string();
        layer.name = id.to_string();
        layer.src = format!("/api/media/{id}.png");
        layer.x = x;
        layer.y = y;
        layer.width = 480.0;
        layer.height = 320.0;
        layer
    };
    let lopsided = |layers: Vec<Layer>| {
        let (mut doc, mut scene) = make_doc_and_scene(3.0);
        scene.layers = layers;
        doc.scenes = vec![scene.clone()];
        let rep = check_scene(
            &doc,
            &scene,
            &CheckOptions::data_only(),
            &CheckContext::new(),
        )
        .unwrap();
        let found: Vec<Finding> = rep
            .findings
            .into_iter()
            .filter(|f| f.rule == "lopsided")
            .collect();
        let fixes: Vec<usize> = rep
            .auto_fixes
            .iter()
            .filter(|fix| fix.rule == "lopsided" && fix.auto)
            .map(|fix| fix.ops.len())
            .collect();
        (found, fixes)
    };
    let shift = |finding: &Finding| match finding.fix.as_ref().unwrap() {
        FixSpec::Move { dx, dy, .. } => vec![(*dx, *dy)],
        FixSpec::Group { changes, .. } => changes
            .iter()
            .map(|change| match change {
                FixSpec::Move { dx, dy, .. } => (*dx, *dy),
                _ => panic!("a row moves by move fixes"),
            })
            .collect(),
        _ => panic!("expected a move"),
    };

    // A picture 18 px right of the center line fires; on the line or clearly off it does not.
    let (solo, _) = lopsided(vec![tile("solo", 738.0, 300.0)]);
    assert_eq!(solo.len(), 1);
    assert_eq!(shift(&solo[0]), vec![(-18.0, 0.0)]);
    assert!(lopsided(vec![tile("solo", 720.0, 300.0)]).0.is_empty());
    assert!(lopsided(vec![tile("solo", 200.0, 300.0)]).0.is_empty());
    // Centered at rest, then a slow drift to 18 px right: meant.
    let mut drifts = tile("solo", 720.0, 300.0);
    drifts.animations = serde_json::from_value(json!([{
        "kind": "custom", "id": "drift", "name": "Drift", "start": 0.6, "duration": 1.2,
        "easing": "linear", "from": { "x": 720.0 }, "to": { "x": 738.0 },
    }]))
    .unwrap();
    assert!(lopsided(vec![drifts]).0.is_empty());

    // A pair with one 12 px lower and the row 20 px left of center: one layer moves up, then
    // both move right (one edit for each layer).
    let (pair, fixes) = lopsided(vec![
        tile("left", 420.0, 300.0),
        tile("right", 980.0, 312.0),
    ]);
    let ids: Vec<&str> = pair.iter().filter_map(|f| f.item_id.as_deref()).collect();
    assert_eq!(ids, ["right", "left"]);
    assert_eq!(shift(&pair[0]), vec![(0.0, -12.0)]);
    assert_eq!(shift(&pair[1]), vec![(20.0, 0.0), (20.0, 0.0)]);
    assert_eq!(fixes, [1, 2]);
    assert!(
        lopsided(vec![
            tile("left", 440.0, 300.0),
            tile("right", 1000.0, 300.0)
        ])
        .0
        .is_empty()
    );

    // Three tiles with gaps of 80 and 120 px fire; 100 and 100 do not.
    let three = |middle: f64| {
        lopsided(vec![
            tile("a", 140.0, 300.0),
            tile("b", middle, 300.0),
            tile("c", 1300.0, 300.0),
        ])
        .0
    };
    let gaps = three(700.0);
    assert_eq!(gaps.len(), 1);
    assert_eq!(gaps[0].item_id.as_deref(), Some("b"));
    assert_eq!(gaps[0].measured.as_deref(), Some("gaps of 80, 120px"));
    assert_eq!(shift(&gaps[0]), vec![(20.0, 0.0)]);
    assert!(three(720.0).is_empty());
}

#[test]
fn out_of_sync_and_spine_drift_and_silenced_by_work() {
    let (mut doc, mut scene) = make_doc_and_scene(6.0);
    doc.clip_links = Some(vec![ClipLink {
        a: "/api/media/mic.wav".to_string(),
        b: "/api/media/cam.mp4".to_string(),
        lag: 0.0,
        confidence: Some(0.95),
        extra: BTreeMap::new(),
    }]);

    let mut cam = create_layer(LayerType::Video);
    cam.id = "cam".to_string();
    cam.name = "cam".to_string();
    cam.src = "/api/media/cam.mp4".to_string();
    cam.width = 1920.0;
    cam.height = 1080.0;
    cam.media_offset = 1.5;
    cam.media_start = 0.0;
    cam.media_duration = 5.0;

    let mut mic = create_layer(LayerType::Audio);
    mic.id = "mic".to_string();
    mic.name = "mic".to_string();
    mic.src = "/api/media/mic.wav".to_string();
    mic.media_offset = 0.0;
    mic.media_start = 0.0;
    mic.media_duration = 5.0;

    scene.layers = vec![cam, mic];
    doc.scenes = vec![scene.clone()];

    let mut ctx = CheckContext::new();
    ctx.style = Some(StyleContext {
        backed: vec!["dissolve".to_string()],
        spine: vec![StyleSpineBeat {
            role: "hook".to_string(),
            from: 0.0,
            to: 1.0,
            uses: vec![],
            purpose: None,
        }],
        ..Default::default()
    });

    let rep = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec![
                "out_of_sync".to_string(),
                "spine_drift".to_string(),
                "soft_cuts".to_string(),
            ]),
            pixels: false,
            sample_fps: Some(15.0),
            reuse_still: true,
        },
        &ctx,
    )
    .unwrap();

    assert!(
        rep.findings
            .iter()
            .any(|f| f.rule == "out_of_sync" && f.severity == Severity::Error)
    );
    assert!(
        rep.findings
            .iter()
            .any(|f| f.rule == "spine_drift" && f.severity == Severity::Info)
    );
    assert!(
        rep.notes.iter().any(|n| n.contains("soft_cuts is off")),
        "expected SILENCED_BY note for soft_cuts"
    );
}

// ---------------------------------------------------------------- 5. Signatures & Techniques

#[test]
fn house_memory_signatures_and_techniques_detector() {
    assert_eq!(
        TECHNIQUES.len(),
        59,
        "the 58 techniques of engine/techniques.js and gpu-program"
    );
    let detectable = TECHNIQUES.iter().filter(|t| t.detect).count();
    assert_eq!(detectable, 56, "56 detectable techniques");

    let (mut doc, mut scene) = make_doc_and_scene(6.0);
    let mut h1 = make_text_layer("h1", "LAUNCH DAY", 300.0, 260.0, 96.0, 0.0, 6.0, 6.0);
    h1.role = Some(LayerRole::Headline);
    h1.font_family = "Syne".to_string();
    h1.font_weight = 700.0;
    h1.text_case = TextCase::Upper;
    h1.animations.push(make_timed_anim(
        "ent1",
        "opacity",
        0.0,
        1.0,
        0.0,
        0.4,
        "easeOutCubic",
    ));
    let mut sub = make_text_layer("sub", "Built for speed", 300.0, 420.0, 44.0, 0.0, 6.0, 6.0);
    sub.role = Some(LayerRole::Subhead);
    sub.font_family = "Syne".to_string();
    let mut cta = make_text_layer("cta", "Try it now", 300.0, 620.0, 40.0, 0.0, 6.0, 6.0);
    cta.role = Some(LayerRole::Cta);
    cta.font_family = "Syne".to_string();
    scene.layers = vec![h1, sub, cta];
    doc.cues = Some(vec![Cue {
        name: "beat 1".to_string(),
        time: 1.0,
        kind: CueKind::Beat,
        layer: None,
        media: None,
        weight: Some(1.0),
        band: None,
        rank: None,
        downbeat: None,
        fitted: None,
        extra: BTreeMap::new(),
    }]);
    doc.scenes = vec![scene.clone()];

    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();

    let sig = layout_signature(&view, 1.0, None);
    assert_eq!(sig.items.len(), 3);
    assert!((layout_distance(&sig, &sig)).abs() < 1e-6);
    let shp = shape_of(&sig).expect("layout shape with 3 rows");
    assert_eq!(shp.order, "T");
    let moments = layout_moments(&view, 1.5, 16, None);
    assert!(!moments.is_empty());

    let tsig = type_signature(&view, None).expect("type signature");
    assert_eq!(tsig.family, "syne");
    assert_eq!(tsig.case, "caps");

    let house = vec![HouseMemoryEntry {
        project_id: "old-proj".to_string(),
        name: "Prior Launch".to_string(),
        rev: 1,
        saved_at: None,
        sig_version: 2,
        struct_version: 1,
        type_version: 1,
        moments: vec![HouseMoment {
            t: 1.0,
            scene: Some("Main".to_string()),
            sig: sig.clone(),
        }],
        structure: structure_signature(&view, &[], &[]),
        r#type: Some(tsig.clone()),
    }];

    assert!(same_type(&tsig, &tsig));

    let mut ctx = CheckContext::new();
    ctx.house = house;
    let rep = run_quality(
        &view,
        &CheckOptions {
            codes: Some(vec!["seen_before".to_string(), "type_seen".to_string()]),
            pixels: false,
            sample_fps: None,
            reuse_still: true,
        },
        &ctx,
        &[],
    );
    assert!(rep.findings.iter().any(|f| f.rule == "seen_before"));
    assert!(rep.findings.iter().any(|f| f.rule == "type_seen"));

    let used = techniques_used(&view);
    let counts = technique_counts(&used);
    let line = techniques_line(&counts, 6);
    let _ = line;
}

/// The check samples what the video shows: a second entrance does not hide the layer before it.
#[test]
fn a_layer_with_two_entrances_is_sampled_as_drawn() {
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let entrance = |id: &str, start: f64| -> Animation {
        serde_json::from_value(json!({
            "id": id, "name": "", "kind": "in", "start": start, "duration": 0.5,
            "easing": "linear", "from": { "opacity": 0, "y": 500 }, "to": { "opacity": 1, "y": 300 }
        }))
        .unwrap()
    };
    let mut card = create_layer(LayerType::Rectangle);
    card.id = "card".to_string();
    card.y = 300.0;
    card.animations = vec![entrance("first", 0.0), entrance("second", 2.0)];
    scene.layers = vec![card.clone()];
    doc.scenes = vec![scene.clone()];
    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
    let item = view.item_by_id("card").unwrap();
    for at in [0.25, 1.0, 1.9, 2.25, 3.0] {
        let index = view.frame_at(at);
        let context = kino_anim::EvalContext {
            unit_count: 1,
            scene_end: Some(scene.duration),
            ..Default::default()
        };
        let drawn = kino_anim::evaluate_layer(&card, view.times[index], &context).unwrap();
        let opacity = f64::from(item.samples.opacity[index]);
        assert!(
            (opacity - drawn.opacity).abs() < 1e-3,
            "opacity {opacity} at {at}s"
        );
        let top = view.visible_box_at(item, index).y0;
        assert!((top - drawn.y).abs() < 1e-3, "top {top} at {at}s");
    }
}

// ---------------------------------------------------------------- 6. 60-layer performance benchmark

#[test]
fn benchmark_60_layer_animated_scene_check_speed() {
    let (mut doc, mut scene) = make_doc_and_scene(6.0);
    let mut layers = Vec::with_capacity(60);

    for i in 0..60 {
        let start = (i % 6) as f64 * 0.9;
        let end = (start + 1.4).min(6.0);
        let mut l = if i % 3 == 0 {
            make_text_layer(
                &format!("txt_{i}"),
                &format!("Headline number {i}"),
                180.0 + (i % 5) as f64 * 260.0,
                160.0 + ((i / 5) % 4) as f64 * 180.0,
                48.0,
                start,
                end,
                6.0,
            )
        } else {
            let mut sh = create_layer(LayerType::Rectangle);
            sh.id = format!("card_{i}");
            sh.name = format!("card_{i}");
            sh.x = 120.0 + (i % 6) as f64 * 280.0;
            sh.y = 140.0 + ((i / 6) % 4) as f64 * 200.0;
            sh.width = 220.0;
            sh.height = 140.0;
            sh.fill = Paint::solid("#2a3347");
            sh.animations
                .extend(make_show_hide(&sh.id, start, end, 6.0));
            sh
        };
        l.animations.push(make_timed_anim(
            &format!("anim_op_{i}"),
            "opacity",
            0.0,
            1.0,
            start,
            start + 0.35,
            "easeOutCubic",
        ));
        l.animations.push(make_timed_anim(
            &format!("anim_y_{i}"),
            "y",
            l.y + 40.0,
            l.y,
            start,
            start + 0.45,
            "easeOutExpo",
        ));
        layers.push(l);
    }

    scene.layers = layers;
    doc.scenes = vec![scene.clone()];

    let ctx = CheckContext::new();
    let opts = CheckOptions::data_only();

    let _warm = check_scene(&doc, &scene, &opts, &ctx).unwrap();

    let mut times_ms = Vec::with_capacity(5);
    let mut last_count = 0usize;
    for _ in 0..5 {
        let t0 = Instant::now();
        let rep = check_scene(&doc, &scene, &opts, &ctx).unwrap();
        let dt = t0.elapsed().as_secs_f64() * 1000.0;
        times_ms.push(dt);
        last_count = rep.findings.len();
    }
    times_ms.sort_by(|a, b| a.total_cmp(b));
    // The fastest run: a busy machine only ever adds time.
    let best_ms = times_ms[0];
    println!(
        "[bench] 60-layer animated scene check_scene fastest: {:.2} ms (findings={})",
        best_ms, last_count
    );

    // The shared CI machines run the unoptimized build at about 270 ms on a slow day.
    let limit_ms = if cfg!(debug_assertions) { 500.0 } else { 15.0 };
    assert!(
        best_ms < limit_ms,
        "60-layer check_scene took {:.2} ms (limit {:.1} ms)",
        best_ms,
        limit_ms
    );
}

#[test]
fn extra_rules_overlap_spring_fade_covered_stacked_no_music_signature_missing() {
    let (mut doc, mut scene) = make_doc_and_scene(12.0);
    scene.background = Paint::solid("#0b0d12");

    // Overlapping texts (triggers overlap + text_collision)
    let mut t_a = make_text_layer("ta", "First Title", 400.0, 400.0, 72.0, 0.0, 4.0, 12.0);
    t_a.role = Some(LayerRole::Headline);
    // Spring overshoot on opacity -> spring_on_fade
    t_a.animations.push(make_timed_anim(
        "spring_op",
        "opacity",
        0.0,
        1.0,
        0.0,
        0.5,
        "spring",
    ));
    let t_b = make_text_layer("tb", "Second Title", 410.0, 405.0, 72.0, 0.0, 4.0, 12.0);

    // Small eyebrow label right above headline -> stacked_label
    let mut eyebrow = make_text_layer("eye", "INTRODUCING", 400.0, 340.0, 24.0, 0.0, 4.0, 12.0);
    eyebrow.role = Some(LayerRole::Label);

    // Layer hidden underneath a full-frame opaque rectangle -> covered_layer
    let mut hidden_card = create_layer(LayerType::Rectangle);
    hidden_card.id = "hidden_card".to_string();
    hidden_card.name = "hidden_card".to_string();
    hidden_card.x = 500.0;
    hidden_card.y = 500.0;
    hidden_card.width = 300.0;
    hidden_card.height = 200.0;
    hidden_card.fill = Paint::solid("#4466aa");

    let mut cover = create_layer(LayerType::Rectangle);
    cover.id = "cover".to_string();
    cover.name = "cover".to_string();
    cover.x = 0.0;
    cover.y = 0.0;
    cover.width = 1920.0;
    cover.height = 1080.0;
    cover.fill = Paint::solid("#161a24");

    scene.layers = vec![hidden_card, cover, eyebrow, t_a, t_b];
    doc.scenes = vec![scene.clone()];

    let mut ctx = CheckContext::new();
    ctx.style = Some(StyleContext {
        idea: Some("Reveal the engine core in one dramatic split".to_string()),
        ..Default::default()
    });

    let rep = check_scene(&doc, &scene, &CheckOptions::data_only(), &ctx).unwrap();
    let hit: HashSet<&str> = rep.findings.iter().map(|f| f.rule.as_str()).collect();
    assert!(hit.contains("overlap"), "overlap should trigger");
    assert!(
        hit.contains("spring_on_fade"),
        "spring_on_fade should trigger"
    );
    assert!(
        hit.contains("covered_layer"),
        "covered_layer should trigger"
    );
    assert!(
        hit.contains("stacked_label"),
        "stacked_label should trigger"
    );

    // A program on the card reads the layer below it: that layer is there to be read, not seen.
    let mut fed = scene.clone();
    fed.layers[1].animations.push(
        serde_json::from_value(json!({"id": "p1", "name": "reads it", "kind": "effect", "effect": "program", "easing": "linear", "start": 0, "duration": 1,
            "code": "//! input card\nfn paint(uv: vec2f) -> vec4f { return card_fit(uv); }",
            "inputs": {"card": "hidden_card"}}))
        .unwrap(),
    );
    doc.scenes = vec![fed.clone()];
    let rep = check_scene(&doc, &fed, &CheckOptions::data_only(), &ctx).unwrap();
    assert!(rep.findings.iter().all(|f| f.rule != "covered_layer"));
    assert!(
        hit.contains("no_music"),
        "no_music should trigger on 12s silent scene"
    );
    assert!(
        hit.contains("signature_missing"),
        "signature_missing should trigger when style.idea has no signature_ranges"
    );
    let sig_f = rep
        .findings
        .iter()
        .find(|f| f.rule == "signature_missing")
        .unwrap();
    assert_eq!(
        sig_f.severity,
        Severity::Info,
        "signature_missing must be demoted to non-blocking Info"
    );
    assert!(
        !sig_f.final_gate,
        "signature_missing must not be marked final_gate"
    );
}

#[test]
fn ask_only_source_jump_skipped_by_default_and_runs_when_requested() {
    let (mut doc, mut scene) = make_doc_and_scene(2.0);
    let mut vid = create_layer(LayerType::Video);
    vid.id = "clip".to_string();
    vid.name = "clip".to_string();
    vid.src = "/api/media/clip.mp4".to_string();
    vid.width = 1920.0;
    vid.height = 1080.0;
    vid.media_start = 0.0;
    vid.media_duration = 2.0;
    scene.layers.push(vid);
    doc.scenes = vec![scene.clone()];

    // Flash frame right near t=0.05s inside clip
    let flash_in = FnFrameProvider {
        func: |_sid, t, w, h| {
            if (t - 0.06).abs() < 0.025 {
                Ok(solid_frame(w, h, 250, 250, 250, 255))
            } else {
                Ok(solid_frame(w, h, 30, 30, 30, 255))
            }
        },
    };
    let ctx = CheckContext::new().with_frame_provider(&flash_in);

    // Default full check skips ask_only source_jump
    let rep_default = check_scene(&doc, &scene, &CheckOptions::full(), &ctx).unwrap();
    assert!(
        !rep_default.findings.iter().any(|f| f.rule == "source_jump"),
        "source_jump must not run unless explicitly requested"
    );

    // Explicitly requesting source_jump runs it cleanly
    let rep_ask = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec!["source_jump".to_string()]),
            pixels: true,
            sample_fps: Some(30.0),
            reuse_still: true,
        },
        &ctx,
    )
    .unwrap();
    let _ = rep_ask;
}

/// `held_static` offers appropriate motion fixes: a slow push on the
/// picture held mid-video, a push on the whole end card, both auto; a silent dead end is cut.
#[test]
fn held_static_offers_hold_motions_and_the_end_card_push() {
    let held_with = |duration: f64, creep: bool, extra: Vec<Animation>| {
        let (mut doc, mut scene) = make_doc_and_scene(duration);
        let mut photo = create_layer(LayerType::Image);
        photo.id = "photo".to_string();
        photo.name = "Photo".to_string();
        photo.src = "/api/media/photo.png".to_string();
        photo.width = 1920.0;
        photo.height = 1080.0;
        photo.animations = extra;
        if creep {
            photo.animations.push(make_timed_anim(
                "push", "scaleX", 1.0, 1.06, 4.0, duration, "linear",
            ));
            photo.animations.push(make_timed_anim(
                "push_y", "scaleY", 1.0, 1.06, 4.0, duration, "linear",
            ));
        }
        let mut title = make_text_layer(
            "title",
            "Ship faster",
            660.0,
            480.0,
            96.0,
            0.0,
            duration,
            duration,
        );
        title.animations.push(make_timed_anim(
            "a1", "x", 560.0, 660.0, 0.0, 0.8, "easeOut",
        ));
        title.animations.push(make_timed_anim(
            "a2", "y", 520.0, 480.0, 3.5, 4.0, "easeOut",
        ));
        scene.layers = vec![photo, title];
        doc.scenes = vec![scene.clone()];
        let rep = check_scene(
            &doc,
            &scene,
            &CheckOptions::data_only(),
            &CheckContext::new(),
        )
        .unwrap();
        let ops: Vec<serde_json::Value> = rep
            .auto_fixes
            .iter()
            .filter(|fix| fix.rule == "held_static")
            .flat_map(|fix| fix.ops.clone())
            .collect();
        let found: Vec<(Severity, String, Option<FixSpec>)> = rep
            .findings
            .into_iter()
            .filter(|f| f.rule == "held_static")
            .map(|f| (f.severity, f.message, f.fix))
            .collect();
        (found, ops)
    };
    let held = |duration: f64, creep: bool| held_with(duration, creep, Vec::new());
    let hold = "Nothing moves on screen at 0.9s for 2.6s; at the longest, \"Photo\" just sits there. A held frame reads as a slide.";
    let push_why = |found: &(Severity, String, Option<FixSpec>)| match &found.2 {
        Some(FixSpec::Group {
            auto: true,
            why: Some(why),
            changes,
            ..
        }) => (why.clone(), changes.len()),
        other => panic!("not an auto group: {other:?}"),
    };

    // A 3.83 s silent end card: a warning with a slow push on everything shown, both auto.
    let (found, ops) = held(8.0, false);
    assert_eq!(found.len(), 2);
    assert_eq!(found[0].0, Severity::Warn);
    assert_eq!(
        found[1].1,
        "Nothing moves from 4.17s to the end (3.83s) and nothing is heard: the video stalls on a frozen card. End the scene at 6.67s, or add a slow push (scale 1 to 1.04) on the whole end card at 4.17s; a song ending under it also carries it."
    );
    assert_eq!(
        push_why(&found[1]),
        (
            "a slow push (scale 1 to 1.04) on the whole end card at 4.17s".to_string(),
            2
        )
    );
    assert_eq!(found[0].1, hold);
    assert_eq!(
        push_why(&found[0]),
        ("a slow push on \"Photo\" at 0.9s".to_string(), 1)
    );
    assert_eq!(ops.len(), 3, "{ops:?}");

    // Over 5 s silent: an error whose fix ends the scene, never applied by itself.
    let (found, _) = held(10.0, false);
    assert_eq!(found[0].0, Severity::Error);
    assert!(
        found[0]
            .1
            .contains("the video dies on a frozen card. End the scene at 6.67s")
    );
    assert!(
        matches!(&found[0].2, Some(FixSpec::Scene { auto: false, properties }) if properties["duration"] == json!(6.67))
    );

    // Only a slow push under 0.01 of the diagonal a second to the end: a creeping end.
    let (found, _) = held(10.0, true);
    assert_eq!(found[0].0, Severity::Error);
    assert_eq!(
        found[0].1,
        "From 4.17s to the end (5.83s) only a slow push or drift moves and nothing is heard: it reads as a frozen card."
    );
    assert_eq!(found[1].1, hold);

    // A scale move after the hold starts from the pushed scale (the original's `later`).
    let late = make_timed_anim("late", "scaleX", 1.0, 1.02, 3.5, 4.0, "linear");
    let (_, ops) = held_with(8.0, false, vec![late]);
    assert_eq!(
        ops[1],
        json!({"op": "update_animation", "layerId": "photo", "animationId": "late", "properties": {"from": {"scaleX": 1.02}}})
    );

    // The original's ops on a nested layer (a group turned 90 degrees at scale 2) that already
    // has a scale move over the end card: the card push retargets it, a push without a move adds
    // one, and a keyed animation after it gets the new start on its first key.
    let (mut doc, mut scene) = make_doc_and_scene(8.0);
    let mut card = create_layer(LayerType::Group);
    card.id = "card".to_string();
    card.name = "Card".to_string();
    card.x = 200.0;
    card.y = 100.0;
    card.width = 800.0;
    card.height = 600.0;
    card.scale_x = 2.0;
    card.scale_y = 2.0;
    card.rotation = 90.0;
    let mut logo = make_text_layer("logo", "kino", 120.0, 80.0, 64.0, 0.0, 8.0, 8.0);
    logo.parent_id = Some("card".to_string());
    logo.animations.push(
        serde_json::from_value(
            json!({"id": "zoom", "name": "Zoom", "kind": "custom", "start": 3.0,
            "duration": 5.0, "easing": "linear", "from": {"scaleX": 1.1, "scaleY": 1.1},
            "to": {"scaleX": 1.2, "scaleY": 1.2}}),
        )
        .unwrap(),
    );
    logo.animations.push(
        serde_json::from_value(json!({"id": "exit", "name": "Exit", "kind": "custom", "start": 8.0,
            "duration": 1.0, "easing": "linear", "from": {"x": 120.0, "scaleX": 1.2}, "to": {"x": 0.0, "scaleX": 1.0},
            "keys": [{"t": 0.0, "value": {"x": 120.0, "scaleX": 1.2}}, {"t": 0.5, "value": {"x": 60.0, "scaleX": 1.1}},
                {"t": 1.0, "value": {"x": 0.0, "scaleX": 1.0}}]}))
        .unwrap(),
    );
    scene.layers = vec![card, logo];
    doc.scenes = vec![scene.clone()];
    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
    let push = |card: bool, dx: f64| FixSpec::Motion {
        technique: "slow-push".to_string(),
        item_id: "logo".to_string(),
        start: 4.0,
        duration: 4.0,
        easing: json!("smooth"),
        scale: Some(1.04),
        dx: Some(dx),
        dy: Some(0.0),
        spacing: None,
        card,
        auto: true,
        why: None,
    };
    let finding = Finding::new("held_static", Severity::Warn, "still").with_item("logo");
    let exit = |scale: f64| {
        json!({"op": "update_animation", "layerId": "logo", "animationId": "exit", "properties": {"keys": [
            {"t": 0.0, "value": {"scaleX": scale, "x": 120.0}}, {"t": 0.5, "value": {"scaleX": 1.1, "x": 60.0}},
            {"t": 1.0, "value": {"scaleX": 1.0, "x": 0.0}}]}})
    };
    assert_eq!(
        fix_ops_for(&push(true, 10.0), &finding, &view, &doc).ops,
        [
            json!({"op": "update_animation", "layerId": "logo", "animationId": "zoom", "properties": {"easing": "smooth",
                "from": {"x": 120.0, "y": 80.0, "scaleX": 1.1, "scaleY": 1.1},
                "to": {"scaleX": 1.144, "scaleY": 1.144, "x": 120.0, "y": 75.0}}}),
            exit(1.144)
        ]
    );
    assert_eq!(
        fix_ops_for(&push(false, 0.0), &finding, &view, &doc).ops,
        [
            json!({"op": "add_animation", "layerId": "logo", "animation": {"id": "logo.hold", "kind": "custom",
                "name": "Slow push", "start": 4.0, "duration": 4.0, "easing": "smooth",
                "from": {"scaleX": 1.12, "scaleY": 1.12}, "to": {"scaleX": 1.165, "scaleY": 1.165}}}),
            exit(1.248)
        ]
    );
    let drift = FixSpec::Motion {
        technique: "drift".to_string(),
        item_id: "logo".to_string(),
        start: 0.5,
        duration: 2.0,
        easing: json!("smooth"),
        scale: None,
        dx: Some(10.0),
        dy: None,
        spacing: None,
        card: false,
        auto: true,
        why: None,
    };
    // Motion blur against judder is a whole animation: the engine takes it as it is.
    let smear = FixSpec::Smear {
        item_id: "logo".to_string(),
        animations: vec![json!({"start": 0.5, "duration": 1.0, "from": {}, "to": {"amount": 8}})],
        auto: true,
    };
    let blur = fix_ops_for(&smear, &finding, &view, &doc).ops[0]["animation"].clone();
    serde_json::from_value::<kino_schema::Animation>(blur).expect("a whole animation");
    // Across the screen is along the turned group's y: the layer's own x stays.
    assert_eq!(
        fix_ops_for(&drift, &finding, &view, &doc).ops[0]["animation"]["to"],
        json!({"x": 120.0})
    );
}

// ---------------------------------------------------------------- variety

/// A clip layer: edit time `at` for `dur` seconds, playing `src` from file second `from`.
fn variety_clip(name: &str, src: &str, at: f64, dur: f64, from: f64, anims: &[Value]) -> Layer {
    let mut layer = create_layer(LayerType::Video);
    layer.id = name.to_string();
    layer.name = name.to_string();
    layer.src = src.to_string();
    layer.media_start = at;
    layer.media_duration = dur;
    layer.media_offset = from;
    layer.animations = anims
        .iter()
        .enumerate()
        .map(|(index, anim)| {
            let mut anim = anim.clone();
            anim["id"] = json!(format!("{name}-{index}"));
            anim["name"] = json!("");
            anim["easing"] = json!("linear");
            serde_json::from_value(anim).expect("animation")
        })
        .collect();
    layer
}

fn variety_scene(layers: Vec<Layer>) -> Scene {
    let mut scene = create_scene();
    scene.id = "s".to_string();
    scene.duration = 20.0;
    scene.height = 1080.0;
    scene.layers = layers;
    scene
}

fn variety_name(src: &str) -> String {
    src.replace("/api/media/", "")
}

#[test]
fn variety_counts_sources_runs_and_reshown_file_time() {
    use crate::variety::{variety_facts, variety_line};
    let none = |_: &str| None;
    let clip = |name: &str, file: &str, at: f64, from: f64| {
        variety_clip(name, &format!("/api/media/{file}"), at, 2.0, from, &[])
    };
    let facts = variety_facts(
        &variety_scene(vec![
            clip("a1", "a", 0.0, 0.0),
            clip("a2", "a", 2.0, 50.0),
            clip("a3", "a", 4.0, 90.0),
            clip("b1", "b", 6.0, 0.0),
        ]),
        &[],
        &none,
    );
    let breadth = facts.breadth.as_ref().expect("breadth");
    assert_eq!(
        (
            facts.shots,
            facts.files,
            breadth.files[0].share,
            breadth.run.shots
        ),
        (4, 2, 0.75, 3)
    );
    assert!((breadth.effective - 1.0 / (0.75f64.powi(2) + 0.25f64.powi(2))).abs() < 1e-9);
    // Two layers of one file on screen together are one shot, not two.
    let twins = variety_scene(vec![clip("x", "a", 0.0, 0.0), clip("y", "a", 0.0, 0.0)]);
    assert_eq!(variety_facts(&twins, &[], &none).shots, 1);
    // Pieces of a clip in a hidden group feed a program: they are no shots of the film.
    let mut group = kino_schema::create_layer_with_id(LayerType::Group, "take");
    group.visible = false;
    let mut pieces = vec![clip("p1", "a", 0.0, 0.0), clip("p2", "a", 2.0, 0.0), group];
    pieces[0].parent_id = Some("take".into());
    pieces[1].parent_id = Some("take".into());
    assert_eq!(variety_facts(&variety_scene(pieces), &[], &none).shots, 0);
    // A later shot that plays file time an earlier one played is reshown; a gap in the file is not.
    let facts = variety_facts(
        &variety_scene(vec![
            clip("a1", "a", 0.0, 10.0),
            clip("a2", "a", 3.0, 11.0),
            clip("a3", "a", 6.0, 40.0),
            clip("b1", "b", 9.0, 10.0),
        ]),
        &[],
        &none,
    );
    assert_eq!(facts.reshown.shots, 1);
    assert!(variety_line(&facts, &variety_name, &[]).contains(
        "reshown: 1 shot show 1 s again (a2 repeats 1 s of a, file 11-12 s, first shown at 0 s)"
    ));
    // Starts within SAME_SHOT count as the same footage.
    let crop = variety_scene(vec![clip("a1", "a", 0.0, 10.0), clip("a2", "a", 3.0, 10.3)]);
    assert_eq!(variety_facts(&crop, &[], &none).reshown.shots, 1);
}

#[test]
fn variety_names_a_stack_its_declared_motif_and_offers_unused_scanned_shots() {
    use crate::variety::{variety_facts, variety_line, variety_narrow};
    let layers: Vec<Layer> = (0..7)
        .map(|index| {
            let turn = if index % 2 == 1 { 1.2 } else { -1.2 };
            variety_clip(
                &format!("c{index}"),
                &format!("/api/media/f{}", index % 4),
                f64::from(index) * 2.0,
                2.0,
                f64::from(index) * 9.0,
                &[
                    json!({"kind": "show", "start": f64::from(index) * 2.0}),
                    json!({"kind": "effect", "effect": "zoom-blur", "start": 0, "duration": 0.3}),
                    json!({"kind": "custom", "start": 0, "duration": 0.4, "from": {"x": 0, "rotation": 0}, "to": {"x": -40, "rotation": turn}}),
                ],
            )
        })
        .collect();
    let facts = variety_facts(
        &variety_scene(layers),
        &["motion-blur".to_string()],
        &|_| None,
    );
    let stacks = facts.stacks.as_ref().expect("stacks");
    assert_eq!((stacks.distinct, stacks.top.count), (1, 7));
    assert_eq!(
        stacks.top.kinds,
        ["effect:zoom-blur", "move:place", "move:turn"]
    );
    let line = variety_line(&facts, &variety_name, &[]);
    assert!(line.contains("1 distinct stack, the commonest on 7 of 7 shots (effect:zoom-blur, move:place, move:turn; declared motif: effect:zoom-blur; not declared: move:place, move:turn)"), "{line}");
    assert_eq!(variety_narrow(&facts), ["stack"]);
    assert!(line.contains("no other scanned material: notes {action:\"needs\"}"));
    let offered = variety_line(&facts, &variety_name, &["gs shot 4".to_string()]);
    assert!(
        offered
            .contains("offer (advice, never a gate): unused scanned shots to try first: gs shot 4")
    );
    // A color grade on every shot is not a stack.
    let graded: Vec<Layer> = (0..7)
        .map(|index| {
            let grade =
                |name: &str| json!({"kind": "effect", "effect": name, "start": 0, "duration": 0.3});
            variety_clip(
                &format!("g{index}"),
                &format!("/api/media/g{index}"),
                f64::from(index) * 2.0,
                2.0,
                0.0,
                &[
                    grade("curves"),
                    grade("hue-saturation"),
                    grade("color_look"),
                    grade("LUT"),
                ],
            )
        })
        .collect();
    let facts = variety_facts(&variety_scene(graded), &[], &|_| None);
    assert!(variety_narrow(&facts).is_empty());
    assert!(variety_line(&facts, &variety_name, &[]).contains(
        "1 distinct stack, the commonest on 7 of 7 shots (no animation; no declared motif)"
    ));
}

#[test]
fn variety_tells_gpu_programs_apart_by_their_code() {
    let stacks = |codes: [&str; 3]| {
        let layers = codes.iter().enumerate().map(|(index, code)| {
            let program = json!({"kind": "effect", "effect": "program", "code": code, "start": 0, "duration": 1});
            let at = index as f64 * 2.0;
            variety_clip(&format!("p{index}"), &format!("/api/media/p{index}"), at, 2.0, 0.0, &[program])
        });
        let scene = variety_scene(layers.collect());
        let facts = crate::variety::variety_facts(&scene, &[], &|_| None);
        facts.stacks.expect("stacks").distinct
    };
    let (red, blue) = (
        "fn paint(uv: vec2f) -> vec4f { return RED; }",
        "fn paint(uv: vec2f) -> vec4f { return BLUE; }",
    );
    assert_eq!(stacks([red, blue, red]), 2);
    assert_eq!(
        stacks([
            red,
            red,
            "// again\nfn paint(uv: vec2f) -> vec4f { return RED; }"
        ]),
        1
    );
}

#[test]
fn variety_joins_files_cut_from_one_video_and_counts_card_styles() {
    use crate::variety::{Origin, variety_facts, variety_line, variety_narrow};
    let mut layers: Vec<Layer> = ["p", "q", "r", "s", "t", "u"]
        .iter()
        .enumerate()
        .map(|(index, name)| {
            variety_clip(
                name,
                &format!("/api/media/{name}"),
                index as f64 * 2.0,
                2.0,
                0.0,
                &[],
            )
        })
        .collect();
    layers.push(variety_clip("o", "/api/media/o", 12.0, 2.0, 0.0, &[]));
    let origin_of = |src: &str| {
        let offset = match src.chars().last()? {
            'p' => 100.0,
            'q' => 200.0,
            'r' => 100.5,
            's' => 300.0,
            't' => 400.0,
            'u' => 500.0,
            _ => return None,
        };
        Some(Origin {
            id: "clip:v".to_string(),
            title: Some("Found Video".to_string()),
            offset: Some(offset),
        })
    };
    let facts = variety_facts(&variety_scene(layers.clone()), &[], &origin_of);
    assert_eq!((facts.files, facts.file_count), (2, 7));
    let line = variety_line(&facts, &variety_name, &[]);
    assert!(
        line.contains("7 shots from 2 sources (7 files, some cut from the same video; "),
        "{line}"
    );
    assert!(
        line.contains(
            "longest run 6 from Found Video; most time: Found Video 6 shots, 86%, o 1 shot, 14%)"
        ),
        "{line}"
    );
    assert!(
        line.contains("r repeats 1.5 s of Found Video, video 100.5-102 s"),
        "{line}"
    );
    let one = variety_facts(&variety_scene(layers[..6].to_vec()), &[], &origin_of);
    assert_eq!(variety_narrow(&one), ["file"]);
    assert!(variety_line(&one, &variety_name, &[]).contains("offer (advice, never a gate): every shot comes from one video (Found Video): notes {action:\"needs\"} asks for other footage, and library {topic:\"footage\", search} finds other sources"));
    // Card styles per role, with the share in the commonest style.
    let text = |name: &str, family: &str, role: LayerRole, size: f64| {
        let mut layer = create_layer(LayerType::Text);
        (layer.id, layer.name, layer.text) = (name.to_string(), name.to_string(), name.to_string());
        (layer.font_family, layer.font_size, layer.role) = (family.to_string(), size, Some(role));
        layer.animations.clear();
        layer
    };
    let cards = variety_scene(vec![
        text("t1", "Inter", LayerRole::Headline, 200.0),
        text("t2", "Inter", LayerRole::Headline, 200.0),
        text("t3", "Lora", LayerRole::Headline, 200.0),
        text("c1", "Inter", LayerRole::Caption, 30.0),
        text("solo", "Inter", LayerRole::Cta, 200.0),
    ]);
    assert_eq!(
        variety_line(&variety_facts(&cards, &[], &|_| None), &variety_name, &[]),
        "variety: cards: headline 3 texts, 2 styles (2 of 3 in Inter regular display, cut in)"
    );
    assert_eq!(
        variety_line(
            &variety_facts(&variety_scene(Vec::new()), &[], &|_| None),
            &variety_name,
            &[]
        ),
        ""
    );
}

#[test]
fn speech_rules_trigger_and_stay_quiet_when_clean() {
    use kino_audio_plan::speech::Transcript;

    let transcript: Transcript = serde_json::from_value(json!({
        "model": "small.en",
        "duration": 6.0,
        "tail": 3.5,
        "words": [
            { "text": "This", "start": 0.2, "end": 0.5, "p": 0.95 },
            { "text": "ships", "start": 0.6, "end": 1.0, "p": 0.95 },
            { "text": "today.", "start": 1.1, "end": 1.5, "p": 0.95 },
            { "text": "Fast", "start": 2.0, "end": 2.4, "p": 0.95 },
            { "text": "local", "start": 2.5, "end": 2.9, "p": 0.95 },
            { "text": "video.", "start": 3.0, "end": 3.5, "p": 0.95 }
        ]
    }))
    .unwrap();

    // 1. speech_cut: cutting mid-word fires; clean offset/duration stays quiet.
    let cut_of = |transcript: &kino_audio_plan::speech::Transcript, offset: f64, dur: f64| {
        let (mut doc, mut scene) = make_doc_and_scene(4.0);
        let mut voice = create_layer(LayerType::Audio);
        voice.id = "voice".to_string();
        voice.name = "Voice".to_string();
        voice.src = "/api/media/voice.wav".to_string();
        voice.media_offset = offset;
        voice.media_duration = dur;
        voice.media_source_duration = 6.0;
        scene.layers.push(voice);
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.speech.push(crate::types::SpeechEntry {
            layer_id: "voice".to_string(),
            src: "/api/media/voice.wav".to_string(),
            music: false,
            transcript: Some(transcript.clone()),
            missing: None,
            loudness: None,
            levels: None,
            change: None,
        });
        let opts = CheckOptions {
            codes: Some(vec!["speech_cut".to_string()]),
            ..CheckOptions::default()
        };
        check_scene(&doc, &scene, &opts, &ctx).unwrap().findings
    };
    let run_cut = |offset: f64, dur: f64| cut_of(&transcript, offset, dur);
    assert_eq!(run_cut(0.8, 2.0).len(), 1);
    // The same words when whisper doubts it heard any are noise, not a cut line.
    let mut noise = transcript.clone();
    noise.words.iter_mut().for_each(|word| word.p = 0.14);
    noise.doubt_noise();
    assert!(cut_of(&noise, 0.8, 2.0).is_empty());
    assert!(run_cut(0.0, 4.0).is_empty());

    // 2. speech_unplayed: muted clip with saved_lines fires; unmuted or volume-animated stays quiet.
    let run_unplayed = |volume: f64, animated: bool| {
        let (mut doc, mut scene) = make_doc_and_scene(4.0);
        let mut clip = create_layer(LayerType::Video);
        clip.id = "talk".to_string();
        clip.name = "Talk".to_string();
        clip.src = "/api/media/talk.mp4".to_string();
        clip.volume = volume;
        clip.media_duration = 4.0;
        if animated {
            clip.animations.push(make_timed_anim(
                "lift", "volume", 0.0, 1.0, 0.1, 0.2, "linear",
            ));
        }
        scene.layers.push(clip);
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.saved_lines.push(crate::types::SavedLineSpec {
            layer_id: "talk".to_string(),
            layer: "Talk".to_string(),
            text: "This ships today.".to_string(),
            from: 0.2,
            to: 1.5,
            slowed: false,
            partial: false,
        });
        let opts = CheckOptions {
            codes: Some(vec!["speech_unplayed".to_string()]),
            ..CheckOptions::default()
        };
        check_scene(&doc, &scene, &opts, &ctx).unwrap().findings
    };
    assert_eq!(run_unplayed(0.0, false).len(), 1);
    assert!(run_unplayed(1.0, false).is_empty());
    assert!(run_unplayed(0.0, true).is_empty());

    // 3. speech_captions + speech_quotes + speech_fragment + mute_word.
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut voice = create_layer(LayerType::Audio);
    voice.id = "voice".to_string();
    voice.name = "Voice".to_string();
    voice.src = "/api/media/voice.wav".to_string();
    voice.media_offset = 0.6; // starts on "ships today." (2-word tail of sentence)
    voice.media_duration = 3.2;
    voice.media_source_duration = 6.0;
    voice.animations.push(make_timed_anim(
        "duck", "volume", 1.0, 0.1, 1.4, 1.6, "linear",
    ));
    // Unspoken caption placed BEFORE spoken caption with identical style (order-independence test).
    let mut unspoken =
        make_text_layer("cap-1", "Unrelated note", 300.0, 800.0, 48.0, 0.0, 4.0, 4.0);
    unspoken.role = Some(LayerRole::Caption);
    unspoken.font_family = "Inter".to_string();
    let mut spoken_cap = make_text_layer("cap-2", "ships", 300.0, 900.0, 48.0, 0.0, 4.0, 4.0);
    spoken_cap.role = Some(LayerRole::Caption);
    spoken_cap.font_family = "Inter".to_string();
    scene.layers = vec![voice, unspoken, spoken_cap];
    doc.scenes = vec![scene.clone()];
    let mut ctx = CheckContext::new();
    ctx.speech.push(crate::types::SpeechEntry {
        layer_id: "voice".to_string(),
        src: "/api/media/voice.wav".to_string(),
        music: false,
        transcript: Some(transcript),
        missing: None,
        loudness: None,
        levels: None,
        change: None,
    });
    let opts = CheckOptions {
        codes: Some(vec![
            "speech_captions".to_string(),
            "speech_quotes".to_string(),
            "speech_fragment".to_string(),
            "mute_word".to_string(),
        ]),
        ..CheckOptions::default()
    };
    let hit: HashSet<String> = check_scene(&doc, &scene, &opts, &ctx)
        .unwrap()
        .findings
        .into_iter()
        .map(|f| f.rule)
        .collect();
    assert!(hit.contains("speech_captions"), "{hit:?}");
    assert!(hit.contains("speech_quotes"), "{hit:?}");
    assert!(hit.contains("speech_fragment"), "{hit:?}");
    assert!(hit.contains("mute_word"), "{hit:?}");
}

#[test]
fn music_follow_checks_band_onset_curves_and_stays_quiet_when_synced() {
    let run = |mode: &str| {
        let (mut doc, mut scene) = make_doc_and_scene(6.0);
        let mut song = create_layer(LayerType::Audio);
        song.id = "song".to_string();
        song.name = "Music".to_string();
        song.src = "/api/media/song.mp3".to_string();
        song.media_duration = 6.0;
        let mut box_layer = create_layer(LayerType::Rectangle);
        box_layer.id = "hero".to_string();
        box_layer.name = "Hero".to_string();
        (box_layer.x, box_layer.y, box_layer.width, box_layer.height) =
            (200.0, 200.0, 600.0, 400.0);
        box_layer.fill = Paint::solid("#4466aa");
        // Strong low-band hits at 1.0, 2.0, 3.0, 4.0, 5.0 s (at 30 fps: frames 30, 60, 90, 120, 150).
        let mut low = vec![0.0_f64; 181];
        for hit_sec in 1..=5 {
            low[hit_sec * 30] = 1.0;
        }
        if mode == "synced" {
            // Sharp punch building into each hit (peaks on the hit frame, lag <= 0).
            for hit_sec in 1..=5 {
                let t = hit_sec as f64;
                box_layer.animations.push(make_timed_anim(
                    &format!("hit-{hit_sec}"),
                    "x",
                    200.0,
                    380.0,
                    t - 0.04,
                    t + 0.01,
                    "linear",
                ));
                box_layer.animations.push(make_timed_anim(
                    &format!("back-{hit_sec}"),
                    "x",
                    380.0,
                    200.0,
                    t + 0.02,
                    t + 0.28,
                    "linear",
                ));
            }
        } else if mode == "trails" {
            // Punch starting 3 frames late (0.10 s after each hit).
            for hit_sec in 1..=5 {
                let t = hit_sec as f64 + 0.10;
                box_layer.animations.push(make_timed_anim(
                    &format!("late-{hit_sec}"),
                    "x",
                    200.0,
                    380.0,
                    t,
                    t + 0.04,
                    "linear",
                ));
            }
        }
        scene.layers = vec![song, box_layer];
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.song_bands.insert(
            "song".to_string(),
            crate::types::SongBandHits {
                hits: Vec::new(),
                rate: 30.0,
                low,
                mid: Vec::new(),
                high: Vec::new(),
            },
        );
        let opts = CheckOptions {
            codes: Some(vec!["music_follow".to_string()]),
            ..CheckOptions::default()
        };
        check_scene(&doc, &scene, &opts, &ctx).unwrap().findings
    };
    let still = run("still");
    assert_eq!(still.len(), 1);
    assert!(
        still[0].message.contains("Motion ignores the music"),
        "{}",
        still[0].message
    );
    assert!(run("synced").is_empty(), "synced motion should stay quiet");
    let trails = run("trails");
    assert_eq!(trails.len(), 1);
    assert!(
        trails[0].message.contains("Motion trails the music"),
        "{}",
        trails[0].message
    );
}

/// A rectangle was once compared with the name "rect", which no layer has, so it never counted.
#[test]
fn split_card_layout_counts_a_rectangle_as_a_card() {
    let (mut doc, mut scene) = make_doc_and_scene(6.0);
    let mut card = create_layer(LayerType::Rectangle);
    card.id = "card".to_string();
    (card.x, card.y, card.width, card.height) = (1200.0, 300.0, 600.0, 480.0);
    let text = make_text_layer("title", "Big", 100.0, 300.0, 200.0, 0.0, 6.0, 6.0);
    scene.layers = vec![card, text];
    doc.scenes = vec![scene.clone()];
    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
    let found = crate::rules::tells::check_split_card_layout(&view, &CheckContext::new());
    assert_eq!(found.len(), 1, "{found:?}");
}

#[test]
fn burned_in_mark_subtitles_and_text_trigger_and_stay_quiet_when_clean() {
    let run = |x: f64, width: f64, offset: f64| {
        let (mut doc, mut scene) = make_doc_and_scene(3.0);
        let mut clip = create_layer(LayerType::Video);
        clip.id = "clip".to_string();
        clip.name = "Clip".to_string();
        clip.src = "/api/media/clip.mp4".to_string();
        (clip.x, clip.y, clip.width, clip.height) = (x, 0.0, width, 1080.0);
        clip.media_offset = offset;
        clip.media_duration = 3.0;
        clip.media_source_duration = 10.0;
        let text = make_text_layer("title", "Our headline", 400.0, 200.0, 64.0, 0.0, 3.0, 3.0);
        scene.layers = vec![clip, text];
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.burned_text.insert(
            "/api/media/clip.mp4".to_string(),
            crate::types::BurnedTextData {
                marks: vec![[0.02, 0.02, 0.12, 0.06]],
                subtitle_ranges: vec![[1.0, 2.5]],
                word_counts: vec![(1.5, 16)],
                ..Default::default()
            },
        );
        let opts = CheckOptions {
            codes: Some(vec![
                "burned_in_mark".to_string(),
                "burned_subtitles".to_string(),
                "burned_text".to_string(),
                "word_load".to_string(),
            ]),
            ..CheckOptions::default()
        };
        check_scene(&doc, &scene, &opts, &ctx)
            .unwrap()
            .findings
            .into_iter()
            .map(|f| f.rule)
            .collect::<HashSet<String>>()
    };
    // Full frame playing 0..3 s: mark is inside frame, subtitle 1..2.5 s plays, 16 words/frame > 12.
    let dirty = run(0.0, 1920.0, 0.0);
    assert!(dirty.contains("burned_in_mark"), "{dirty:?}");
    assert!(dirty.contains("burned_subtitles"), "{dirty:?}");
    assert!(dirty.contains("burned_text"), "{dirty:?}");
    assert!(dirty.contains("word_load"), "{dirty:?}");

    // Cropped past the left mark (x=-500, width=2500 -> mark right edge at -500+350=-150 < 0)
    // and playing clean file seconds 5..8 s (past subtitle 1..2.5 s and word_counts at 1.5 s).
    let clean = run(-500.0, 2500.0, 5.0);
    assert!(!clean.contains("burned_in_mark"), "{clean:?}");
    assert!(!clean.contains("burned_subtitles"), "{clean:?}");
    assert!(!clean.contains("burned_text"), "{clean:?}");
    assert!(!clean.contains("word_load"), "{clean:?}");
}

#[test]
fn word_load_burned_lines_filter_cropped_and_tiny_dedup_ticks_and_count_distinct_lines() {
    use crate::types::{BurnedTextData, BurnedWordFrame, BurnedWordLine};
    let check_frames = |x: f64, width: f64, frames: Vec<BurnedWordFrame>| {
        let (mut doc, mut scene) = make_doc_and_scene(5.0);
        let mut clip = create_layer(LayerType::Video);
        clip.id = "clip".to_string();
        clip.name = "Clip".to_string();
        clip.src = "/api/media/clip.mp4".to_string();
        (clip.x, clip.y, clip.width, clip.height) = (x, 0.0, width, 1080.0);
        clip.media_duration = 5.0;
        clip.media_source_duration = 10.0;
        scene.layers = vec![clip];
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        ctx.burned_text.insert(
            "/api/media/clip.mp4".to_string(),
            BurnedTextData {
                step: 0.25,
                word_frames: frames,
                ..Default::default()
            },
        );
        let opts = CheckOptions {
            codes: Some(vec!["word_load".to_string()]),
            ..CheckOptions::default()
        };
        check_scene(&doc, &scene, &opts, &ctx).unwrap().findings
    };

    // 1. Cropped-off line (x = -500 + 0.05 * 2500 = -375 < 0) and tiny line
    //    (tall = 0.01 * 1080 = 10.8 < 0.025 * 1080 = 27.0) are ignored.
    let ignored = check_frames(
        -500.0,
        2500.0,
        vec![BurnedWordFrame {
            t: 1.0,
            lines: vec![
                BurnedWordLine {
                    across: 0.05,
                    down: 0.5,
                    tall: 0.05,
                    words: 20,
                    key: "offscreen".to_string(),
                    tick: None,
                },
                BurnedWordLine {
                    across: 0.5,
                    down: 0.5,
                    tall: 0.01,
                    words: 20,
                    key: "tiny".to_string(),
                    tick: None,
                },
            ],
        }],
    );
    assert!(
        ignored.is_empty(),
        "cropped-off and tiny lines must not trigger word_load: {ignored:?}"
    );

    // 2. Ticking counter at the same place whose word count flips 5 -> 6 -> 5 with a shared tick
    //    key is deduplicated across consecutive frames (counts once = 5 words / 5 s = 1.0 w/s).
    let tick_frames: Vec<BurnedWordFrame> = (0..20)
        .map(|i| BurnedWordFrame {
            t: i as f64 * 0.25,
            lines: vec![BurnedWordLine {
                across: 0.5,
                down: 0.5,
                tall: 0.05,
                words: if i % 2 == 0 { 5 } else { 6 },
                key: format!("frame-{i}"),
                tick: Some("counter".to_string()),
            }],
        })
        .collect();
    let ticked = check_frames(0.0, 1920.0, tick_frames);
    assert!(
        ticked.is_empty(),
        "ticking counter must count once: {ticked:?}"
    );

    // 3. Consecutive different 6-word lines (distinct keys and positions, no shared tick) all
    //    count as new words: 18 new words in 5 s = 3.6 w/s > 2.0 budget.
    let distinct = check_frames(
        0.0,
        1920.0,
        vec![
            BurnedWordFrame {
                t: 0.5,
                lines: vec![BurnedWordLine {
                    across: 0.2,
                    down: 0.2,
                    tall: 0.05,
                    words: 6,
                    key: "line-a".to_string(),
                    tick: None,
                }],
            },
            BurnedWordFrame {
                t: 1.0,
                lines: vec![BurnedWordLine {
                    across: 0.7,
                    down: 0.7,
                    tall: 0.05,
                    words: 6,
                    key: "line-b".to_string(),
                    tick: None,
                }],
            },
            BurnedWordFrame {
                t: 1.5,
                lines: vec![BurnedWordLine {
                    across: 0.2,
                    down: 0.7,
                    tall: 0.05,
                    words: 6,
                    key: "line-c".to_string(),
                    tick: None,
                }],
            },
        ],
    );
    assert_eq!(
        distinct.len(),
        1,
        "distinct consecutive same-length lines must trigger word_load: {distinct:?}"
    );
    assert_eq!(distinct[0].rule, "word_load");
}

// ---------------------------------------------------------------- P1 quality auto-fix & gates

#[test]
fn fix_spec_plate_inherits_target_visibility_and_animations() {
    use crate::types::Rect;
    use kino_schema::{Animation, VisibilityAnimation};

    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut text = make_text_layer("hero", "Headline", 400.0, 420.0, 64.0, 0.5, 2.3, 4.0);
    text.visible = false;
    text.opacity = 0.8;
    // Clear auto-added show/hide so we explicitly test one copy of each animation kind.
    text.animations.clear();
    text.animations.push(make_timed_anim(
        "hero.in", "opacity", 0.0, 0.8, 0.5, 0.9, "easeOut",
    ));
    if let Some(Animation::Custom(mut anim)) = text.animations.pop() {
        anim.id = "hero.in".to_string();
        text.animations.push(Animation::In(anim));
    }
    text.animations.push(make_timed_anim(
        "hero.out", "opacity", 0.8, 0.0, 2.0, 2.3, "easeIn",
    ));
    if let Some(Animation::Custom(mut anim)) = text.animations.pop() {
        anim.id = "hero.out".to_string();
        text.animations.push(Animation::Out(anim));
    }
    text.animations.push(Animation::Show(VisibilityAnimation {
        id: "hero.show".to_string(),
        name: "Show".to_string(),
        start: 0.5,
        enabled: None,
        extra: BTreeMap::new(),
    }));
    text.animations.push(Animation::Hide(VisibilityAnimation {
        id: "hero.hide".to_string(),
        name: "Hide".to_string(),
        start: 2.3,
        enabled: None,
        extra: BTreeMap::new(),
    }));
    scene.layers = vec![text];
    doc.scenes = vec![scene.clone()];

    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
    let finding = Finding::new("contrast", Severity::Error, "low contrast").with_item("hero");
    let fix = FixSpec::Plate {
        item_id: "hero".to_string(),
        box_rect: Rect::new(380.0, 405.0, 720.0, 505.0),
        fill: "#0b0b0c".to_string(),
        opacity: 0.72,
        radius: 10.0,
        auto: true,
    };
    let sug = crate::fix_ops_for(&fix, &finding, &view, &doc);
    assert!(sug.auto, "plate auto fix should stay auto:true");
    let add = sug
        .ops
        .iter()
        .find(|op| op["op"] == "add_layer")
        .expect("add_layer op");
    let plate_id = add["properties"]["id"]
        .as_str()
        .expect("plate id")
        .to_string();
    assert_eq!(add["properties"]["name"].as_str(), Some(plate_id.as_str()));
    assert_eq!(add["properties"]["visible"].as_bool(), Some(false));
    assert_eq!(add["properties"]["role"].as_str(), Some("decor"));
    assert_eq!(add["properties"]["opacity"].as_f64(), Some(0.72));

    let mv = sug
        .ops
        .iter()
        .find(|op| op["op"] == "move_layers")
        .expect("move_layers op");
    assert_eq!(mv["position"].as_str(), Some("below"));
    assert_eq!(mv["referenceId"].as_str(), Some("hero"));
    assert_eq!(mv["layerIds"][0].as_str(), Some(plate_id.as_str()));

    let anims: Vec<&serde_json::Value> = sug
        .ops
        .iter()
        .filter(|op| op["op"] == "add_animation")
        .collect();
    assert_eq!(
        anims.len(),
        4,
        "expected show, hide, in, out copied onto plate: {anims:#?}"
    );
    for a in &anims {
        assert_eq!(a["layerId"].as_str(), Some(plate_id.as_str()));
    }
    let find_kind = |k: &str| {
        anims
            .iter()
            .find(|a| a["animation"]["kind"].as_str() == Some(k))
            .unwrap_or_else(|| panic!("missing {k} animation on plate"))
    };
    let a_in = find_kind("in");
    assert_eq!(a_in["animation"]["start"].as_f64(), Some(0.5));
    assert_eq!(a_in["animation"]["duration"].as_f64(), Some(0.4));
    assert_eq!(a_in["animation"]["from"]["opacity"].as_f64(), Some(0.0));
    assert_eq!(a_in["animation"]["to"]["opacity"].as_f64(), Some(0.72));
    let a_out = find_kind("out");
    assert_eq!(a_out["animation"]["start"].as_f64(), Some(2.0));
    assert_eq!(a_out["animation"]["duration"].as_f64(), Some(0.3));
    assert_eq!(a_out["animation"]["from"]["opacity"].as_f64(), Some(0.72));
    assert_eq!(a_out["animation"]["to"]["opacity"].as_f64(), Some(0.0));
    assert_eq!(find_kind("show")["animation"]["start"].as_f64(), Some(0.5));
    assert_eq!(find_kind("hide")["animation"]["start"].as_f64(), Some(2.3));
}

#[test]
fn contrast_cascade_tries_fill_then_move_then_timed_plate() {
    // 1. Uniform dark bg with dark text -> Step 1 (Item fill #ffffff).
    let (mut doc, mut scene) = make_doc_and_scene(2.0);
    let mut text = make_text_layer("t1", "Read Me", 300.0, 200.0, 64.0, 0.0, 2.0, 2.0);
    text.fill = Paint::solid("#222222");
    scene.layers = vec![text];
    doc.scenes = vec![scene.clone()];
    let dark_p = FnFrameProvider {
        func: |_, _, w, h| Ok(solid_frame(w, h, 18, 18, 22, 255)),
    };
    let mut ctx = CheckContext::new();
    ctx.frame_provider = Some(&dark_p);
    let opts = CheckOptions {
        codes: Some(vec!["contrast".to_string()]),
        pixels: true,
        ..CheckOptions::default()
    };
    let rep1 = check_scene(&doc, &scene, &opts, &ctx).unwrap();
    let f1 = rep1
        .findings
        .iter()
        .find(|f| f.rule == "contrast")
        .expect("contrast finding");
    match f1.fix.as_ref() {
        Some(FixSpec::Item {
            properties, auto, ..
        }) => {
            assert!(*auto);
            assert!(properties.contains_key("fill"));
        }
        other => panic!("step 1 should pick palette fill, got {other:?}"),
    }

    // 2. Time-flipping top band (white at t<1, black at t>=1) with calm black lower safe area
    // -> no single fill passes at current spot, so Step 2 moves text into lower safe area.
    let flip_p = FnFrameProvider {
        func: |_, t, w, h| {
            let mut data = vec![0u8; (w * h * 4) as usize];
            let top_white = t < 1.0;
            for y in 0..h {
                let rgb = if y < h / 2 && top_white {
                    [245, 245, 245, 255]
                } else {
                    [15, 15, 18, 255]
                };
                for x in 0..w {
                    let i = ((y * w + x) * 4) as usize;
                    data[i..i + 4].copy_from_slice(&rgb);
                }
            }
            Ok(RgbaFrame {
                width: w,
                height: h,
                pixels: data,
                cover: None,
                script_issues: Vec::new(),
            })
        },
    };
    let (mut doc2, mut scene2) = make_doc_and_scene(2.0);
    let mut text2 = make_text_layer("t2", "Move Me", 300.0, 180.0, 64.0, 0.0, 2.0, 2.0);
    text2.fill = Paint::solid("#222222");
    scene2.layers = vec![text2];
    doc2.scenes = vec![scene2.clone()];
    let mut ctx2 = CheckContext::new();
    ctx2.frame_provider = Some(&flip_p);
    let rep2 = check_scene(&doc2, &scene2, &opts, &ctx2).unwrap();
    let f2 = rep2
        .findings
        .iter()
        .find(|f| f.rule == "contrast")
        .expect("contrast finding");
    assert!(
        matches!(
            f2.fix,
            Some(FixSpec::Move { auto: true, .. } | FixSpec::Group { auto: true, .. })
        ),
        "step 2 should move text to cleaner safe region, got {:?}",
        f2.fix
    );

    // 3. Entire frame flips white/black over time -> neither fill nor move works,
    // so Step 3 falls back to a timed FixSpec::Plate scrim (auto:true).
    let strobe_p = FnFrameProvider {
        func: |_, t, w, h| {
            let (r, g, b) = if t < 1.0 {
                (245, 245, 245)
            } else {
                (15, 15, 18)
            };
            Ok(solid_frame(w, h, r, g, b, 255))
        },
    };
    let (mut doc3, mut scene3) = make_doc_and_scene(2.0);
    let mut text3 = make_text_layer("t3", "Scrim Me", 300.0, 300.0, 64.0, 0.2, 1.8, 2.0);
    text3.fill = Paint::solid("#e8e8ea");
    scene3.layers = vec![text3];
    doc3.scenes = vec![scene3.clone()];
    let mut ctx3 = CheckContext::new();
    ctx3.frame_provider = Some(&strobe_p);
    let rep3 = check_scene(&doc3, &scene3, &opts, &ctx3).unwrap();
    let f3 = rep3
        .findings
        .iter()
        .find(|f| f.rule == "contrast")
        .expect("contrast finding");
    assert!(
        matches!(f3.fix, Some(FixSpec::Plate { auto: true, .. })),
        "step 3 should fall back to timed scrim plate, got {:?}",
        f3.fix
    );
    let sug3 = rep3
        .auto_fixes
        .iter()
        .find(|s| s.rule == "contrast")
        .expect("contrast auto_fix suggestion");
    assert!(sug3.auto);
    assert!(sug3.ops.iter().any(|op| op["op"] == "add_layer"));
    assert!(sug3.ops.iter().any(|op| op["op"] == "move_layers"));
    assert!(sug3.ops.iter().any(|op| op["op"] == "add_animation"));
}

#[test]
fn converted_deterministic_rules_emit_auto_true_executable_ops() {
    // 1. text_collision, stacked_label, reading_time
    let (mut doc, mut scene) = make_doc_and_scene(6.0);
    let mut head = make_text_layer("head", "Main Title", 400.0, 420.0, 72.0, 0.0, 6.0, 6.0);
    head.role = Some(LayerRole::Headline);
    // Place `twin` grazing the bottom edge of `head` (under 2% overlap) so `text_collision` fires.
    let twin = make_text_layer("twin", "Clash Title", 400.0, 491.0, 72.0, 0.0, 6.0, 6.0);
    let mut eyebrow = make_text_layer("eye", "INTRODUCING", 400.0, 355.0, 22.0, 0.0, 6.0, 6.0);
    eyebrow.role = Some(LayerRole::Label);
    let mut quick = make_text_layer(
        "quick",
        "This headline disappears way too fast to finish reading",
        200.0,
        820.0,
        42.0,
        0.5,
        1.0,
        6.0,
    );
    quick.animations.push(make_timed_anim(
        "quick.out",
        "opacity",
        1.0,
        0.0,
        1.0,
        1.2,
        "easeIn",
    ));
    if let Some(kino_schema::Animation::Custom(mut a)) = quick.animations.pop() {
        a.id = "quick.out".to_string();
        quick.animations.push(kino_schema::Animation::Out(a));
    }
    scene.layers = vec![eyebrow, head, twin, quick];
    doc.scenes = vec![scene.clone()];
    let rep = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec![
                "text_collision".to_string(),
                "stacked_label".to_string(),
                "reading_time".to_string(),
            ]),
            ..CheckOptions::data_only()
        },
        &CheckContext::new(),
    )
    .unwrap();
    for rule in ["text_collision", "stacked_label", "reading_time"] {
        let sug = rep
            .auto_fixes
            .iter()
            .find(|s| s.rule == rule)
            .unwrap_or_else(|| panic!("missing auto_fix for {rule}: {:?}", rep.findings));
        assert!(sug.auto, "{rule} should emit auto:true");
        assert!(!sug.ops.is_empty(), "{rule} should emit executable ops");
    }
    let stacked_ops = &rep
        .auto_fixes
        .iter()
        .find(|s| s.rule == "stacked_label")
        .unwrap()
        .ops;
    assert!(
        stacked_ops.iter().all(|op| op["op"] != "delete_layer"),
        "stacked_label must never auto-delete user copy: {stacked_ops:#?}"
    );
    assert_eq!(stacked_ops[0]["op"].as_str(), Some("update_layer"));
    assert!(
        stacked_ops[0]["properties"]["y"]
            .as_f64()
            .is_some_and(|y| y >= 0.0),
        "stacked_label move must stay inside frame: {stacked_ops:#?}"
    );

    // 2. overlay_covers_subject -> update_layer move into negative space
    let (mut doc_ov, mut scene_ov) = make_doc_and_scene(3.0);
    let mut bg = create_layer(LayerType::Video);
    bg.id = "bg".to_string();
    bg.name = "bg".to_string();
    bg.src = "/api/media/bg.mp4".to_string();
    bg.width = 1920.0;
    bg.height = 1080.0;
    bg.media_duration = 3.0;
    bg.extra.insert("cutoutOf".to_string(), json!("bg-source"));
    bg.extra
        .insert("subjectBox".to_string(), json!([0.35, 0.25, 0.65, 0.75]));
    let mut badge = create_layer(LayerType::Rectangle);
    badge.id = "badge".to_string();
    badge.name = "Badge".to_string();
    badge.x = 750.0;
    badge.y = 380.0;
    badge.width = 420.0;
    badge.height = 320.0;
    badge.opacity = 1.0;
    badge.fill = Paint::solid("#e11d48");
    scene_ov.layers = vec![bg, badge];
    doc_ov.scenes = vec![scene_ov.clone()];
    let rep_ov = check_scene(
        &doc_ov,
        &scene_ov,
        &CheckOptions {
            codes: Some(vec!["overlay_covers_subject".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::new(),
    )
    .unwrap();
    let sug_ov = rep_ov
        .auto_fixes
        .iter()
        .find(|s| s.rule == "overlay_covers_subject")
        .expect("overlay_covers_subject auto_fix");
    assert!(sug_ov.auto);
    assert_eq!(sug_ov.ops[0]["op"].as_str(), Some("update_layer"));
    // The same shot laid over itself shows its subject; slid a bit, its figure hides part of it,
    // and further away nothing. Another shot's cut-out hides it once its figure walks over it.
    let echoed = |slid: f64, shot: &str| {
        let mut echo = scene_ov.layers[0].clone();
        echo.id = "echo".to_string();
        echo.src = shot.to_string();
        if shot != "/api/media/bg.mp4" {
            let walk = json!([[0, 0.0, 0.0, 0.2, 0.2], [1, 0.35, 0.25, 0.65, 0.75]]);
            (echo.extra).insert("subjectBox".to_string(), json!([0.0, 0.0, 0.2, 0.2]));
            echo.extra.insert("subjectPath".to_string(), walk);
        }
        echo.x += slid;
        let mut doc = doc_ov.clone();
        doc.scenes[0].layers[1] = echo;
        let options = CheckOptions {
            codes: Some(vec!["overlay_covers_subject".to_string()]),
            ..CheckOptions::data_only()
        };
        let found = check_scene(&doc, &doc.scenes[0], &options, &CheckContext::new());
        found.unwrap().findings.len()
    };
    let (same, other) = ("/api/media/bg.mp4", "/api/media/shot-2.webm");
    let same = [0.0, 250.0, 800.0].map(|slid| echoed(slid, same));
    assert_eq!(same, [0, 1, 0]);
    let other = [0.0, 100.0, 900.0].map(|slid| echoed(slid, other));
    assert_eq!(other, [0, 1, 0]);

    // 3. speech_cut -> update_layer mediaOffset/mediaDuration
    let (mut doc_sp, mut scene_sp) = make_doc_and_scene(4.0);
    let mut voice = create_layer(LayerType::Audio);
    voice.id = "voice".to_string();
    voice.name = "Voice".to_string();
    voice.src = "/api/media/voice.wav".to_string();
    voice.media_offset = 0.8;
    voice.media_duration = 2.0;
    voice.media_source_duration = 6.0;
    scene_sp.layers = vec![voice];
    doc_sp.scenes = vec![scene_sp.clone()];
    let mut ctx_sp = CheckContext::new();
    ctx_sp.speech.push(crate::types::SpeechEntry {
        layer_id: "voice".to_string(),
        src: "/api/media/voice.wav".to_string(),
        music: false,
        transcript: Some(
            serde_json::from_value(json!({
                "words": [
                    { "text": "hello", "start": 0.6, "end": 1.1, "p": 0.99 }
                ]
            }))
            .unwrap(),
        ),
        missing: None,
        loudness: None,
        levels: None,
        change: None,
    });
    let rep_sp = check_scene(
        &doc_sp,
        &scene_sp,
        &CheckOptions {
            codes: Some(vec!["speech_cut".to_string()]),
            ..CheckOptions::data_only()
        },
        &ctx_sp,
    )
    .unwrap();
    let sug_sp = rep_sp
        .auto_fixes
        .iter()
        .find(|s| s.rule == "speech_cut")
        .expect("speech_cut auto_fix");
    assert!(sug_sp.auto);
    assert_eq!(sug_sp.ops[0]["op"].as_str(), Some("update_layer"));
    assert!(sug_sp.ops[0]["properties"]["mediaOffset"].is_number());

    // 4. crop_no_subject -> frame_shot auto:true
    let (mut doc_cr, mut scene_cr) = make_doc_and_scene(3.0);
    let mut clip = create_layer(LayerType::Video);
    clip.id = "clip".to_string();
    clip.name = "Clip".to_string();
    clip.src = "/api/media/clip.mp4".to_string();
    clip.x = -500.0;
    clip.y = 0.0;
    clip.width = 2500.0;
    clip.height = 1080.0;
    clip.media_duration = 3.0;
    clip.extra
        .insert("cutoutOf".to_string(), json!("clip-source"));
    clip.extra
        .insert("subjectBox".to_string(), json!([0.0, 0.2, 0.35, 0.7]));
    scene_cr.layers = vec![clip];
    doc_cr.scenes = vec![scene_cr.clone()];
    let mut ctx_cr = CheckContext::new();
    ctx_cr.media_sizes.insert(
        "/api/media/clip.mp4".to_string(),
        MediaSize {
            width: 1920.0,
            height: 1080.0,
            is_screenshot: false,
        },
    );
    let rep_cr = check_scene(
        &doc_cr,
        &scene_cr,
        &CheckOptions {
            codes: Some(vec!["crop_no_subject".to_string()]),
            ..CheckOptions::data_only()
        },
        &ctx_cr,
    )
    .unwrap();
    let sug_cr = rep_cr
        .auto_fixes
        .iter()
        .find(|s| s.rule == "crop_no_subject")
        .expect("crop_no_subject auto_fix");
    assert!(sug_cr.auto);
    assert_eq!(sug_cr.ops[0]["op"].as_str(), Some("frame_shot"));
    // Lying on the clip it was cut from, it keeps that clip's framing.
    let mut whole = scene_cr.layers[0].clone();
    whole.id = "clip-source".to_string();
    whole.extra.clear();
    doc_cr.scenes[0].layers.insert(0, whole);
    let options = CheckOptions {
        codes: Some(vec!["crop_no_subject".to_string()]),
        ..CheckOptions::data_only()
    };
    let on_clip = check_scene(&doc_cr, &doc_cr.scenes[0], &options, &ctx_cr).unwrap();
    assert!(on_clip.auto_fixes.is_empty(), "{:?}", on_clip.auto_fixes);
    // The box is two corners: a subject that ends at 90% of the picture is all in the frame.
    let clip = &mut doc_cr.scenes[0].layers[1];
    clip.extra
        .insert("subjectBox".to_string(), json!([0.45, 0.2, 0.9, 0.7]));
    doc_cr.scenes[0].layers.remove(0);
    let inside = check_scene(&doc_cr, &doc_cr.scenes[0], &options, &ctx_cr).unwrap();
    assert!(inside.findings.is_empty(), "{:?}", inside.findings);
    // A 2.39:1 film that fills the frame loses its ends to its shape, not to a mistake, whether its
    // box or its fit crops it. A closer crop is one, and so is a marked subject cut off.
    let wide = |width: f64, height: f64, subject: Option<Value>| {
        let mut doc = doc_cr.clone();
        let clip = &mut doc.scenes[0].layers[0];
        clip.extra.clear();
        if let Some(subject) = subject {
            let marks = json!({ "src": clip.src, "boxes": [{ "at": 1.0, "box": subject }] });
            clip.extra.insert("subjectBoxes".to_string(), marks);
        }
        (clip.width, clip.height) = (width, height);
        (clip.x, clip.y) = ((1920.0 - width) / 2.0, (1080.0 - height) / 2.0);
        let mut ctx = CheckContext::new();
        let size = MediaSize {
            width: 1920.0,
            height: 804.0,
            is_screenshot: false,
        };
        ctx.media_sizes
            .insert("/api/media/clip.mp4".to_string(), size);
        let report = check_scene(&doc, &doc.scenes[0], &options, &ctx).unwrap();
        report.findings.len()
    };
    let left = || Some(json!([0.0, 20.0, 30.0, 60.0]));
    let middle = Some(json!([40.0, 20.0, 20.0, 60.0]));
    assert_eq!(
        (wide(1920.0, 1080.0, None), wide(2579.0, 1080.0, None)),
        (0, 0)
    );
    assert_eq!(
        (wide(3353.0, 1404.0, None), wide(2579.0, 1080.0, left())),
        (1, 1)
    );
    assert_eq!(
        (wide(3353.0, 1404.0, middle), wide(1920.0, 1080.0, left())),
        (0, 1)
    );

    // 5. off_beat: 50ms near-miss snaps auto:true onto beat grid; 110ms stays auto:false.
    let run_off_beat = |start_t: f64| {
        let (mut d, mut s) = make_doc_and_scene(4.0);
        d.rhythm = Some(kino_schema::Rhythm {
            bpm: 120.0,
            offset: 0.0,
        });
        let mut box_l = make_text_layer("card", "Beat Title", 400.0, 300.0, 64.0, 0.0, 4.0, 4.0);
        box_l.role = Some(LayerRole::Headline);
        box_l.animations.push(make_timed_anim(
            "card.mv",
            "x",
            400.0,
            600.0,
            start_t,
            start_t + 0.4,
            "easeOut",
        ));
        s.layers = vec![box_l];
        d.scenes = vec![s.clone()];
        let mut ctx_ob = CheckContext::new();
        ctx_ob.output_fps = 30.0;
        check_scene(
            &d,
            &s,
            &CheckOptions {
                codes: Some(vec!["off_beat".to_string()]),
                ..CheckOptions::data_only()
            },
            &ctx_ob,
        )
        .unwrap()
    };
    let rep_near = run_off_beat(1.05);
    let sug_near = rep_near
        .auto_fixes
        .iter()
        .find(|s| s.rule == "off_beat")
        .expect("off_beat 50ms auto_fix");
    assert!(sug_near.auto, "50ms near-miss should auto-snap onto beat");
    assert_eq!(sug_near.ops[0]["op"].as_str(), Some("update_animation"));
    let rep_far = run_off_beat(1.11);
    assert!(
        !rep_far.findings.iter().any(|f| f.rule == "off_beat"),
        "110ms miss exceeds 70ms near-miss window and must not fire off_beat: {:?}",
        rep_far.findings
    );
}

#[test]
fn p1_regression_guards_and_extra_auto_fix_coverage() {
    use crate::types::{PeopleData, PeopleSample, Rect};

    // 1. FixSpec::Plate fallback mirrors sampled visible span when no direct animations exist.
    let (mut doc_fb, mut scene_fb) = make_doc_and_scene(4.0);
    let mut bare = make_text_layer("bare", "Mid", 300.0, 300.0, 56.0, 0.0, 4.0, 4.0);
    bare.animations.clear();
    scene_fb.layers = vec![bare];
    doc_fb.scenes = vec![scene_fb.clone()];
    let mut view_fb =
        create_check_view(&doc_fb, &scene_fb.id, &CheckViewOptions::default()).unwrap();
    let bare_item = view_fb
        .items
        .iter_mut()
        .find(|i| i.id == "bare")
        .expect("bare item");
    let n = bare_item.samples.opacity.len();
    assert!(n >= 10);
    for (i, op) in bare_item.samples.opacity.iter_mut().enumerate().take(n) {
        *op = if (3..=6).contains(&i) { 1.0 } else { 0.0 };
    }
    let fb_finding = Finding::new("contrast", Severity::Error, "low contrast").with_item("bare");
    let fb_sug = fix_ops_for(
        &FixSpec::Plate {
            item_id: "bare".to_string(),
            box_rect: Rect::new(280.0, 285.0, 520.0, 370.0),
            fill: "#0b0b0c".to_string(),
            opacity: 0.72,
            radius: 8.0,
            auto: true,
        },
        &fb_finding,
        &view_fb,
        &doc_fb,
    );
    assert!(fb_sug.auto);
    let fb_add = fb_sug
        .ops
        .iter()
        .find(|op| op["op"] == "add_layer")
        .expect("fallback add_layer");
    assert_eq!(fb_add["properties"]["visible"].as_bool(), Some(false));
    assert!(
        fb_sug
            .ops
            .iter()
            .any(|op| op["op"] == "add_animation" && op["animation"]["kind"] == "show")
    );
    assert!(
        fb_sug
            .ops
            .iter()
            .any(|op| op["op"] == "add_animation" && op["animation"]["kind"] == "hide")
    );

    // 2. stacked_label near top edge moves safely inside frame (never y < 0).
    let (mut doc_sl, mut scene_sl) = make_doc_and_scene(4.0);
    let mut head_top = make_text_layer("head_top", "Top Head", 400.0, 80.0, 72.0, 0.0, 4.0, 4.0);
    head_top.role = Some(LayerRole::Headline);
    let lbl_top = make_text_layer("lbl_top", "EYEBROW", 400.0, 46.0, 20.0, 0.0, 4.0, 4.0);
    scene_sl.layers = vec![lbl_top, head_top];
    doc_sl.scenes = vec![scene_sl.clone()];
    let rep_sl = check_scene(
        &doc_sl,
        &scene_sl,
        &CheckOptions {
            codes: Some(vec!["stacked_label".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::new(),
    )
    .unwrap();
    let sl_sug = rep_sl
        .auto_fixes
        .iter()
        .find(|s| s.rule == "stacked_label")
        .expect("stacked_label fix");
    assert!(sl_sug.auto);
    assert_eq!(sl_sug.ops[0]["op"].as_str(), Some("update_layer"));
    assert!(
        sl_sug.ops[0]["properties"]["y"].as_f64().unwrap() >= 40.0,
        "label near top edge must move safely inside frame: {:?}",
        sl_sug.ops[0]
    );

    // 3. text_collision with inverted vertical order (b2 above b1) separates cleanly inside bounds.
    let (mut doc_tc, mut scene_tc) = make_doc_and_scene(4.0);
    let bot = make_text_layer("bot", "Lower Title", 400.0, 491.0, 72.0, 0.0, 4.0, 4.0);
    let top = make_text_layer("top", "Upper Title", 400.0, 420.0, 72.0, 0.0, 4.0, 4.0);
    scene_tc.layers = vec![bot, top];
    doc_tc.scenes = vec![scene_tc.clone()];
    let rep_tc = check_scene(
        &doc_tc,
        &scene_tc,
        &CheckOptions {
            codes: Some(vec!["text_collision".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::new(),
    )
    .unwrap();
    let tc_sug = rep_tc
        .auto_fixes
        .iter()
        .find(|s| s.rule == "text_collision")
        .expect("inverted text_collision fix");
    assert!(tc_sug.auto);
    let moved_y = tc_sug.ops[0]["properties"]["y"].as_f64().unwrap();
    assert!(
        (0.0..=1080.0).contains(&moved_y),
        "separated text must remain inside frame: {moved_y}"
    );

    // 4. speech_cut trailing cut when want_end > media_source_duration does NOT auto-truncate word.
    let (mut doc_sc, mut scene_sc) = make_doc_and_scene(4.0);
    let mut voice = create_layer(LayerType::Audio);
    voice.id = "voice".to_string();
    voice.name = "Voice".to_string();
    voice.src = "/api/media/voice.wav".to_string();
    voice.media_offset = 0.0;
    voice.media_duration = 1.0;
    voice.media_source_duration = 1.1;
    scene_sc.layers = vec![voice];
    doc_sc.scenes = vec![scene_sc.clone()];
    let mut ctx_sc = CheckContext::new();
    ctx_sc.speech.push(SpeechEntry {
        layer_id: "voice".to_string(),
        src: "/api/media/voice.wav".to_string(),
        music: false,
        transcript: Some(
            serde_json::from_value(json!({
                "words": [{ "text": "finish", "start": 0.8, "end": 1.3, "p": 0.99 }]
            }))
            .unwrap(),
        ),
        missing: None,
        loudness: None,
        levels: None,
        change: None,
    });
    let rep_sc = check_scene(
        &doc_sc,
        &scene_sc,
        &CheckOptions {
            codes: Some(vec!["speech_cut".to_string()]),
            ..CheckOptions::data_only()
        },
        &ctx_sc,
    )
    .unwrap();
    let sc_sug = rep_sc
        .auto_fixes
        .iter()
        .find(|s| s.rule == "speech_cut")
        .expect("trailing speech_cut fix");
    assert!(
        !sc_sug.auto && sc_sug.ops.is_empty(),
        "trailing speech_cut beyond source end must not auto-truncate word: {sc_sug:?}"
    );

    // 5. small_on_empty emits auto:true Transform scaling the media up toward center.
    let (mut doc_se, mut scene_se) = make_doc_and_scene(3.0);
    scene_se.background = Paint::solid("#000000");
    let mut island = create_layer(LayerType::Image);
    island.id = "island".to_string();
    island.name = "Island".to_string();
    island.src = "/api/media/island.png".to_string();
    island.x = 640.0;
    island.y = 360.0;
    island.width = 640.0;
    island.height = 360.0;
    scene_se.layers = vec![island];
    doc_se.scenes = vec![scene_se.clone()];
    let empty_p = FnFrameProvider {
        func: |_, _, w, h| {
            let mut pixels = vec![0u8; (w * h * 4) as usize];
            for y in 0..h {
                for x in 0..w {
                    let inside = x >= w * 2 / 5 && x < w * 3 / 5 && y >= h * 2 / 5 && y < h * 3 / 5;
                    let rgb = if inside {
                        [220, 80, 40, 255]
                    } else {
                        [0, 0, 0, 255]
                    };
                    let i = ((y * w + x) * 4) as usize;
                    pixels[i..i + 4].copy_from_slice(&rgb);
                }
            }
            Ok(RgbaFrame {
                width: w,
                height: h,
                pixels,
                cover: None,
                script_issues: Vec::new(),
            })
        },
    };
    let rep_se = check_scene(
        &doc_se,
        &scene_se,
        &CheckOptions {
            codes: Some(vec!["small_on_empty".to_string()]),
            pixels: true,
            ..CheckOptions::default()
        },
        &CheckContext::new().with_frame_provider(&empty_p),
    )
    .unwrap();
    let se_sug = rep_se
        .auto_fixes
        .iter()
        .find(|s| s.rule == "small_on_empty")
        .expect("small_on_empty auto_fix");
    assert!(se_sug.auto);
    assert_eq!(se_sug.ops[0]["op"].as_str(), Some("update_layer"));
    assert!(se_sug.ops[0]["properties"]["scaleX"].as_f64().unwrap() > 1.0);

    // 6. head_cut_off emits auto:true frame_shot.
    let (mut doc_hc, mut scene_hc) = make_doc_and_scene(3.0);
    let mut person_vid = create_layer(LayerType::Video);
    person_vid.id = "person".to_string();
    person_vid.name = "Person".to_string();
    person_vid.src = "/api/media/person.mp4".to_string();
    person_vid.width = 1920.0;
    person_vid.height = 1080.0;
    person_vid.media_duration = 3.0;
    scene_hc.layers = vec![person_vid];
    doc_hc.scenes = vec![scene_hc.clone()];
    let mut ctx_hc = CheckContext::new();
    ctx_hc.people.insert(
        "/api/media/person.mp4".to_string(),
        PeopleData {
            samples: vec![
                PeopleSample {
                    t: 0.0,
                    faces: Vec::new(),
                    bodies: vec![[0.2, 0.0, 0.4, 0.8]],
                    head_cut: true,
                    saliency: Vec::new(),
                },
                PeopleSample {
                    t: 1.5,
                    faces: Vec::new(),
                    bodies: vec![[0.2, 0.0, 0.4, 0.8]],
                    head_cut: true,
                    saliency: Vec::new(),
                },
            ],
        },
    );
    let rep_hc = check_scene(
        &doc_hc,
        &scene_hc,
        &CheckOptions {
            codes: Some(vec!["head_cut_off".to_string()]),
            ..CheckOptions::data_only()
        },
        &ctx_hc,
    )
    .unwrap();
    let hc_sug = rep_hc
        .auto_fixes
        .iter()
        .find(|s| s.rule == "head_cut_off")
        .expect("head_cut_off auto_fix");
    assert!(hc_sug.auto);
    assert_eq!(hc_sug.ops[0]["op"].as_str(), Some("frame_shot"));

    // 7. voice_under_bed muted bed guard (direct helper contract: zero-volume beds never unmute).
    let (mut doc_vb, mut scene_vb) = make_doc_and_scene(6.0);
    let mut voice_l = create_layer(LayerType::Audio);
    voice_l.id = "v".to_string();
    voice_l.name = "Voice".to_string();
    voice_l.src = "/api/media/v.wav".to_string();
    voice_l.media_duration = 6.0;
    let mut muted_bed = create_layer(LayerType::Audio);
    muted_bed.id = "muted_bed".to_string();
    muted_bed.name = "Muted".to_string();
    muted_bed.src = "/api/media/m.wav".to_string();
    muted_bed.media_duration = 6.0;
    muted_bed.volume = 0.0;
    let mut loud_bed = create_layer(LayerType::Audio);
    loud_bed.id = "loud_bed".to_string();
    loud_bed.name = "Loud".to_string();
    loud_bed.src = "/api/media/l.wav".to_string();
    loud_bed.media_duration = 6.0;
    loud_bed.volume = 0.03;
    scene_vb.layers = vec![voice_l, muted_bed, loud_bed];
    doc_vb.scenes = vec![scene_vb.clone()];
    let make_curve = |f: fn(f64) -> f64| -> AudioLevelsData {
        let lufs: Vec<f64> = (0..60).map(|i| f(i as f64 * 0.1)).collect();
        AudioLevelsData {
            step: 0.1,
            duration: 6.0,
            lufs,
            integrated: Some(-16.0),
        }
    };
    let mut ctx_vb = CheckContext::new();
    ctx_vb.speech = vec![
        SpeechEntry {
            layer_id: "v".to_string(),
            src: "/api/media/v.wav".to_string(),
            music: false,
            transcript: Some(
                serde_json::from_value(json!({
                    "words": [
                        { "text": "We", "start": 0.5, "end": 0.8, "p": 0.99 },
                        { "text": "keep", "start": 0.8, "end": 1.1, "p": 0.99 },
                        { "text": "going", "start": 1.1, "end": 1.5, "p": 0.99 },
                        { "text": "anyway.", "start": 1.5, "end": 2.0, "p": 0.99 }
                    ]
                }))
                .unwrap(),
            ),
            missing: None,
            loudness: None,
            levels: Some(make_curve(|t| if t >= 1.1 { -28.0 } else { -12.0 })),
            change: None,
        },
        SpeechEntry {
            layer_id: "muted_bed".to_string(),
            src: "/api/media/m.wav".to_string(),
            music: true,
            transcript: None,
            missing: None,
            loudness: None,
            levels: Some(make_curve(|_| -10.0)),
            change: None,
        },
        SpeechEntry {
            layer_id: "loud_bed".to_string(),
            src: "/api/media/l.wav".to_string(),
            music: true,
            transcript: None,
            missing: None,
            loudness: None,
            levels: Some(make_curve(|_| -25.0)),
            change: None,
        },
    ];
    let rep_vb = check_scene(
        &doc_vb,
        &scene_vb,
        &CheckOptions {
            codes: Some(vec!["voice_under_bed".to_string()]),
            ..CheckOptions::data_only()
        },
        &ctx_vb,
    )
    .unwrap();
    for fix in &rep_vb.auto_fixes {
        for op in &fix.ops {
            assert_ne!(
                op["layerId"].as_str(),
                Some("muted_bed"),
                "voice_under_bed must never touch or unmute a muted bed: {op:?}"
            );
            if op["layerId"].as_str() == Some("loud_bed") {
                let v = op["properties"]["volume"].as_f64().unwrap();
                assert!(
                    v > 0.0 && v <= 0.03,
                    "quiet bed must stay <= cur_vol without panicking: {v}"
                );
            }
        }
    }
}

#[test]
fn fake_ui_mockup_blocks_skeleton_cards_traffic_lights_and_ui_scripts_but_allows_real_media_bezel()
{
    let make_rect = |id: &str, x: f64, y: f64, w: f64, h: f64| {
        let mut r = create_layer(LayerType::Rectangle);
        r.id = id.to_string();
        r.name = id.to_string();
        r.x = x;
        r.y = y;
        r.width = w;
        r.height = h;
        r.fill = Paint::solid("#22262e");
        r
    };

    // 1. Fake CSS card with 3 horizontal skeleton placeholder bars triggers fake_ui_mockup.
    let (mut doc1, mut scene1) = make_doc_and_scene(6.0);
    scene1
        .layers
        .push(make_rect("card", 200.0, 420.0, 420.0, 260.0));
    scene1
        .layers
        .push(make_rect("bar1", 230.0, 470.0, 260.0, 10.0));
    scene1
        .layers
        .push(make_rect("bar2", 230.0, 505.0, 320.0, 8.0));
    scene1
        .layers
        .push(make_rect("bar3", 230.0, 535.0, 190.0, 8.0));
    doc1.scenes = vec![scene1.clone()];
    let rep1 = check_scene(
        &doc1,
        &scene1,
        &CheckOptions {
            codes: Some(vec!["fake_ui_mockup".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep1.findings
            .iter()
            .any(|f| f.rule == "fake_ui_mockup" && f.severity == Severity::Error),
        "skeleton-bar card must trigger fake_ui_mockup error: {:?}",
        rep1.findings
    );

    // 2. Adding a real image inside the same card turns it into a real media bezel (allowed).
    let mut img_layer = create_layer(LayerType::Image);
    img_layer.id = "shot".to_string();
    img_layer.name = "shot".to_string();
    img_layer.x = 212.0;
    img_layer.y = 432.0;
    img_layer.width = 396.0;
    img_layer.height = 236.0;
    img_layer.src = "/api/media/real-shot.png".to_string();
    scene1.layers.push(img_layer);
    doc1.scenes = vec![scene1.clone()];
    let rep_bezel = check_scene(
        &doc1,
        &scene1,
        &CheckOptions {
            codes: Some(vec!["fake_ui_mockup".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep_bezel.findings.is_empty(),
        "real media framing bezel must not trigger fake_ui_mockup: {:?}",
        rep_bezel.findings
    );

    // 3. Fake browser window rect with 3 top-left traffic-light ellipses triggers fake_ui_mockup.
    let (mut doc2, mut scene2) = make_doc_and_scene(6.0);
    scene2
        .layers
        .push(make_rect("win", 320.0, 200.0, 900.0, 520.0));
    for (idx, dx) in [0.0, 24.0, 48.0].into_iter().enumerate() {
        let mut dot = create_layer(LayerType::Ellipse);
        dot.id = format!("dot_{idx}");
        dot.name = format!("dot_{idx}");
        dot.x = 344.0 + dx;
        dot.y = 222.0;
        dot.width = 12.0;
        dot.height = 12.0;
        dot.fill = Paint::solid("#ff5f56");
        scene2.layers.push(dot);
    }
    doc2.scenes = vec![scene2.clone()];
    let rep2 = check_scene(
        &doc2,
        &scene2,
        &CheckOptions {
            codes: Some(vec!["fake_ui_mockup".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep2.findings
            .iter()
            .any(|f| f.rule == "fake_ui_mockup" && f.severity == Severity::Error),
        "traffic-light browser window must trigger fake_ui_mockup error: {:?}",
        rep2.findings
    );

    // 4. Script layer drawing rounded chat skeleton cards triggers fake_ui_mockup.
    let (mut doc3, mut scene3) = make_doc_and_scene(6.0);
    let mut script_layer = create_layer(LayerType::Script);
    script_layer.id = "amnesia_state".to_string();
    script_layer.name = "amnesia_state".to_string();
    script_layer.x = 0.0;
    script_layer.y = 0.0;
    script_layer.width = 1920.0;
    script_layer.height = 1080.0;
    script_layer.script = Some(
        "export default function setup(layer){const ctx=layer.canvas.getContext('2d');return function draw(){for (let i=0;i<3;i++){ctx.roundRect(i*320,400,280,180,12);ctx.strokeRect(i*320,400,280,180);ctx.fillRect(i*320+24,440,180,8);}};}"
            .to_string(),
    );
    scene3.layers.push(script_layer);
    doc3.scenes = vec![scene3.clone()];
    let rep3 = check_scene(
        &doc3,
        &scene3,
        &CheckOptions {
            codes: Some(vec!["fake_ui_mockup".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep3.findings
            .iter()
            .any(|f| f.rule == "fake_ui_mockup" && f.severity == Severity::Error),
        "Canvas2D chat/card skeleton script must trigger fake_ui_mockup error: {:?}",
        rep3.findings
    );
}

#[test]
fn void_text_monologue_blocks_sequential_centered_void_slides_but_allows_real_media() {
    let (mut doc, mut scene) = make_doc_and_scene(12.0);
    let lines = [
        ("t1", "every new chat starts blank.", 0.0, 2.5),
        ("t2", "you get stuck on the same problem", 2.5, 2.5),
        ("t3", "ten days later.", 5.0, 2.5),
        ("t4", "kept outside the chat.", 7.5, 2.5),
    ];
    for (id, text, start, dur) in lines {
        let mut t = make_text_layer(id, text, 460.0, 500.0, 48.0, start, start + dur, 12.0);
        t.width = 1000.0;
        t.height = 80.0;
        t.text_align = kino_schema::TextAlign::Center;
        scene.layers.push(t);
    }
    doc.scenes = vec![scene.clone()];

    let rep = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec!["void_text_monologue".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep.findings
            .iter()
            .any(|f| f.rule == "void_text_monologue" && f.severity == Severity::Error),
        "4 sequential centered void text reveals must trigger void_text_monologue: {:?}",
        rep.findings
    );

    // Adding real full-frame media behind the text clears the void-slide error.
    let mut bg = create_layer(LayerType::Image);
    bg.id = "footage_bg".to_string();
    bg.name = "footage_bg".to_string();
    bg.x = 0.0;
    bg.y = 0.0;
    bg.width = 1920.0;
    bg.height = 1080.0;
    bg.src = "/api/media/hero-capture.png".to_string();
    scene.layers.insert(0, bg);
    doc.scenes = vec![scene.clone()];
    let rep_with_media = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec!["void_text_monologue".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep_with_media.findings.is_empty(),
        "real media covering the frame must clear void_text_monologue: {:?}",
        rep_with_media.findings
    );
}

#[test]
fn repetitive_motion_blocks_ken_burns_zoom_drift_and_center_pivot_x_drift() {
    let (mut doc, mut scene) = make_doc_and_scene(10.0);
    for idx in 0..5 {
        let start = idx as f64 * 2.0;
        let end = start + 2.0;
        let mut shot = create_layer(LayerType::Video);
        shot.id = format!("shot_{idx}");
        shot.name = format!("shot_{idx}");
        shot.x = -96.0;
        shot.y = -120.0;
        shot.width = 1920.0;
        shot.height = 1080.0;
        shot.src = format!("/api/media/clip_{idx}.mp4");
        shot.animations
            .extend(make_show_hide(&shot.id, start, end, 10.0));
        let zoom_drift: Animation = serde_json::from_value(json!({
            "id": format!("kb_{idx}"),
            "name": "ken_burns",
            "kind": "custom",
            "start": start,
            "duration": 2.0,
            "easing": "smooth",
            "from": { "scale": 1.0, "x": -96.0, "y": -120.0 },
            "to": { "scale": 1.14, "x": -140.0, "y": -155.0 },
            "enabled": true
        }))
        .expect("valid zoom-drift animation");
        shot.animations.push(zoom_drift);
        scene.layers.push(shot);
    }
    doc.scenes = vec![scene.clone()];

    let rep = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec!["repetitive_motion".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    let finding = rep
        .findings
        .iter()
        .find(|f| f.rule == "repetitive_motion" && f.severity == Severity::Error)
        .expect("5 consecutive Ken-Burns zoom-drift shots must trigger repetitive_motion Error");
    let fix_text = match finding.fix.as_ref() {
        Some(FixSpec::Hint { text, .. }) => text.as_str(),
        other => panic!("expected hint fix, got {other:?}"),
    };
    assert!(
        fix_text.contains("layer center width/2, height/2"),
        "fix hint must explain center scaling: {fix_text}"
    );
    assert!(
        !rep.final_render_blocked,
        "repetitive_motion is style: said, never in the way"
    );

    // Pattern B alone: 3 shots zooming upward while shifting x in the same sign direction.
    let (mut doc_b, mut scene_b) = make_doc_and_scene(6.0);
    for idx in 0..3 {
        let start = idx as f64 * 2.0;
        let end = start + 2.0;
        let mut shot = create_layer(LayerType::Image);
        shot.id = format!("drift_{idx}");
        shot.name = format!("drift_{idx}");
        shot.x = 0.0;
        shot.y = 0.0;
        shot.width = 1920.0;
        shot.height = 1080.0;
        shot.src = format!("/api/media/shot_{idx}.png");
        shot.animations
            .extend(make_show_hide(&shot.id, start, end, 6.0));
        let anim: Animation = serde_json::from_value(json!({
            "id": format!("drift_anim_{idx}"),
            "name": "drift",
            "kind": "custom",
            "start": start,
            "duration": 1.6,
            "easing": "expo-out",
            "from": { "scaleX": 1.0, "scaleY": 1.0, "x": 0.0 },
            "to": { "scaleX": 1.12, "scaleY": 1.12, "x": -36.0 },
            "enabled": true
        }))
        .expect("valid x-drift animation");
        shot.animations.push(anim);
        scene_b.layers.push(shot);
    }
    doc_b.scenes = vec![scene_b.clone()];
    let rep_b = check_scene(
        &doc_b,
        &scene_b,
        &CheckOptions {
            codes: Some(vec!["repetitive_motion".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep_b
            .findings
            .iter()
            .any(|f| f.rule == "repetitive_motion" && f.severity == Severity::Error),
        "3 shots with upward scale + same-sign x drift must trigger Pattern B error: {:?}",
        rep_b.findings
    );
}

#[test]
fn repetitive_motion_allows_varied_five_shot_grammar() {
    let (mut doc, mut scene) = make_doc_and_scene(10.0);

    // Shot 1: full-frame kinetic title card (0..2s).
    let mut title = make_text_layer(
        "title_card",
        "REMEMBER EVERYTHING",
        260.0,
        440.0,
        96.0,
        0.0,
        2.0,
        10.0,
    );
    title.width = 1400.0;
    title.height = 160.0;
    title.text_align = kino_schema::TextAlign::Center;
    scene.layers.push(title);

    // Shot 2: 3D tilt perspective hero shot (2..4s).
    let mut hero_tilt = create_layer(LayerType::Video);
    hero_tilt.id = "hero_tilt".to_string();
    hero_tilt.name = "hero_tilt".to_string();
    hero_tilt.x = 0.0;
    hero_tilt.y = 0.0;
    hero_tilt.width = 1920.0;
    hero_tilt.height = 1080.0;
    hero_tilt.rotate_x = Some(12.0);
    hero_tilt.rotate_y = Some(-10.0);
    hero_tilt.src = "/api/media/hero.mp4".to_string();
    hero_tilt
        .animations
        .extend(make_show_hide("hero_tilt", 2.0, 4.0, 10.0));
    hero_tilt.animations.push(make_timed_anim(
        "tilt_push",
        "scaleX",
        1.0,
        1.10,
        2.0,
        4.0,
        "smooth",
    ));
    scene.layers.push(hero_tilt);

    // Shot 3: beat-snap punch-in (0.15s ease-out then hold, 4..6s).
    let mut snap = create_layer(LayerType::Image);
    snap.id = "beat_snap".to_string();
    snap.name = "beat_snap".to_string();
    snap.x = 0.0;
    snap.y = 0.0;
    snap.width = 1920.0;
    snap.height = 1080.0;
    snap.src = "/api/media/ui.png".to_string();
    snap.animations
        .extend(make_show_hide("beat_snap", 4.0, 6.0, 10.0));
    let snap_anim: Animation = serde_json::from_value(json!({
        "id": "snap_in",
        "name": "punch",
        "kind": "custom",
        "start": 4.0,
        "duration": 0.15,
        "easing": "ease-out",
        "from": { "scale": 1.0 },
        "to": { "scale": 1.15 },
        "enabled": true
    }))
    .expect("valid snap animation");
    snap.animations.push(snap_anim);
    scene.layers.push(snap);

    // Shot 4: clean static screen (6..8s).
    let mut static_shot = create_layer(LayerType::Image);
    static_shot.id = "static_screen".to_string();
    static_shot.name = "static_screen".to_string();
    static_shot.x = 0.0;
    static_shot.y = 0.0;
    static_shot.width = 1920.0;
    static_shot.height = 1080.0;
    static_shot.src = "/api/media/static.png".to_string();
    static_shot
        .animations
        .extend(make_show_hide("static_screen", 6.0, 8.0, 10.0));
    scene.layers.push(static_shot);

    // Shot 5: single clean center push (8..10s, no x drift).
    let mut push = create_layer(LayerType::Video);
    push.id = "clean_push".to_string();
    push.name = "clean_push".to_string();
    push.x = 0.0;
    push.y = 0.0;
    push.width = 1920.0;
    push.height = 1080.0;
    push.src = "/api/media/outro.mp4".to_string();
    push.animations
        .extend(make_show_hide("clean_push", 8.0, 10.0, 10.0));
    let push_anim: Animation = serde_json::from_value(json!({
        "id": "push_anim",
        "name": "push",
        "kind": "custom",
        "start": 8.0,
        "duration": 2.0,
        "easing": "smooth",
        "from": { "scale": 1.0 },
        "to": { "scale": 1.08 },
        "enabled": true
    }))
    .expect("valid push animation");
    push.animations.push(push_anim);
    scene.layers.push(push);

    doc.scenes = vec![scene.clone()];
    let rep = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec!["repetitive_motion".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep.findings.is_empty(),
        "varied 5-shot sequence must produce 0 repetitive_motion findings: {:?}",
        rep.findings
    );
}

#[test]
fn monotone_caption_layout_blocks_static_corner_treadmill_and_allows_varied_titles() {
    // 1. 5 sequential text titles all stamped near (108, 912) trigger Severity::Error.
    let (mut doc, mut scene) = make_doc_and_scene(10.0);
    let captions = [
        ("c1", "godspeed remembers.", 108.0, 912.0, 0.0, 2.0),
        ("c2", "your notes. real math.", 108.0, 912.0, 2.0, 4.0),
        ("c3", "guess before it explains.", 114.0, 908.0, 4.0, 6.0),
        ("c4", "a space for every class.", 104.0, 916.0, 6.0, 8.0),
        ("c5", "know what you know.", 108.0, 912.0, 8.0, 10.0),
    ];
    for (id, text, x, y, start, end) in captions {
        scene
            .layers
            .push(make_text_layer(id, text, x, y, 42.0, start, end, 10.0));
    }
    doc.scenes = vec![scene.clone()];

    let rep = check_scene(
        &doc,
        &scene,
        &CheckOptions {
            codes: Some(vec!["monotone_caption_layout".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    let finding = rep
        .findings
        .iter()
        .find(|f| f.rule == "monotone_caption_layout" && f.severity == Severity::Error)
        .expect(
            "5 sequential bottom-left stamped captions must trigger monotone_caption_layout Error",
        );
    let fix_text = match finding.fix.as_ref() {
        Some(FixSpec::Hint { text, .. }) => text.as_str(),
        other => panic!("expected hint fix, got {other:?}"),
    };
    assert!(
        fix_text.contains("Repetitive caption treadmill: 5 consecutive text titles"),
        "fix text must report consecutive count: {fix_text}"
    );
    assert!(
        !rep.final_render_blocked,
        "monotone_caption_layout is style: said, never in the way"
    );

    // 2. Varied titles (full-frame chapter cards, contextual callouts, varied positions) stay silent.
    let (mut doc_ok, mut scene_ok) = make_doc_and_scene(10.0);
    let varied = [
        ("v1", "CHAPTER ONE", 560.0, 460.0, 84.0, 0.0, 2.0),
        ("v2", "real math solved live", 1180.0, 240.0, 40.0, 2.0, 4.0),
        ("v3", "every class, one vault", 108.0, 880.0, 44.0, 4.0, 6.0),
        ("v4", "BUILT FOR FOCUS", 480.0, 480.0, 88.0, 6.0, 8.0),
        ("v5", "17 topics, 96 facts", 1220.0, 740.0, 42.0, 8.0, 10.0),
    ];
    for (id, text, x, y, fs, start, end) in varied {
        scene_ok
            .layers
            .push(make_text_layer(id, text, x, y, fs, start, end, 10.0));
    }
    doc_ok.scenes = vec![scene_ok.clone()];
    let rep_ok = check_scene(
        &doc_ok,
        &scene_ok,
        &CheckOptions {
            codes: Some(vec!["monotone_caption_layout".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep_ok.findings.is_empty(),
        "varied title positions must produce 0 monotone_caption_layout findings: {:?}",
        rep_ok.findings
    );

    // 3. Explicit transcript subtitle track (>= 10 short timed lines with caption role) is ignored.
    let (mut doc_sub, mut scene_sub) = make_doc_and_scene(12.0);
    for idx in 0..12 {
        let start = idx as f64;
        let end = start + 0.9;
        let mut sub = make_text_layer(
            &format!("subtitle_{idx}"),
            "short spoken subtitle line",
            108.0,
            912.0,
            38.0,
            start,
            end,
            12.0,
        );
        sub.role = Some(LayerRole::Caption);
        scene_sub.layers.push(sub);
    }
    doc_sub.scenes = vec![scene_sub.clone()];
    let rep_sub = check_scene(
        &doc_sub,
        &scene_sub,
        &CheckOptions {
            codes: Some(vec!["monotone_caption_layout".to_string()]),
            ..CheckOptions::data_only()
        },
        &CheckContext::default(),
    )
    .unwrap();
    assert!(
        rep_sub.findings.is_empty(),
        "12-line transcript subtitle track must be ignored by monotone_caption_layout: {:?}",
        rep_sub.findings
    );
}

// ---------------------------------------------------------------- GPU programs

/// Draws a gray of `level(time, program on)`, or fails as a broken program does; counts the frames.
struct GrayStage<F: Fn(f64, bool) -> Option<u8> + Send + Sync> {
    level: F,
    drawn: std::sync::atomic::AtomicUsize,
}

impl<F: Fn(f64, bool) -> Option<u8> + Send + Sync> FrameProvider for GrayStage<F> {
    fn render_rgba(&self, _: &str, _: f64, _: u32, _: u32) -> Result<RgbaFrame, QualityError> {
        unreachable!("the rules pass options")
    }

    fn render_rgba_with_options(
        &self,
        _: &str,
        time: f64,
        req: &crate::pixels::RenderFrameRequest,
    ) -> Result<RgbaFrame, QualityError> {
        self.drawn
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let level = (self.level)(time, !req.skip_effects.contains(&"fx".to_string()));
        let v = level.ok_or_else(|| QualityError::Program {
            layer: "card".to_string(),
            effect: "fx".to_string(),
            message: "it has no picture".to_string(),
        })?;
        Ok(solid_frame(req.width, req.height, v, v, v, 255))
    }
}

/// A still full-frame card with one program on it.
fn program_stage() -> Document {
    let (mut doc, mut scene) = make_doc_and_scene(4.0);
    let mut card = create_layer(LayerType::Rectangle);
    (card.id, card.name) = ("card".to_string(), "card".to_string());
    (card.width, card.height) = (1920.0, 1080.0);
    let code = "fn paint(uv: vec2f) -> vec4f { return layer(uv); }";
    let made = kino_anim::create_program_animation(
        code,
        BTreeMap::new(),
        &card,
        4.0,
        "fx",
        &BTreeMap::new(),
    );
    card.animations = vec![Animation::Effect(made.expect("a program"))];
    scene.layers = vec![card];
    doc.scenes = vec![scene];
    doc
}

/// The codes among `codes` that a check of the stage finds, and the frames it drew.
fn program_findings(
    doc: &Document,
    level: impl Fn(f64, bool) -> Option<u8> + Send + Sync,
    store: Option<&crate::ProbeStore>,
) -> (Vec<String>, usize) {
    let provider = GrayStage {
        level,
        drawn: Default::default(),
    };
    let mut ctx = CheckContext::new().with_frame_provider(&provider);
    ctx.program_store = store;
    let codes = ["program_error", "program_no_effect", "flashing"];
    let options = CheckOptions {
        codes: Some(codes.map(String::from).to_vec()),
        ..CheckOptions::full()
    };
    let report = check_scene(doc, &doc.scenes[0], &options, &ctx).expect("checks");
    let found = report.findings.into_iter().map(|f| f.rule).collect();
    (found, provider.drawn.into_inner())
}

#[test]
fn a_program_is_judged_by_its_pictures() {
    let doc = program_stage();
    let found = |level: fn(f64, bool) -> Option<u8>| program_findings(&doc, level, None).0;
    let blink = |time: f64| {
        if (time * 10.0) as i64 % 2 == 0 {
            0
        } else {
            255
        }
    };
    assert_eq!(found(|_, on| (!on).then_some(9)), ["program_error"]);
    assert_eq!(found(|_, _| Some(9)), ["program_no_effect"]);
    assert!(found(|_, on| Some(if on { 200 } else { 9 })).is_empty());
    // It shows only at the very end, where the picture changes: found there, not called dead.
    assert!(found(|t, on| Some(if on && t > 3.3 { 200 } else { 9 })).is_empty());
    let strobe = program_findings(&doc, move |t, on| Some(if on { blink(t) } else { 9 }), None).0;
    assert_eq!(strobe, ["flashing"]);
    // Footage under it that flashes by itself is not the program's doing.
    let under = program_findings(
        &doc,
        move |t, on| Some(blink(t).max(if on { 60 } else { 0 })),
        None,
    );
    assert!(under.0.is_empty(), "{:?}", under.0);
}

#[test]
fn a_program_nobody_sees_names_the_layer_over_it() {
    let mut doc = program_stage();
    let mut lid = doc.scenes[0].layers[0].clone();
    (lid.id, lid.name) = ("lid".to_string(), "lid".to_string());
    lid.animations.clear();
    doc.scenes[0].layers.push(lid);
    let provider = GrayStage {
        level: |_: f64, _: bool| Some(9),
        drawn: Default::default(),
    };
    let ctx = CheckContext::new().with_frame_provider(&provider);
    let options = CheckOptions {
        codes: Some(vec!["program_no_effect".into()]),
        ..CheckOptions::full()
    };
    let report = check_scene(&doc, &doc.scenes[0], &options, &ctx).expect("checks");
    let fix = format!("{:?}", report.findings[0].fix);
    assert!(fix.contains("\\\"lid\\\" lies over it"), "{fix}");
}

#[test]
fn a_programs_answers_are_kept_and_a_check_without_pixels_says_it_did_not_look() {
    let (doc, store) = (program_stage(), crate::ProbeStore::new());
    let (first, drawn) = program_findings(&doc, |_, _| Some(9), Some(&store));
    let (again, more) = program_findings(&doc, |_, _| Some(9), Some(&store));
    assert_eq!(first, again);
    assert!(drawn > 100 && more == 0, "drew {drawn}, then {more}");

    let ctx = CheckContext::new();
    let report = check_scene(&doc, &doc.scenes[0], &CheckOptions::data_only(), &ctx).unwrap();
    assert!(report.notes.iter().any(|n| n.contains("were not drawn")));
    assert!(crate::has_program(&doc, &doc.scenes[0]));
    assert!(report.findings.iter().all(|f| f.rule != "held_static"));
}

#[test]
fn made_effects_get_no_music_advice() {
    let one = |role: Option<kino_schema::LayerRole>| {
        let (mut doc, mut scene) = make_doc_and_scene(15.0);
        let mut sound = create_layer(LayerType::Audio);
        sound.name = "Paper and crickets".to_string();
        sound.src = "/api/media/paper.wav".to_string();
        sound.media_duration = 15.0;
        sound.role = role;
        let code = serde_json::json!("fn sound() {}");
        sound.extra.insert("soundCode".to_string(), code);
        scene.layers.push(sound);
        doc.scenes = vec![scene.clone()];
        let codes = ["music_stall", "no_rhythm"].map(ToString::to_string);
        let opts = CheckOptions {
            codes: Some(codes.to_vec()),
            ..CheckOptions::default()
        };
        let report = check_scene(&doc, &scene, &opts, &CheckContext::new()).unwrap();
        report.findings
    };
    assert!(one(None).is_empty());
    let music = one(Some(kino_schema::LayerRole::Music));
    assert_eq!(music.len(), 2);
    // The finding names the call that sets the rhythm, ready to send.
    let rhythm = music.iter().find(|f| f.rule == "no_rhythm");
    let Some(Some(FixSpec::Hint { text, .. })) = rhythm.map(|f| &f.fix) else {
        panic!("no hint: {rhythm:?}");
    };
    let call = "{op:\"detect_beats\", layer:\"Paper and crickets\", rhythm:true}";
    assert!(
        text.contains(call) && text.contains("update_project"),
        "{text}"
    );
}

#[test]
fn a_cut_to_another_shot_of_the_same_file_is_no_jump_cut() {
    let found_of = |cut_at: Option<f64>, code: &str, grouped: Option<bool>| {
        let (mut doc, mut scene) = make_doc_and_scene(4.0);
        scene.layers = [("one", 0.0, 1.0), ("two", 2.0, 6.0)]
            .map(|(id, start, offset)| {
                let mut clip = create_layer(LayerType::Video);
                clip.id = id.to_string();
                clip.src = "/api/media/clip.mp4".to_string();
                (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 1920.0, 1080.0);
                (clip.media_start, clip.media_offset) = (start, offset);
                (clip.media_duration, clip.media_source_duration) = (2.0, 10.0);
                clip
            })
            .to_vec();
        if let Some(shown) = grouped {
            let mut group = create_layer(LayerType::Group);
            (group.id, group.visible) = ("source".to_string(), shown);
            (scene.layers.iter_mut()).for_each(|clip| clip.parent_id = Some(group.id.clone()));
            scene.layers.push(group);
        }
        doc.scenes = vec![scene.clone()];
        let mut ctx = CheckContext::new();
        let shot = |start, end| crate::types::SourceShotSpan {
            start,
            end,
            edge_flash: false,
        };
        if let Some(at) = cut_at {
            ctx.source_shots.insert(
                "/api/media/clip.mp4".to_string(),
                vec![shot(0.0, at), shot(at, 10.0)],
            );
        }
        let opts = CheckOptions {
            codes: Some(vec![code.to_string()]),
            ..CheckOptions::default()
        };
        check_scene(&doc, &scene, &opts, &ctx)
            .unwrap()
            .findings
            .len()
    };
    // Pieces in a hidden group are what a program reads, not shots with cuts of their own.
    let crossed = |shown| found_of(Some(7.0), "source_cut", Some(shown));
    assert_eq!((crossed(true), crossed(false)), (1, 0));
    let found = |cut_at| found_of(cut_at, "jump_cut", None);
    assert_eq!((found(None), found(Some(0.5)), found(Some(5.0))), (1, 1, 0));
}

#[test]
fn frames_that_step_to_and_fro_move_and_a_held_file_second_is_frozen() {
    let found = |keys: Vec<Value>| {
        let (mut doc, mut scene) = make_doc_and_scene(3.0);
        let mut clip = create_layer(LayerType::Video);
        clip.src = "/api/media/clip.mp4".to_string();
        (clip.width, clip.height) = (1920.0, 1080.0);
        (clip.media_source_duration, clip.media_duration) = (10.0, 3.0);
        clip.animations.push(
            serde_json::from_value(json!({
                "id": "lips", "kind": "custom", "name": "Lip sync", "start": 0, "duration": 3,
                "easing": "linear", "from": { "clipTime": 4.0 }, "to": { "clipTime": 4.0 }, "keys": keys,
            }))
            .unwrap(),
        );
        scene.layers = vec![clip];
        doc.scenes = vec![scene.clone()];
        let options = CheckOptions {
            codes: Some(vec!["frozen_footage".to_string()]),
            ..CheckOptions::data_only()
        };
        let report = check_scene(&doc, &scene, &options, &CheckContext::new()).unwrap();
        report.findings.iter().any(|f| f.rule == "frozen_footage")
    };
    let to_and_fro = (0..=24)
        .map(|i| json!({ "t": i as f64 / 24.0, "value": { "clipTime": 4.0 + 0.125 * (i % 2) as f64 } }))
        .collect();
    assert!(!found(to_and_fro));
    let held = vec![
        json!({ "t": 0, "value": { "clipTime": 4.0 } }),
        json!({ "t": 1, "value": { "clipTime": 4.0 } }),
    ];
    assert!(found(held));
}

#[test]
fn the_light_around_letters_leaves_the_letters_out() {
    // One bright pixel of ink in the middle of a 5x5 picture whose left half is dark.
    let mut lights = [0.2, 0.2, 0.4, 0.4, 0.4].repeat(5);
    let mut ink = vec![false; 25];
    (lights[12], ink[12]) = (1.0, true);
    let around = crate::pixels::light_around(&lights, &ink, 5, 1);
    let near = around(12).expect("a picture around it");
    assert!(
        (near - (3.0 * 0.2 + 5.0 * 0.4) / 8.0).abs() < 1e-9,
        "{near}"
    );
    let all = crate::pixels::light_around(&lights, &[true; 25], 5, 1);
    assert!(all(12).is_none());
}

#[test]
fn a_layer_in_a_place_is_judged_where_the_camera_shows_it() {
    let (mut doc, mut scene) = make_doc_and_scene(3.0);
    // Too close to the left edge, until the camera goes there.
    let word = make_text_layer("word", "SLIP", 10.0, 480.0, 120.0, 0.0, 3.0, 3.0);
    let mut camera = create_layer(LayerType::Camera);
    camera.id = "camera".to_string();
    camera.camera = Some(kino_schema::CameraSpec::default());
    let options = CheckOptions {
        codes: Some(vec!["off_canvas".to_string(), "safe_zone".to_string()]),
        ..CheckOptions::data_only()
    };
    let mut found = |camera_x: f64, flat: bool| {
        let (mut camera, mut word) = (camera.clone(), word.clone());
        camera.x = camera_x;
        word.flat = flat;
        scene.layers = vec![camera, word];
        doc.scenes = vec![scene.clone()];
        let report = check_scene(&doc, &scene, &options, &CheckContext::new()).unwrap();
        (report.findings, report.auto_fixes)
    };
    let (seen, _) = found(-700.0, false);
    assert!(seen.is_empty(), "the camera looks right at it: {seen:?}");
    let (flat, _) = found(-700.0, true);
    assert!(!flat.is_empty(), "a flat layer stays on the canvas");
    let (missed, fixes) = found(0.0, false);
    assert!(!missed.is_empty(), "the camera looks past it");
    assert!(
        fixes.iter().all(|fix| !fix.auto),
        "no canvas place helps it: {fixes:?}"
    );

    // On a wall the camera goes by, it is read while it is whole in the picture, and leaving the
    // picture then is no fault. By itself at that speed it could not be read.
    let read = CheckOptions {
        codes: Some(vec!["reading_time".to_string(), "safe_zone".to_string()]),
        ..CheckOptions::data_only()
    };
    let mut passed = |own: bool, x: f64| {
        let (mut camera, mut word) = (camera.clone(), word.clone());
        word.x = 1200.0;
        let mover = if own { &mut word } else { &mut camera };
        let (from, to) = if own { (1200.0, 1200.0 - x) } else { (0.0, x) };
        let easing = json!([0.3, 0.3, 0.8, 1.0]);
        let slide = json!({"id": "slide", "name": "", "kind": "custom", "start": 0, "duration": 3,
            "easing": easing, "unit": "layer", "stagger": 0, "from": {"x": from}, "to": {"x": to}});
        mover
            .animations
            .push(serde_json::from_value(slide).unwrap());
        let mut scene = scene.clone();
        scene.layers = vec![camera, word];
        doc.scenes = vec![scene.clone()];
        let report = check_scene(&doc, &scene, &read, &CheckContext::new()).unwrap();
        report.findings
    };
    let by = passed(false, 1240.0);
    assert!(by.is_empty(), "{by:?}");
    assert_eq!(passed(true, 1240.0)[0].rule, "reading_time");
    let fast = passed(false, 9000.0);
    assert_eq!(fast.len(), 1, "{fast:?}");
    assert!(
        format!("{:?}", fast[0].fix).contains("Keep the camera on it"),
        "{fast:?}"
    );

    // A place a program draws is all around the camera, wherever that looks.
    let mut land = create_layer(LayerType::Rectangle);
    (land.id, land.x, land.y) = ("land".to_string(), 0.0, 0.0);
    (land.width, land.height) = (1920.0, 1080.0);
    let code = "fn solid(p: vec3f) -> f32 { return 900.0 - p.y; }";
    let program = json!({"id": "draws", "name": "", "kind": "effect", "effect": "program",
        "code": code, "easing": "linear", "start": 0, "duration": 3});
    let mut land_at = |drawn: bool| {
        let (mut camera, mut land) = (camera.clone(), land.clone());
        camera.x = 1800.0;
        if drawn {
            (land.animations).push(serde_json::from_value(program.clone()).unwrap());
        }
        let mut scene = scene.clone();
        scene.layers = vec![camera, land];
        doc.scenes = vec![scene.clone()];
        let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
        let item = view.items.iter().find(|item| item.id == "land").unwrap();
        (item.samples.x0[30], item.samples.x1[30])
    };
    assert!(land_at(false).1 < 200.0, "a card is left behind");
    assert_eq!(land_at(true), (0.0, 1920.0));

    // Used inside another scene at half its size, it is where its own camera shows it there.
    let mut boxes = |half: bool| {
        let (mut camera, mut inner) = (camera.clone(), scene.clone());
        camera.x = -700.0;
        inner.id = "inner".to_string();
        inner.is_component = true;
        inner.layers = vec![camera, word.clone()];
        let mut host = scene.clone();
        let mut screen = kino_anim::create_component_instance(&inner, "screen", 0.0).unwrap();
        (screen.anchor, screen.x, screen.y) = (Some([0.0, 0.0]), 0.0, 0.0);
        if half {
            (screen.x, screen.y, screen.scale_x, screen.scale_y) = (100.0, 50.0, 0.5, 0.5);
        }
        host.layers = vec![screen];
        doc.scenes = vec![host, inner];
        let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
        let item = view
            .items
            .iter()
            .find(|item| item.name == word.name)
            .unwrap();
        assert!(item.in_room);
        (item.samples.x0[30], item.samples.y1[30])
    };
    let (whole, half) = (boxes(false), boxes(true));
    assert!(whole.0 > 600.0, "its camera counts: {whole:?}");
    assert!((half.0 - (100.0 + whole.0 / 2.0)).abs() < 0.1, "{half:?}");
    assert!((half.1 - (50.0 + whole.1 / 2.0)).abs() < 0.1, "{half:?}");

    // Three copies of a scene are one word to change.
    let mut inner = scene.clone();
    (inner.id, inner.is_component) = ("inner".to_string(), true);
    inner.layers = vec![word.clone()];
    let mut host = scene.clone();
    host.layers = (0..3)
        .map(|i| {
            let mut copy =
                kino_anim::create_component_instance(&inner, format!("copy{i}"), 0.0).unwrap();
            (copy.anchor, copy.x, copy.y) = (Some([0.0, 0.0]), 0.0, 200.0 * f64::from(i));
            copy
        })
        .collect();
    doc.scenes = vec![host.clone(), inner];
    let found = check_scene(&doc, &host, &options, &CheckContext::new()).unwrap();
    let words: Vec<&str> = (found.findings.iter())
        .filter(|f| f.rule == "safe_zone")
        .map(|f| f.message.as_str())
        .collect();
    assert_eq!(words.len(), 1, "{words:?}");
    assert!(words[0].ends_with("in 2 more of its copies."), "{words:?}");
}

#[test]
fn a_song_that_ends_on_kinos_own_ring_does_not_fade_mid_phrase() {
    // A song cut 5 s before its file ends, with the fade another tool or kino's fix gave it.
    let found = |name: &str, start: f64| {
        let (mut doc, mut scene) = make_doc_and_scene(15.0);
        let mut song = create_layer(LayerType::Audio);
        song.src = "/api/media/song.mp3".to_string();
        song.role = Some(LayerRole::Music);
        (song.media_duration, song.media_source_duration) = (15.0, 20.0);
        song.animations = serde_json::from_value(json!([{ "id": "f", "kind": "out", "name": name,
            "start": start, "duration": 15.0 - start, "easing": "quart-out",
            "from": { "volume": 1 }, "to": { "volume": 0 } }]))
        .expect("a fade");
        scene.layers.push(song);
        doc.scenes = vec![scene.clone()];
        let opts = CheckOptions {
            codes: Some(vec!["end_on_fade".to_string()]),
            ..CheckOptions::data_only()
        };
        let report = check_scene(&doc, &scene, &opts, &CheckContext::new()).unwrap();
        report.findings.len()
    };
    assert_eq!(found("Fade out", 14.4), 1);
    assert_eq!(found("Ring", 14.4), 0);
    // A long fade is no ring, whatever its name.
    assert_eq!(found("Ring", 12.0), 1);

    // Two pieces of the song: it stops dead at `stop`, one last hit rings out at the end.
    let ends = |stop: f64, code: &str| {
        let (mut doc, mut scene) = make_doc_and_scene(15.0);
        for (id, start, long) in [("main", 0.0, stop), ("hit", 14.0, 1.0)] {
            let mut song = create_layer(LayerType::Audio);
            song.id = id.to_string();
            song.src = "/api/media/song.mp3".to_string();
            song.role = Some(LayerRole::Music);
            (song.media_start, song.media_duration) = (start, long);
            song.media_source_duration = 20.0;
            if id == "hit" {
                song.animations = serde_json::from_value(json!([{ "id": "f", "kind": "out",
                    "name": "let it ring", "start": 14.2, "duration": 0.8, "easing": "quart-out",
                    "from": { "volume": 1 }, "to": { "volume": 0 } }]))
                .expect("a ring");
            }
            scene.layers.push(song);
        }
        doc.scenes = vec![scene.clone()];
        let opts = CheckOptions {
            codes: Some(vec![code.to_string()]),
            ..CheckOptions::data_only()
        };
        let report = check_scene(&doc, &scene, &opts, &CheckContext::new()).unwrap();
        report.findings.len()
    };
    assert_eq!(ends(12.5, "end_on_fade"), 0);
    assert_eq!(ends(12.5, "music_hard_stop"), 0);
    assert_eq!(ends(14.0, "end_on_fade"), 1);
}

#[test]
fn the_fix_for_a_song_that_stops_fades_it_from_the_level_it_plays_at() {
    // Its own volume is 1 and a move takes it to 0.4, or to silence, before it stops.
    let song_at = |level: f64| {
        let (mut doc, mut scene) = make_doc_and_scene(10.0);
        let mut song = create_layer(LayerType::Audio);
        song.id = "song".to_string();
        song.src = "/api/media/song.mp3".to_string();
        song.role = Some(LayerRole::Music);
        song.media_duration = 10.0;
        song.animations = serde_json::from_value(json!([{ "id": "low", "kind": "custom",
            "name": "low", "start": 5.0, "duration": 0.5, "easing": "linear",
            "from": { "volume": 1 }, "to": { "volume": level } }]))
        .expect("a move");
        scene.layers.push(song);
        doc.scenes = vec![scene.clone()];
        (doc, scene)
    };
    let opts = CheckOptions {
        codes: Some(vec!["music_hard_stop".to_string()]),
        ..CheckOptions::data_only()
    };
    let (doc, scene) = song_at(0.0);
    let report = check_scene(&doc, &scene, &opts, &CheckContext::new()).unwrap();
    assert!(report.findings.is_empty());
    let (doc, scene) = song_at(0.4);
    let report = check_scene(&doc, &scene, &opts, &CheckContext::new()).unwrap();
    let view = create_check_view(&doc, &scene.id, &CheckViewOptions::default()).unwrap();
    let finding = &report.findings[0];
    let fix = fix_ops_for(finding.fix.as_ref().unwrap(), finding, &view, &doc);
    let op = &fix.ops[0];
    assert_eq!(op["animation"]["from"]["volume"], 0.4);
    assert_eq!(op["animation"]["to"]["volume"], 0);
}

#[test]
fn one_place_after_another_is_no_flash_and_its_wall_no_sliver() {
    let (mut doc, mut scene) = make_doc_and_scene(3.0);
    let mut camera = create_layer(LayerType::Camera);
    camera.id = "camera".to_string();
    camera.camera = Some(kino_schema::CameraSpec::default());
    let wall = |id: &str, from: f64, to: f64| {
        let mut wall = create_layer(LayerType::Rectangle);
        (wall.id, wall.name) = (id.to_string(), id.to_string());
        (wall.x, wall.y, wall.width, wall.height) = (0.0, 0.0, 1920.0, 1080.0);
        wall.animations = make_show_hide(id, from, to, 3.0);
        wall
    };
    let mut flash = wall("flash", 2.0, 2.0 + 2.0 / 30.0);
    flash.fill = Paint::solid("#ffffff");
    // The camera flies into the light, past a wall that comes in on the way; then the next place
    // is bright.
    let light = |lit: bool| FnFrameProvider {
        func: move |_sid, t, w, h| {
            let level = match t {
                t if lit && (1.999..2.06).contains(&t) => 250,
                t if t < 0.499 => 40,
                t if t < 0.999 => 40 + (420.0 * (t - 0.49)).min(150.0) as u8,
                _ => 200,
            };
            Ok(solid_frame(w, h, level, level, level, 255))
        },
    };
    let options = |code: &str| CheckOptions {
        codes: Some(vec![code.to_string()]),
        pixels: true,
        sample_fps: Some(30.0),
        reuse_still: true,
    };
    let (one, two) = (wall("one", 0.0, 1.0), wall("two", 1.0, 3.0));
    let door = wall("door", 0.7, 1.0);
    let mut jumps = |lit: bool| {
        scene.layers = vec![camera.clone(), one.clone(), door.clone(), two.clone()];
        scene.layers.extend(lit.then(|| flash.clone()));
        doc.scenes = vec![scene.clone()];
        let provider = light(lit);
        let context = CheckContext::new().with_frame_provider(&provider);
        check_scene(&doc, &scene, &options("luma_jump"), &context)
            .unwrap()
            .findings
    };
    let handed_over = jumps(false);
    assert!(handed_over.is_empty(), "{handed_over:?}");
    let flashed = jumps(true);
    assert_eq!(flashed.len(), 1, "{flashed:?}");
    assert_eq!(flashed[0].item_id.as_deref(), Some("flash"));

    // A last cut to black ends the film; the same black with a picture after it is a jump.
    let black_from = |lit_again: f64| {
        let mut ending = scene.clone();
        let mut lid = wall("lid", 2.6, lit_again);
        lid.fill = Paint::solid("#000000");
        ending.layers = vec![one.clone(), two.clone(), lid];
        let mut film = doc.clone();
        film.scenes = vec![ending.clone()];
        let provider = FnFrameProvider {
            func: move |_sid, t, w, h| {
                let dark = t > 2.599 && t < lit_again - 0.001;
                let level = if dark { 2 } else { 200 };
                Ok(solid_frame(w, h, level, level, level, 255))
            },
        };
        let context = CheckContext::new().with_frame_provider(&provider);
        let report = check_scene(&film, &ending, &options("luma_jump"), &context).unwrap();
        report.findings.len()
    };
    assert_eq!((black_from(3.0), black_from(2.9)), (0, 1));

    // A narrow wall stays at the edge as the camera pans off it; the same slide of its own is late.
    let mut slivers = |own: bool| {
        let (mut camera, mut side) = (camera.clone(), wall("side", 0.0, 3.0));
        side.width = 400.0;
        side.animations.clear();
        let slide = |to: f64| {
            json!({"id": "slide", "name": "", "kind": "custom", "start": 0, "duration": 1,
                "easing": "linear", "unit": "layer", "stagger": 0, "from": {"x": 0}, "to": {"x": to}})
        };
        let (mover, to) = match own {
            true => (&mut side, -345.0),
            false => (&mut camera, 345.0),
        };
        mover
            .animations
            .push(serde_json::from_value(slide(to)).unwrap());
        // It creeps on, as a late exit does.
        let mut creep = slide(to * 1.03);
        creep["id"] = json!("creep");
        creep["start"] = json!(1);
        creep["duration"] = json!(2);
        creep["from"]["x"] = json!(to);
        mover
            .animations
            .push(serde_json::from_value(creep).unwrap());
        scene.layers = vec![camera, side];
        doc.scenes = vec![scene.clone()];
        check_scene(&doc, &scene, &options("edge_linger"), &CheckContext::new())
            .unwrap()
            .findings
    };
    let stands = slivers(false);
    assert!(stands.is_empty(), "{stands:?}");
    assert_eq!(slivers(true).len(), 1);
}

/// A bad song join, a volume cut inside a sung line and a stack of effects with no source: each
/// is found, waived and fixed like any other rule's findings.
#[test]
fn sound_craft_rules_are_found_waived_and_fixed_like_the_others() {
    let mut key = [[0.0; 12]; 20];
    for (bar, chroma) in key.iter_mut().enumerate() {
        let notes = if bar < 10 { [0, 4, 7] } else { [2, 6, 10] };
        notes.into_iter().for_each(|note| chroma[note] = 0.8);
    }
    // 2 s bars, phrases at 0, 8, 16, 24 and 32 s, sung from 5 to 12 s.
    let song = kino_audio_plan::MusicMap {
        name: "song".into(),
        bpm: 120.0,
        seconds: 40.0,
        bar: 2.0,
        phrase: kino_audio_plan::music::PhraseGrid { four: 0, eight: 0 },
        lines: (0..20).map(|bar| f64::from(bar) * 2.0).collect(),
        energy: (0..40).map(|at| if at < 20 { 40 } else { 85 }).collect(),
        key: None,
        sections: Vec::new(),
        voice: vec![[5.0, 12.0]],
        vocals_measured: true,
        chroma: Some(key.to_vec()),
    };
    let (mut doc, mut scene) = make_doc_and_scene(20.0);
    let sound = |id: &str, src: &str, start: f64, seconds: f64, from: f64| {
        let mut layer = create_layer(LayerType::Audio);
        (layer.id, layer.name, layer.src) = (id.into(), id.into(), src.into());
        (layer.media_start, layer.media_duration, layer.media_offset) = (start, seconds, from);
        layer.volume = 0.8;
        layer
    };
    let mut first = sound("music-1", "/api/media/song.wav", 0.0, 10.0, 0.0);
    let dip = json!({ "id": "dip", "name": "dip", "kind": "custom", "start": 6.5, "duration": 0.1,
        "easing": "linear", "from": { "volume": 0.8 }, "to": { "volume": 0.05 } });
    first.animations.push(serde_json::from_value(dip).unwrap());
    scene.layers = vec![
        first,
        sound("music-2", "/api/media/song.wav", 10.0, 10.0, 21.0),
    ];
    let mut ctx = CheckContext::new();
    ctx.music_maps.insert("/api/media/song.wav".into(), song);
    for at in 1..=3 {
        let src = format!("/api/media/riser-{at}.wav");
        (scene.layers).push(sound(&format!("sfx-{at}"), &src, f64::from(at), 1.0, 0.0));
        ctx.sound_files.insert(src, crate::SoundFile::default());
    }
    doc.scenes = vec![scene.clone()];
    let codes = ["song_join_defect", "mid_vocal_chop", "uncredited_synth_sfx"];
    let options = CheckOptions {
        codes: Some(codes.map(String::from).to_vec()),
        ..CheckOptions::data_only()
    };
    let report = check_scene(&doc, &scene, &options, &ctx).unwrap();
    for code in codes {
        assert!(report.findings.iter().any(|f| f.rule == code), "{code}");
        assert!(report.auto_fixes.iter().any(|f| f.rule == code), "{code}");
    }
    assert!(report.final_render_blocked);

    let waivers = codes.map(|code| json!({ "code": code, "target": "*", "reason": "meant" }));
    doc.check_waivers = Some(serde_json::from_value(json!(waivers)).unwrap());
    let waived = check_scene(&doc, &scene, &options, &ctx).unwrap();
    assert!(waived.findings.is_empty() && waived.stale_waivers.is_empty());
    assert!(!waived.final_render_blocked);

    ctx.sound_files
        .values_mut()
        .for_each(|file| file.credited = true);
    let credited = check_scene(&doc, &scene, &options, &ctx).unwrap();
    assert!(!credited.waived.iter().any(|f| f.rule == codes[2]));
    assert_eq!(credited.stale_waivers.len(), 1);
}
