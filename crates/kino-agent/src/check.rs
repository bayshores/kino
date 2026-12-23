//! `check` verb: runs the 155-rule `kino_quality` suite with optional `GpuFrameProvider` pixel
//! rules, `scope`, `rules` filtering, compact finding summaries, and optional `autoFix`.
//!
//! Strictly read-only on `store.json` unless `autoFix: true` is passed and produces safe fix ops.

use std::sync::Arc;

use kino_audio_plan::peaks;
use kino_ops::{OperationContext, apply_operations};
use kino_quality::{
    CheckContext, CheckOptions, CheckReport, DrawnPace, Finding, Severity, blocks_final,
    check_scene,
};
use kino_render_gpu::GpuFrameProvider;
use kino_schema::{CheckWaiver, Document, Scene};
use kino_store::UpdateProjectOptions;
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::AgentService;
use crate::check_facts::{self, CheckFacts};
use crate::kept_pictures::PictureFolder;
use crate::refs::{RefKind, RefResolver, assign_codes, code_of, ref_name};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, CallerContext, ToolResponse};

fn resolve_project_id(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<String, AgentError> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
        .ok_or_else(|| {
            AgentError::NotFound(
                "No open project. Pass project=\"<id>\" or open one first.".to_string(),
            )
        })
}

fn format_finding(entry: &Entry<'_>, codes: &kino_store::AgentCodes) -> Value {
    let f = entry.finding;
    let target = f
        .item_id
        .as_deref()
        .or(f.layer_id.as_deref())
        .map(|id| code_of(id, codes).unwrap_or(id).to_string());
    let mut value = json!({
        "rule": f.rule,
        "severity": f.severity.as_str(),
        "target": target,
        "ref": entry.reference,
        "at": f.at,
        "message": f.message,
        "measured": f.measured,
        "required": f.required,
        "hasFix": f.fix.is_some(),
        "finalGate": f.final_gate,
    });
    if let Some(fix) = &entry.fix_value {
        value["fix"] = fix.clone();
    }
    if entry.auto {
        value["auto"] = json!(true);
    }
    value
}

// ---------------------------------------------------------------- the answer

/// At most this many findings are listed.
const MAX_FINDINGS: usize = 10;
/// At most this many findings of one rule are listed, so the list shows many rules.
const PER_RULE: usize = 2;
/// Agents read the first lines of an answer.
const FIRST_LINES: usize = 8;
/// Warnings about what the person asked for, listed right after the gates (BRIEF_RULES).
const BRIEF_RULES: [&str; 9] = [
    "style_avoided",
    "style_wanted",
    "off_brand_font",
    "own_words",
    "deck_unused",
    "brand_consistency",
    "vocabulary_budget",
    "role_font_drift",
    "busy_edit",
];
/// The rules line, word for word.
pub(crate) const CHECK_RULES: &str = "Rules: render checks (missing_media, empty_text, off_canvas, past_scene_end, missing_font, missing_glyphs, program_error), gates that block a final render until fixed (overlap, contrast, flashing, frozen_picture, speech_cut, out_of_sync, assertions, placeholder_text; av_offset after it), ones that stop it once, then go out on its receipt (type_min, reading_time, safe_zone, soft_upscale, font_fallback, luma_jump, program_no_effect), and taste, which never blocks (linear_motion, repetitive_motion, lone_zoom, spring_on_fade, restraint, off_beat, jump_cut). kino counts the tries: after 2 changes that did not clear it, the person is asked to export anyway while you go on with a draft. look {mode:\"frame\", ref:\"<rule>@<layer>@<seconds>\"} shows the spot marked. library {topic:\"rules\", name:\"quality\"} explains each.";
/// Projects whose check has shown its rules line since kino started (most 256, oldest dropped).
static RULES_SHOWN: std::sync::Mutex<std::collections::VecDeque<String>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());
const RULES_SHOWN_MAX: usize = 256;

/// One open finding as the answer names it: its ref, and its fix as text (an instruction, or the
/// ops as compact JSON) with whether check {fix:"auto"} applies it.
pub(crate) struct Entry<'a> {
    finding: &'a Finding,
    reference: String,
    fix: Option<String>,
    fix_value: Option<Value>,
    auto: bool,
}

impl<'a> Entry<'a> {
    pub(crate) fn finding(&self) -> &'a Finding {
        self.finding
    }
    pub(crate) fn fix_words(&self) -> Option<&str> {
        self.fix.as_deref()
    }
    pub(crate) fn is_auto(&self) -> bool {
        self.auto
    }
}

/// Formats seconds to the hundredth without trailing zeroes ("1.5", "2").
fn sec(value: f64) -> String {
    format!("{}", (value * 100.0).round() / 100.0)
}

/// Formats a finding's target reference: its layer's name or code, the
/// scene's background as "<scene>.background", the scene itself when it names no layer.
pub(crate) fn finding_ref(f: &Finding, scene_id: &str, codes: &kino_store::AgentCodes) -> String {
    match f.item_id.as_deref().or(f.layer_id.as_deref()) {
        Some(kino_anim::BACKGROUND_OWNER_ID) => {
            format!("{}.background", ref_name(scene_id, codes))
        }
        Some(id) => ref_name(id, codes),
        None => ref_name(scene_id, codes),
    }
}

/// A fix op with its ids as the agent names them (refName), as fixOps writes them.
fn named_op(op: &Value, codes: &kino_store::AgentCodes) -> Value {
    let mut op = op.clone();
    if let Some(map) = op.as_object_mut() {
        for key in ["layerId", "animationId", "sceneId", "referenceId"] {
            if let Some(Value::String(id)) = map.get_mut(key) {
                *id = ref_name(id, codes);
            }
        }
        if let Some(Value::Array(ids)) = map.get_mut("layerIds") {
            for id in ids.iter_mut() {
                if let Value::String(text) = id {
                    *text = ref_name(text, codes);
                }
            }
        }
    }
    op
}

fn empty_container(value: &Value) -> bool {
    match value {
        Value::Object(map) => map.is_empty(),
        Value::Array(items) => items.is_empty(),
        _ => false,
    }
}

/// Compact one-line JSON formatter: empty objects and lists omitted,
/// whole numbers without ".0", and an op's name first.
fn compact(value: &Value) -> String {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map
                .keys()
                .filter(|key| !empty_container(&map[*key]))
                .collect();
            keys.sort_by_key(|key| key.as_str() != "op");
            let parts: Vec<String> = keys
                .iter()
                .map(|key| format!("{}:{}", Value::String((*key).clone()), compact(&map[*key])))
                .collect();
            format!("{{{}}}", parts.join(","))
        }
        Value::Array(items) => {
            let parts: Vec<String> = items
                .iter()
                .map(|item| {
                    if empty_container(item) {
                        "null".to_string()
                    } else {
                        compact(item)
                    }
                })
                .collect();
            format!("[{}]", parts.join(","))
        }
        Value::Number(number)
            if number.is_f64()
                && number
                    .as_f64()
                    .is_some_and(|f| f.fract() == 0.0 && f.abs() < 1e15) =>
        {
            format!("{}", number.as_f64().unwrap_or_default() as i64)
        }
        other => other.to_string(),
    }
}

/// The open findings of `report` with their refs and fixes. The report's fix suggestions come
/// in the same order as its findings with a fix (catalog.rs), each for its rule and item.
pub(crate) fn entries<'a>(
    report: &'a CheckReport,
    codes: &kino_store::AgentCodes,
) -> Vec<Entry<'a>> {
    let mut suggestions = report.auto_fixes.iter().peekable();
    report
        .findings
        .iter()
        .map(|f| {
            let suggestion = if f.fix.is_some() {
                suggestions.next_if(|s| s.rule == f.rule && s.item_id == f.item_id)
            } else {
                None
            };
            let (fix, fix_value, auto) = match suggestion {
                Some(s) if !s.ops.is_empty() => {
                    let ops: Vec<Value> = s.ops.iter().map(|op| named_op(op, codes)).collect();
                    let value = if ops.len() == 1 {
                        ops[0].clone()
                    } else {
                        Value::Array(ops)
                    };
                    (Some(compact(&value)), Some(value), s.auto)
                }
                Some(s) => match &s.hint {
                    Some(text) => (Some(text.clone()), Some(json!(text)), false),
                    None => (None, None, false),
                },
                None => (None, None, false),
            };
            Entry {
                finding: f,
                reference: finding_ref(f, &report.scene_id, codes),
                fix,
                fix_value,
                auto,
            }
        })
        .collect()
}

/// The ops of the first error in `report` that blocks a final render and has ops as its fix
/// (finalGates' `fixable`), as the edit call sends them; None when no such error has them.
pub(crate) fn first_fixable_error(
    report: &CheckReport,
    codes: &kino_store::AgentCodes,
    real: bool,
) -> Option<Vec<Value>> {
    entries(report, codes)
        .into_iter()
        .filter(|e| kino_quality::blocks_final(e.finding, real))
        .filter(|e| matches!(e.finding.severity, Severity::Error))
        .find_map(|e| match e.fix_value {
            Some(Value::Array(ops)) => Some(ops),
            Some(op @ Value::Object(_)) => Some(vec![op]),
            _ => None,
        })
}

/// One finding's line: "E rule ref @at: message fix(auto):...".
fn finding_line(entry: &Entry<'_>) -> String {
    let f = entry.finding;
    let severity = match f.severity {
        Severity::Error => "E",
        Severity::Info => "I",
        Severity::Warn => "W",
    };
    let at = f.at.map(|t| format!(" @{}", sec(t))).unwrap_or_default();
    let fix = entry
        .fix
        .as_ref()
        .map(|text| format!(" fix{}: {text}", if entry.auto { "(auto)" } else { "" }))
        .unwrap_or_default();
    // An error that does not hold a final back until it is fixed says so.
    let level = match (f.severity, kino_quality::level_of(f, true)) {
        (Severity::Error, _) if f.waived => "",
        (Severity::Error, kino_quality::Level::Taste) => " (taste: never blocks)",
        (Severity::Error, kino_quality::Level::Look) => " (one try, then it goes out)",
        _ => "",
    };
    format!(
        "{severity} {} {}{at}{level}: {}{fix}",
        f.rule, entry.reference, f.message
    )
}

/// Selects findings to list: gates first, then warnings tied to the
/// brief, then the rest, at most PER_RULE of a rule, up to `limit`. Returns the listed ones in
/// order, how many are left, and the rest by rule ("held_static 30, hold 20").
fn triage<'a, 'b>(shown: &[&'b Entry<'a>], limit: usize) -> (Vec<&'b Entry<'a>>, usize, String) {
    let tier = |entry: &Entry<'_>| match entry.finding.severity {
        Severity::Error => 0,
        _ if BRIEF_RULES.contains(&entry.finding.rule.as_str()) => 1,
        _ => 2,
    };
    let mut ordered: Vec<&'b Entry<'a>> = shown.to_vec();
    ordered.sort_by_key(|entry| tier(entry));
    let mut listed: Vec<usize> = Vec::new();
    for level in 0..3 {
        let in_tier: Vec<usize> = (0..ordered.len())
            .filter(|&at| tier(ordered[at]) == level)
            .collect();
        let mut per_rule: std::collections::HashMap<&str, usize> = Default::default();
        for &at in &in_tier {
            let rule = ordered[at].finding.rule.as_str();
            if listed.len() >= limit || per_rule.get(rule).copied().unwrap_or(0) >= PER_RULE {
                continue;
            }
            *per_rule.entry(rule).or_default() += 1;
            listed.push(at);
        }
        for &at in &in_tier {
            if listed.len() < limit && !listed.contains(&at) {
                listed.push(at);
            }
        }
    }
    listed.sort_unstable();
    let mut left: Vec<(&str, usize)> = Vec::new();
    for (at, entry) in ordered.iter().enumerate() {
        if listed.contains(&at) {
            continue;
        }
        let rule = entry.finding.rule.as_str();
        match left.iter_mut().find(|(name, _)| *name == rule) {
            Some(row) => row.1 += 1,
            None => left.push((rule, 1)),
        }
    }
    left.sort_by_key(|(rule, count)| (!BRIEF_RULES.contains(rule), std::cmp::Reverse(*count)));
    let mut text = left
        .iter()
        .take(8)
        .map(|(rule, count)| format!("{rule} {count}"))
        .collect::<Vec<_>>()
        .join(", ");
    if left.len() > 8 {
        text.push_str(&format!(", +{} rules", left.len() - 8));
    }
    let more = shown.len() - listed.len();
    (
        listed.into_iter().map(|at| ordered[at]).collect(),
        more,
        text,
    )
}

/// At most this many unused deck cards are named in the advice line (SHOWN_CARDS).
const SHOWN_CARDS: usize = 6;

/// Formats info-level advice findings on one line ("busy_edit x2, pacing_jump"); a
/// missing reference kind names its place, a default sans the faces to try, deck_unused its cards.
fn advice_line(entries: &[Entry<'_>]) -> String {
    let mut rows: Vec<(&str, Vec<&Finding>)> = Vec::new();
    for entry in entries
        .iter()
        .filter(|e| matches!(e.finding.severity, Severity::Info))
    {
        let rule = entry.finding.rule.as_str();
        match rows.iter_mut().find(|(name, _)| *name == rule) {
            Some(row) => row.1.push(entry.finding),
            None => rows.push((rule, vec![entry.finding])),
        }
    }
    rows.sort_by_key(|(_, found)| std::cmp::Reverse(found.len()));
    rows.iter()
        .map(|(rule, found)| {
            let count = if found.len() > 1 {
                format!(" x{}", found.len())
            } else {
                String::new()
            };
            let mut detail = String::new();
            if *rule == "reference_kinds" {
                let places: Vec<String> = found
                    .iter()
                    .filter(|f| {
                        f.measured
                            .as_deref()
                            .is_some_and(|m| m.contains(" at 0 of "))
                    })
                    .take(2)
                    .map(|f| {
                        let measured = f.measured.as_deref().unwrap_or_default();
                        let measured = measured.strip_suffix(" moments").unwrap_or(measured);
                        let at =
                            f.at.map(|t| format!(", free moment {} s", sec(t)))
                                .unwrap_or_default();
                        format!("{measured}{at}")
                    })
                    .collect();
                if !places.is_empty() {
                    detail = format!(" ({})", places.join("; "));
                }
            }
            // A default sans nothing chose: the face, and 3 faces by kind that fit the brief's
            // words, in the line itself.
            if *rule == "unchosen_font" {
                let first = found[0];
                if !first.offers.is_empty() {
                    let offers: Vec<String> = first
                        .offers
                        .iter()
                        .map(|(family, kind)| format!("{family} ({kind})"))
                        .collect();
                    detail = format!(
                        " ({} on display text; try {}; library {{topic:\"fonts\", search:\"{}\"}} lists more)",
                        first.measured.as_deref().unwrap_or("undefined"),
                        offers.join(", "),
                        first.kinds.first().map(String::as_str).unwrap_or("grotesk")
                    );
                }
            }
            // The deck cards the video leaves unused.
            if *rule == "deck_unused" {
                let mut cards: Vec<&str> = Vec::new();
                for card in found.iter().flat_map(|f| f.unused.iter()) {
                    if !cards.contains(&card.as_str()) {
                        cards.push(card);
                    }
                }
                if !cards.is_empty() {
                    detail = format!(
                        " (unused cards: {}{})",
                        cards[..cards.len().min(SHOWN_CARDS)].join(", "),
                        if cards.len() > SHOWN_CARDS { ", …" } else { "" }
                    );
                }
            }
            format!("{rule}{count}{detail}")
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// The warnings that would stop a final render right now, or "".
fn stops_note(entries: &[Entry<'_>], real: bool) -> String {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for entry in entries {
        let f = entry.finding;
        if !matches!(f.severity, Severity::Warn) || !blocks_final(f, real) {
            continue;
        }
        match counts.iter_mut().find(|(rule, _)| *rule == f.rule) {
            Some(row) => row.1 += 1,
            None => counts.push((f.rule.as_str(), 1)),
        }
    }
    let total: usize = counts.iter().map(|(_, count)| count).sum();
    if total == 0 {
        return String::new();
    }
    let names: Vec<String> = counts
        .iter()
        .map(|(rule, count)| {
            if *count > 1 {
                format!("{rule} x{count}")
            } else {
                rule.to_string()
            }
        })
        .collect();
    let more = if names.len() > 4 {
        format!(", +{}", names.len() - 4)
    } else {
        String::new()
    };
    format!(
        "{total} warn stop{} a final render ({}{more})",
        if total == 1 { "s" } else { "" },
        names.iter().take(4).cloned().collect::<Vec<_>>().join(", ")
    )
}

/// True the first time `project_id` is checked since kino started (the rules line comes with it).
fn first_check(project_id: &str, record: bool) -> bool {
    let Ok(mut shown) = RULES_SHOWN.lock() else {
        return false;
    };
    if shown.iter().any(|id| id == project_id) {
        return false;
    }
    if record {
        shown.push_back(project_id.to_string());
        while shown.len() > RULES_SHOWN_MAX {
            shown.pop_front();
        }
    }
    true
}

/// The scenes' reports and, for `ends`, the likeness of its first and last picture.
type PixelReports = (Vec<CheckReport>, Option<f64>);

/// The scenes' reports with the pixel rules on rendered frames, worked out on a big stack (the
/// renderer's pipelines validate their shaders recursively). `Ok(Err(why))` when no graphics
/// adapter can draw them.
fn pixel_reports(
    doc: &Document,
    scene_id: Option<&str>,
    options: &CheckOptions,
    fonts: &FontRegistry,
    media: &Arc<StageMedia>,
    facts: &CheckFacts,
    ends: Option<&Scene>,
) -> Result<Result<PixelReports, String>, AgentError> {
    crate::shot_fix_ops::on_big_stack(|| {
        let compositor = match media.compositor(doc) {
            Ok(compositor) => compositor,
            Err(err) => return Ok(Err(err.to_string())),
        };
        let provider = GpuFrameProvider::with_compositor(doc.clone(), compositor)
            .with_external(Arc::clone(media) as _);
        let shelf = PictureFolder::new(&doc.id, media.library());
        let drawn = Some((&provider, &shelf));
        let reports = run_reports(doc, scene_id, options, fonts, drawn, facts)?;
        // The returns scene's first and last picture, drawn by the same renderer.
        let likeness = ends.and_then(|scene| ends_likeness(&provider, scene));
        Ok(Ok((reports, likeness)))
    })
}

/// The scene check's returns line reads: the checked scene, else the video scene.
fn returns_scene_of<'a>(doc: &'a Document, target: Option<&str>) -> Option<&'a Scene> {
    match target {
        Some(sid) => doc.scenes.iter().find(|scene| scene.id == sid),
        None => check_facts::video_scene(doc),
    }
}

/// look's endsLikeness: how alike the scene's first frame (0 s) and last frame (0.05 s before its
/// end) are, as the share of pixels of two small frames (the look tile's size) that did not change
/// past the threshold look changed uses: 1 is the same picture. `None` when a frame will not draw.
fn ends_likeness(provider: &GpuFrameProvider, scene: &Scene) -> Option<f64> {
    use kino_quality::FrameProvider;
    use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
    use kino_render_gpu::look::{TILE_LONG_EDGE, changed_pixels, tile_size};
    let (width, height, _) = tile_size(scene.width, scene.height, TILE_LONG_EDGE);
    let draw = |time: f64| {
        provider
            .render_rgba(&scene.id, time, width, height)
            .ok()
            .map(|frame| RgbaFrameBuffer {
                width: frame.width,
                height: frame.height,
                data: frame.pixels,
            })
    };
    let first = draw(0.0)?;
    let last = draw((scene.duration - 0.05).max(0.0))?;
    let total = (width as usize) * (height as usize);
    let changed = changed_pixels(&first, &last).min(total);
    Some(((1.0 - changed as f64 / total as f64) * 100.0).round() / 100.0)
}

/// The likeness drawn for a revision of a scene, so a check of one revision draws its two frames
/// once: `(project, revision, scene)`, the newest
/// `ENDS_KEPT_MOST`, the oldest out first.
type EndsKey = (String, u64, String);
static ENDS_KEPT: std::sync::Mutex<Vec<(EndsKey, f64)>> = std::sync::Mutex::new(Vec::new());
const ENDS_KEPT_MOST: usize = 64;

fn keep_ends(key: EndsKey, likeness: f64) {
    if let Ok(mut kept) = ENDS_KEPT.lock() {
        kept.retain(|(at, _)| *at != key);
        kept.push((key, likeness));
        let over = kept.len().saturating_sub(ENDS_KEPT_MOST);
        kept.drain(..over);
    }
}

fn kept_ends(key: &EndsKey) -> Option<f64> {
    let kept = ENDS_KEPT.lock().ok()?;
    kept.iter()
        .find(|(at, _)| at == key)
        .map(|(_, value)| *value)
}

/// The likeness of `scene` at this revision: kept, else drawn now on its own renderer (a check
/// whose reports were kept from an earlier call of another scene). `None` without a GPU.
fn ends_likeness_for(
    doc: &Document,
    scene: &Scene,
    media: &Arc<StageMedia>,
    key: EndsKey,
) -> Option<f64> {
    if let Some(kept) = kept_ends(&key) {
        return Some(kept);
    }
    let drawn = crate::shot_fix_ops::on_big_stack(|| {
        let compositor = media.compositor(doc).ok()?;
        let provider = GpuFrameProvider::with_compositor(doc.clone(), compositor)
            .with_external(Arc::clone(media) as _);
        ends_likeness(&provider, scene)
    })?;
    keep_ends(key, drawn);
    Some(drawn)
}

/// What programs were measured to do, by the scene and the output rate (`ProbeStore::MOST` kept,
/// the oldest out first).
static PROGRAM_PROBES: kino_quality::ProbeStore = kino_quality::ProbeStore::new();

/// The cuts and the movement the programs of `scene` draw (`kino_quality::drawn_pace`): kept, else
/// read now. Empty without a program or a GPU.
pub(crate) fn drawn_pace(svc: &AgentService, doc: &Document, scene: &Scene) -> DrawnPace {
    if !kino_quality::has_program(doc, scene) {
        return DrawnPace::default();
    }
    let media = Arc::new(StageMedia::new(svc.media()));
    let rate = doc.fps.map_or(30.0, |fps| fps.as_f64());
    crate::shot_fix_ops::on_big_stack(|| {
        let Ok(compositor) = media.compositor(doc) else {
            return DrawnPace::default();
        };
        let provider = GpuFrameProvider::with_compositor(doc.clone(), compositor)
            .with_external(Arc::clone(&media) as _);
        let shelf = PictureFolder::new(&doc.id, media.library());
        kino_quality::drawn_pace(doc, scene, &provider, rate, &PROGRAM_PROBES, Some(&shelf))
    })
}

/// [`drawn_cuts`] for an async answer.
pub(crate) async fn drawn_cuts_for(svc: &AgentService, doc: &Document, scene: &Scene) -> Vec<f64> {
    drawn_pace_for(svc, doc, scene).await.cuts
}

/// [`drawn_pace`] for an async answer.
pub(crate) async fn drawn_pace_for(svc: &AgentService, doc: &Document, scene: &Scene) -> DrawnPace {
    if !kino_quality::has_program(doc, scene) {
        return DrawnPace::default();
    }
    let (svc, doc, scene) = (svc.clone(), doc.clone(), scene.clone());
    tokio::task::spawn_blocking(move || drawn_pace(&svc, &doc, &scene))
        .await
        .unwrap_or_default()
}

pub(crate) fn run_reports(
    doc: &Document,
    scene_id: Option<&str>,
    options: &CheckOptions,
    fonts: &FontRegistry,
    drawn: Option<(&GpuFrameProvider, &PictureFolder<'_>)>,
    facts: &CheckFacts,
) -> Result<Vec<CheckReport>, AgentError> {
    let mut ctx = CheckContext {
        output_fps: doc.fps.map(|f| f.as_f64()).unwrap_or(30.0),
        real_edit: doc.scenes.iter().any(|s| !s.layers.is_empty()),
        fonts: Some(fonts),
        ..CheckContext::default()
    };
    if let Some((provider, shelf)) = drawn {
        ctx.frame_provider = Some(provider);
        ctx.picture_shelf = Some(shelf);
    }
    ctx.program_store = Some(&PROGRAM_PROBES);
    ctx.script_pictures = facts.script_pictures();
    ctx.flow_reader = facts.flow_reader();

    let scenes: Vec<&Scene> = match scene_id {
        Some(sid) => vec![
            doc.scenes
                .iter()
                .find(|s| s.id == sid)
                .ok_or_else(|| AgentError::NotFound(format!("Scene \"{sid}\" not found.")))?,
        ],
        None => doc.scenes.iter().collect(),
    };
    // The facts are per scene: the brief's length, deck and asks belong to the video scene only.
    scenes
        .into_iter()
        .map(|scene| {
            facts.apply(&mut ctx, &scene.id);
            // The made cards and moves the scene holds: deck_unused counts them as used.
            if let Some(deck) = ctx.deck.as_mut() {
                deck.moves_used = crate::board_pace::edit_uses(Some(scene), None);
            }
            let mut report = check_scene(doc, scene, options, &ctx)
                .map_err(|e| AgentError::Internal(format!("Quality check failed: {e}")))?;
            crate::font_help::add_glyph_findings(
                &mut report,
                doc,
                scene,
                fonts,
                (options.codes.as_deref(), ctx.real_edit),
            );
            Ok(report)
        })
        .collect()
}

fn severity_rank(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 0,
        Severity::Warn => 1,
        Severity::Info => 2,
    }
}

/// A fix op with its `op` name also under `type` and the scene it fixes under `sceneId`
/// (what `kino_ops::apply_operations` reads).
fn canonical_fix_op(op: &Value, scene_id: &str) -> Value {
    let mut op = op.clone();
    if let Some(map) = op.as_object_mut() {
        if !map.contains_key("type")
            && let Some(name) = map.get("op").cloned()
        {
            map.insert("type".to_string(), name);
        }
        map.entry("sceneId").or_insert_with(|| json!(scene_id));
    }
    op
}

/// The document after the fixes that held up, how many ops those fixes hold, and each kept
/// fix's rule and the thing it was about.
pub(crate) struct FixTrial {
    pub document: Document,
    pub kept_ops: usize,
    pub kept: Vec<(String, Option<String>)>,
    /// Each fix tried and left out: its rule and thing, and why (check's "not applied" lines).
    pub dropped: Vec<(String, Option<String>, DropWhy)>,
    /// Per-scene check reports produced at the end of the final round.
    pub reports: Vec<CheckReport>,
    /// True if pixel rules ran during the grouped solver.
    pub used_pixels: bool,
}

/// Reason a candidate auto-fix was skipped.
pub(crate) enum DropWhy {
    /// The edit refused its ops, with the refusal.
    Refused(String),
    /// Its own finding was still there after it.
    NotCleared,
    /// It brought a new finding as bad or worse: that finding's rule and thing.
    WouldAdd(String, Option<String>),
    /// It did not reduce the scene's net blocking findings.
    NoBlockerDrop,
    /// The time for one call's fixes ran out first.
    NoTime,
}

/// The "not applied" lines of `dropped`, named as the agent names things (each `rule ref: why`).
pub(crate) fn dropped_lines(
    dropped: &[(String, Option<String>, DropWhy)],
    name_of: impl Fn(Option<&str>) -> String,
) -> Vec<String> {
    dropped
        .iter()
        .map(|(rule, id, why)| {
            let reason = match why {
                DropWhy::Refused(message) => {
                    format!(
                        "refused ({})",
                        message.chars().take(120).collect::<String>()
                    )
                }
                DropWhy::NotCleared => "it did not clear the finding".to_string(),
                DropWhy::WouldAdd(cause, on) => {
                    format!("it would add {cause} on {}", name_of(on.as_deref()))
                }
                DropWhy::NoBlockerDrop => "it did not reduce blocking findings".to_string(),
                DropWhy::NoTime => format!(
                    "not tried yet ({} s went to the others); check {{fix:\"auto\"}} again goes on",
                    crate::footage_compose::FIX_TIME.as_secs()
                ),
            };
            format!("{rule} {}: {reason}", name_of(id.as_deref()))
        })
        .collect()
}

/// The applied line (appliedLine): each fix's rule and layer, and the mix's places by second
/// (each one's layers and factors are on its "fixed mix" line). A mix line that is not one place
/// is not counted as a fix of its own.
fn applied_line(fixed: &[String], rev: u64) -> String {
    let is_place = |line: &str| {
        line.strip_prefix("mix ")
            .and_then(|rest| rest.split_once(" s ("))
            .is_some_and(|(at, _)| {
                !at.is_empty() && at.chars().all(|c| c.is_ascii_digit() || c == '.')
            })
    };
    let places: Vec<&str> = fixed
        .iter()
        .filter(|line| is_place(line))
        .filter_map(|line| line.split(' ').nth(1))
        .collect();
    let others: Vec<&str> = fixed
        .iter()
        .filter(|line| !line.starts_with("mix "))
        .map(|line| line.split(':').next().unwrap_or_default())
        .collect();
    let count = places.len() + others.len();
    let mut named: Vec<String> = others.iter().take(6).map(|s| s.to_string()).collect();
    if others.len() > 6 {
        named.push(format!("+{} more", others.len() - 6));
    }
    if !places.is_empty() {
        let at: Vec<String> = places.iter().map(|at| format!("{at} s")).collect();
        named.push(format!("mix at {}", at.join(", ")));
    }
    format!(
        "applied {count} auto {} in one edit (now rev {rev}): {}; each under fixed below; history can undo it.",
        if count == 1 { "fix" } else { "fixes" },
        named.join(", ")
    )
}

/// The checked scene, or the video's main scene on a whole check.
fn checked_scene<'a>(doc: &'a Document, scene_id: Option<&str>) -> Option<&'a Scene> {
    match scene_id {
        Some(sid) => doc.scenes.iter().find(|scene| scene.id == sid),
        None => check_facts::video_scene(doc),
    }
}

/// The ids of `scene`'s layers that `after` holds changed (another fix of this check touched them).
fn changed_layers(scene: &Scene, after: &Document) -> Vec<String> {
    let Some(now) = after.scenes.iter().find(|item| item.id == scene.id) else {
        return Vec::new();
    };
    scene
        .layers
        .iter()
        .filter(|layer| {
            now.layers
                .iter()
                .find(|item| item.id == layer.id)
                .is_none_or(|item| item != *layer)
        })
        .map(|layer| layer.id.clone())
        .collect()
}

/// The `applied.mix` line (describeMixFix): the mix before and after the fix's trims, with the
/// one call that clears the places left. A place nothing changed at keeps the layers' own peaks
/// measured before.
fn mix_fix_line(
    svc: &AgentService,
    doc: &Document,
    state: &kino_store::AgentState,
    scene: &Scene,
    before: &peaks::MixPeaks,
    after: &peaks::MixPeaks,
    trimmed: &[kino_audio_plan::music::PeakTrimPlaceSummary],
) -> String {
    let playing_key = |place: &peaks::LimiterPlace| -> Vec<(String, u64)> {
        place
            .playing
            .iter()
            .map(|clip| (clip.layer_id.clone(), clip.volume.to_bits()))
            .collect()
    };
    let left: Vec<peaks::LimiterPlace> = after
        .places
        .iter()
        .map(|place| {
            let measured = before
                .places
                .iter()
                .find(|item| item.at == place.at && playing_key(item) == playing_key(place));
            match measured {
                Some(old) => peaks::LimiterPlace {
                    playing: old.playing.clone(),
                    rest_dbfs: old.rest_dbfs.clone(),
                    ..place.clone()
                },
                None => place.clone(),
            }
        })
        .collect();
    let rest_call = if left.is_empty() {
        String::new()
    } else {
        let places: Vec<_> = left.iter().map(peaks::trim_place).collect();
        let plan = kino_audio_plan::music::peak_trims(scene, &places);
        let beds = crate::mix_peaks::bed_ids(svc, doc, state.brief.as_ref(), scene);
        peaks::rest_call_for(
            &left,
            Some(&plan),
            &scene.layers,
            |layer| beds.contains(&layer.id),
            scene.duration,
        )
    };
    peaks::describe_mix_fix(before, after, trimmed, &rest_call)
}

/// The check's "mix:" line: where the mix passes the limiter, what check {fix:"auto"} would turn
/// down (peak_trims planned on the places as measured; its own run measures each layer alone
/// first, so it may pick fewer layers and other factors) and the one call for the rest.
fn mix_line(
    svc: &AgentService,
    doc: &Document,
    state: &kino_store::AgentState,
    scene: &Scene,
    mix: &peaks::MixPeaks,
) -> String {
    let mut tail = String::new();
    if !mix.places.is_empty() && !mix.auto_clears() {
        let places: Vec<_> = mix.places.iter().map(peaks::trim_place).collect();
        let plan = kino_audio_plan::music::peak_trims(scene, &places);
        let mut wholes: Vec<String> = Vec::new();
        for layer in plan.trimmed.iter().flat_map(|place| &place.layers) {
            let name: String = layer.name.chars().take(24).collect();
            if layer.whole && !wholes.contains(&name) {
                wholes.push(name);
            }
        }
        let count = mix.places.len();
        tail = format!(
            "; check {{fix:\"auto\"}} turns down {} of {count} {}",
            plan.trimmed.len(),
            if count == 1 { "place" } else { "places" }
        );
        if !wholes.is_empty() {
            let named: Vec<String> = wholes.iter().map(|name| format!("{name} whole")).collect();
            tail.push_str(&format!(
                " ({}: its dips would churn or meet a fade; the fix sizes it from each layer measured alone)",
                named.join(", ")
            ));
        }
        // The places the fix leaves (a line keep_line leveled, a fade): the one call that clears
        // the worst of them.
        let rest: Vec<peaks::LimiterPlace> = mix
            .places
            .iter()
            .filter(|place| !plan.trimmed.iter().any(|done| done.at == place.at))
            .cloned()
            .collect();
        let beds = crate::mix_peaks::bed_ids(svc, doc, state.brief.as_ref(), scene);
        let rest = peaks::rest_call_for(
            &rest,
            None,
            &scene.layers,
            |layer| beds.contains(&layer.id),
            scene.duration,
        );
        if !rest.is_empty() {
            tail.push_str(&format!("; the rest: {rest}"));
        }
    }
    peaks::describe_mix_peaks(
        mix,
        3,
        "; all of them: look {mode:\"motion\", ref:\"sound\"}",
        "mix",
    ) + &tail
}

/// One group of fix lines: its (rule, reason) key (None for a line kept as it is), its refs, and
/// the first line.
type FixGroup = (Option<(String, String)>, Vec<String>, String);

/// Fix lines with the same rule and reason in one line, "rule a, b, c +2: why" (groupFixLines).
pub(crate) fn group_fix_lines(lines: &[String], shown: usize) -> Vec<String> {
    // (rule, reason) -> refs; a line that is not "rule ref[: reason]" stays as it is.
    let mut groups: Vec<FixGroup> = Vec::new();
    for line in lines {
        let parsed = line.split_once(' ').and_then(|(rule, rest)| {
            if rule.is_empty() {
                return None;
            }
            let (target, reason) = match rest.split_once(": ") {
                Some((target, reason)) => (target, reason),
                None => (rest, ""),
            };
            (!target.is_empty() && !target.contains(' '))
                .then(|| (rule.to_string(), target.to_string(), reason.to_string()))
        });
        let key = parsed
            .as_ref()
            .map(|(rule, _, reason)| (rule.clone(), reason.clone()));
        let at = groups
            .iter()
            .position(|(seen, _, whole)| match (&key, seen) {
                (Some(key), Some(seen)) => key == seen,
                (None, None) => whole == line,
                _ => false,
            });
        let at = at.unwrap_or_else(|| {
            groups.push((key, Vec::new(), line.clone()));
            groups.len() - 1
        });
        if let Some((_, target, _)) = &parsed
            && !groups[at].1.contains(target)
        {
            groups[at].1.push(target.clone());
        }
    }
    groups
        .into_iter()
        .map(|(key, refs, line)| match key {
            None => line,
            Some((rule, reason)) => format!(
                "{rule} {}{}{}",
                refs[..refs.len().min(shown)].join(", "),
                if refs.len() > shown {
                    format!(" +{}", refs.len() - shown)
                } else {
                    String::new()
                },
                if reason.is_empty() {
                    String::new()
                } else {
                    format!(": {reason}")
                }
            ),
        })
        .collect()
}

/// Run the shared 3-round grouped, pixel-aware auto-fix solver on a copy of `doc` for each
/// scene in `scene_ids`. There is no 12-trial cap: non-conflicting fixes batch together per round,
/// and each batch is committed only if zero new blocking findings appear and net `blocks_final`
/// count drops whenever any candidate targets a blocking finding. Falls back gracefully to
/// `pixels: false` when `media` is `None` or no GPU adapter is available.
#[allow(clippy::too_many_arguments)]
pub(crate) fn trial_fixes(
    doc: &Document,
    scene_ids: &[String],
    sample_fps: Option<f64>,
    codes: &kino_store::AgentCodes,
    fonts: &FontRegistry,
    media: Option<&Arc<StageMedia>>,
    facts: &mut CheckFacts,
    skip_ops: &[&str],
    real: bool,
    use_pixels: bool,
) -> FixTrial {
    let mut current = doc.clone();
    let mut kept_ops = 0usize;
    let mut kept = Vec::new();
    let mut dropped = Vec::new();
    let mut reports = Vec::with_capacity(scene_ids.len());
    let mut used_pixels = false;
    let until = std::time::Instant::now() + crate::footage_compose::FIX_TIME;
    for (index, scene_id) in scene_ids.iter().enumerate() {
        if index > 0 && std::time::Instant::now() >= until {
            dropped.push((
                "fixes in".to_string(),
                Some(scene_id.clone()),
                DropWhy::NoTime,
            ));
            continue;
        }
        let Ok(outcome) = crate::footage_compose::run_grouped_auto_fixes(
            current.clone(),
            scene_id,
            sample_fps,
            codes,
            fonts,
            media,
            facts,
            skip_ops,
            real,
            use_pixels,
            until,
        ) else {
            continue;
        };
        current = outcome.document;
        kept_ops += outcome.kept_ops;
        kept.extend(outcome.kept);
        used_pixels |= outcome.used_pixels;
        for drop in outcome.dropped {
            let reason = match drop.reason {
                crate::footage_compose::GroupedDropReason::Refused(msg) => DropWhy::Refused(msg),
                crate::footage_compose::GroupedDropReason::NotCleared => DropWhy::NotCleared,
                crate::footage_compose::GroupedDropReason::WouldAdd(rule, target) => {
                    DropWhy::WouldAdd(rule, target)
                }
                crate::footage_compose::GroupedDropReason::NoBlockerDrop => DropWhy::NoBlockerDrop,
                crate::footage_compose::GroupedDropReason::NoTime => DropWhy::NoTime,
            };
            dropped.push((drop.rule, drop.target_id, reason));
        }
        reports.push(outcome.report);
    }
    FixTrial {
        document: current,
        kept_ops,
        kept,
        dropped,
        reports,
        used_pixels,
    }
}

/// How `final_render_blockers` reads the check.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct FinalGate {
    /// A still is gated by errors only.
    pub(crate) still: bool,
    /// The render's own rate when it differs from the project's: judder is judged on it.
    pub(crate) fps: Option<f64>,
    /// Read only a check that is already kept for this revision: an answer at once.
    pub(crate) only_known: bool,
}

/// Execute the `check` verb.
/// Final-render quality gate: blocks final render while an unfixed, unwaived error is open
/// (and in a real edit, any non-taste warning). The words of the refusal, or `None` when nothing
/// holds.
pub(crate) async fn final_render_blockers(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    gate: &FinalGate,
) -> Result<Option<Blocked>, AgentError> {
    let FinalGate {
        still,
        fps,
        only_known,
    } = *gate;
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let media = StageMedia::new(svc.media());
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, doc);
    let facts = check_facts::gather(svc, project_id, doc, &state, Some(&fonts));
    // The original's gate reads the full check (pixels on) of this revision: the one `check`
    // kept, or a full check of the scene now. Without a graphics adapter, the data rules alone.
    let report = match svc.cached_full_check(project_id, rev, doc, &scene.id, fps, &facts) {
        Some(report) => report,
        None if only_known => return Ok(None),
        None => {
            let options = CheckOptions {
                codes: None,
                pixels: true,
                sample_fps: fps,
                reuse_still: true,
            };
            let media = Arc::new(media);
            match pixel_reports(doc, Some(&scene.id), &options, &fonts, &media, &facts, None)? {
                Ok((mut reports, _)) if !reports.is_empty() => {
                    let report = reports.remove(0);
                    svc.keep_full_check(project_id, rev, doc, fps, &facts, &report);
                    report
                }
                // The data rules cannot judge a program: nothing is known without its pictures.
                other if kino_quality::has_program(doc, scene) => {
                    let why = match other {
                        Err(why) => why,
                        Ok(_) => "no picture was drawn".to_string(),
                    };
                    return Ok(Some(Blocked::Unchecked(program_unchecked(
                        scene, &codes, &why,
                    ))));
                }
                _ => svc.cached_data_check(project_id, rev, doc, scene, fps, &facts)?,
            }
        }
    };
    // A real edit: a brief, and more layers than a rough pass.
    let mut report = report;
    let real = !still && crate::critique::real_edit(&state, doc);
    append_audio_craft_findings(svc, doc, scene, &mut report, real);
    let mut blocking: Vec<Finding> = report
        .findings
        .into_iter()
        .filter(|f| blocks_final(f, real))
        .collect();
    if blocking.is_empty() {
        return Ok(None);
    }
    blocking.sort_by_key(|f| severity_rank(f.severity));
    Ok(Some(Blocked::Found(blocking, real)))
}

/// Why a final render does not go out yet.
#[derive(Debug, PartialEq)]
pub(crate) enum Blocked {
    /// Nothing could be checked: the words of the refusal.
    Unchecked(String),
    /// The findings that block it, and whether this is a real edit.
    Found(Vec<Finding>, bool),
}

#[cfg(test)]
impl Blocked {
    /// Whether a rule or a refusal with `word` in it is what blocks it.
    pub(crate) fn names(&self, word: &str) -> bool {
        match self {
            Self::Unchecked(words) => words.contains(word),
            Self::Found(found, _) => found.iter().any(|f| f.rule.contains(word)),
        }
    }
}

/// The refusal's words: each finding with what this try can still change about it.
pub(crate) fn blocked_words(
    blocking: &[Finding],
    scene: &Scene,
    codes: &kino_store::AgentCodes,
    tried: impl Fn(&Finding) -> usize,
) -> String {
    let scene_name = code_of(&scene.id, codes).unwrap_or(&scene.id).to_string();
    let count = blocking.len();
    let mut lines = vec![format!(
        "{count} open finding{} in {scene_name} block a final render (fix each):",
        if count == 1 { "" } else { "s" }
    )];
    for f in blocking.iter().take(12) {
        let target = f
            .item_id
            .as_deref()
            .or(f.layer_id.as_deref())
            .map(|id| format!(" [{}]", code_of(id, codes).unwrap_or(id)))
            .unwrap_or_default();
        let level = kino_quality::level_of(f, true);
        let more = if tried(f) > 0 {
            format!(
                " (still there after a change: do not repeat it. {})",
                crate::plain_rules::plain(&f.rule).other
            )
        } else if level == kino_quality::Level::Look {
            " (one try, then it goes out)".to_string()
        } else {
            String::new()
        };
        lines.push(format!(
            "  {} {}{target}: {}{more}",
            f.severity.as_str(),
            f.rule,
            f.message
        ));
    }
    if count > 12 {
        lines.push(format!("  +{} more", count - 12));
    }
    lines.join("\n")
}

/// The refusal of a scene whose program could not be drawn to check it.
fn program_unchecked(scene: &Scene, codes: &kino_store::AgentCodes, why: &str) -> String {
    let name = code_of(&scene.id, codes).unwrap_or(&scene.id);
    format!(
        "{name} has a GPU program, and its pictures could not be checked ({why}). A final render needs that check: run it where kino has a graphics adapter, or remove the program."
    )
}

/// One scene's reference findings formatted for `look {mode:"versus"}`.
pub(crate) struct VersusFindings {
    pub scene_id: String,
    /// reference_drift in the full check kept for this revision; `None` when none is kept.
    pub drift: Option<Vec<Finding>>,
    /// reference_range with pixels on (the kept full check's, else a check of that rule alone);
    /// `None` when fewer than 2 references are measured or no graphics adapter can draw it.
    pub range: Option<Vec<Finding>>,
}

/// The reference findings of each scene for look versus. `measured` is how many saved references
/// have a measured look (the original's savedFingerprints with a brightness; reference_range needs
/// 2). The drift rows come from the full check kept for this revision (the agent state's
/// `checked` names it), read as it was kept: no font registry and no check facts. Only a scene
/// with no kept check and 2 or more measured references runs reference_range alone, as the
/// original's versusLook does.
pub(crate) fn versus_findings(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    state: &kino_store::AgentState,
    scenes: &[&Scene],
    measured: usize,
) -> Result<Vec<VersusFindings>, AgentError> {
    let checked_rev = state
        .checked
        .as_ref()
        .and_then(|checked| checked["rev"].as_u64());
    let of_rule = |report: &CheckReport, rule: &str| -> Vec<Finding> {
        report
            .findings
            .iter()
            .filter(|f| f.rule == rule)
            .cloned()
            .collect()
    };
    // Built once, only for a range check of a scene with no kept check.
    let mut alone: Option<(FontRegistry, Arc<StageMedia>, check_facts::CheckFacts)> = None;
    let mut out = Vec::new();
    for scene in scenes {
        let kept = (checked_rev == Some(rev))
            .then(|| svc.kept_full_check(project_id, rev, &scene.id))
            .flatten();
        let drift = kept
            .as_ref()
            .map(|report| of_rule(report, "reference_drift"));
        let range = if measured < 2 {
            None
        } else if let Some(report) = &kept {
            Some(of_rule(report, "reference_range"))
        } else {
            let options = CheckOptions {
                codes: Some(vec!["reference_range".to_string()]),
                pixels: true,
                sample_fps: None,
                reuse_still: true,
            };
            let (fonts, media, facts) = alone.get_or_insert_with(|| {
                let media = Arc::new(StageMedia::new(svc.media()));
                let mut fonts = FontRegistry::with_bundled();
                media.register_fonts(&mut fonts, doc);
                let facts = check_facts::gather(svc, project_id, doc, state, Some(&fonts));
                (fonts, media, facts)
            });
            match pixel_reports(doc, Some(&scene.id), &options, fonts, media, facts, None)? {
                Ok((reports, _)) => Some(
                    reports
                        .iter()
                        .flat_map(|report| of_rule(report, "reference_range"))
                        .collect(),
                ),
                Err(_) => None,
            }
        };
        out.push(VersusFindings {
            scene_id: scene.id.clone(),
            drift,
            range,
        });
    }
    Ok(out)
}

/// Enriches `missing_glyphs` warnings (up to MAX_FINDINGS): each warning names the
/// layer by its ref, then the fonts that have its characters (glyphs checked; a catalog subset may
/// be fetched), and its fix becomes the update_layer op that draws just those characters in the
/// first of them, which check {fix:"auto"} applies. A warning already explained is left as it is.
async fn explain_missing_glyphs(
    svc: &AgentService,
    reports: &mut [CheckReport],
    doc: &Document,
    fonts: &mut FontRegistry,
    codes: &kino_store::AgentCodes,
) {
    use crate::font_help::GLYPHS_RULE;
    let mut explained = 0usize;
    for report in reports.iter_mut() {
        for at in 0..report.findings.len() {
            let finding = &report.findings[at];
            if finding.rule != GLYPHS_RULE || finding.waived {
                continue;
            }
            let Some(id) = finding.item_id.clone() else {
                continue;
            };
            let named = ref_name(&id, codes);
            let prefix = format!("{id} has characters");
            if named != id && finding.message.starts_with(&prefix) {
                let rest = finding.message[id.len()..].to_string();
                report.findings[at].message = format!("{named}{rest}");
            }
            let Some(fix_at) = report
                .auto_fixes
                .iter()
                .position(|s| s.rule == GLYPHS_RULE && s.item_id.as_deref() == Some(id.as_str()))
            else {
                continue;
            };
            let fix = &report.auto_fixes[fix_at];
            let fresh =
                fix.ops.is_empty() && fix.hint.as_deref() == Some(crate::font_help::GLYPHS_FIX);
            if !fresh || explained >= MAX_FINDINGS {
                continue;
            }
            explained += 1;
            let Some(layer) = doc
                .scenes
                .iter()
                .flat_map(|scene| scene.layers.iter())
                .find(|layer| layer.id == id)
            else {
                continue;
            };
            let mut characters = crate::font_help::layer_glyph_problems(layer, fonts);
            let mut seen = std::collections::HashSet::new();
            characters.retain(|text| seen.insert(text.clone()));
            if characters.is_empty() {
                continue;
            }
            let help = crate::font_help::missing_glyphs_help(svc, layer, &characters, fonts).await;
            if !help.message.is_empty() {
                let message = &mut report.findings[at].message;
                *message = format!("{message} {}", help.message);
            }
            let fix = &mut report.auto_fixes[fix_at];
            match help.fix {
                Ok(op) => {
                    fix.ops = vec![op];
                    fix.auto = true;
                    fix.hint = None;
                }
                Err(text) => fix.hint = Some(text),
            }
        }
    }
}

/// The explained missing_glyphs fixes applied to `doc`, before the other safe fixes are tried.
struct GlyphFixes {
    document: Document,
    ops: usize,
    kept: Vec<(String, Option<String>)>,
}

fn glyph_fixes(reports: &[CheckReport], doc: &Document) -> GlyphFixes {
    let mut fixes = GlyphFixes {
        document: doc.clone(),
        ops: 0,
        kept: Vec::new(),
    };
    let op_ctx = OperationContext::default();
    for report in reports {
        for fix in &report.auto_fixes {
            if fix.rule != crate::font_help::GLYPHS_RULE || !fix.auto || fix.ops.is_empty() {
                continue;
            }
            let ops: Vec<Value> = fix
                .ops
                .iter()
                .map(|op| canonical_fix_op(op, &report.scene_id))
                .collect();
            if let Ok(applied) = apply_operations(&fixes.document, &ops, &op_ctx) {
                fixes.document = applied.document;
                fixes.ops += ops.len();
                fixes.kept.push((fix.rule.clone(), fix.item_id.clone()));
            }
        }
    }
    fixes
}

pub async fn handle_check(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = resolve_project_id(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;

    let mut doc = (*entry.document).clone();
    let mut rev = entry.revision;
    let state = svc.agent_state().read(&project_id).await?;
    let codes = assign_codes(&state.codes, &doc, &Default::default());
    let resolver = RefResolver::new(&doc, &codes);

    let started = std::time::Instant::now();
    let requested_scene = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str);
    // Like the original, a check without a scene checks every scene; scope:"scene" (this app's
    // own word) checks the open one.
    let scope = input
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or(if requested_scene.is_some() {
            "scene"
        } else {
            "all"
        })
        .trim()
        .to_ascii_lowercase();

    let target_scene_id = if scope == "all" || scope == "document" || scope == "project" {
        None
    } else if let Some(req) = requested_scene {
        let sid = resolver
            .resolve(req, RefKind::Scene)
            .map_err(|e| AgentError::NotFound(e.message))?;
        Some(sid)
    } else {
        let saved_focus = state.extra.get("focus").and_then(Value::as_str);
        saved_focus
            .and_then(|fid| {
                doc.scenes
                    .iter()
                    .find(|s| s.id == fid)
                    .map(|s| s.id.clone())
            })
            .or_else(|| doc.scenes.first().map(|s| s.id.clone()))
    };

    let rule_filter: Option<Vec<String>> = input
        .get("rules")
        .or_else(|| input.get("codes"))
        .and_then(|v| match v {
            Value::Array(arr) => Some(
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            ),
            Value::String(s) => Some(
                s.split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect(),
            ),
            _ => None,
        });

    // Pixels on unless turned off, as the original (contrast, flashing, luma_jump, frozen_picture
    // need rendered frames).
    let want_pixels = input.get("pixels").and_then(Value::as_bool) != Some(false);
    // Optional deep Tier-3 local perception pass (Vision OCR/saliency/faces + local SigLIP).
    // Never runs during routine draft checks so perf budgets stay fast.
    let deep = input.get("deep").and_then(Value::as_bool).unwrap_or(false);
    // `listen`: when true, generates missing waveform peaks for full pixel checks;
    // transcripts, loudness, and people are read from saved sidecars (`listen:false` reads saved only).
    let listen = input.get("listen").and_then(Value::as_bool) != Some(false);
    let listen_note = match input.get("listen") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => None,
        Some(Value::Bool(true)) => Some(
            "listen:true measured only missing waveform peaks: this check reads saved transcripts, loudness and people (no whisper, loudness or people decodes)."
                .to_string(),
        ),
        Some(_) => {
            return Err(AgentError::InvalidInput(
                "listen is true or false (false: only saved transcripts, peaks, loudness and people), or left out.".to_string(),
            ));
        }
    };
    let rules_asked = input.get("rules") == Some(&Value::Bool(true));
    let auto_fix = input
        .get("autoFix")
        .or_else(|| input.get("auto_fix"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || input
            .get("fix")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("auto"));
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(25)
        .clamp(1, 100) as usize;

    let media = Arc::new(StageMedia::new(svc.media()));
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, &doc);
    // A full check queues the later measures of saved references (ref_heard.rs): the sound when
    // it listens (heardPending until kept), the text of ones studied before text was kept.
    if want_pixels {
        let later = crate::ref_heard::Later::of(svc, listen);
        crate::ref_heard::measure_later(&svc.config().data_dir, &state, &later);
    }
    // The saved references' loudness, which the "mix:" line's "auto" follows as a render does:
    // read from the state already read, once, and only when a mix is measured.
    let mix_refs = std::sync::OnceLock::new();
    let refs_of = || {
        mix_refs
            .get_or_init(|| crate::references::saved_loudness(&svc.config().data_dir, &state))
            .as_slice()
    };
    let mut facts = check_facts::gather(svc, &project_id, &doc, &state, Some(&fonts)); // A settled brief has a deck by the time the video is checked (deck_unused counts it), and a
    // picked deck variant's deck becomes the project's. A new deal is
    // saved in the call's one bookkeeping write (service.rs).
    let dealt = crate::deck_notes::deck_for(svc, &project_id, &doc, &state)
        .await
        .filter(|deck| deck.fresh)
        .map(|deck| deck.deck);
    if let Some(deck) = &dealt {
        facts.deck = check_facts::deck_spec(deck);
    }
    let deck_now = dealt.as_ref().or(state.deck.as_ref());
    // check {scene} on a scene that is not the video measures that scene's made share too.
    // Programs that only look like a recent video's are found by drawing them (kept by code).
    if want_pixels {
        facts.seen_programs = crate::program_prints::seen_programs(
            &doc,
            &facts.house,
            Some(&|| media.compositor(&doc).ok()),
        );
    }
    facts.made_scene = target_scene_id
        .clone()
        .filter(|sid| facts.video_scene.as_ref() != Some(sid));
    let mut pixel_note: Option<String> = None;
    let mut options = CheckOptions {
        codes: rule_filter.clone(),
        pixels: want_pixels,
        sample_fps: input.get("fps").and_then(Value::as_f64),
        reuse_still: true,
    };
    let checked_scenes: Vec<&Scene> = match target_scene_id.as_deref() {
        Some(sid) => doc.scenes.iter().filter(|s| s.id == sid).collect(),
        None => doc.scenes.iter().collect(),
    };
    // A full check hears each cut: the checked scenes' sound files get their waveform peaks
    // (`<file>.peaks`) when none are kept yet, for inspect cuts and the app's timeline.
    // A full check hears each file too: its loudness in LUFS (`<file>.lufs`) when none is kept.
    // What each scene's heard layers say and how loud they are (gather read the kept ones) is
    // read again after, the same for every scene as status, look and review read it.
    if want_pixels && listen {
        crate::audio_peaks::fill_scene_peaks(svc, &checked_scenes).await;
        crate::heard_speech::measure_scene_levels(svc, &checked_scenes).await;
        crate::heard_speech::measure_scene_bands(svc, &checked_scenes, &facts.speech).await;
        let scenes: Vec<&Scene> = doc.scenes.iter().collect();
        facts.speech = crate::heard_speech::scene_speech(svc, &doc, state.brief.as_ref(), &scenes);
        facts.song_bands = crate::heard_speech::scene_song_bands(svc, &scenes, &facts.speech);
    }

    // Every rule: each scene's report is kept by revision (data rules, or the full check with
    // pixels that the final-render gate reads), so the same check again costs nothing.
    let mut reports = Vec::new();
    if options.codes.is_none() && !options.pixels {
        for scene in &checked_scenes {
            reports.push(svc.cached_data_check(
                &project_id,
                rev,
                &doc,
                scene,
                options.sample_fps,
                &facts,
            )?);
        }
    } else if options.codes.is_none() {
        let kept: Vec<Option<CheckReport>> = checked_scenes
            .iter()
            .map(|scene| {
                svc.cached_full_check(
                    &project_id,
                    rev,
                    &doc,
                    &scene.id,
                    options.sample_fps,
                    &facts,
                )
            })
            .collect();
        if kept.iter().all(Option::is_some) {
            reports = kept.into_iter().flatten().collect();
        }
    }
    if reports.is_empty() {
        reports = if options.pixels {
            let ends = returns_scene_of(&doc, target_scene_id.as_deref());
            match pixel_reports(
                &doc,
                target_scene_id.as_deref(),
                &options,
                &fonts,
                &media,
                &facts,
                ends,
            )? {
                Ok((reports, likeness)) => {
                    if let (Some(scene), Some(likeness)) = (ends, likeness) {
                        keep_ends((project_id.clone(), rev, scene.id.clone()), likeness);
                    }
                    reports
                }
                Err(err) => {
                    pixel_note = Some(format!(
                        "pixel checks skipped (GPU adapter unavailable: {err})"
                    ));
                    options.pixels = false;
                    run_reports(
                        &doc,
                        target_scene_id.as_deref(),
                        &options,
                        &fonts,
                        None,
                        &facts,
                    )?
                }
            }
        } else {
            run_reports(
                &doc,
                target_scene_id.as_deref(),
                &options,
                &fonts,
                None,
                &facts,
            )?
        };
        if options.pixels && options.codes.is_none() {
            for report in &reports {
                svc.keep_full_check(&project_id, rev, &doc, options.sample_fps, &facts, report);
            }
        }
    }

    // Recompute audio-craft blockers idempotently on every check report (including cached ones)
    // so off-phrase/mid-vocal/clashing song joins, mid-vocal volume chops, and uncredited local
    // scratch WAV SFX stacks block real final exports instead of slipping past as passive text.
    let real_edit = crate::critique::real_edit(&state, &doc);
    append_audio_craft_to_all(svc, &doc, &mut reports, real_edit);

    // Optional `autoFix`: try each safe fix on a copy first and keep only the ones that remove
    // a finding without adding a worse one, then save the kept fixes in one revision.
    let mut applied_fixes = 0usize;
    let mut fixed: Vec<String> = Vec::new();
    let mut not_applied: Vec<String> = Vec::new();
    // The mix before check {fix:"auto"} turned its limiter places down, what it turned down, and
    // the line on the places before and after.
    let mut mix_before: Option<Arc<peaks::MixPeaks>> = None;
    let mut mix_trimmed: Option<Vec<kino_audio_plan::music::PeakTrimPlaceSummary>> = None;
    let mut applied_mix: Option<String> = None;
    let mut applied_data: Option<Value> = None;
    if auto_fix {
        let scene_ids: Vec<String> = reports.iter().map(|r| r.scene_id.clone()).collect();
        // The missing_glyphs fix (a range in a font that has the characters) is worked out first
        // so it can be applied.
        explain_missing_glyphs(svc, &mut reports, &doc, &mut fonts, &codes).await;
        let glyphs = glyph_fixes(&reports, &doc);
        let real_for_fix = crate::critique::real_edit(&state, &glyphs.document);
        let trial = trial_fixes(
            &glyphs.document,
            &scene_ids,
            options.sample_fps,
            &codes,
            &fonts,
            Some(&media),
            &mut facts,
            &[],
            real_for_fix,
            options.pixels,
        );
        let scene_of = scene_ids.first().cloned().unwrap_or_default();
        let name_of = |id: Option<&str>| match id {
            Some(kino_anim::BACKGROUND_OWNER_ID) => {
                format!("{}.background", ref_name(&scene_of, &codes))
            }
            Some(id) => ref_name(id, &codes),
            None => ref_name(&scene_of, &codes),
        };
        let mut dropped = dropped_lines(&trial.dropped, name_of);
        fixed = glyphs
            .kept
            .iter()
            .chain(&trial.kept)
            .map(|(rule, id)| format!("{rule} {}", name_of(id.as_deref())))
            .collect();
        let mut fixed_doc = trial.document;
        let mut fix_ops = glyphs.ops + trial.kept_ops;
        // The mix's limiter places (the "mix:" line): each place's xN on the layers playing there,
        // over its span (peak_trims). Layers another fix of this check changes wait for the next
        // one; rules limits it too (only without rules or with "mix" among them).
        let mix_rule = rule_filter
            .as_ref()
            .is_none_or(|rules| rules.iter().any(|rule| rule == "mix"));
        let mix_scene = if listen && mix_rule {
            checked_scene(&doc, target_scene_id.as_deref()).cloned()
        } else {
            None
        };
        if let Some(scene) = &mix_scene {
            mix_before = crate::mix_peaks::mix_peaks_of(svc, scene, true, refs_of()).await;
        }
        if let (Some(scene), Some(before)) = (&mix_scene, mix_before.as_deref())
            && !before.places.is_empty()
        {
            if before.auto_clears() {
                dropped.push(format!(
                    "mix: loudness \"auto\" (the render default) adds {} dB first, so the limiter never works; the xN on the \"mix:\" line are for loudness \"off\"",
                    before.auto.as_ref().map_or(0.0, |auto| auto.gain_db)
                ));
            } else {
                let places: Vec<_> = before.places.iter().map(peaks::trim_place).collect();
                let trim = kino_audio_plan::music::peak_trims(scene, &places);
                let touched = changed_layers(scene, &fixed_doc);
                let on_touched = trim.ops.iter().any(|op| {
                    op.get("layerId")
                        .and_then(Value::as_str)
                        .is_some_and(|id| touched.iter().any(|t| t == id))
                });
                if on_touched {
                    dropped.push("mix: another fix changes those layers; check {fix:\"auto\"} again turns the peaks down".to_string());
                } else if !trim.ops.is_empty() {
                    let ops: Vec<Value> = trim
                        .ops
                        .iter()
                        .map(|op| canonical_fix_op(op, &scene.id))
                        .collect();
                    match apply_operations(&fixed_doc, &ops, &OperationContext::default()) {
                        Ok(applied) => {
                            fixed_doc = applied.document;
                            fix_ops += trim.ops.len();
                            fixed.extend(trim.fixed.iter().cloned());
                            mix_trimmed = Some(trim.trimmed.clone());
                        }
                        Err(err) => dropped.push(format!(
                            "mix: refused ({})",
                            err.to_string().chars().take(120).collect::<String>()
                        )),
                    }
                }
                dropped.extend(trim.dropped.iter().cloned());
            }
        }
        not_applied = group_fix_lines(&dropped, 4);
        if fix_ops == 0 {
            fixed.clear();
        }
        if fix_ops > 0 {
            applied_fixes = fix_ops;
            let updated = svc
                .store()
                .update_project(
                    &project_id,
                    fixed_doc,
                    rev,
                    UpdateProjectOptions::with_ops_merge(),
                )
                .await?;
            doc = updated.entry.document;
            rev = updated.entry.revision;
            // Reuse the grouped solver's final reports when no concurrent merge, mix trims, or
            // rule filter ran. Still populate return-likeness cache on the pixel fast path.
            if updated.merged != Some(true)
                && mix_trimmed.is_none()
                && options.codes.is_none()
                && trial.reports.len() == scene_ids.len()
                && (!options.pixels || trial.used_pixels)
            {
                if options.pixels
                    && trial.used_pixels
                    && let Some(scene) = returns_scene_of(&doc, target_scene_id.as_deref())
                {
                    let _ = ends_likeness_for(
                        &doc,
                        scene,
                        &media,
                        (project_id.clone(), rev, scene.id.clone()),
                    );
                }
                reports = trial.reports;
            } else {
                // The check again on the fixed revision, with the same options (pixels too).
                // The media and the brief do not change with a fix; the video's length can.
                facts.remeasure_video(&doc);
                let pixels_again = if options.pixels {
                    let ends = returns_scene_of(&doc, target_scene_id.as_deref());
                    pixel_reports(
                        &doc,
                        target_scene_id.as_deref(),
                        &options,
                        &fonts,
                        &media,
                        &facts,
                        ends,
                    )?
                    .ok()
                    .map(|(again, likeness)| {
                        if let (Some(scene), Some(likeness)) = (ends, likeness) {
                            keep_ends((project_id.clone(), rev, scene.id.clone()), likeness);
                        }
                        again
                    })
                } else {
                    None
                };
                reports = match pixels_again {
                    Some(again) => again,
                    None => run_reports(
                        &doc,
                        target_scene_id.as_deref(),
                        &CheckOptions {
                            codes: options.codes.clone(),
                            pixels: false,
                            sample_fps: options.sample_fps,
                            reuse_still: true,
                        },
                        &fonts,
                        None,
                        &facts,
                    )?,
                };
            }
            if options.pixels && options.codes.is_none() {
                for report in &reports {
                    svc.keep_full_check(&project_id, rev, &doc, options.sample_fps, &facts, report);
                }
            }
            append_audio_craft_to_all(svc, &doc, &mut reports, real_edit);
            // The mix measured again: the places before and after, and the one call that clears
            // the places left (another check {fix:"auto"}, or one edit).
            let after_scene = mix_scene
                .as_ref()
                .and_then(|scene| doc.scenes.iter().find(|item| item.id == scene.id));
            if let (Some(trimmed), Some(before), Some(scene)) =
                (&mix_trimmed, mix_before.as_deref(), after_scene)
                && let Some(after) =
                    crate::mix_peaks::mix_peaks_of(svc, scene, false, refs_of()).await
            {
                applied_mix = Some(mix_fix_line(
                    svc, &doc, &state, scene, before, &after, trimmed,
                ));
            }
        }
        // Response `data.applied` payload: ops applied, fixed count, and dropped fixes.
        let mut data = json!({ "ops": fix_ops, "fixed": fixed, "dropped": dropped });
        if fix_ops > 0 {
            data["rev"] = json!(rev);
        }
        if let Some(mix) = &applied_mix {
            data["mix"] = json!(mix);
        }
        applied_data = Some(data);
    }
    // Each missing_glyphs warning names the fonts that have its characters, and its fix.
    explain_missing_glyphs(svc, &mut reports, &doc, &mut fonts, &codes).await;

    // Tier-3 local rendered-frame verification: ONLY on explicit `deep: true` with pixels on.
    if deep && options.pixels {
        let mut vision_any = false;
        let mut siglip_any = false;
        let mut ran_any = false;
        for report in &mut reports {
            let Some(scene) = doc.scenes.iter().find(|s| s.id == report.scene_id) else {
                continue;
            };
            let cached = {
                let svc_p = svc.clone();
                let pid = project_id.clone();
                let doc_p = doc.clone();
                let scene_p = scene.clone();
                let fonts_p = fonts.clone();
                let media_p = Arc::clone(&media);
                tokio::task::spawn_blocking(move || {
                    check_facts::measure_and_cache_perception(
                        &svc_p, &pid, rev, &doc_p, &scene_p, &fonts_p, &media_p,
                    )
                })
                .await
                .ok()
                .flatten()
            };
            let Some(cached) = cached else {
                continue;
            };
            ran_any = true;
            vision_any |= cached.facts.vision_ran;
            siglip_any |= cached.facts.siglip_ran;
            // The check itself has judged blank frames.
            let mut found = kino_quality::rules::perception::check_perception(&cached.facts);
            found.retain(|f| f.rule != kino_quality::rules::perception::BLANK_RULE);
            report.add_findings(
                found,
                scene,
                doc.check_waivers.as_deref().unwrap_or_default(),
                real_edit,
            );
        }
        let note = if ran_any {
            format!(
                "tier-3 perception: vision {}, siglip {}",
                if vision_any { "on" } else { "skipped" },
                if siglip_any { "on" } else { "skipped" },
            )
        } else {
            "tier-3 perception skipped (renderer unavailable)".to_string()
        };
        pixel_note = Some(match pixel_note {
            Some(prev) => format!("{prev}; {note}"),
            None => note,
        });
    }

    let total_errors: usize = reports.iter().map(|r| r.counts.error).sum();
    let total_warns: usize = reports.iter().map(|r| r.counts.warn).sum();
    let total_infos: usize = reports.iter().map(|r| r.counts.info).sum();
    let total_waived: usize = reports.iter().map(|r| r.counts.waived).sum();
    let final_blocked = reports.iter().any(|r| r.final_render_blocked);

    // Every open finding with its ref and fix, errors first, then warnings, then info (mergeFindings).
    let mut all: Vec<Entry<'_>> = reports.iter().flat_map(|r| entries(r, &codes)).collect();
    all.sort_by_key(|e| severity_rank(e.finding.severity));
    let all_findings: Vec<&Finding> = all.iter().map(|e| e.finding).collect();

    // Format the check response: counts, first errors, what decides
    // the next call, the other findings, then the long tail.
    let real = crate::critique::real_edit(&state, &doc);
    let stops = stops_note(&all, real);
    let scene_only = target_scene_id
        .as_deref()
        .map(|sid| format!(" · {} only", ref_name(sid, &codes)))
        .unwrap_or_default();
    // What a final render needs beyond the counted findings (finalNeedsNote), on a whole check.
    let mut final_note = if target_scene_id.is_none() && crate::final_gates::has_layers(&doc) {
        let settings = svc.dashboard_state().settings();
        crate::final_gates::final_needs_note(
            svc,
            &project_id,
            rev,
            &doc,
            (&state, &settings),
            (&all_findings, &codes),
        )
    } else {
        String::new()
    };
    let waiting = crate::stops::waiting_stop(&state);
    if let Some(stop) = &waiting
        && !final_note.contains(&stop.id)
    {
        let segment = format!("waiting for stop {} ({})", stop.id, stop.kind.as_str());
        if final_note.is_empty() {
            final_note = segment;
        } else {
            final_note = format!("{final_note}; {segment}");
        }
    }
    let final_gates_blocked = !final_note.is_empty() || waiting.is_some();
    let final_note = if final_note.is_empty() {
        final_note
    } else {
        format!(" · {final_note}")
    };
    let mut lines = vec![format!(
        "rev {rev} · {total_errors} err · {total_warns} warn{}{}{}{final_note}{scene_only}{} · {} ms",
        if stops.is_empty() {
            String::new()
        } else {
            format!(" · {stops}")
        },
        if total_infos > 0 {
            format!(" · {total_infos} info")
        } else {
            String::new()
        },
        if total_waived > 0 {
            format!(" · {total_waived} waived")
        } else {
            String::new()
        },
        if options.pixels { "" } else { " · pixels off" },
        started.elapsed().as_millis()
    )];
    if let Some(note) = &pixel_note {
        lines.push(format!("note: {note}"));
    }
    if !options.pixels
        && let Some(note) = kino_quality::unseen_without_pixels(rule_filter.as_deref())
    {
        lines.push(format!("note: {note}"));
    }
    // A rule waived over and over is likely kino's mistake, not taste; a waiver nothing is left to
    // waive is stale. Right after the counts, so an agent that reads the first lines sees them.
    let stale = if listen && target_scene_id.is_none() && rule_filter.is_none() {
        stale_everywhere(&reports)
    } else {
        Vec::new()
    };
    let live: Vec<&CheckWaiver> = doc
        .check_waivers
        .iter()
        .flatten()
        .filter(|waiver| !stale.iter().any(|old| same_waiver(old, waiver)))
        .collect();
    for note in waiver_notes(&live) {
        lines.push(format!("note: {note}"));
    }
    if let Some(line) = stale_waiver_line(&stale, |id| {
        if id == "*" {
            "*".to_string()
        } else {
            ref_name(id, &codes)
        }
    }) {
        lines.push(line);
    }
    if auto_fix {
        lines.push(if fixed.is_empty() {
            "No auto fixes to apply.".to_string()
        } else {
            applied_line(&fixed, rev)
        });
        if let Some(line) = &applied_mix {
            lines.push(line.clone());
        }
        // Why an auto fix was not applied explains the finding still open, so it stays under
        // the applied line; the fixed lines go to the tail.
        for line in &not_applied {
            lines.push(format!("  not applied {line}"));
        }
    }
    // The findings an agent should read: not info (advice), unless the check named its rules.
    let shown: Vec<&Entry<'_>> = all
        .iter()
        .filter(|e| rule_filter.is_some() || !matches!(e.finding.severity, Severity::Info))
        .collect();
    let (listed, more, left) = triage(&shown, MAX_FINDINGS);
    let auto_fixes = shown.iter().filter(|e| e.auto).count();
    let blocker_count = all_findings
        .iter()
        .filter(|f| blocks_final(f, real))
        .count();
    let compact_output = (total_errors == 0 && total_warns == 0)
        || (total_errors + total_warns <= 2 && blocker_count <= 2);
    let advice = advice_line(&all);
    let finding_lines: Vec<String> = listed.iter().map(|e| finding_line(e)).collect();
    let mut summary = Vec::new();
    if !advice.is_empty() && (!compact_output || rule_filter.is_some() || rules_asked) {
        summary.push(format!(
            "advice (does not block): {advice}. check {{\"rules\":[code]}} lists one."
        ));
        // The deck's unused cards by name, with one ready call for the first.
        if let Some(unused) = all
            .iter()
            .map(|e| &e.finding.unused)
            .find(|unused| !unused.is_empty())
        {
            let slots = deck_now
                .and_then(|deck| deck.get("facts"))
                .and_then(|facts| facts.get("slots"));
            summary.push(format!(
                "deck unused: {}; first: {}",
                unused.join(", "),
                crate::deck_notes::card_call(&unused[0], slots)
            ));
        }
    }
    if total_errors == 0 && total_warns == 0 {
        summary.push("Nothing to fix.".to_string());
    } else if !auto_fix && auto_fixes > 0 {
        summary.push(format!(
            "check {{fix:\"auto\"}} applies the {auto_fixes} {} marked auto.",
            if auto_fixes == 1 { "fix" } else { "fixes" }
        ));
    }
    let error_count = listed
        .iter()
        .filter(|e| matches!(e.finding.severity, Severity::Error))
        .count();
    // One slot of the first 8 lines is kept for the short next line.
    let room = FIRST_LINES.saturating_sub(lines.len() + summary.len() + 1);
    let before_summary = error_count.min(room.max(1));
    lines.extend(finding_lines.iter().take(before_summary).cloned());
    let early_at = lines.len() + summary.len();
    lines.extend(summary);
    lines.extend(finding_lines.iter().skip(before_summary).cloned());
    if more > 0 {
        lines.push(format!(
            "+{more} more: {left}. Fix these first, or check {{scene}} or {{rules}}."
        ));
    }
    let mut waived: Vec<String> = reports
        .iter()
        .flat_map(|r| {
            r.waived
                .iter()
                .map(|f| format!("{} {}", f.rule, finding_ref(f, &r.scene_id, &codes)))
        })
        .collect();
    waived.sort();
    waived.dedup();
    if !waived.is_empty() {
        lines.push(format!(
            "waived: {}{}",
            waived
                .iter()
                .take(5)
                .cloned()
                .collect::<Vec<_>>()
                .join(", "),
            if waived.len() > 5 { ", …" } else { "" }
        ));
    }
    for line in &fixed {
        lines.push(format!("  fixed {line}"));
    }
    // What the video uses, and whose style the style rules follow.
    let techniques = merged_techniques(&reports);
    let spec = state
        .brief
        .as_ref()
        .is_some_and(|brief| crate::brief_save::truthy(&brief["style"]));
    lines.push(format!(
        "techniques: {} · style: {}",
        kino_quality::techniques_line(&techniques, 8),
        if spec { "spec" } else { "kino default" }
    ));
    // What comes back in the checked (or main) scene: a fact beside techniques, never a finding.
    let returns_scene = returns_scene_of(&doc, target_scene_id.as_deref());
    if let Some(scene) = returns_scene {
        // With pixels, how alike its first and last picture are (returnsLineFor).
        let likeness = options.pixels.then(|| {
            ends_likeness_for(
                &doc,
                scene,
                &media,
                (project_id.clone(), rev, scene.id.clone()),
            )
        });
        lines.push(crate::returns::with_likeness(
            crate::returns::scene_returns_line(scene, &doc.scenes),
            likeness.flatten(),
        ));
        // Where the background shows between shots, and the full-frame pictures that leave a
        // strip uncovered (bareGapLines, bareStripLines).
        lines.extend(svc.bare_lines(&project_id, rev, scene, &codes));
        // And how much of it is designed, with the deck's unused cards and the references' own
        // share (madeLine): a fact, never a finding.
        let made = reports
            .iter()
            .find(|report| report.scene_id == scene.id)
            .and_then(|report| report.made.as_ref())
            .map(kino_quality::made_line)
            .unwrap_or_default();
        if !made.is_empty() {
            lines.push(made);
        }
        // And how much it repeats itself (files, reshown stretches, move stacks, card styles):
        // facts and an offer, never a finding (varietyLineFor).
        let variety = crate::footage_scans::variety_line_for(svc, &doc, &state, scene, false);
        if !variety.is_empty() {
            lines.push(variety);
        }
        // What plays on the song's drop and section starts, and whether it was shown before:
        // facts (sceneCueLinesFor).
        lines.extend(crate::scene_cues::scene_cue_lines_for(
            svc,
            &doc,
            &state,
            scene,
            &techniques,
        ));
    }
    // Where the mix passes the limiter, measured without a render: a fact line when the scene has
    // sound.
    if let Some(scene) = returns_scene.filter(|_| listen)
        && let Some(mix) = crate::mix_peaks::mix_peaks_of(svc, scene, false, refs_of()).await
    {
        // The drop and section cues, the ending and the song's time under half volume, measured
        // from the same windows (mixReadoutFor).
        let readout = crate::mix_readout::mix_readout_for(svc, &doc, scene, &mix);
        lines.push(mix_line(svc, &doc, &state, scene, &mix) + &readout.quiet);
        lines.extend(readout.lines);
    }
    if !compact_output || rules_asked {
        let mut notes: Vec<&String> = Vec::new();
        for note in reports.iter().flat_map(|r| r.notes.iter()) {
            if !notes.contains(&note) {
                notes.push(note);
            }
        }
        for note in notes {
            lines.push(format!("note: {note}"));
        }
    }
    if let Some(note) = &listen_note {
        lines.push(format!("note: {note}"));
    }
    // The rules line comes on the agent's first non-compact check, and whenever {rules:true}.
    // The person's own checks (the dashboard) do not count.
    let by_you = caller.channel == "desktop" && caller.approved.is_none();
    if rules_asked || (!compact_output && first_check(&project_id, !by_you)) {
        lines.push(CHECK_RULES.to_string());
    }

    let next = if total_errors > 0 && !auto_fix && auto_fixes > 0 {
        r#"check {"fix":"auto"}"#.to_string()
    } else if total_errors > 0 {
        if let Some(ops) = reports
            .iter()
            .find_map(|r| first_fixable_error(r, &codes, real))
        {
            format!("edit {}", json!({ "ops": ops }))
        } else if let Some(first_err) = all_findings
            .iter()
            .find(|f| matches!(f.severity, Severity::Error))
        {
            format!("check {}", json!({ "rules": [first_err.rule] }))
        } else {
            r#"look {"mode":"sheet"}"#.to_string()
        }
    } else if total_warns > 0 && !auto_fix && auto_fixes > 0 {
        r#"check {"fix":"auto"}"#.to_string()
    } else if let Some(moment) = checked_scene(&doc, target_scene_id.as_deref())
        .filter(|_| crate::stops::waiting_stop(&state).is_none())
        .and_then(|scene| crate::moment::plain_moment(&doc, scene, &state, &codes))
    {
        moment.call()
    } else {
        r#"look {"mode":"sheet"}"#.to_string()
    };

    let compact_findings: Vec<Value> = all
        .iter()
        .take(limit)
        .map(|e| format_finding(e, &codes))
        .collect();

    let mut data = json!({
        "project": doc.id,
        "rev": rev,
        "scope": scope,
        "pixels": options.pixels,
        "autoFixes": auto_fixes,
        "appliedFixes": applied_fixes,
        "finalRenderBlocked": final_blocked || final_gates_blocked,
        "finalGatesBlocked": final_gates_blocked,
        "counts": {
            "error": total_errors,
            "warn": total_warns,
            "info": total_infos,
            "waived": total_waived,
        },
        "findings": compact_findings,
        "totalFindings": all_findings.len(),
        "note": pixel_note,
        "techniques": techniques
            .iter()
            .map(|(tag, count)| (tag.clone(), json!(count)))
            .collect::<serde_json::Map<String, Value>>(),
    });
    if let Some(applied) = applied_data {
        data["applied"] = applied;
    }

    // The same check again from the same agent session, on the same revision, with the same
    // findings, within 15 minutes: one line instead of the findings again.
    let repeat = if applied_fixes > 0 || by_you || auto_fix || rules_asked {
        None
    } else {
        repeated_check(&project_id, input, rev, &lines, caller)
    };
    let (text, mut data) = match repeat {
        Some(line) => (
            format!("{}\n{line}", lines[0]),
            json!({ "rev": rev, "errors": total_errors, "warnings": total_warns, "unchanged": true }),
        ),
        None => {
            // An answer of 8 lines or more carries the short next line right after what decides
            // it (the original's early next), so an agent that reads the first lines still sees
            // it. The CLI writes its own on line 2.
            if lines.len() >= FIRST_LINES && caller.client.as_deref() != Some("cli") {
                lines.insert(early_at.min(lines.len()), format!("next: {next}"));
            }
            (lines.join("\n"), data)
        }
    };

    // A full check by the agent (every scene and rule, pixels not turned off; the original's
    // `!scene && !rules && options.pixels`) is what a stop shows and what makes a video built: it
    // is saved for this revision, after any auto fixes, in the call's one bookkeeping write
    // (service.rs). The person's own checks are not. Its reports are what the final gate reads.
    let full = target_scene_id.is_none() && rule_filter.is_none() && !rules_asked && want_pixels;
    if full && (caller.channel != "desktop" || caller.approved.is_some()) {
        let mut record = checked_record(rev, total_errors, total_warns, &all_findings, caller);
        // The stop asks' crop and ask lines for the revision checked (saveChecked keeps them
        // only when they say something).
        let (crops, ask) =
            crate::stop_lines::check_lines(svc, &doc, &state, &facts.media_sizes, &codes);
        if !crops.is_empty() {
            record["cropLine"] = json!(crops);
        }
        if !ask.is_empty() {
            record["askLine"] = json!(ask);
        }
        data[CHECKED_KEY] = record;
    }
    if let Some(deck) = dealt {
        data[crate::deck_notes::DEALT_KEY] = deck;
    }
    Ok(ToolResponse::ok(data, text).with_next(next))
}

/// The waivers no rule used in any checked scene (each scene's report judges its own).
pub(crate) fn stale_everywhere(reports: &[CheckReport]) -> Vec<CheckWaiver> {
    let Some((first, rest)) = reports.split_first() else {
        return Vec::new();
    };
    first
        .stale_waivers
        .iter()
        .filter(|waiver| {
            rest.iter()
                .all(|report| report.stale_waivers.iter().any(|w| same_waiver(w, waiver)))
        })
        .cloned()
        .collect()
}

pub(crate) fn same_waiver(a: &CheckWaiver, b: &CheckWaiver) -> bool {
    a.code == b.code && a.target == b.target && a.reason == b.reason
}

/// More waivers of one rule than this in a project make a note (WAIVER_LIMIT).
const WAIVER_LIMIT: usize = 5;
/// The crop rules: each waiver keeps a crop kino cannot see into (CROP_WAIVERS).
const CROP_WAIVERS: [&str; 3] = ["narrow_window", "head_cut_off", "crop_no_subject"];

/// A note for each rule waived more than WAIVER_LIMIT times here (waiverNotes), in the order the
/// rules are first waived.
fn waiver_notes(waivers: &[&CheckWaiver]) -> Vec<String> {
    let mut counts: Vec<(&str, usize)> = Vec::new();
    for waiver in waivers.iter().filter(|waiver| !waiver.code.is_empty()) {
        match counts.iter_mut().find(|(code, _)| *code == waiver.code) {
            Some(entry) => entry.1 += 1,
            None => counts.push((&waiver.code, 1)),
        }
    }
    counts
        .into_iter()
        .filter(|(_, count)| *count > WAIVER_LIMIT)
        .map(|(code, count)| if CROP_WAIVERS.contains(&code) {
            format!("{code} is waived {count} times here: each keeps a crop kino cannot see into; a mark after look {{mode:\"source\"}} clears it, and every stop shows the count.")
        } else {
            format!("{code} is waived {count} times here: likely a kino false positive, not taste. Tell the kino maintainers what it flagged and why it was right.")
        })
        .collect()
}

/// "stale waivers (nothing left to waive): ... Drop each: edit unwaive_check {...}." (staleWaiverLine)
fn stale_waiver_line(stale: &[CheckWaiver], name_of: impl Fn(&str) -> String) -> Option<String> {
    let first = stale.first()?;
    let named: Vec<String> = stale
        .iter()
        .map(|waiver| format!("{} {}", waiver.code, name_of(&waiver.target)))
        .collect();
    let more = if named.len() > 4 {
        format!(" +{}", named.len() - 4)
    } else {
        String::new()
    };
    Some(format!(
        "stale waivers (nothing left to waive): {}{more}. Drop each: edit unwaive_check {{code:\"{}\", target:\"{}\"}}.",
        named[..named.len().min(4)].join(", "),
        first.code,
        name_of(&first.target)
    ))
}

/// Each technique tag over every checked scene, most used first, then by tag.
fn merged_techniques(reports: &[CheckReport]) -> Vec<(String, usize)> {
    let mut merged: Vec<(String, usize)> = Vec::new();
    for (tag, count) in reports.iter().flat_map(|report| report.techniques.iter()) {
        match merged.iter_mut().find(|(seen, _)| seen == tag) {
            Some(entry) => entry.1 += count,
            None => merged.push((tag.clone(), *count)),
        }
    }
    merged.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    merged
}

/// A repeated check within this long answers in one line.
const REPEAT_CHECK: std::time::Duration = std::time::Duration::from_secs(15 * 60);
/// The last check per project, client and session: (ask, rev, body, since).
type LastCheck = (String, u64, String, std::time::Instant);
static LAST_CHECKS: std::sync::Mutex<Vec<(String, LastCheck)>> = std::sync::Mutex::new(Vec::new());
const LAST_CHECKS_MAX: usize = 200;

/// repeatedCheck: the same ask (without why and next) from the same client and session, on the
/// same revision, with the same answer (its time left out), within 15 minutes of the first such
/// check, answers "Unchanged since ...". CLI calls always answer in full.
fn repeated_check(
    project_id: &str,
    input: &Value,
    rev: u64,
    lines: &[String],
    caller: &CallerContext,
) -> Option<String> {
    if caller.client.as_deref() == Some("cli") {
        return None;
    }
    let key = format!(
        "{project_id}|{}|{}",
        caller.client.as_deref().unwrap_or(""),
        caller.session_id.as_deref().unwrap_or("")
    );
    let mut asked = input.clone();
    if let Some(map) = asked.as_object_mut() {
        map.remove("why");
        map.remove("next");
    }
    let ask = asked.to_string();
    let head = lines.first().map(String::as_str).unwrap_or("");
    let head = match head.rfind(" · ") {
        Some(at) if head[at + " · ".len()..].ends_with(" ms") => &head[..at],
        _ => head,
    };
    let body = std::iter::once(head)
        .chain(
            lines
                .iter()
                .skip(1)
                .map(String::as_str)
                .filter(|line| !line.starts_with("Rules")),
        )
        .collect::<Vec<_>>()
        .join("\n");
    let now = std::time::Instant::now();
    let mut kept = LAST_CHECKS.lock().ok()?;
    let last = kept
        .iter()
        .position(|(seen, _)| *seen == key)
        .map(|at| kept.remove(at).1);
    let same = last
        .as_ref()
        .is_some_and(|(a, r, b, _)| *a == ask && *r == rev && *b == body);
    let since = match &last {
        Some((_, _, _, at)) if same => *at,
        _ => now,
    };
    kept.push((key, (ask, rev, body, since)));
    if kept.len() > LAST_CHECKS_MAX {
        kept.remove(0);
    }
    let elapsed = now.duration_since(since);
    if !same || elapsed > REPEAT_CHECK {
        return None;
    }
    Some(format!(
        "Unchanged since your same check {} s ago at this rev: the same findings. check {{rules:true}} lists them again.",
        (elapsed.as_secs_f64().round() as u64).max(1)
    ))
}

/// The data key that carries a full check's record to the call's bookkeeping write, which takes
/// it out of the answer and saves it as the agent state's `checked`.
pub(crate) const CHECKED_KEY: &str = "checkedState";

/// What a full check saves (the original's saveChecked): its revision, open errors and warnings,
/// when, which client, and the 3 rules with the most open findings (`top`, left out when none).
fn checked_record(
    rev: u64,
    errors: usize,
    warnings: usize,
    findings: &[&Finding],
    caller: &CallerContext,
) -> Value {
    let mut by_rule: std::collections::BTreeMap<&str, usize> = Default::default();
    for finding in findings.iter().filter(|f| !f.waived) {
        if matches!(finding.severity, Severity::Error | Severity::Warn) {
            *by_rule.entry(finding.rule.as_str()).or_default() += 1;
        }
    }
    let mut top: Vec<(&str, usize)> = by_rule.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    top.truncate(3);
    let mut record = json!({
        "rev": rev,
        "errors": errors,
        "warnings": warnings,
        "at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "client": caller.client,
    });
    if !top.is_empty() {
        record["top"] = json!(top);
    }
    record
}

pub(crate) const AUDIO_CRAFT_RULES: [&str; 3] =
    ["song_join_defect", "mid_vocal_chop", "uncredited_synth_sfx"];

fn collect_audio_craft_findings(
    scene: &Scene,
    maps: &std::collections::HashMap<String, kino_audio_plan::MusicMap>,
    media_records: &[kino_store::MediaRecord],
) -> Vec<Finding> {
    let mut out = Vec::new();

    // 1. song_join_defect: off-phrase/mid-bar splice, mid-vocal cut, energy jump, key clash,
    // or high click risk across any song join/cut.
    if !maps.is_empty() {
        for join in kino_audio_plan::song_joins(scene, maps) {
            if join.kind == "start" || join.left.is_none() {
                continue;
            }
            let mut reasons = Vec::new();
            if join.left.as_ref().is_some_and(|l| l.sung) {
                reasons.push("cuts through a sung vocal line");
            }
            if join.left.as_ref().is_some_and(|l| l.edge == 0) {
                reasons.push("exits off-phrase / mid-bar");
            }
            if join.right.as_ref().is_some_and(|r| r.edge == 0) {
                reasons.push("enters off-phrase / mid-bar");
            }
            if join.step.is_some_and(|s| s.abs() >= 18) {
                reasons.push("jarring energy jump");
            }
            if join.key_distance.is_some_and(|k| k >= 3) || join.chroma.is_some_and(|c| c < 0.55) {
                reasons.push("musical key / harmonic clash");
            }
            if join.click.risk == "high" {
                reasons.push("un-faded hard splice click");
            }
            if reasons.is_empty() {
                continue;
            }
            let entering_layer = join
                .layers
                .last()
                .and_then(|name| scene.layers.iter().find(|l| &l.name == name));
            let fix = if let (Some(nr), Some(layer)) = (
                join.right.as_ref().and_then(|r| r.nearest.as_ref()),
                entering_layer,
            ) {
                let mut properties = std::collections::BTreeMap::new();
                properties.insert("mediaOffset".to_string(), json!(nr.t));
                kino_quality::FixSpec::Layer {
                    layer_id: layer.id.clone(),
                    properties,
                    auto: true,
                    why: Some(format!(
                        "Snap {} entry onto phrase edge at song {:.2}s (bar {}).",
                        layer.name, nr.t, nr.bar
                    )),
                }
            } else {
                let music_name = join.layers.first().map(String::as_str).unwrap_or("music");
                kino_quality::FixSpec::hint(format!(
                    "Run edit {{\"ops\":[{{\"op\":\"fit_music\",\"layer\":\"{music_name}\"}}]}} or use one unbroken stretch of the song."
                ))
            };
            let mut finding = Finding::new(
                "song_join_defect",
                Severity::Warn,
                format!(
                    "Song join at {:.2}s ({}) has audio defect(s): {}.",
                    join.at,
                    join.layers.join(" -> "),
                    reasons.join(", ")
                ),
            )
            .with_time(join.at)
            .with_fix(fix);
            if let Some(layer) = entering_layer {
                finding = finding.with_item(layer.id.clone());
            }
            out.push(finding);
        }
    }

    // 2. mid_vocal_chop: abrupt volume dip (>=75% drop within <=0.6s) inside a sung vocal span.
    for layer in &scene.layers {
        if !kino_audio_plan::is_music_layer(layer, scene, Some(true), false)
            || !layer.visible
            || layer.locked
            || layer.volume <= 0.0
        {
            continue;
        }
        let Some(map) = maps.get(&layer.src) else {
            continue;
        };
        if !map.vocals_measured || map.voice.is_empty() {
            continue;
        }
        for anim in &layer.animations {
            let (kino_schema::Animation::Custom(a) | kino_schema::Animation::Out(a)) = anim else {
                continue;
            };
            if a.duration > 0.6 {
                continue;
            }
            let Some(from_v) = a.from.get("volume").and_then(Value::as_f64) else {
                continue;
            };
            let Some(to_v) = a.to.get("volume").and_then(Value::as_f64) else {
                continue;
            };
            if from_v <= 0.05 || to_v > from_v * 0.25 {
                continue;
            }
            let song_t = layer.media_offset + (a.start - layer.media_start);
            if map
                .voice
                .iter()
                .any(|&[v_from, v_to]| song_t >= v_from + 0.2 && song_t <= v_to - 0.2)
            {
                out.push(
                    Finding::new(
                        "mid_vocal_chop",
                        Severity::Warn,
                        format!(
                            "Abrupt volume cut on '{}' at {:.2}s chops through a sung vocal (song {:.2}s).",
                            layer.name, a.start, song_t
                        ),
                    )
                    .with_item(layer.id.clone())
                    .with_time(a.start)
                    .with_fix(kino_quality::FixSpec::hint(
                        "Remove the mid-vocal volume cut; let the sung phrase finish or use fit_music to place a clean phrase break.",
                    )),
                );
            }
        }
    }

    // 3. uncredited_synth_sfx: >=3 short uncredited local WAV SFX layers that look like
    // synthesized/scratch audio instead of real library/inspire SFX.
    const SFX_KEYWORDS: [&str; 8] = [
        "sfx", "riser", "whoosh", "boom", "slam", "shimmer", "tick", "synth",
    ];
    let mut suspect_layers = Vec::new();
    for layer in &scene.layers {
        if layer.layer_type != kino_schema::LayerType::Audio
            || !layer.visible
            || layer.volume <= 0.0
        {
            continue;
        }
        let is_short = (layer.media_source_duration > 0.0 && layer.media_source_duration <= 5.0)
            || layer.id.starts_with("sfx-")
            || layer.name.to_ascii_lowercase().starts_with("sfx-");
        if !is_short {
            continue;
        }
        let rec = media_records.iter().find(|r| {
            r.src.as_deref() == Some(layer.src.as_str())
                || layer.src.ends_with(&format!("/{}.wav", r.id))
                || layer.src.contains(&r.id)
        });
        let Some(rec) = rec else {
            continue;
        };
        let is_wav = rec
            .name
            .as_deref()
            .is_some_and(|n| n.to_ascii_lowercase().ends_with(".wav"))
            || layer.src.to_ascii_lowercase().ends_with(".wav");
        let credited = rec.extra.contains_key("credit") || rec.extra.contains_key("source");
        if !is_wav || credited {
            continue;
        }
        let name_lc = rec.name.as_deref().unwrap_or("").to_ascii_lowercase();
        let layer_lc = layer.name.to_ascii_lowercase();
        let orig_path_lc = rec
            .extra
            .get("originalPath")
            .or_else(|| rec.extra.get("path"))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_ascii_lowercase();
        let looks_local_synth = SFX_KEYWORDS
            .iter()
            .any(|kw| name_lc.contains(kw) || layer_lc.contains(kw))
            || orig_path_lc.contains("/work/media/")
            || orig_path_lc.contains("/tmp/");
        if looks_local_synth {
            suspect_layers.push(layer.id.clone());
        }
    }
    if suspect_layers.len() >= 3 {
        let n = suspect_layers.len();
        let mut finding = Finding::new(
            "uncredited_synth_sfx",
            Severity::Warn,
            format!(
                "Scene stacks {n} uncredited local WAV SFX layers (looks like synthesized or scratch audio)."
            ),
        )
        .with_fix(kino_quality::FixSpec::hint(
            "Replace with real SFX via place_sounds {from:\"dna\"} or library {topic:\"inspire\", kind:\"sounds\"}, write them with make_sound, or use song-led mixing.",
        ));
        if let Some(first_id) = suspect_layers.first() {
            finding = finding.with_item(first_id.clone());
        }
        out.push(finding);
    }

    out
}

fn append_audio_craft_to_all(
    svc: &AgentService,
    doc: &Document,
    reports: &mut [CheckReport],
    real: bool,
) {
    for report in reports {
        if let Some(scene) = doc.scenes.iter().find(|s| s.id == report.scene_id) {
            append_audio_craft_findings(svc, doc, scene, report, real);
        }
    }
}

pub(crate) fn append_audio_craft_findings(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    report: &mut CheckReport,
    real: bool,
) {
    for list in [&mut report.findings, &mut report.waived] {
        list.retain(|f| !AUDIO_CRAFT_RULES.contains(&f.rule.as_str()));
    }
    let maps: std::collections::HashMap<String, kino_audio_plan::MusicMap> =
        crate::music_maps::music_maps_for(svc, scene)
            .into_iter()
            .map(|(k, v)| (k, (*v).clone()))
            .collect();
    let records = svc.media().read_all_records().unwrap_or_default();
    let added = collect_audio_craft_findings(scene, &maps, &records);
    let waivers = doc.check_waivers.as_deref().unwrap_or_default();
    report.add_findings(added, scene, waivers, real);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ServiceConfig;
    use uuid::Uuid;

    fn assert_single_json_next(next: &str) {
        assert!(
            !next.contains(" or "),
            "next must not offer alternatives: {next}"
        );
        assert!(
            !next.contains('`'),
            "next must not wrap in backticks: {next}"
        );
        let (verb, arg) = next
            .split_once(' ')
            .unwrap_or_else(|| panic!("next must be '<verb> <json>': {next}"));
        assert!(
            matches!(
                verb,
                "status"
                    | "edit"
                    | "check"
                    | "look"
                    | "inspect"
                    | "render"
                    | "library"
                    | "history"
                    | "notes"
                    | "project"
            ),
            "unexpected verb in next: {verb} ({next})"
        );
        let parsed: Value = serde_json::from_str(arg)
            .unwrap_or_else(|e| panic!("next arg must be valid JSON ({e}): {next}"));
        assert!(
            parsed.is_object(),
            "next JSON arg must be an object: {next}"
        );
    }

    #[tokio::test]
    async fn grouped_check_auto_fix_heals_more_than_twelve_blockers_and_emits_compact_next() {
        let _perf = crate::tests::perf_gate().read().await;
        let root = std::env::temp_dir().join(format!("kino-check-grouped-{}", Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(root.clone())).expect("service");
        let caller = CallerContext::for_channel("test");
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "fourteen-contrast" }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().expect("pid").to_string();

        // 14 non-overlapping undersized text layers (triggers `type_min`, a blocking final gate
        // with auto: true, exceeding the old MAX_FIX_TRIALS = 12 cap).
        let phrases = [
            "Morning drive",
            "City lights",
            "Open highway",
            "Quiet harbor",
            "Golden ridge",
            "Harbor mist",
            "First light",
            "Late return",
            "Coastal road",
            "Cedar trail",
            "River bend",
            "Night market",
            "Mountain pass",
            "Harbor bridge",
        ];
        let mut ops = vec![json!({
            "op": "update_scene",
            "properties": { "duration": 4.0, "background": "#fafaf7" }
        })];
        for (i, phrase) in phrases.iter().enumerate() {
            let col = i % 2;
            let row = i / 2;
            ops.push(json!({
                "op": "add_layer",
                "layer": {
                    "type": "text",
                    "name": format!("Caption{i}"),
                    "text": phrase,
                    "x": 160 + col * 860,
                    "y": 110 + row * 125,
                    "width": 680,
                    "height": 90,
                    "fontFamily": "Big Shoulders",
                    "fontSize": 18,
                    "fontWeight": 700,
                    "fill": "#111111"
                }
            }));
        }
        svc.call(
            crate::types::ToolVerb::Edit,
            json!({ "project": pid, "ops": ops }),
            caller.clone(),
        )
        .await
        .expect("edit");

        // Pre-fix check should emit a compact single valid-JSON `next:` call.
        let before = svc
            .call(
                crate::types::ToolVerb::Check,
                json!({ "project": pid, "pixels": false }),
                caller.clone(),
            )
            .await
            .expect("check before");
        let before_next = before.next.as_deref().expect("next before");
        assert_single_json_next(before_next);
        assert_eq!(before_next, r#"check {"fix":"auto"}"#);

        // One `check {fix:"auto"}` call heals all 14 without hitting the old 12-trial cap.
        let after = svc
            .call(
                crate::types::ToolVerb::Check,
                json!({ "project": pid, "fix": "auto", "pixels": false }),
                caller.clone(),
            )
            .await
            .expect("check auto");
        let fixed_count = after.data["applied"]["fixed"]
            .as_array()
            .map_or(0, Vec::len);
        assert!(
            fixed_count >= 14,
            "expected grouped solver to fix >= 14 blockers in one call (no 12-trial cap), got {fixed_count}: {}",
            after.text
        );
        assert_eq!(after.data["counts"]["error"], json!(0), "{}", after.text);
        let after_next = after.next.as_deref().expect("next after");
        assert_single_json_next(after_next);
        assert!(
            !after.text.contains("\nRules: render checks ("),
            "clean/low-blocker check should suppress verbose CHECK_RULES block: {}",
            after.text
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn check_json_final_render_blocked_matches_open_final_gates_note() {
        let _perf = crate::tests::perf_gate().read().await;
        let root = std::env::temp_dir().join(format!("kino-check-gates-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(root.clone())).expect("open");
        let caller = CallerContext::default();
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "GatesCheck", "duration": 15.0 }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().unwrap().to_string();
        svc.call(
            crate::types::ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [{ "op": "add_layer", "layerType": "text", "text": "Hello", "x": 200, "y": 200, "fontSize": 64, "fill": "#111111" }]
            }),
            caller.clone(),
        )
        .await
        .expect("edit");
        // Seed a minimal brief so final gates are open (stops/references).
        svc.call(
            crate::types::ToolVerb::Notes,
            json!({ "project": pid, "action": "brief", "ask": "Make a 15s product teaser" }),
            caller.clone(),
        )
        .await
        .expect("brief");
        let checked = svc
            .call(
                crate::types::ToolVerb::Check,
                json!({ "project": pid, "pixels": false }),
                caller,
            )
            .await
            .expect("check");
        assert!(
            checked.text.contains("a final render also needs:"),
            "expected open final gates note: {}",
            checked.text
        );
        assert_eq!(
            checked.data["finalGatesBlocked"],
            json!(true),
            "{}",
            checked.text
        );
        assert_eq!(
            checked.data["finalRenderBlocked"],
            json!(true),
            "{}",
            checked.text
        );
        let _ = std::fs::remove_dir_all(root);
    }

    #[tokio::test]
    async fn check_json_blocks_final_render_when_checkpoint_stop_waits() {
        let _perf = crate::tests::perf_gate().read().await;
        let root = std::env::temp_dir().join(format!("kino-check-stop-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(ServiceConfig::new(root.clone())).expect("open");
        let caller = CallerContext::default();
        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "StopCheck", "duration": 10.0 }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().unwrap().to_string();
        svc.agent_state()
            .update(&pid, |state| {
                crate::stops::ask_stop(
                    state,
                    crate::stops::StopKind::Board,
                    "Approve board?",
                    0,
                    None,
                );
            })
            .await
            .expect("open stop");
        let checked = svc
            .call(
                crate::types::ToolVerb::Check,
                json!({ "project": pid, "pixels": false }),
                caller,
            )
            .await
            .expect("check");
        assert_eq!(
            checked.data["finalGatesBlocked"],
            json!(true),
            "{}",
            checked.text
        );
        assert_eq!(
            checked.data["finalRenderBlocked"],
            json!(true),
            "{}",
            checked.text
        );
        assert!(
            checked.text.contains("waiting for stop C1 (board)"),
            "{}",
            checked.text
        );
        let _ = std::fs::remove_dir_all(root);
    }

    fn test_music_map() -> kino_audio_plan::MusicMap {
        kino_audio_plan::MusicMap {
            name: "test-song".into(),
            bpm: 120.0,
            seconds: 40.0,
            bar: 2.0,
            phrase: kino_audio_plan::music::PhraseGrid { four: 0, eight: 0 },
            // Bar every 2.0s; phrase edges at 0, 8, 16, 24, 32s.
            lines: (0..20).map(|i| i as f64 * 2.0).collect(),
            energy: (0..40).map(|i| if i < 20 { 40 } else { 85 }).collect(),
            key: None,
            sections: Vec::new(),
            voice: vec![[5.0, 12.0]],
            vocals_measured: true,
            chroma: Some(
                (0..20)
                    .map(|i| {
                        if i < 10 {
                            [1.0, 0.0, 0.0, 0.0, 0.8, 0.0, 0.0, 0.7, 0.0, 0.0, 0.0, 0.0]
                        } else {
                            [0.0, 0.0, 0.9, 0.0, 0.0, 0.0, 0.8, 0.0, 0.0, 0.0, 0.7, 0.0]
                        }
                    })
                    .collect(),
            ),
        }
    }

    #[test]
    fn audio_craft_flags_song_join_defect_mid_vocal_chop_and_uncredited_synth_sfx() {
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 20.0;
        let scene = &mut doc.scenes[0];

        let mut m1 = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "music-1");
        m1.name = "music-1".into();
        m1.src = "/api/media/song.wav".into();
        m1.media_start = 0.0;
        m1.media_duration = 10.0;
        m1.media_offset = 0.0;
        m1.volume = 0.8;
        m1.animations.push(
            serde_json::from_value(json!({
                "id": "dip-1",
                "name": "dip",
                "kind": "custom",
                "start": 6.5,
                "duration": 0.1,
                "easing": "linear",
                "from": { "volume": 0.8 },
                "to": { "volume": 0.05 }
            }))
            .expect("dip anim"),
        );

        let mut m2 = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "music-2");
        m2.name = "music-2".into();
        m2.src = "/api/media/song.wav".into();
        m2.media_start = 10.0;
        m2.media_duration = 10.0;
        m2.media_offset = 21.0; // off-phrase, energy jump, key clash
        m2.volume = 0.8;

        let mut records = Vec::new();
        for i in 1..=3 {
            let id = format!("wav-{i}");
            let mut sfx = kino_schema::create_layer_with_id(
                kino_schema::LayerType::Audio,
                format!("sfx-{i}"),
            );
            sfx.name = format!("sfx-riser-{i}");
            sfx.src = format!("/api/media/{id}.wav");
            sfx.media_source_duration = 1.5;
            sfx.volume = 0.4;
            scene.layers.push(sfx);
            records.push(kino_store::MediaRecord {
                id: id.clone(),
                src: Some(format!("/api/media/{id}.wav")),
                name: Some(format!("riser-{i}.wav")),
                mime: Some("audio/wav".into()),
                size: Some(12000),
                project_id: None,
                used_in_projects: None,
                extra: std::collections::BTreeMap::new(),
            });
        }
        scene.layers.push(m1);
        scene.layers.push(m2);

        let mut maps = std::collections::HashMap::new();
        maps.insert("/api/media/song.wav".to_string(), test_music_map());

        let findings = collect_audio_craft_findings(scene, &maps, &records);
        let rules: Vec<&str> = findings.iter().map(|f| f.rule.as_str()).collect();
        assert!(rules.contains(&"song_join_defect"), "rules: {rules:?}");
        assert!(rules.contains(&"mid_vocal_chop"), "rules: {rules:?}");
        assert!(rules.contains(&"uncredited_synth_sfx"), "rules: {rules:?}");

        // A waiver counts for them as for any other finding: open no more, no block, not stale.
        let scene = &scene.clone();
        let opts = CheckOptions {
            codes: Some(vec!["safe_zone".to_string()]),
            ..CheckOptions::data_only()
        };
        let clean = check_scene(&doc, scene, &opts, &CheckContext::new()).expect("a report");
        let mut report = clean.clone();
        report.add_findings(findings.clone(), scene, &[], true);
        assert!(report.final_render_blocked, "{:?}", report.counts);
        let waivers: Vec<kino_schema::CheckWaiver> = serde_json::from_value(json!(
            AUDIO_CRAFT_RULES.map(|code| json!({ "code": code, "target": "*", "reason": "meant" }))
        ))
        .expect("waivers");
        let mut report = clean;
        report.stale_waivers = waivers.clone();
        report.add_findings(findings.clone(), scene, &waivers, true);
        assert_eq!(report.counts.waived, findings.len());
        assert!(report.findings.is_empty() && !report.final_render_blocked);
        assert!(report.stale_waivers.is_empty());

        // Adding credits clears uncredited_synth_sfx.
        for rec in &mut records {
            rec.extra.insert("source".into(), json!("sound-library"));
        }
        let credited_findings = collect_audio_craft_findings(scene, &maps, &records);
        assert!(
            !credited_findings
                .iter()
                .any(|f| f.rule == "uncredited_synth_sfx")
        );
    }
}
